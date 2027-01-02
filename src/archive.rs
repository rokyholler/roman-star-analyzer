use crate::catalog::{
    decode_rcc1_bytes, encode_rcc1, CatalogPackReport, RccReader, RCC1_DEFAULT_BLOCK_STARS,
    RCC1_MAGIC,
};
use crate::registry::angular_sep_arcsec;
use crate::timeseries::Affine2D;
use lz4_flex::{compress_prepend_size, decompress_size_prepended};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

pub const ARCHIVE_SCHEMA_VERSION: u32 = 2;
const RCE1_MAGIC: &[u8; 4] = b"RCE1";
const RCE2_MAGIC: &[u8; 4] = b"RCE2";
const RCE3_MAGIC: &[u8; 4] = b"RCE3";
const RCS_MAGIC: &[u8; 4] = b"RCS1";
pub const RCE1_RECORD_BYTES: usize = 36;
pub const RCE2_RECORD_BYTES: usize = 56;
pub const RCE3_RECORD_BYTES: usize = 72;
const MAX_STARS_LIMIT: usize = 1_000_000;
const MAX_STAMP_SIZE: usize = 63;
const MAX_EPOCH_RAW_BYTES: usize = 128 * 1024 * 1024;
const MAX_STAMP_RAW_BYTES: usize = 256 * 1024 * 1024;

/// Computes lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Computes SHA-256 hex digest of a file on disk using streaming reads.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    Ok(s)
}

/// Aperture / photometric extraction choice when loading or re-analyzing condensed light curves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApertureChoice {
    /// Tight `r = 1.5 px` core aperture.
    R15,
    /// Nominal `r = 2.5 px` sub-pixel aperture (best immunity to undersampled PSF phase wobble).
    R25,
    /// Wide `r = 3.5 px` aperture (useful for blend / neighbor contamination checks).
    R35,
    /// Crowded-field 2D PSF-weighted optimal extraction (uses `RCE3` 2D PSF flux or wing-deblended core on `RCE2`).
    Psf,
    /// Local Difference Image Analysis (`RCE3` 2D `I_epoch - s*I_ref` PSF flux or local annulus-subtracted flux on `RCE2`).
    Dia,
}

impl ApertureChoice {
    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "r15" | "1.5" | "core" => Some(Self::R15),
            "r25" | "2.5" | "nominal" => Some(Self::R25),
            "r35" | "3.5" | "wide" => Some(Self::R35),
            "psf" | "optimal" => Some(Self::Psf),
            "dia" | "diff" | "difference" => Some(Self::Dia),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::R15 => "r15",
            Self::R25 => "r25",
            Self::R35 => "r35",
            Self::Psf => "psf",
            Self::Dia => "dia",
        }
    }
}

/// Current offline planet/variability detection & vetting version stamped into inventories.
/// Advancing this version triggers zero-redownload fleet reanalysis (`reanalyze-inventory`)
/// across all verified `RCE3` shards without touching NASA STScI S3!
pub const DETECTION_ALGORITHM_VERSION: &str = "det-v11-sysrem-early-veto";

/// Legacy canonical extraction profile version (all 147 historical V2/V3 shards).
pub const PROFILE_VERSION_V4: &str = "roman-l2-v4-mjy-rce3";

/// Additive Phase 2 future-scan extraction profile (`ROMAN-SNAPSHOT-V4`, smart 256-stamp
/// prioritization, `saturated_cores`, per-epoch ephemeris/seeing telemetry, strict V4 replay).
pub const PROFILE_VERSION_V5: &str = "roman-l2-v5-mjy-rce3";

/// Legacy per-chip star catalog cap retained for backwards verification of existing 10k shards.
pub const CANONICAL_MAX_STARS: usize = 10_000;

/// Uncapped science extraction sentinel (`0` = retain every source above the SNR floor,
/// recovering faint red dwarfs and microlensing hosts missed by fixed-count caps).
pub const UNCAPPED_MAX_STARS: usize = 0;

fn default_max_stars_cap() -> usize {
    CANONICAL_MAX_STARS
}

/// Versioned extraction profile bound into every v2 archive and shard via SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionProfile {
    pub algorithm_version: String,
    pub aperture_radii_px: [f32; 3],
    pub sky_annulus_px: [f32; 2],
    pub dq_fatal_mask: u32,
    pub max_align_rms_px: f64,
    pub min_align_stars: usize,
    pub flux_unit: String,
    pub stamp_size: usize,
    #[serde(default = "default_max_stars_cap")]
    pub max_stars_cap: usize,
    /// When `true`, stellar extraction adds the Roman L2 `dumo` plane (`DATA + DUMO`, uniform-weight
    /// ramp without jump-detection clipping, matching Rubin & Szapudi 2026 and Xu & Liu 2026).
    /// Omitted when `false` to remain 100% bit-identical to legacy profile digests!
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_dumo: bool,
}

impl Default for ExtractionProfile {
    fn default() -> Self {
        Self::for_options(CANONICAL_MAX_STARS, false)
    }
}

impl ExtractionProfile {
    /// Builds a deterministic extraction profile whose SHA-256 digest explicitly binds
    /// the actual `max_stars_cap` (`0` = uncapped SNR-thresholded extraction).
    pub fn for_max_stars(max_stars_cap: usize) -> Self {
        Self::for_options(max_stars_cap, false)
    }

    /// Builds a deterministic extraction profile binding both `max_stars_cap` and `use_dumo`
    /// under the legacy `roman-l2-v4-mjy-rce3` version (100% bit-identical to existing shards).
    pub fn for_options(max_stars_cap: usize, use_dumo: bool) -> Self {
        Self::for_version_and_options(PROFILE_VERSION_V4, max_stars_cap, use_dumo)
    }

    /// Builds a Phase 2 additive `roman-l2-v5-mjy-rce3` extraction profile (`ROMAN-SNAPSHOT-V4`).
    pub fn for_options_v5(max_stars_cap: usize, use_dumo: bool) -> Self {
        Self::for_version_and_options(PROFILE_VERSION_V5, max_stars_cap, use_dumo)
    }

    /// Reconstructs the canonical extraction profile matching a manifest's declared profile version
    /// (`v4` or `v5`), `max_stars_cap`, and `use_dumo`.
    pub fn for_manifest_profile(p: &ExtractionProfile) -> Self {
        let ver = if p.is_v5() {
            PROFILE_VERSION_V5
        } else {
            PROFILE_VERSION_V4
        };
        Self::for_version_and_options(ver, p.max_stars_cap, p.use_dumo)
    }

    pub fn for_version_and_options(
        algorithm_version: &str,
        max_stars_cap: usize,
        use_dumo: bool,
    ) -> Self {
        Self {
            algorithm_version: algorithm_version.to_string(),
            aperture_radii_px: [1.5, 2.5, 3.5],
            sky_annulus_px: [5.5, 8.0],
            dq_fatal_mask: 0x0000_0003,
            max_align_rms_px: 0.75,
            min_align_stars: 15,
            flux_unit: "MJy/sr".to_string(),
            stamp_size: 15,
            max_stars_cap,
            use_dumo,
        }
    }

    #[inline]
    pub fn is_v5(&self) -> bool {
        self.algorithm_version == PROFILE_VERSION_V5
    }

    /// Returns true if `digest` matches an accepted canonical profile across either
    /// legacy `v4` (`roman-l2-v4-mjy-rce3`) or Phase 2 `v5` (`roman-l2-v5-mjy-rce3`):
    /// 10k community (`(10_000, false)`), uncapped standard (`(0, false)`),
    /// or uncapped `DATA + DUMO` research (`(0, true)`).
    pub fn is_accepted_canonical_digest(digest: &str) -> bool {
        digest == Self::for_options(UNCAPPED_MAX_STARS, false).digest()
            || digest == Self::for_options(UNCAPPED_MAX_STARS, true).digest()
            || digest == Self::for_options(CANONICAL_MAX_STARS, false).digest()
            || digest == Self::for_options_v5(UNCAPPED_MAX_STARS, false).digest()
            || digest == Self::for_options_v5(UNCAPPED_MAX_STARS, true).digest()
            || digest == Self::for_options_v5(CANONICAL_MAX_STARS, false).digest()
    }

    pub fn digest(&self) -> String {
        let canonical = serde_json::to_vec(self).unwrap_or_default();
        sha256_hex(&canonical)
    }
}

/// Canonical master star metadata recorded once in `catalog.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveStar {
    pub id: usize,
    pub x_ref: f64,
    pub y_ref: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ra_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dec_deg: Option<f64>,
    pub ref_flux_r15: f32,
    pub ref_flux_r25: f32,
    pub ref_flux_r35: f32,
    pub ref_snr: f32,
    pub fwhm_px: f32,
    pub sharpness: f32,
    pub roundness: f32,
    pub psf_chi2: f32,
    pub is_extended: bool,
}

impl ArchiveStar {
    #[inline]
    pub fn ref_flux(&self, ap: ApertureChoice) -> f32 {
        match ap {
            ApertureChoice::R15 => self.ref_flux_r15,
            ApertureChoice::R25 => self.ref_flux_r25,
            ApertureChoice::R35 => self.ref_flux_r35,
            ApertureChoice::Psf => {
                let ring = (self.ref_flux_r35 - self.ref_flux_r25).max(0.0);
                let excess = (ring - 0.15 * self.ref_flux_r25.max(0.0)).max(0.0);
                (self.ref_flux_r15 + 0.35 * (self.ref_flux_r25 - self.ref_flux_r15) - 0.18 * excess)
                    .max(1e-6)
            }
            ApertureChoice::Dia => {
                let local_bg = 0.375 * (self.ref_flux_r35 - self.ref_flux_r25);
                (self.ref_flux_r15 - 0.55 * local_bg).max(1e-6)
            }
        }
    }
}

/// Raw un-zeropointed calibrated (`MJy/sr`) per-star observables stored in `epochs/<obs_id>.rce2.lz4` (56B) or `.rce3.lz4` (72B).
#[derive(Debug, Clone, Copy, Default)]
pub struct RawStarEpoch {
    pub flux_r15: f32,
    pub flux_r25: f32,
    pub flux_r35: f32,
    pub err_r15: f32,
    pub err_r25: f32,
    pub err_r35: f32,
    pub sky_bg: f32,
    pub sky_rms: f32,
    pub dx_px: f32,
    pub dy_px: f32,
    pub dq_r15: u32,
    pub dq_r25: u32,
    pub dq_r35: u32,
    /// Bit 0 = `in_bounds`, Bit 1 = `clean_r15`, Bit 2 = `clean_r25`, Bit 3 = `clean_r35`, Bit 4 = `has_psf_dia`.
    pub flags: u32,
    /// Optimal 2D Gaussian PSF-weighted flux (`RCE3` only; `0.0` on legacy `RCE2`).
    pub flux_psf: f32,
    /// 1-sigma uncertainty of optimal 2D PSF flux (`RCE3` only).
    pub err_psf: f32,
    /// 2D local Difference Image flux (`F_ref + delta_DIA`, `RCE3` only).
    pub flux_dia: f32,
    /// 1-sigma uncertainty of local Difference Image flux (`RCE3` only).
    pub err_dia: f32,
}

impl RawStarEpoch {
    pub const FLAG_IN_BOUNDS: u32 = 1 << 0;
    pub const FLAG_CLEAN_R15: u32 = 1 << 1;
    pub const FLAG_CLEAN_R25: u32 = 1 << 2;
    pub const FLAG_CLEAN_R35: u32 = 1 << 3;
    /// Record contains genuine RCE3 2D Gaussian PSF flux (`flux_psf`, `err_psf`).
    pub const FLAG_HAS_PSF_DIA: u32 = 1 << 4;
    /// Record contains genuine reference-subtracted 2D local DIA flux (`flux_dia`, `err_dia`).
    /// Explicitly unset when an incremental epoch was ingested without a master reference image!
    pub const FLAG_HAS_DIA: u32 = 1 << 5;

    #[inline]
    pub fn in_bounds(&self) -> bool {
        (self.flags & Self::FLAG_IN_BOUNDS) != 0
    }

    #[inline]
    pub fn has_psf_dia(&self) -> bool {
        (self.flags & Self::FLAG_HAS_PSF_DIA) != 0
    }

    #[inline]
    pub fn has_dia(&self) -> bool {
        (self.flags & Self::FLAG_HAS_DIA) != 0
    }

    #[inline]
    pub fn dq_clean(&self, ap: ApertureChoice) -> bool {
        if !self.in_bounds() {
            return false;
        }
        match ap {
            ApertureChoice::R15 => (self.flags & Self::FLAG_CLEAN_R15) != 0,
            ApertureChoice::R25 => (self.flags & Self::FLAG_CLEAN_R25) != 0,
            ApertureChoice::R35 => (self.flags & Self::FLAG_CLEAN_R35) != 0,
            ApertureChoice::Psf => {
                if self.has_psf_dia() {
                    (self.flags & Self::FLAG_CLEAN_R25) != 0
                } else {
                    // Legacy RCE2 PSF proxy reads r15, r25, and r35 outer-ring pixels:
                    // require all three apertures clean so contaminated wings never enter the proxy!
                    let need = Self::FLAG_CLEAN_R15 | Self::FLAG_CLEAN_R25 | Self::FLAG_CLEAN_R35;
                    (self.flags & need) == need
                }
            }
            ApertureChoice::Dia => {
                if self.has_psf_dia() {
                    // Genuine RCE3 DIA requires explicit FLAG_HAS_DIA (never silently substitute PSF!)
                    self.has_dia() && (self.flags & Self::FLAG_CLEAN_R25) != 0
                } else {
                    let need = Self::FLAG_CLEAN_R15 | Self::FLAG_CLEAN_R25 | Self::FLAG_CLEAN_R35;
                    (self.flags & need) == need
                }
            }
        }
    }

    #[inline]
    pub fn flux(&self, ap: ApertureChoice) -> f32 {
        match ap {
            ApertureChoice::R15 => self.flux_r15,
            ApertureChoice::R25 => self.flux_r25,
            ApertureChoice::R35 => self.flux_r35,
            ApertureChoice::Psf => {
                if self.has_psf_dia() && self.flux_psf.is_finite() && self.flux_psf > 0.0 {
                    self.flux_psf
                } else {
                    // Crowded-field PSF-core wing-deblended estimator for legacy RCE2 archives
                    let ring = (self.flux_r35 - self.flux_r25).max(0.0);
                    let excess = (ring - 0.15 * self.flux_r25.max(0.0)).max(0.0);
                    (self.flux_r15 + 0.35 * (self.flux_r25 - self.flux_r15) - 0.18 * excess)
                        .max(1e-6)
                }
            }
            ApertureChoice::Dia => {
                if self.has_psf_dia() {
                    if self.has_dia() && self.flux_dia.is_finite() && self.flux_dia > 0.0 {
                        self.flux_dia
                    } else {
                        0.0
                    }
                } else {
                    // Local concentric-annulus background-cancelled flux for legacy RCE2 archives
                    let local_bg = 0.375 * (self.flux_r35 - self.flux_r25);
                    (self.flux_r15 - 0.55 * local_bg).max(1e-6)
                }
            }
        }
    }

    #[inline]
    pub fn flux_err(&self, ap: ApertureChoice) -> f32 {
        match ap {
            ApertureChoice::R15 => self.err_r15,
            ApertureChoice::R25 => self.err_r25,
            ApertureChoice::R35 => self.err_r35,
            ApertureChoice::Psf => {
                if self.has_psf_dia() && self.err_psf.is_finite() && self.err_psf > 0.0 {
                    self.err_psf
                } else {
                    (0.75 * self.err_r15).hypot(0.35 * self.err_r25)
                }
            }
            ApertureChoice::Dia => {
                if self.has_psf_dia() {
                    if self.has_dia() && self.err_dia.is_finite() && self.err_dia > 0.0 {
                        self.err_dia
                    } else {
                        0.0
                    }
                } else {
                    self.err_r15.hypot(0.21 * self.err_r35)
                }
            }
        }
    }

    #[inline]
    pub fn dq_flags(&self, ap: ApertureChoice) -> u32 {
        match ap {
            ApertureChoice::R15 => self.dq_r15,
            ApertureChoice::R25 | ApertureChoice::Psf => self.dq_r25,
            ApertureChoice::R35 | ApertureChoice::Dia => self.dq_r35,
        }
    }
}

/// Cryptographically bound ledger entry for one processed L2 exposure in `manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEpochEntry {
    pub obs_id: String,
    pub source_uri: String,
    pub start_time: String,
    /// Exact exposure midpoint UTC (`YYYY-MM-DDTHH:MM:SS.fffZ`, critical for MPC code 289 ADES).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid_time: Option<String>,
    /// Exposure integration duration in seconds (`end_time - start_time`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp_time_s: Option<f64>,
    pub hours_since_start: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion_megajanskys: Option<f64>,
    pub raw_bytes: u64,
    /// SHA-256 of the raw STScI `.asdf` input file.
    #[serde(default)]
    pub input_sha256: String,
    /// S3 ETag observed during download (if fetched via HTTP/S3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_etag: Option<String>,
    /// S3 `x-amz-version-id` observed during download (if available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_version_id: Option<String>,
    pub epoch_file: String,
    /// SHA-256 of the canonical uncompressed `RCE2` payload bytes (compression-independent).
    #[serde(default)]
    pub payload_sha256: String,
    /// SHA-256 of the compressed `.rce2.lz4` artifact on disk.
    #[serde(default)]
    pub artifact_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp_sha256: Option<String>,
    /// Optional relative path to piggyback `RCTD1` difference-image transient catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_count: Option<usize>,
    pub affine: Affine2D,
    pub shift_x: f64,
    pub shift_y: f64,
    pub rotation_arcsec: f64,
    pub align_rms_px: f64,
    pub matched_align_stars: usize,
    /// Whether this exposure passed affine alignment quality gates (`min_align_stars`, `max_align_rms_px`).
    #[serde(default = "default_true")]
    pub alignment_accepted: bool,
    pub global_sky_bg: f32,
    pub zeropoint_r25_est: f64,
    /// Phase 2 (`roman-l2-v5` / `ROMAN-SNAPSHOT-V4`): exact Roman `meta.ephemeris` spacecraft
    /// position `[x, y, z]` in km (ICRS/BCRS) for true L2 observer-state MPC ADES & orbit fitting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacecraft_pos_km: Option<[f64; 3]>,
    /// Phase 2: exact Roman `meta.ephemeris` spacecraft velocity `[vx, vy, vz]` in km/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacecraft_vel_kms: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeris_reference_frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeris_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeris_type: Option<String>,
    /// Phase 2: per-epoch median empirical PSF FWHM (px) measured from isolated unsaturated stars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_fwhm_px: Option<f32>,
    /// Phase 2: reproducible per-epoch background scatter (`sky_rms`, MJy/sr).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky_rms: Option<f32>,
    /// Phase 2: total `>6σ` difference-image detections before the `RCTD1` 2,000-detection cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_total_detected: Option<usize>,
    /// Phase 2: faintest retained detection SNR inside `transient_file` (completeness telemetry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_min_retained_snr: Option<f32>,
    /// Phase 2: exact reference-frame multiplicity (`1` = master bootstrap, `5` = 5-frame median)
    /// used to extract `transient_file`, eliminating dual-reference replay ambiguity on `V4`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transient_ref_frames: Option<u32>,
}

/// One 8-connected saturated/invalid bright-star core footprint (`area >= 240 px`) extracted once
/// from the unwarped master exposure DQ/validity plane (`Phase 2` / `ROMAN-SNAPSHOT-V4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaturatedCoreFootprint {
    pub centroid_x: f64,
    pub centroid_y: f64,
    pub r_eq_px: f64,
    pub area_px: usize,
    pub bbox: [usize; 4],
    pub cause: String,
    pub edge_touch: bool,
}

fn default_true() -> bool {
    true
}

/// Top-level human-readable ledger (`manifest.json`) tracking every processed exposure and its digests.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveManifest {
    pub schema_version: u32,
    pub extractor_version: String,
    #[serde(default)]
    pub extraction_profile: ExtractionProfile,
    #[serde(default)]
    pub profile_digest: String,
    #[serde(default)]
    pub catalog_digest: String,
    #[serde(default)]
    pub snapshot_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ra_v1: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dec_v1: Option<f64>,
    pub pixel_scale_arcsec: f64,
    pub pixel_area_sr: f64,
    pub stamp_size: usize,
    pub master_obs_id: String,
    pub master_stars_count: usize,
    #[serde(default)]
    pub total_detected_ref_stars: usize,
    pub stamps_archived: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transients_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_frame_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_dia_digest: Option<String>,
    /// Exact 5 `obs_id`s (`[master, b1, b2, b3, b4]`) used to build the 5-frame median
    /// `RefDiffFrame` for `RCTD1` transient extraction. Persisted so chronological sorting after
    /// interleaved `--deepen` infill never changes which 5 frames replay reconstructs!
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_diff_bootstrap_obs_ids: Option<Vec<String>>,
    /// Phase 2 (`roman-l2-v5` / `ROMAN-SNAPSHOT-V4`): 8-connected saturated/invalid bright-star
    /// cores (`area >= 240 px`) extracted once from the unwarped master exposure. Legacy V2/V3
    /// archives omit this field (`None`) and fall back to archive-only halo proxies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saturated_cores: Option<Vec<SaturatedCoreFootprint>>,
    pub raw_bytes_ingested_total: u64,
    pub archive_bytes_total: u64,
    pub compression_ratio: f64,
    pub epochs: Vec<ArchiveEpochEntry>,
}

impl ArchiveManifest {
    pub fn obs_id_set(&self) -> HashSet<String> {
        self.epochs.iter().map(|e| e.obs_id.clone()).collect()
    }

    /// Returns `true` if the manifest carries ANY Phase 2 (`roman-l2-v5` / `ROMAN-SNAPSHOT-V4`)
    /// enrichment field (saturated cores, per-epoch ephemeris, seeing, `skyRms`, completeness,
    /// or `transientRefFrames`).
    pub fn has_v5_enrichments(&self) -> bool {
        self.saturated_cores.is_some()
            || self.epochs.iter().any(|e| {
                e.spacecraft_pos_km.is_some()
                    || e.spacecraft_vel_kms.is_some()
                    || e.ephemeris_reference_frame.is_some()
                    || e.ephemeris_time.is_some()
                    || e.ephemeris_type.is_some()
                    || e.median_fwhm_px.is_some()
                    || e.sky_rms.is_some()
                    || e.transient_total_detected.is_some()
                    || e.transient_min_retained_snr.is_some()
                    || e.transient_ref_frames.is_some()
            })
    }

    /// Independently determines the unique expected `transientRefFrames` (`1` or `5`) for an
    /// accepted non-master `v5` epoch directly from `refDiffBootstrapObsIds`:
    /// - When `< 5` accepted epochs exist (`refDiffBootstrapObsIds == None`): always `1`.
    /// - When 5 bootstrap epochs `[master, b1, b2, b3, b4]` exist: `b1, b2, b3` were ingested
    ///   against the 1-frame master ref (`1`), while `b4` (which completes the 5-frame median
    ///   prior to transient extraction) and all subsequent epochs use the 5-frame median (`5`).
    pub fn expected_v5_transient_ref_frames(&self, obs_id: &str) -> u32 {
        if let Some(ref boot_ids) = self.ref_diff_bootstrap_obs_ids {
            if boot_ids.len() == 5 {
                if boot_ids[1..4].iter().any(|b| b == obs_id) {
                    return 1;
                }
                return 5;
            }
        }
        1
    }

    pub fn time_span_hours(&self) -> f64 {
        match (self.epochs.first(), self.epochs.last()) {
            (Some(a), Some(b)) => {
                ((b.hours_since_start - a.hours_since_start) * 10000.0).round() / 10000.0
            }
            _ => 0.0,
        }
    }

    /// Deterministic SHA-256 snapshot digest binding catalog, profile, and every epoch's
    /// `(obs_id, input_sha256, payload_sha256, alignment_accepted)`.
    ///
    /// Legacy shards without archived transients or midpoint timing keep the exact
    /// `ROMAN-SNAPSHOT-V2` commitment (100% backward-compatible with all 56 existing shards).
    /// Archives carrying `RCTD1` transient artifacts or midpoint/exposure timing upgrade to
    /// `ROMAN-SNAPSHOT-V3`, cryptographically binding every epoch's timing and transient hash/count!
    pub fn compute_snapshot_digest(&self) -> String {
        let f64_bits_hex = |v: f64| -> String {
            let norm = if v == 0.0 { 0.0f64 } else { v };
            format!("{:016x}", norm.to_bits())
        };
        let f32_bits_hex = |v: f32| -> String {
            let norm = if v == 0.0 { 0.0f32 } else { v };
            format!("{:08x}", norm.to_bits())
        };
        let uses_v4 = self.extraction_profile.is_v5() || self.has_v5_enrichments();
        let uses_v3 = !uses_v4
            && (self.transients_archived
                || self.ref_diff_bootstrap_obs_ids.is_some()
                || self.epochs.iter().any(|e| {
                    e.transient_file.is_some()
                        || e.transient_sha256.is_some()
                        || e.transient_count.is_some()
                        || e.mid_time.is_some()
                        || e.exp_time_s.is_some()
                }));

        let mut h = Sha256::new();
        if !uses_v3 && !uses_v4 {
            h.update(b"ROMAN-SNAPSHOT-V2\n");
            h.update(self.catalog_digest.as_bytes());
            h.update(b"\n");
            h.update(self.profile_digest.as_bytes());
            h.update(b"\n");

            let mut sorted: Vec<(&str, &str, &str, bool)> = self
                .epochs
                .iter()
                .map(|e| {
                    (
                        e.obs_id.as_str(),
                        e.input_sha256.as_str(),
                        e.payload_sha256.as_str(),
                        e.alignment_accepted,
                    )
                })
                .collect();
            sorted.sort_unstable();
            for (obs, inp, pay, ok) in sorted {
                h.update(obs.as_bytes());
                h.update(b"|");
                h.update(inp.as_bytes());
                h.update(b"|");
                h.update(pay.as_bytes());
                h.update(if ok { b"|1\n" } else { b"|0\n" });
            }
        } else {
            h.update(if uses_v4 {
                b"ROMAN-SNAPSHOT-V4\n"
            } else {
                b"ROMAN-SNAPSHOT-V3\n"
            });
            h.update(self.catalog_digest.as_bytes());
            h.update(b"\n");
            h.update(self.profile_digest.as_bytes());
            h.update(b"\n");
            h.update(if self.transients_archived {
                b"transients:1\n"
            } else {
                b"transients:0\n"
            });
            if let Some(ref boot_ids) = self.ref_diff_bootstrap_obs_ids {
                h.update(b"boot:");
                for (bi, bid) in boot_ids.iter().enumerate() {
                    if bi > 0 {
                        h.update(b"|");
                    }
                    h.update(bid.as_bytes());
                }
                h.update(b"\n");
            }
            if uses_v4 {
                if let Some(ref cores) = self.saturated_cores {
                    let mut sc_sorted: Vec<&SaturatedCoreFootprint> = cores.iter().collect();
                    sc_sorted.sort_by(|a, b| {
                        b.area_px
                            .cmp(&a.area_px)
                            .then_with(|| a.centroid_x.total_cmp(&b.centroid_x))
                            .then_with(|| a.centroid_y.total_cmp(&b.centroid_y))
                    });
                    h.update(format!("satcores:{}\n", sc_sorted.len()).as_bytes());
                    for c in sc_sorted {
                        h.update(
                            format!(
                                "{}|{}|{}|{}|{},{},{},{}|{}|{}\n",
                                f64_bits_hex(c.centroid_x),
                                f64_bits_hex(c.centroid_y),
                                f64_bits_hex(c.r_eq_px),
                                c.area_px,
                                c.bbox[0],
                                c.bbox[1],
                                c.bbox[2],
                                c.bbox[3],
                                c.cause,
                                u8::from(c.edge_touch)
                            )
                            .as_bytes(),
                        );
                    }
                }
            }

            let mut sorted: Vec<&ArchiveEpochEntry> = self.epochs.iter().collect();
            sorted.sort_unstable_by(|a, b| {
                a.obs_id
                    .cmp(&b.obs_id)
                    .then(a.input_sha256.cmp(&b.input_sha256))
                    .then(a.payload_sha256.cmp(&b.payload_sha256))
            });
            for e in sorted {
                h.update(e.obs_id.as_bytes());
                h.update(b"|");
                h.update(e.input_sha256.as_bytes());
                h.update(b"|");
                h.update(e.payload_sha256.as_bytes());
                h.update(if e.alignment_accepted { b"|1|" } else { b"|0|" });
                h.update(e.start_time.as_bytes());
                h.update(b"|");
                if let Some(ref mt) = e.mid_time {
                    h.update(mt.as_bytes());
                }
                h.update(b"|");
                if let Some(ex) = e.exp_time_s {
                    h.update(format!("{ex:.3}").as_bytes());
                }
                h.update(b"|");
                if let Some(ref tf) = e.transient_file {
                    h.update(tf.as_bytes());
                }
                h.update(b"|");
                if let Some(ref tsha) = e.transient_sha256 {
                    h.update(tsha.as_bytes());
                }
                h.update(b"|");
                if let Some(cnt) = e.transient_count {
                    h.update(cnt.to_string().as_bytes());
                }
                if uses_v4 {
                    h.update(b"|");
                    if let Some(pos) = e.spacecraft_pos_km {
                        h.update(
                            format!(
                                "{},{},{}",
                                f64_bits_hex(pos[0]),
                                f64_bits_hex(pos[1]),
                                f64_bits_hex(pos[2])
                            )
                            .as_bytes(),
                        );
                    }
                    h.update(b"|");
                    if let Some(vel) = e.spacecraft_vel_kms {
                        h.update(
                            format!(
                                "{},{},{}",
                                f64_bits_hex(vel[0]),
                                f64_bits_hex(vel[1]),
                                f64_bits_hex(vel[2])
                            )
                            .as_bytes(),
                        );
                    }
                    h.update(b"|");
                    if let Some(ref rf) = e.ephemeris_reference_frame {
                        h.update(rf.as_bytes());
                    }
                    h.update(b"|");
                    if let Some(ref et) = e.ephemeris_time {
                        h.update(et.as_bytes());
                    }
                    h.update(b"|");
                    if let Some(ref ty) = e.ephemeris_type {
                        h.update(ty.as_bytes());
                    }
                    h.update(b"|");
                    if let Some(fw) = e.median_fwhm_px {
                        h.update(f32_bits_hex(fw).as_bytes());
                    }
                    h.update(b"|");
                    if let Some(sr) = e.sky_rms {
                        h.update(f32_bits_hex(sr).as_bytes());
                    }
                    h.update(b"|");
                    if let Some(tot) = e.transient_total_detected {
                        h.update(tot.to_string().as_bytes());
                    }
                    h.update(b"|");
                    if let Some(msnr) = e.transient_min_retained_snr {
                        h.update(f32_bits_hex(msnr).as_bytes());
                    }
                    h.update(b"|");
                    if let Some(rf_n) = e.transient_ref_frames {
                        h.update(rf_n.to_string().as_bytes());
                    }
                    h.update(b"|");
                    if let Some(ex) = e.exp_time_s {
                        h.update(f64_bits_hex(ex).as_bytes());
                    }
                    h.update(b"|");
                    h.update(
                        format!(
                            "{},{},{},{},{},{}|{}|{}|{}|{}|{}|{}|{}",
                            f64_bits_hex(e.affine.a0),
                            f64_bits_hex(e.affine.a1),
                            f64_bits_hex(e.affine.a2),
                            f64_bits_hex(e.affine.b0),
                            f64_bits_hex(e.affine.b1),
                            f64_bits_hex(e.affine.b2),
                            f64_bits_hex(e.shift_x),
                            f64_bits_hex(e.shift_y),
                            f64_bits_hex(e.rotation_arcsec),
                            f64_bits_hex(e.align_rms_px),
                            e.matched_align_stars,
                            f32_bits_hex(e.global_sky_bg),
                            f64_bits_hex(e.zeropoint_r25_est),
                        )
                        .as_bytes(),
                    );
                }
                h.update(b"\n");
            }
        }

        let out = h.finalize();
        let mut s = String::with_capacity(64);
        for b in out {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }
}

/// Summary printed by `roman-star-analyzer status --archive <dir>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveStatusReport {
    pub archive_dir: String,
    pub schema_version: u32,
    pub extractor_version: String,
    pub catalog_digest: String,
    pub profile_digest: String,
    pub snapshot_digest: String,
    pub filter: Option<String>,
    pub detector: Option<String>,
    pub ra_v1: Option<f64>,
    pub dec_v1: Option<f64>,
    pub master_obs_id: String,
    pub master_stars_count: usize,
    #[serde(default)]
    pub total_detected_ref_stars: usize,
    pub epochs_ingested: usize,
    pub epochs_alignment_accepted: usize,
    pub time_span_hours: f64,
    pub time_span_days: f64,
    pub stamps_archived: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transients_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_frame_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_dia_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_diff_bootstrap_obs_ids: Option<Vec<String>>,
    /// Phase 2 (`roman-l2-v5` / `ROMAN-SNAPSHOT-V4`): 8-connected saturated/invalid bright-star
    /// cores (`area >= 240 px`) extracted once from the unwarped master exposure. Legacy V2/V3
    /// archives omit this field (`None`) and fall back to archive-only halo proxies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saturated_cores: Option<Vec<SaturatedCoreFootprint>>,
    pub raw_bytes_ingested_total: u64,
    pub archive_bytes_total: u64,
    pub compression_ratio: f64,
    pub first_start_time: Option<String>,
    pub last_start_time: Option<String>,
    pub epochs: Vec<ArchiveEpochEntry>,
}

/// Report emitted by `roman-star-analyzer validate --archive <dir>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationReport {
    pub archive_dir: String,
    pub schema_version: u32,
    pub valid: bool,
    pub catalog_digest_ok: bool,
    pub profile_digest_ok: bool,
    pub snapshot_digest_ok: bool,
    pub epochs_checked: usize,
    pub stamps_checked: usize,
    pub errors: Vec<String>,
}

/// Report emitted by `roman-star-analyzer merge --into <target> <sources>...`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeReport {
    pub target_dir: String,
    pub sources_merged: usize,
    pub epochs_added: usize,
    pub epochs_deduplicated: usize,
    pub epochs_conflicted: usize,
    pub total_epochs_after: usize,
    pub snapshot_digest: String,
    pub conflicts: Vec<String>,
}

/// Handle to an on-disk condensed Roman L2 time-series archive.
pub struct RomanArchive {
    root: PathBuf,
}

impl RomanArchive {
    pub fn open_or_create(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("epochs"))?;
        fs::create_dir_all(root.join("stamps"))?;
        fs::create_dir_all(root.join("analysis"))?;
        Ok(Self { root })
    }

    pub fn open_existing(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        if !root.join("manifest.json").exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("No Roman archive manifest found at {}", root.display()),
            ));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn analysis_dir(&self) -> PathBuf {
        self.root.join("analysis")
    }

    pub fn transients_dir(&self) -> PathBuf {
        self.root.join("transients")
    }

    /// Atomically saves an LZ4-compressed `RCTD1` difference-image transient catalog for `obs_id`
    /// and returns `(relative_path, artifact_sha256)`.
    pub fn save_epoch_transients(
        &self,
        obs_id: &str,
        ep: &crate::transients::Rctd1Epoch,
    ) -> io::Result<(String, String)> {
        let dir = self.transients_dir();
        fs::create_dir_all(&dir)?;
        let rel = format!("transients/{obs_id}.rctd1.lz4");
        let full = self.resolve_safe_rel(&rel)?;
        let bytes = crate::transients::encode_rctd1(ep);
        let sha = sha256_hex(&bytes);
        write_atomic(&full, &bytes)?;
        Ok((rel, sha))
    }

    /// Loads and decodes an archived `RCTD1` transient catalog safely, checking the compressed
    /// file size BEFORE allocating memory.
    pub fn load_epoch_transients(
        &self,
        rel_path: &str,
    ) -> io::Result<crate::transients::Rctd1Epoch> {
        let full = self.resolve_safe_rel(rel_path)?;
        let md = fs::symlink_metadata(&full)?;
        if md.file_type().is_symlink() || !md.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Refusing to read symlinked transient file: {rel_path}"),
            ));
        }
        if md.len() > crate::transients::RCTD1_MAX_COMPRESSED_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Transient file {rel_path} size {} exceeds safety limit {}",
                    md.len(),
                    crate::transients::RCTD1_MAX_COMPRESSED_BYTES
                ),
            ));
        }
        let bytes = fs::read(&full)?;
        crate::transients::decode_rctd1(&bytes)
    }

    /// Strictly verifies an archived epoch's `RCTD1` transient artifact against its manifest
    /// SHA-256 digest (`transient_sha256`), decodes it safely, and confirms its internal
    /// `mjd_mid` matches the epoch's `mid_time`/`start_time` (preventing cross-epoch file swaps).
    pub fn verify_epoch_transient(
        &self,
        ep: &ArchiveEpochEntry,
    ) -> io::Result<crate::transients::Rctd1Epoch> {
        let Some(ref rel_path) = ep.transient_file else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Epoch {} has no transient_file entry", ep.obs_id),
            ));
        };
        let full = self.resolve_safe_rel(rel_path)?;
        let md = fs::symlink_metadata(&full)?;
        if md.file_type().is_symlink() || !md.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Refusing to read symlinked transient file: {rel_path}"),
            ));
        }
        if md.len() > crate::transients::RCTD1_MAX_COMPRESSED_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Transient file {rel_path} size {} exceeds safety limit {}",
                    md.len(),
                    crate::transients::RCTD1_MAX_COMPRESSED_BYTES
                ),
            ));
        }
        let bytes = fs::read(&full)?;
        let actual_sha = sha256_hex(&bytes);
        let Some(ref expected_sha) = ep.transient_sha256 else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Epoch {} transient_file {rel_path} is missing manifest transientSha256",
                    ep.obs_id
                ),
            ));
        };
        if &actual_sha != expected_sha {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Epoch {} transient digest mismatch: expected {expected_sha}, got {actual_sha}",
                    ep.obs_id
                ),
            ));
        }
        let decoded = crate::transients::decode_rctd1(&bytes)?;
        if let Some(exp_cnt) = ep.transient_count {
            if decoded.detections.len() != exp_cnt {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Epoch {} transient count mismatch: manifest {exp_cnt} != decoded {}",
                        ep.obs_id,
                        decoded.detections.len()
                    ),
                ));
            }
        }
        let ref_iso = ep.mid_time.as_deref().unwrap_or(ep.start_time.as_str());
        if let Some(sec) = crate::cutout::parse_iso_seconds(ref_iso) {
            let expected_mjd = sec / 86_400.0 + 40_587.0;
            let tol_days = if ep.mid_time.is_some() {
                120.0 / 86_400.0
            } else {
                900.0 / 86_400.0
            };
            if (decoded.mjd_mid - expected_mjd).abs() > tol_days {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Epoch {} transient mjd_mid {:.6} disagrees with epoch time {ref_iso}",
                        ep.obs_id, decoded.mjd_mid
                    ),
                ));
            }
        }
        Ok(decoded)
    }

    pub fn has_manifest(&self) -> bool {
        self.root.join("manifest.json").exists()
    }

    /// Resolves a manifest-relative path safely, rejecting absolute paths, `..`, and ANY symlink
    /// component along the root, existing parent directories, or final destination path.
    pub fn resolve_safe_rel(&self, rel: &str) -> io::Result<PathBuf> {
        let p = Path::new(rel);
        if p.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Absolute archive path rejected: {rel}"),
            ));
        }
        let mut comps = Vec::new();
        for comp in p.components() {
            match comp {
                Component::Normal(seg) => comps.push(seg),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("Unsafe path component rejected: {rel}"),
                    ));
                }
            }
        }
        if comps.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Empty archive path rejected",
            ));
        }
        let root_md = fs::symlink_metadata(&self.root)?;
        if root_md.file_type().is_symlink() || !root_md.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Archive root must be a non-symlink directory",
            ));
        }
        let canon_root = fs::canonicalize(&self.root)?;
        let mut cur = self.root.clone();
        for seg in &comps {
            cur.push(seg);
            if let Ok(md) = fs::symlink_metadata(&cur) {
                if md.file_type().is_symlink() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("Symlink component rejected inside archive: {rel}"),
                    ));
                }
                let canon_cur = fs::canonicalize(&cur)?;
                if !canon_cur.starts_with(&canon_root) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("Path escaped archive root: {rel}"),
                    ));
                }
            }
        }
        Ok(cur)
    }

    pub fn load_manifest(&self) -> io::Result<ArchiveManifest> {
        let path = self.root.join("manifest.json");
        let md = fs::metadata(&path)?;
        if md.len() > 64 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "manifest.json exceeds 64 MiB safety limit",
            ));
        }
        let bytes = fs::read(&path)?;
        let m: ArchiveManifest = serde_json::from_slice(&bytes).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("manifest.json: {e}"))
        })?;
        if m.schema_version == 0 || m.schema_version > ARCHIVE_SCHEMA_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unsupported archive schema version {}", m.schema_version),
            ));
        }
        Ok(m)
    }

    pub fn save_manifest(&self, manifest: &mut ArchiveManifest) -> io::Result<()> {
        if manifest.profile_digest.is_empty() {
            manifest.profile_digest = manifest.extraction_profile.digest();
        }
        manifest.snapshot_digest = manifest.compute_snapshot_digest();
        manifest.archive_bytes_total = self.compute_archive_bytes();
        manifest.compression_ratio = if manifest.archive_bytes_total > 0 {
            ((manifest.raw_bytes_ingested_total as f64 / manifest.archive_bytes_total as f64)
                * 10.0)
                .round()
                / 10.0
        } else {
            0.0
        };
        let json = serde_json::to_vec_pretty(manifest).map_err(io::Error::other)?;
        write_atomic(&self.root.join("manifest.json"), &json)
    }

    /// Returns the active catalog file path (`catalog.rcc1` if present, otherwise legacy `catalog.json`).
    pub fn catalog_path(&self) -> PathBuf {
        let rcc = self.root.join("catalog.rcc1");
        if rcc.exists() {
            rcc
        } else {
            self.root.join("catalog.json")
        }
    }

    pub fn load_catalog(&self) -> io::Result<Vec<ArchiveStar>> {
        let rcc_path = self.root.join("catalog.rcc1");
        if rcc_path.exists() {
            let mut reader = RccReader::open(&rcc_path)?;
            return reader.load_all();
        }
        let path = self.root.join("catalog.json");
        let md = fs::metadata(&path)?;
        if md.len() > 256 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "catalog.json exceeds 256 MiB safety limit",
            ));
        }
        let bytes = fs::read(&path)?;
        serde_json::from_slice(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("catalog.json: {e}")))
    }

    /// Saves `catalog.rcc1` (spatially indexed LZ4 binary catalog) atomically and returns its SHA-256 digest.
    pub fn save_catalog(&self, stars: &[ArchiveStar]) -> io::Result<String> {
        let (rcc_bytes, _payload_sha) = encode_rcc1(stars, RCC1_DEFAULT_BLOCK_STARS)?;
        let digest = sha256_hex(&rcc_bytes);
        write_atomic(&self.root.join("catalog.rcc1"), &rcc_bytes)?;
        let legacy = self.root.join("catalog.json");
        if legacy.exists() {
            let _ = fs::remove_file(legacy);
        }
        Ok(digest)
    }

    /// Sub-millisecond spatial cone search using `RCC1` block seeking when available,
    /// falling back to scanning legacy `catalog.json`.
    pub fn cone_search_catalog(
        &self,
        ra_deg: f64,
        dec_deg: f64,
        radius_arcsec: f64,
    ) -> io::Result<Vec<(ArchiveStar, f64)>> {
        let rcc_path = self.root.join("catalog.rcc1");
        if rcc_path.exists() {
            let mut reader = RccReader::open(&rcc_path)?;
            let (hits, _blocks) = reader.cone_search(ra_deg, dec_deg, radius_arcsec)?;
            return Ok(hits);
        }
        let cat = self.load_catalog()?;
        let mut hits = Vec::new();
        for s in cat {
            let (Some(ra), Some(dec)) = (s.ra_deg, s.dec_deg) else {
                continue;
            };
            if (dec - dec_deg).abs() * 3600.0 > radius_arcsec + 1.0 {
                continue;
            }
            let sep = angular_sep_arcsec(ra_deg, dec_deg, ra, dec);
            if sep <= radius_arcsec {
                hits.push((s, sep));
            }
        }
        hits.sort_by(|a, b| a.1.total_cmp(&b.1));
        Ok(hits)
    }

    /// Looks up a single star by `star_id` using `RCC1` ID-range pruning when available.
    pub fn find_star_by_id(&self, star_id: usize) -> io::Result<Option<ArchiveStar>> {
        let rcc_path = self.root.join("catalog.rcc1");
        if rcc_path.exists() {
            let mut reader = RccReader::open(&rcc_path)?;
            return reader.find_by_id(star_id);
        }
        let cat = self.load_catalog()?;
        Ok(cat.into_iter().find(|s| s.id == star_id))
    }

    /// Migrates an existing `catalog.json` archive in-place to spatially indexed `catalog.rcc1`,
    /// updating `catalogDigest`, `snapshotDigest`, and `archiveBytesTotal` in `manifest.json`.
    pub fn pack_catalog_to_rcc1(&self, keep_json: bool) -> io::Result<CatalogPackReport> {
        let json_path = self.root.join("catalog.json");
        let rcc_path = self.root.join("catalog.rcc1");
        if !json_path.exists() {
            if rcc_path.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("Archive {} already uses catalog.rcc1", self.root.display()),
                ));
            }
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("No catalog.json found in {}", self.root.display()),
            ));
        }

        let json_bytes = fs::read(&json_path)?;
        let stars: Vec<ArchiveStar> = serde_json::from_slice(&json_bytes).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("catalog.json: {e}"))
        })?;
        let (rcc_bytes, payload_sha256) = encode_rcc1(&stars, RCC1_DEFAULT_BLOCK_STARS)?;
        let catalog_digest = sha256_hex(&rcc_bytes);

        // Verify exact star-count & round-trip integrity before replacing catalog.json.
        let decoded = decode_rcc1_bytes(&rcc_bytes)?;
        if decoded.len() != stars.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "RCC1 round-trip star count mismatch",
            ));
        }

        write_atomic(&rcc_path, &rcc_bytes)?;
        if !keep_json {
            let _ = fs::remove_file(&json_path);
        }

        let mut manifest = self.load_manifest()?;
        manifest.catalog_digest = catalog_digest.clone();
        self.save_manifest(&mut manifest)?;

        let block_count = if stars.is_empty() {
            0
        } else {
            stars.len().div_ceil(RCC1_DEFAULT_BLOCK_STARS)
        };
        let rcc_len = rcc_bytes.len() as u64;
        let json_len = json_bytes.len() as u64;
        Ok(CatalogPackReport {
            input_path: json_path.display().to_string(),
            output_path: rcc_path.display().to_string(),
            star_count: stars.len(),
            block_count,
            json_bytes: json_len,
            rcc1_bytes: rcc_len,
            bytes_per_star: if stars.is_empty() {
                0.0
            } else {
                ((rcc_len as f64 / stars.len() as f64) * 100.0).round() / 100.0
            },
            compression_ratio: if rcc_len > 0 {
                ((json_len as f64 / rcc_len as f64) * 100.0).round() / 100.0
            } else {
                0.0
            },
            catalog_digest,
            payload_sha256,
        })
    }

    /// Copies an externally published canonical catalog (`.rcc1` or legacy `.json`) into this archive
    /// and returns `(stars, digest)`.
    pub fn install_canonical_catalog(
        &self,
        catalog_path: &Path,
    ) -> io::Result<(Vec<ArchiveStar>, String)> {
        let bytes = fs::read(catalog_path)?;
        let is_rcc1 = bytes.len() >= 4 && &bytes[0..4] == RCC1_MAGIC;
        let stars: Vec<ArchiveStar> = if is_rcc1 {
            decode_rcc1_bytes(&bytes)?
        } else {
            serde_json::from_slice(&bytes).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid canonical catalog {}: {e}", catalog_path.display()),
                )
            })?
        };
        if stars.is_empty() || stars.len() > MAX_STARS_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Canonical catalog star count {} out of bounds", stars.len()),
            ));
        }
        let digest = sha256_hex(&bytes);
        if is_rcc1 {
            write_atomic(&self.root.join("catalog.rcc1"), &bytes)?;
            let _ = fs::remove_file(self.root.join("catalog.json"));
        } else {
            write_atomic(&self.root.join("catalog.json"), &bytes)?;
            let _ = fs::remove_file(self.root.join("catalog.rcc1"));
        }
        Ok((stars, digest))
    }

    /// Saves one epoch's packed observables (`RCE3` when PSF/DIA present, `RCE2` otherwise) atomically.
    pub fn save_epoch_records(
        &self,
        obs_id: &str,
        records: &[RawStarEpoch],
    ) -> io::Result<(String, String, String)> {
        let safe_id = sanitize_obs_id(obs_id)?;
        let has_v3 = records.iter().any(|r| r.has_psf_dia());
        let (rel, encoded, payload_sha) = if has_v3 {
            let (enc, sha) = encode_epoch_records_v3(records);
            (format!("epochs/{safe_id}.rce3.lz4"), enc, sha)
        } else {
            let (enc, sha) = encode_epoch_records_v2(records);
            (format!("epochs/{safe_id}.rce2.lz4"), enc, sha)
        };
        let artifact_sha = sha256_hex(&encoded);
        write_atomic(&self.root.join(&rel), &encoded)?;
        Ok((rel, payload_sha, artifact_sha))
    }

    /// Loads one epoch's packed observables (`RCE2` or legacy `RCE1`) safely with bounds & path checks.
    pub fn load_epoch_records(&self, rel_path: &str) -> io::Result<Vec<RawStarEpoch>> {
        let full = self.resolve_safe_rel(rel_path)?;
        let md = fs::metadata(&full)?;
        if md.len() as usize > MAX_EPOCH_RAW_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Epoch file {rel_path} exceeds safety size limit"),
            ));
        }
        let bytes = fs::read(&full)?;
        decode_epoch_records(&bytes)
    }

    /// Saves one epoch's `15 x 15` float16 postage-stamp cube atomically and returns `(rel_path, stamp_sha256)`.
    pub fn save_epoch_stamps(
        &self,
        obs_id: &str,
        stamp_size: usize,
        stamps: &[Vec<f32>],
    ) -> io::Result<(String, String)> {
        let safe_id = sanitize_obs_id(obs_id)?;
        let rel = format!("stamps/{safe_id}.stamps.lz4");
        let encoded = encode_stamp_cube(stamp_size, stamps);
        let sha = sha256_hex(&encoded);
        write_atomic(&self.root.join(&rel), &encoded)?;
        Ok((rel, sha))
    }

    /// Loads one epoch's float16 postage-stamp cube safely with bounds & path checks.
    pub fn load_epoch_stamps(&self, rel_path: &str) -> io::Result<(usize, Vec<Vec<f32>>)> {
        let full = self.resolve_safe_rel(rel_path)?;
        let md = fs::metadata(&full)?;
        if md.len() as usize > MAX_STAMP_RAW_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Stamp file {rel_path} exceeds safety size limit"),
            ));
        }
        let bytes = fs::read(&full)?;
        decode_stamp_cube(&bytes)
    }

    /// Cryptographically & structurally validates an untrusted archive before accepting or merging it.
    pub fn validate(&self) -> io::Result<ValidationReport> {
        let manifest = self.load_manifest()?;
        let mut errors = Vec::new();

        // 1. Verify catalog (`catalog.rcc1` or legacy `catalog.json`) & `catalog_digest`.
        let rcc_path = self.root.join("catalog.rcc1");
        let json_path = self.root.join("catalog.json");
        let (cat_path, is_rcc1) = if rcc_path.exists() {
            (rcc_path, true)
        } else {
            (json_path, false)
        };
        let actual_cat_digest = match sha256_file(&cat_path) {
            Ok(d) => d,
            Err(e) => {
                errors.push(format!("Missing catalog {}: {e}", cat_path.display()));
                String::new()
            }
        };
        let catalog_digest_ok = !actual_cat_digest.is_empty()
            && (manifest.catalog_digest.is_empty() || actual_cat_digest == manifest.catalog_digest);
        if !catalog_digest_ok && !actual_cat_digest.is_empty() {
            errors.push(format!(
                "catalog_digest mismatch: manifest={} actual={}",
                manifest.catalog_digest, actual_cat_digest
            ));
        }

        let catalog_len = if actual_cat_digest.is_empty() {
            0
        } else if is_rcc1 {
            match RccReader::open(&cat_path).and_then(|mut r| r.verify_integrity()) {
                Ok(n) => {
                    if n != manifest.master_stars_count {
                        errors.push(format!(
                            "catalog length {n} != manifest.masterStarsCount {}",
                            manifest.master_stars_count
                        ));
                    }
                    n
                }
                Err(e) => {
                    errors.push(format!("Invalid catalog.rcc1: {e}"));
                    0
                }
            }
        } else {
            match fs::read(&cat_path).and_then(|b| {
                serde_json::from_slice::<Vec<ArchiveStar>>(&b).map_err(io::Error::other)
            }) {
                Ok(stars) => {
                    if stars.len() != manifest.master_stars_count {
                        errors.push(format!(
                            "catalog length {} != manifest.masterStarsCount {}",
                            stars.len(),
                            manifest.master_stars_count
                        ));
                    }
                    stars.len()
                }
                Err(e) => {
                    errors.push(format!("Invalid catalog.json: {e}"));
                    0
                }
            }
        };

        // 2. Verify profile_digest & snapshot_digest (v2+).
        let actual_prof = manifest.extraction_profile.digest();
        let profile_digest_ok = if manifest.extraction_profile.is_v5() {
            !manifest.profile_digest.is_empty() && actual_prof == manifest.profile_digest
        } else {
            manifest.profile_digest.is_empty() || actual_prof == manifest.profile_digest
        };
        if !profile_digest_ok {
            errors.push(format!(
                "profile_digest mismatch or missing: manifest={} actual={}",
                manifest.profile_digest, actual_prof
            ));
        }

        let actual_snap = manifest.compute_snapshot_digest();
        let require_snap_digest = manifest.schema_version >= 2
            || manifest.extraction_profile.is_v5()
            || manifest.has_v5_enrichments();
        let snapshot_digest_ok = if require_snap_digest {
            !manifest.snapshot_digest.is_empty() && actual_snap == manifest.snapshot_digest
        } else {
            manifest.snapshot_digest.is_empty() || actual_snap == manifest.snapshot_digest
        };
        if !snapshot_digest_ok {
            errors.push(format!(
                "snapshot_digest mismatch or missing: manifest={} actual={}",
                manifest.snapshot_digest, actual_snap
            ));
        }

        // 3. Verify every epoch file, artifact digest, decoded payload digest, star count & stamp cube.
        let mut epochs_checked = 0usize;
        let mut stamps_checked = 0usize;

        for ep in &manifest.epochs {
            match self.resolve_safe_rel(&ep.epoch_file) {
                Err(e) => errors.push(format!("Epoch {} path invalid: {e}", ep.obs_id)),
                Ok(full) => match fs::read(&full) {
                    Err(e) => errors.push(format!("Epoch {} unreadable: {e}", ep.obs_id)),
                    Ok(bytes) => {
                        if !ep.artifact_sha256.is_empty() {
                            let art = sha256_hex(&bytes);
                            if art != ep.artifact_sha256 {
                                errors.push(format!(
                                    "Epoch {} artifact_sha256 mismatch: expected {}, got {}",
                                    ep.obs_id, ep.artifact_sha256, art
                                ));
                            }
                        }
                        match decode_epoch_records(&bytes) {
                            Err(e) => {
                                errors.push(format!("Epoch {} decode failed: {e}", ep.obs_id))
                            }
                            Ok(recs) => {
                                if catalog_len > 0 && recs.len() != catalog_len {
                                    errors.push(format!(
                                        "Epoch {} star count {} != catalog {}",
                                        ep.obs_id,
                                        recs.len(),
                                        catalog_len
                                    ));
                                }
                                if !ep.payload_sha256.is_empty() {
                                    let pay = hash_raw_records(&recs);
                                    if pay != ep.payload_sha256 {
                                        errors.push(format!(
                                            "Epoch {} payload_sha256 mismatch: expected {}, got {}",
                                            ep.obs_id, ep.payload_sha256, pay
                                        ));
                                    }
                                }
                                epochs_checked += 1;
                            }
                        }
                    }
                },
            }

            if let Some(ref sf) = ep.stamp_file {
                match self.resolve_safe_rel(sf) {
                    Err(e) => errors.push(format!("Stamp {} path invalid: {e}", ep.obs_id)),
                    Ok(full) => match fs::read(&full) {
                        Err(e) => errors.push(format!("Stamp {} unreadable: {e}", ep.obs_id)),
                        Ok(bytes) => {
                            if let Some(ref expected) = ep.stamp_sha256 {
                                let got = sha256_hex(&bytes);
                                if &got != expected {
                                    errors.push(format!(
                                        "Stamp {} sha256 mismatch: expected {expected}, got {got}",
                                        ep.obs_id
                                    ));
                                }
                            }
                            match decode_stamp_cube(&bytes) {
                                Err(e) => {
                                    errors.push(format!("Stamp {} decode failed: {e}", ep.obs_id))
                                }
                                Ok((sz, st)) => {
                                    if sz != manifest.stamp_size
                                        || (catalog_len > 0 && st.len() != catalog_len)
                                    {
                                        errors.push(format!(
                                            "Stamp {} dimensions {}x{} mismatch manifest",
                                            ep.obs_id,
                                            st.len(),
                                            sz
                                        ));
                                    }
                                    stamps_checked += 1;
                                }
                            }
                        }
                    },
                }
            }

            if ep.transient_file.is_some() != ep.transient_sha256.is_some() {
                errors.push(format!(
                    "Transients {} inconsistent transientFile/transientSha256 pair",
                    ep.obs_id
                ));
            }
            if ep.transient_file.is_none() && ep.transient_count.is_some() {
                errors.push(format!(
                    "Transients {} has transientCount without transientFile",
                    ep.obs_id
                ));
            }
            if let Some(ref tf) = ep.transient_file {
                let expected_rel = format!("transients/{}.rctd1.lz4", ep.obs_id);
                if tf != &expected_rel {
                    errors.push(format!(
                        "Transients {} path '{tf}' does not match epoch obsId ('{expected_rel}')",
                        ep.obs_id
                    ));
                }
                match self.resolve_safe_rel(tf) {
                    Err(e) => errors.push(format!("Transients {} path invalid: {e}", ep.obs_id)),
                    Ok(full) => match fs::symlink_metadata(&full) {
                        Err(e) => errors.push(format!("Transients {} unreadable: {e}", ep.obs_id)),
                        Ok(md) if md.file_type().is_symlink() || !md.is_file() => errors
                            .push(format!("Transients {} is a symlink or non-file", ep.obs_id)),
                        Ok(md)
                            if md.len() > crate::transients::RCTD1_MAX_COMPRESSED_BYTES as u64 =>
                        {
                            errors.push(format!(
                                "Transients {} compressed size {} exceeds limit {}",
                                ep.obs_id,
                                md.len(),
                                crate::transients::RCTD1_MAX_COMPRESSED_BYTES
                            ));
                        }
                        Ok(_) => match fs::read(&full) {
                            Err(e) => {
                                errors.push(format!("Transients {} unreadable: {e}", ep.obs_id))
                            }
                            Ok(bytes) => {
                                if let Some(ref expected) = ep.transient_sha256 {
                                    let got = sha256_hex(&bytes);
                                    if &got != expected {
                                        errors.push(format!(
                                        "Transients {} sha256 mismatch: expected {expected}, got {got}",
                                        ep.obs_id
                                    ));
                                    }
                                }
                                match crate::transients::decode_rctd1(&bytes) {
                                    Err(e) => errors.push(format!(
                                        "Transients {} decode failed: {e}",
                                        ep.obs_id
                                    )),
                                    Ok(rctd) => {
                                        if ep.transient_count != Some(rctd.detections.len()) {
                                            errors.push(format!(
                                            "Transients {} count mismatch: manifest {:?} != decoded {}",
                                            ep.obs_id,
                                            ep.transient_count,
                                            rctd.detections.len()
                                        ));
                                        }
                                        let mut cat_pref = [0u8; 16];
                                        let cb = manifest.catalog_digest.as_bytes();
                                        let clen = cb.len().min(16);
                                        cat_pref[..clen].copy_from_slice(&cb[..clen]);
                                        if !manifest.catalog_digest.is_empty()
                                            && rctd.catalog_digest_prefix != cat_pref
                                        {
                                            errors.push(format!(
                                                "Transients {} catalog digest prefix mismatch",
                                                ep.obs_id
                                            ));
                                        }
                                        if let Some(ref mt) = ep.mid_time {
                                            if let Some(secs) = crate::cutout::parse_iso_seconds(mt)
                                            {
                                                let exp_mjd = secs / 86400.0 + 40587.0;
                                                if (rctd.mjd_mid - exp_mjd).abs() * 86400.0 > 10.0 {
                                                    errors.push(format!(
                                                    "Transients {} mjd_mid {:.6} disagrees with epoch mid_time {}",
                                                    ep.obs_id, rctd.mjd_mid, mt
                                                ));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                    },
                }
            }
        }

        if let Some(ref boot_ids) = manifest.ref_diff_bootstrap_obs_ids {
            if boot_ids.len() != 5 {
                errors.push(format!(
                    "refDiffBootstrapObsIds must have exactly 5 entries (got {})",
                    boot_ids.len()
                ));
            } else {
                if boot_ids[0] != manifest.master_obs_id {
                    errors.push(format!(
                        "refDiffBootstrapObsIds[0] '{}' does not match masterObsId '{}'",
                        boot_ids[0], manifest.master_obs_id
                    ));
                }
                let mut seen_boot = HashSet::new();
                for bid in boot_ids {
                    if !seen_boot.insert(bid.as_str()) {
                        errors.push(format!("refDiffBootstrapObsIds contains duplicate '{bid}'"));
                    }
                    let valid_ep = manifest
                        .epochs
                        .iter()
                        .any(|e| e.obs_id == *bid && e.alignment_accepted);
                    if !valid_ep {
                        errors.push(format!(
                            "refDiffBootstrapObsIds entry '{bid}' is not an accepted epoch in manifest"
                        ));
                    }
                }
            }
        }

        // Phase 2 (`roman-l2-v5` / `ROMAN-SNAPSHOT-V4`) profile consistency & structural checks:
        // Reject profile downgrades where Phase 2 enrichments appear on a non-v5 manifest!
        let is_v5 = manifest.extraction_profile.is_v5();
        if !is_v5 && manifest.has_v5_enrichments() {
            errors.push(
                "Manifest contains Phase 2 (V4) enrichment fields but declares non-v5 extraction profile"
                    .to_string(),
            );
        }
        if is_v5 && manifest.schema_version < ARCHIVE_SCHEMA_VERSION {
            errors.push(format!(
                "V5 manifest requires schemaVersion >= {} (got {})",
                ARCHIVE_SCHEMA_VERSION, manifest.schema_version
            ));
        }
        if is_v5 {
            if let Some(ref boot_ids) = manifest.ref_diff_bootstrap_obs_ids {
                if boot_ids.len() == 5 {
                    let boot_keys: Vec<Option<(&str, &str)>> = boot_ids[1..5]
                        .iter()
                        .map(|bid| {
                            manifest
                                .epochs
                                .iter()
                                .find(|e| e.obs_id == *bid && e.alignment_accepted)
                                .map(|e| (e.start_time.as_str(), e.obs_id.as_str()))
                        })
                        .collect();
                    if boot_keys.iter().all(Option::is_some) {
                        for w in boot_keys.windows(2) {
                            if w[0] >= w[1] {
                                errors.push(
                                    "V5 refDiffBootstrapObsIds[1..5] must be strictly ordered chronologically by (startTime, obsId)"
                                        .to_string(),
                                );
                                break;
                            }
                        }
                    }
                }
            }
        }
        if is_v5 && manifest.saturated_cores.is_none() {
            errors.push("V5 manifest is missing required saturatedCores field".to_string());
        }
        let accepted_non_master_v5 = manifest
            .epochs
            .iter()
            .filter(|e| e.alignment_accepted && e.obs_id != manifest.master_obs_id)
            .count();
        if is_v5 && accepted_non_master_v5 > 0 && !manifest.transients_archived {
            errors.push(
                "V5 manifest with accepted non-master epochs must set transientsArchived=true"
                    .to_string(),
            );
        }
        if is_v5
            && manifest
                .epochs
                .iter()
                .filter(|e| e.alignment_accepted)
                .count()
                >= 5
            && manifest.ref_diff_bootstrap_obs_ids.is_none()
        {
            errors.push(
                "V5 manifest with >= 5 accepted epochs must pin refDiffBootstrapObsIds".to_string(),
            );
        }
        if let Some(ref cores) = manifest.saturated_cores {
            if cores.len() > 256 {
                errors.push(format!(
                    "saturatedCores length {} exceeds safety limit 256",
                    cores.len()
                ));
            }
            for (ci, c) in cores.iter().enumerate() {
                if !c.centroid_x.is_finite()
                    || !c.centroid_y.is_finite()
                    || !c.r_eq_px.is_finite()
                    || c.r_eq_px <= 0.0
                    || c.area_px < 240
                    || c.bbox[0] > c.bbox[2]
                    || c.bbox[1] > c.bbox[3]
                {
                    errors.push(format!("saturatedCores[{ci}] has invalid geometry/area"));
                }
            }
        }
        for ep in &manifest.epochs {
            if is_v5 && ep.alignment_accepted && ep.obs_id != manifest.master_obs_id {
                if ep.transient_file.is_none()
                    || ep.transient_sha256.is_none()
                    || ep.transient_count.is_none()
                    || ep.transient_total_detected.is_none()
                    || ep.transient_ref_frames.is_none()
                {
                    errors.push(format!(
                        "V5 accepted non-master epoch {} is missing required transient channel fields",
                        ep.obs_id
                    ));
                }
                let exp_rf = manifest.expected_v5_transient_ref_frames(&ep.obs_id);
                if ep.transient_ref_frames != Some(exp_rf) {
                    errors.push(format!(
                        "V5 epoch {} transientRefFrames {:?} disagrees with bootstrap provenance (expected {})",
                        ep.obs_id, ep.transient_ref_frames, exp_rf
                    ));
                }
                if ep.transient_count == Some(0) && ep.transient_min_retained_snr.is_some() {
                    errors.push(format!(
                        "V5 epoch {} has transientMinRetainedSnr despite transientCount=0",
                        ep.obs_id
                    ));
                }
                if ep.transient_count.is_some_and(|c| c > 0)
                    && ep.transient_min_retained_snr.is_none()
                {
                    errors.push(format!(
                        "V5 epoch {} is missing transientMinRetainedSnr despite non-empty detections",
                        ep.obs_id
                    ));
                }
            }
            if let Some(pos) = ep.spacecraft_pos_km {
                if !pos.iter().all(|v| v.is_finite()) {
                    errors.push(format!("Epoch {} non-finite spacecraftPosKm", ep.obs_id));
                }
            }
            if let Some(vel) = ep.spacecraft_vel_kms {
                if !vel.iter().all(|v| v.is_finite()) {
                    errors.push(format!("Epoch {} non-finite spacecraftVelKmS", ep.obs_id));
                }
            }
            if let Some(fw) = ep.median_fwhm_px {
                if !fw.is_finite() || fw <= 0.0 || fw > 30.0 {
                    errors.push(format!("Epoch {} invalid medianFwhmPx {fw}", ep.obs_id));
                }
            }
            if let Some(sr) = ep.sky_rms {
                if !sr.is_finite() || sr < 0.0 {
                    errors.push(format!("Epoch {} invalid skyRms {sr}", ep.obs_id));
                }
            }
            if let Some(rf_n) = ep.transient_ref_frames {
                if rf_n != 1 && rf_n != 5 {
                    errors.push(format!(
                        "Epoch {} invalid transientRefFrames {rf_n} (expected 1 or 5)",
                        ep.obs_id
                    ));
                }
            }
            if let (Some(tot), Some(cnt)) = (ep.transient_total_detected, ep.transient_count) {
                if tot < cnt {
                    errors.push(format!(
                        "Epoch {} transientTotalDetected ({tot}) < transientCount ({cnt})",
                        ep.obs_id
                    ));
                }
            }
            if let Some(msnr) = ep.transient_min_retained_snr {
                if !msnr.is_finite() || msnr < 0.0 {
                    errors.push(format!(
                        "Epoch {} invalid transientMinRetainedSnr {msnr}",
                        ep.obs_id
                    ));
                }
            }
        }

        Ok(ValidationReport {
            archive_dir: self.root.display().to_string(),
            schema_version: manifest.schema_version,
            valid: errors.is_empty(),
            catalog_digest_ok,
            profile_digest_ok,
            snapshot_digest_ok,
            epochs_checked,
            stamps_checked,
            errors,
        })
    }

    /// Returns a transparent status ledger of all exposures processed into this archive.
    pub fn status_report(&self) -> io::Result<ArchiveStatusReport> {
        let mut m = self.load_manifest()?;
        m.archive_bytes_total = self.compute_archive_bytes();
        let compression_ratio = if m.archive_bytes_total > 0 {
            ((m.raw_bytes_ingested_total as f64 / m.archive_bytes_total as f64) * 10.0).round()
                / 10.0
        } else {
            0.0
        };
        let span_hr = m.time_span_hours();
        let accepted = m.epochs.iter().filter(|e| e.alignment_accepted).count();
        Ok(ArchiveStatusReport {
            archive_dir: self.root.display().to_string(),
            schema_version: m.schema_version,
            extractor_version: m.extractor_version,
            catalog_digest: m.catalog_digest,
            profile_digest: m.profile_digest,
            snapshot_digest: m.snapshot_digest,
            filter: m.filter,
            detector: m.detector,
            ra_v1: m.ra_v1,
            dec_v1: m.dec_v1,
            master_obs_id: m.master_obs_id,
            master_stars_count: m.master_stars_count,
            total_detected_ref_stars: m.total_detected_ref_stars,
            epochs_ingested: m.epochs.len(),
            epochs_alignment_accepted: accepted,
            time_span_hours: span_hr,
            time_span_days: (span_hr / 24.0 * 1000.0).round() / 1000.0,
            stamps_archived: m.stamps_archived,
            transients_archived: m.transients_archived,
            ref_frame_digest: m.ref_frame_digest,
            master_dia_digest: m.master_dia_digest,
            ref_diff_bootstrap_obs_ids: m.ref_diff_bootstrap_obs_ids,
            saturated_cores: m.saturated_cores,
            raw_bytes_ingested_total: m.raw_bytes_ingested_total,
            archive_bytes_total: m.archive_bytes_total,
            compression_ratio,
            first_start_time: m.epochs.first().map(|e| e.start_time.clone()),
            last_start_time: m.epochs.last().map(|e| e.start_time.clone()),
            epochs: m.epochs,
        })
    }

    pub fn compute_archive_bytes(&self) -> u64 {
        let mut total = 0u64;
        for name in ["manifest.json", "catalog.rcc1", "catalog.json"] {
            if let Ok(md) = fs::metadata(self.root.join(name)) {
                total += md.len();
            }
        }
        for sub in ["epochs", "stamps", "transients"] {
            if let Ok(rd) = fs::read_dir(self.root.join(sub)) {
                for entry in rd.flatten() {
                    if let Ok(md) = entry.metadata() {
                        if md.is_file() {
                            total += md.len();
                        }
                    }
                }
            }
        }
        total
    }
}

/// Deterministic, commutative, associative, idempotent merge of multiple verified `v2` archives
/// sharing the same canonical `catalog_digest` and `profile_digest`.
///
/// - Identical `(obs_id, input_sha256, payload_sha256)` -> deduplicated.
/// - Disjoint `(obs_id, input_sha256)` -> unioned into `target_dir`.
/// - Conflicting `payload_sha256` for the same `(obs_id, input_sha256)` -> NEVER overwritten;
///   quarantined into `target_dir/conflicts/` and listed in `MergeReport.conflicts`.
pub fn merge_archives(target_dir: &Path, source_dirs: &[PathBuf]) -> io::Result<MergeReport> {
    if source_dirs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Provide at least one source archive directory to merge",
        ));
    }

    let target = RomanArchive::open_or_create(target_dir)?;
    let mut target_manifest: Option<ArchiveManifest> = if target.has_manifest() {
        let v = target.validate()?;
        if !v.valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Target archive failed validation: {:?}", v.errors),
            ));
        }
        Some(target.load_manifest()?)
    } else {
        None
    };

    let mut existing_by_key: BTreeMap<(String, String), String> = BTreeMap::new();
    if let Some(ref tm) = target_manifest {
        for e in &tm.epochs {
            existing_by_key.insert(
                (e.obs_id.clone(), e.input_sha256.clone()),
                e.payload_sha256.clone(),
            );
        }
    }

    let mut epochs_added = 0usize;
    let mut epochs_dedup = 0usize;
    let mut conflicts = Vec::new();

    for src_dir in source_dirs {
        let src = RomanArchive::open_existing(src_dir)?;
        let v = src.validate()?;
        if !v.valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Source archive {} failed validation: {:?}",
                    src_dir.display(),
                    v.errors
                ),
            ));
        }
        let sm = src.load_manifest()?;
        if sm.catalog_digest.is_empty() || sm.profile_digest.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Source archive {} lacks v2 catalog/profile digests and cannot be safely merged",
                    src_dir.display()
                ),
            ));
        }

        if let Some(ref tm) = target_manifest {
            if tm.catalog_digest != sm.catalog_digest {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Catalog digest mismatch merging {}: target={} vs source={}",
                        src_dir.display(),
                        tm.catalog_digest,
                        sm.catalog_digest
                    ),
                ));
            }
            if tm.profile_digest != sm.profile_digest {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Extraction profile digest mismatch merging {}: target={} vs source={}",
                        src_dir.display(),
                        tm.profile_digest,
                        sm.profile_digest
                    ),
                ));
            }
        } else {
            // Initialize target archive from the first valid source's canonical catalog & header.
            let src_cat = src.catalog_path();
            let cat_name = src_cat
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("catalog.rcc1");
            let cat_bytes = fs::read(&src_cat)?;
            write_atomic(&target.root().join(cat_name), &cat_bytes)?;
            let mut init = sm.clone();
            init.epochs.clear();
            init.raw_bytes_ingested_total = 0;
            init.archive_bytes_total = 0;
            init.compression_ratio = 0.0;
            target_manifest = Some(init);
        }

        let tm = target_manifest.as_mut().unwrap();

        for ep in &sm.epochs {
            let key = (ep.obs_id.clone(), ep.input_sha256.clone());
            if let Some(prev_payload) = existing_by_key.get(&key) {
                if prev_payload == &ep.payload_sha256 {
                    epochs_dedup += 1;
                } else {
                    // Quarantine conflicting payload instead of overwriting!
                    let conf_dir = target.root().join("conflicts");
                    fs::create_dir_all(&conf_dir)?;
                    let src_ep_file = src.resolve_safe_rel(&ep.epoch_file)?;
                    let short_sha = &ep.payload_sha256[..ep.payload_sha256.len().min(12)];
                    let dst_conf = conf_dir.join(format!("{}_{short_sha}.rce2.lz4", ep.obs_id));
                    fs::copy(&src_ep_file, &dst_conf)?;
                    conflicts.push(format!(
                        "{}: existing payload {} != incoming {} (quarantined to {})",
                        ep.obs_id,
                        prev_payload,
                        ep.payload_sha256,
                        dst_conf.display()
                    ));
                }
                continue;
            }

            // Copy verified epoch file (and optional stamp cube) into target archive atomically.
            let src_ep = src.resolve_safe_rel(&ep.epoch_file)?;
            let dst_ep = target.resolve_safe_rel(&ep.epoch_file)?;
            write_atomic(&dst_ep, &fs::read(&src_ep)?)?;

            if let Some(ref sf) = ep.stamp_file {
                let src_st = src.resolve_safe_rel(sf)?;
                let dst_st = target.resolve_safe_rel(sf)?;
                write_atomic(&dst_st, &fs::read(&src_st)?)?;
            }

            if let Some(ref tf) = ep.transient_file {
                let src_tf = src.resolve_safe_rel(tf)?;
                let tf_bytes = fs::read(&src_tf)?;
                if let Some(ref exp_sha) = ep.transient_sha256 {
                    let got_sha = sha256_hex(&tf_bytes);
                    if &got_sha != exp_sha {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "Transient file {tf} SHA-256 mismatch during merge (expected {exp_sha}, got {got_sha})"
                            ),
                        ));
                    }
                }
                let dst_tf = target.resolve_safe_rel(tf)?;
                if let Some(par) = dst_tf.parent() {
                    fs::create_dir_all(par)?;
                }
                let dst_tf = target.resolve_safe_rel(tf)?;
                write_atomic(&dst_tf, &tf_bytes)?;
                tm.transients_archived = true;
            }

            tm.raw_bytes_ingested_total += ep.raw_bytes;
            tm.epochs.push(ep.clone());
            existing_by_key.insert(key, ep.payload_sha256.clone());
            epochs_added += 1;
        }
    }

    let tm = target_manifest.as_mut().unwrap();
    // Deterministic chronological sort with stable obs_id tie-breaker.
    tm.epochs.sort_by(|a, b| {
        a.start_time
            .cmp(&b.start_time)
            .then(a.obs_id.cmp(&b.obs_id))
    });
    let t0 = tm
        .epochs
        .first()
        .and_then(|e| crate::timeseries::parse_iso_utc_seconds(&e.start_time));
    for (i, ep) in tm.epochs.iter_mut().enumerate() {
        ep.hours_since_start = match (t0, crate::timeseries::parse_iso_utc_seconds(&ep.start_time))
        {
            (Some(s0), Some(s)) => ((s - s0) / 3600.0 * 10000.0).round() / 10000.0,
            _ => i as f64 * 0.1,
        };
    }

    target.save_manifest(tm)?;

    Ok(MergeReport {
        target_dir: target.root().display().to_string(),
        sources_merged: source_dirs.len(),
        epochs_added,
        epochs_deduplicated: epochs_dedup,
        epochs_conflicted: conflicts.len(),
        total_epochs_after: tm.epochs.len(),
        snapshot_digest: tm.snapshot_digest.clone(),
        conflicts,
    })
}

fn sanitize_obs_id(obs_id: &str) -> io::Result<String> {
    if obs_id.is_empty()
        || obs_id.len() > 160
        || !obs_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        || obs_id.contains("..")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Invalid obs_id '{obs_id}'"),
        ));
    }
    Ok(obs_id.to_string())
}

fn serialize_raw_records_v2(records: &[RawStarEpoch]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(records.len() * RCE2_RECORD_BYTES);
    for r in records {
        // Canonicalize -0.0 -> +0.0 for deterministic cross-platform hashing.
        let c = |v: f32| if v == 0.0 { 0.0f32 } else { v };
        raw.extend_from_slice(&c(r.flux_r15).to_le_bytes());
        raw.extend_from_slice(&c(r.flux_r25).to_le_bytes());
        raw.extend_from_slice(&c(r.flux_r35).to_le_bytes());
        raw.extend_from_slice(&c(r.err_r15).to_le_bytes());
        raw.extend_from_slice(&c(r.err_r25).to_le_bytes());
        raw.extend_from_slice(&c(r.err_r35).to_le_bytes());
        raw.extend_from_slice(&c(r.sky_bg).to_le_bytes());
        raw.extend_from_slice(&c(r.sky_rms).to_le_bytes());
        raw.extend_from_slice(&c(r.dx_px).to_le_bytes());
        raw.extend_from_slice(&c(r.dy_px).to_le_bytes());
        raw.extend_from_slice(&r.dq_r15.to_le_bytes());
        raw.extend_from_slice(&r.dq_r25.to_le_bytes());
        raw.extend_from_slice(&r.dq_r35.to_le_bytes());
        raw.extend_from_slice(&r.flags.to_le_bytes());
    }
    raw
}

fn serialize_raw_records_v3(records: &[RawStarEpoch]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(records.len() * RCE3_RECORD_BYTES);
    for r in records {
        let c = |v: f32| if v == 0.0 { 0.0f32 } else { v };
        raw.extend_from_slice(&c(r.flux_r15).to_le_bytes());
        raw.extend_from_slice(&c(r.flux_r25).to_le_bytes());
        raw.extend_from_slice(&c(r.flux_r35).to_le_bytes());
        raw.extend_from_slice(&c(r.err_r15).to_le_bytes());
        raw.extend_from_slice(&c(r.err_r25).to_le_bytes());
        raw.extend_from_slice(&c(r.err_r35).to_le_bytes());
        raw.extend_from_slice(&c(r.sky_bg).to_le_bytes());
        raw.extend_from_slice(&c(r.sky_rms).to_le_bytes());
        raw.extend_from_slice(&c(r.dx_px).to_le_bytes());
        raw.extend_from_slice(&c(r.dy_px).to_le_bytes());
        raw.extend_from_slice(&r.dq_r15.to_le_bytes());
        raw.extend_from_slice(&r.dq_r25.to_le_bytes());
        raw.extend_from_slice(&r.dq_r35.to_le_bytes());
        raw.extend_from_slice(&r.flags.to_le_bytes());
        raw.extend_from_slice(&c(r.flux_psf).to_le_bytes());
        raw.extend_from_slice(&c(r.err_psf).to_le_bytes());
        raw.extend_from_slice(&c(r.flux_dia).to_le_bytes());
        raw.extend_from_slice(&c(r.err_dia).to_le_bytes());
    }
    raw
}

/// Computes canonical SHA-256 over the uncompressed `RCE3` (if PSF/DIA populated) or `RCE2` payload.
pub fn hash_raw_records(records: &[RawStarEpoch]) -> String {
    if records.iter().any(|r| r.has_psf_dia()) {
        sha256_hex(&serialize_raw_records_v3(records))
    } else {
        sha256_hex(&serialize_raw_records_v2(records))
    }
}

/// Encodes `RawStarEpoch` slice into `RCE2` + `u32 count` + LZ4 block, returning `(bytes, payload_sha256)`.
pub fn encode_epoch_records_v2(records: &[RawStarEpoch]) -> (Vec<u8>, String) {
    let raw = serialize_raw_records_v2(records);
    let payload_sha = sha256_hex(&raw);
    let comp = compress_prepend_size(&raw);
    let mut out = Vec::with_capacity(8 + comp.len());
    out.extend_from_slice(RCE2_MAGIC);
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    out.extend_from_slice(&comp);
    (out, payload_sha)
}

/// Encodes `RawStarEpoch` slice with 2D PSF + DIA photometry into `RCE3` + `u32 count` + LZ4 block.
pub fn encode_epoch_records_v3(records: &[RawStarEpoch]) -> (Vec<u8>, String) {
    let raw = serialize_raw_records_v3(records);
    let payload_sha = sha256_hex(&raw);
    let comp = compress_prepend_size(&raw);
    let mut out = Vec::with_capacity(8 + comp.len());
    out.extend_from_slice(RCE3_MAGIC);
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    out.extend_from_slice(&comp);
    (out, payload_sha)
}

/// Decodes `RCE3` (72 B/star), `RCE2` (56 B/star), or legacy `RCE1` (36 B/star) with strict pre-allocation bounds.
pub fn decode_epoch_records(bytes: &[u8]) -> io::Result<Vec<RawStarEpoch>> {
    if bytes.len() < 12 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Truncated epoch archive header",
        ));
    }
    let magic = &bytes[0..4];
    let version = if magic == RCE3_MAGIC {
        3
    } else if magic == RCE2_MAGIC {
        2
    } else if magic == RCE1_MAGIC {
        1
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid epoch archive magic (expected RCE3, RCE2, or RCE1)",
        ));
    };

    let n = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if n > MAX_STARS_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Epoch star count {n} exceeds safety limit {MAX_STARS_LIMIT}"),
        ));
    }
    let rec_size = match version {
        3 => RCE3_RECORD_BYTES,
        2 => RCE2_RECORD_BYTES,
        _ => RCE1_RECORD_BYTES,
    };
    let expected_raw = n
        .checked_mul(rec_size)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Epoch size overflow"))?;
    if expected_raw > MAX_EPOCH_RAW_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Epoch uncompressed payload {expected_raw} exceeds {MAX_EPOCH_RAW_BYTES}"),
        ));
    }

    // Validate prepended uncompressed size BEFORE calling LZ4 decompress (prevents OOM bomb!).
    let declared_uncomp = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if declared_uncomp != expected_raw {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Epoch declared LZ4 size {declared_uncomp} != expected {expected_raw}"),
        ));
    }

    let raw = decompress_size_prepended(&bytes[8..])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("Epoch lz4: {e}")))?;
    if raw.len() != expected_raw {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Epoch payload size mismatch: expected {expected_raw}, got {}",
                raw.len()
            ),
        ));
    }

    let mut out = Vec::with_capacity(n);
    if version == 3 {
        for chunk in raw.as_chunks::<RCE3_RECORD_BYTES>().0 {
            let f32_at =
                |o: usize| f32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
            let u32_at =
                |o: usize| u32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
            out.push(RawStarEpoch {
                flux_r15: f32_at(0),
                flux_r25: f32_at(4),
                flux_r35: f32_at(8),
                err_r15: f32_at(12),
                err_r25: f32_at(16),
                err_r35: f32_at(20),
                sky_bg: f32_at(24),
                sky_rms: f32_at(28),
                dx_px: f32_at(32),
                dy_px: f32_at(36),
                dq_r15: u32_at(40),
                dq_r25: u32_at(44),
                dq_r35: u32_at(48),
                flags: u32_at(52),
                flux_psf: f32_at(56),
                err_psf: f32_at(60),
                flux_dia: f32_at(64),
                err_dia: f32_at(68),
            });
        }
    } else if version == 2 {
        for chunk in raw.as_chunks::<RCE2_RECORD_BYTES>().0 {
            let f32_at =
                |o: usize| f32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
            let u32_at =
                |o: usize| u32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
            out.push(RawStarEpoch {
                flux_r15: f32_at(0),
                flux_r25: f32_at(4),
                flux_r35: f32_at(8),
                err_r15: f32_at(12),
                err_r25: f32_at(16),
                err_r35: f32_at(20),
                sky_bg: f32_at(24),
                sky_rms: f32_at(28),
                dx_px: f32_at(32),
                dy_px: f32_at(36),
                dq_r15: u32_at(40),
                dq_r25: u32_at(44),
                dq_r35: u32_at(48),
                flags: u32_at(52),
                flux_psf: 0.0,
                err_psf: 0.0,
                flux_dia: 0.0,
                err_dia: 0.0,
            });
        }
    } else {
        for chunk in raw.as_chunks::<RCE1_RECORD_BYTES>().0 {
            let f32_at =
                |o: usize| f32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
            let u32_at =
                |o: usize| u32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
            let err = f32_at(12);
            let dq = u32_at(28);
            let old_flags = u32_at(32);
            let mut flags = 0u32;
            if (old_flags & (1 << 1)) != 0 {
                flags |= RawStarEpoch::FLAG_IN_BOUNDS;
            }
            if (old_flags & (1 << 0)) != 0 {
                flags |= RawStarEpoch::FLAG_CLEAN_R15
                    | RawStarEpoch::FLAG_CLEAN_R25
                    | RawStarEpoch::FLAG_CLEAN_R35;
            }
            out.push(RawStarEpoch {
                flux_r15: f32_at(0),
                flux_r25: f32_at(4),
                flux_r35: f32_at(8),
                err_r15: err,
                err_r25: err,
                err_r35: err,
                sky_bg: f32_at(16),
                sky_rms: 0.0,
                dx_px: f32_at(20),
                dy_px: f32_at(24),
                dq_r15: dq,
                dq_r25: dq,
                dq_r35: dq,
                flags,
                flux_psf: 0.0,
                err_psf: 0.0,
                flux_dia: 0.0,
                err_dia: 0.0,
            });
        }
    }
    Ok(out)
}

/// Encodes all stars' `stamp_size x stamp_size` float32 cutouts as IEEE-754 float16 + LZ4.
pub fn encode_stamp_cube(stamp_size: usize, stamps: &[Vec<f32>]) -> Vec<u8> {
    let px_per_star = stamp_size * stamp_size;
    let mut raw = Vec::with_capacity(stamps.len() * px_per_star * 2);
    for st in stamps {
        for k in 0..px_per_star {
            let v = st.get(k).copied().unwrap_or(0.0);
            raw.extend_from_slice(&f32_to_f16_bits(v).to_le_bytes());
        }
    }
    let comp = compress_prepend_size(&raw);
    let mut out = Vec::with_capacity(10 + comp.len());
    out.extend_from_slice(RCS_MAGIC);
    out.extend_from_slice(&(stamps.len() as u32).to_le_bytes());
    out.extend_from_slice(&(stamp_size as u16).to_le_bytes());
    out.extend_from_slice(&comp);
    out
}

/// Decodes an `RCS1` float16 LZ4 stamp cube with strict pre-allocation bounds.
pub fn decode_stamp_cube(bytes: &[u8]) -> io::Result<(usize, Vec<Vec<f32>>)> {
    if bytes.len() < 14 || &bytes[0..4] != RCS_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid RCS1 stamp cube header",
        ));
    }
    let n = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let stamp_size = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
    if n > MAX_STARS_LIMIT || stamp_size == 0 || stamp_size > MAX_STAMP_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("RCS1 dimensions {n} x {stamp_size}x{stamp_size} out of bounds"),
        ));
    }
    let px_per_star = stamp_size * stamp_size;
    let expected_raw = n
        .checked_mul(px_per_star)
        .and_then(|v| v.checked_mul(2))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCS1 size overflow"))?;
    if expected_raw > MAX_STAMP_RAW_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("RCS1 payload {expected_raw} exceeds limit {MAX_STAMP_RAW_BYTES}"),
        ));
    }

    let declared_uncomp = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    if declared_uncomp != expected_raw {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("RCS1 declared LZ4 size {declared_uncomp} != expected {expected_raw}"),
        ));
    }

    let raw = decompress_size_prepended(&bytes[10..])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("RCS1 lz4: {e}")))?;
    if raw.len() != expected_raw {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "RCS1 payload size mismatch: expected {expected_raw}, got {}",
                raw.len()
            ),
        ));
    }
    let mut stamps = Vec::with_capacity(n);
    for i in 0..n {
        let base = i * px_per_star * 2;
        let mut st = Vec::with_capacity(px_per_star);
        for k in 0..px_per_star {
            let o = base + k * 2;
            let bits = u16::from_le_bytes([raw[o], raw[o + 1]]);
            st.push(f16_bits_to_f32(bits));
        }
        stamps.push(st);
    }
    Ok((stamp_size, stamps))
}

/// IEEE 754 binary32 -> binary16 encoder (round-to-nearest-even, finite clamped).
#[inline]
pub fn f32_to_f16_bits(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let frac = bits & 0x007f_ffff;

    if exp == 255 {
        if frac != 0 {
            return sign | 0x7e00;
        }
        return sign | 0x7c00;
    }

    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7bff;
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign;
        }
        let mant = (frac | 0x0080_0000) >> (14 - new_exp);
        return sign | (mant as u16);
    }
    let rounded = (frac + 0x0000_1000) >> 13;
    if rounded == 0x400 {
        if new_exp + 1 >= 31 {
            return sign | 0x7bff;
        }
        return sign | (((new_exp + 1) as u16) << 10);
    }
    sign | ((new_exp as u16) << 10) | (rounded as u16)
}

/// IEEE 754 binary16 -> binary32 decoder.
#[inline]
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let frac = (bits & 0x03ff) as u32;
    let f32_bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut f = frac;
            let mut e = 127i32 - 14;
            while (f & 0x0400) == 0 {
                f <<= 1;
                e -= 1;
            }
            f &= 0x03ff;
            sign | ((e as u32) << 23) | (f << 13)
        }
    } else if exp == 31 {
        sign | (0xff << 23) | (frac << 13)
    } else {
        sign | ((exp + 112) << 23) | (frac << 13)
    };
    f32::from_bits(f32_bits)
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let pid = std::process::id();
    let tmp = path.with_extension(format!("tmp.{pid}"));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}
