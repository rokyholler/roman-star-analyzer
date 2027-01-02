use crate::archive::{
    sha256_file, ApertureChoice, ArchiveEpochEntry, ArchiveManifest, ArchiveStar,
    ExtractionProfile, RawStarEpoch, RomanArchive, ARCHIVE_SCHEMA_VERSION,
};
use crate::detect::{detect_stars_linear, LinearDetectConfig};
use crate::io::asdf::{load_science_image, AsdfScienceImage};
use crate::planet::{
    analyze_light_curve, fast_bls_screen, fast_integrated_event_screen, DiscoveryGroup,
    EvidenceBadge, PlanetAnalysis,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub const STAMP_HALF: usize = 7;
pub const STAMP_SIZE: usize = STAMP_HALF * 2 + 1; // 15x15 postage stamp
/// Number of top qualifying variable stars (beyond the active `proof_packets`) whose 15x15
/// per-epoch isolated pixel stamps are also captured during ingestion so future zero-rescan
/// detector upgrades (`det-v9`, etc.) still retain real Roman pixel frames.
pub const CANDIDATE_STAMP_BUFFER: usize = 36;

/// Matched coordinate pair `((ref_x, ref_y), (obs_x, obs_y))` for affine astrometry.
pub type PointPair = ((f64, f64), (f64, f64));

/// 6-parameter 2D affine distortion & roll transform:
/// `x' = a0 + a1*x + a2*y`, `y' = b0 + b1*x + b2*y`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Affine2D {
    pub a0: f64,
    pub a1: f64,
    pub a2: f64,
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
}

impl Default for Affine2D {
    fn default() -> Self {
        Self::identity()
    }
}

impl Affine2D {
    pub const fn identity() -> Self {
        Self {
            a0: 0.0,
            a1: 1.0,
            a2: 0.0,
            b0: 0.0,
            b1: 0.0,
            b2: 1.0,
        }
    }

    #[inline]
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a0 + self.a1 * x + self.a2 * y,
            self.b0 + self.b1 * x + self.b2 * y,
        )
    }

    /// Fits a 6-parameter affine transform `(x, y) -> (xp, yp)` via 3x3 normal equations.
    pub fn fit(pairs: &[PointPair]) -> Option<Self> {
        if pairs.len() < 3 {
            return None;
        }
        const CX: f64 = 2044.0;
        const CY: f64 = 2044.0;
        const SC: f64 = 2044.0;

        let mut ata = [[0.0f64; 3]; 3];
        let mut bx = [0.0f64; 3];
        let mut by = [0.0f64; 3];

        for &((x, y), (xp, yp)) in pairs {
            let u = (x - CX) / SC;
            let v = (y - CY) / SC;
            let row = [1.0, u, v];
            for r in 0..3 {
                for c in 0..3 {
                    ata[r][c] += row[r] * row[c];
                }
                bx[r] += row[r] * xp;
                by[r] += row[r] * yp;
            }
        }

        let px = solve_3x3(ata, bx)?;
        let py = solve_3x3(ata, by)?;

        let a1 = px[1] / SC;
        let a2 = px[2] / SC;
        let a0 = px[0] - a1 * CX - a2 * CY;

        let b1 = py[1] / SC;
        let b2 = py[2] / SC;
        let b0 = py[0] - b1 * CX - b2 * CY;

        // Sanity-check Jacobian determinant (reject reflections, degenerate flips, or extreme scale blowup).
        let det = a1 * b2 - a2 * b1;
        if !det.is_finite() || det < 0.85 || det > 1.15 {
            return None;
        }

        Some(Self {
            a0,
            a1,
            a2,
            b0,
            b1,
            b2,
        })
    }

    /// Exact inverse 2D affine transform `(xp, yp) -> (x, y)` for accurate DIA subpixel mapping.
    pub fn inverse(&self) -> Option<Self> {
        let det = self.a1 * self.b2 - self.a2 * self.b1;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let inv_det = 1.0 / det;
        let ia1 = self.b2 * inv_det;
        let ia2 = -self.a2 * inv_det;
        let ib1 = -self.b1 * inv_det;
        let ib2 = self.a1 * inv_det;
        let ia0 = -(ia1 * self.a0 + ia2 * self.b0);
        let ib0 = -(ib1 * self.a0 + ib2 * self.b0);
        Some(Self {
            a0: ia0,
            a1: ia1,
            a2: ia2,
            b0: ib0,
            b1: ib1,
            b2: ib2,
        })
    }
}

fn solve_3x3(mut a: [[f64; 3]; 3], mut b: [f64; 3]) -> Option<[f64; 3]> {
    for col in 0..3 {
        let mut piv = col;
        for r in (col + 1)..3 {
            if a[r][col].abs() > a[piv][col].abs() {
                piv = r;
            }
        }
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        let d = a[col][col];
        for r in (col + 1)..3 {
            let f = a[r][col] / d;
            for c in col..3 {
                a[r][c] -= f * a[col][c];
            }
            b[r] -= f * b[col];
        }
    }
    let mut x = [0.0f64; 3];
    for r in (0..3).rev() {
        let mut s = b[r];
        for c in (r + 1)..3 {
            s -= a[r][c] * x[c];
        }
        x[r] = s / a[r][r];
    }
    Some(x)
}

/// Configuration for streaming L2 ingestion into a persistent `v2` `RomanArchive`.
#[derive(Debug, Clone)]
pub struct IngestConfig {
    pub max_stars: usize,
    pub canonical_catalog: Option<PathBuf>,
    pub store_stamps: bool,
    pub keep_raw: bool,
    /// Keep downloaded exposures in this directory and reuse them in later runs (see `rawcache`).
    pub raw_cache_dir: Option<PathBuf>,
    /// Add NASA's `roman.dumo` ramp-jump compensation plane to `roman.data` before photometry.
    pub use_dumo: bool,
    /// Spool aligned frames into a bounded-RAM, RAII-cleaned tiled LZ4 scratch directory during
    /// ingest to attach local advisory fixed-position forced photometry across ALL epochs
    /// (including non-detections) to `analysis/new_sources.json`. Never alters `snapshotDigest`.
    pub forced_new_sources: bool,
    pub run_analysis: bool,
    pub reanalyze: ReanalyzeConfig,
}

/// Uncapped discovery-output sentinel (`0` = fit every statistically qualifying star and retain
/// every vetted eligible HIGH/MEDIUM/LOW discovery with zero arbitrary shortlist or packet cap).
pub const UNCAPPED_TOP_CANDIDATES: usize = 0;

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            max_stars: crate::archive::UNCAPPED_MAX_STARS,
            canonical_catalog: None,
            store_stamps: false,
            keep_raw: false,
            raw_cache_dir: None,
            use_dumo: true,
            forced_new_sources: false,
            run_analysis: true,
            reanalyze: ReanalyzeConfig::default(),
        }
    }
}

/// Configuration for offline detection / planet-model re-analysis on an existing `RomanArchive`.
#[derive(Debug, Clone)]
pub struct ReanalyzeConfig {
    pub aperture: ApertureChoice,
    pub top_candidates: usize,
    pub min_chi2_red: f32,
    pub sys_floor_frac: f32,
    /// Whether to write derived CSV lightcurves.
    pub export_csv: bool,
    /// Whether to write `proof_packets.json` and `run_summary.json` into `<archive>/analysis/`
    /// (set `false` for strictly read-only verification and submission audits!).
    pub write_outputs: bool,
    /// Optional target `star_id` that MUST always be scored and vetted through the full
    /// archive-wide pipeline regardless of top-K ranking (used by `export-submission`).
    pub force_include_star_id: Option<usize>,
    /// Enable Phase 2 spatial ensemble zeropoint plane + sub-pixel/centroid decorrelation
    /// + constrained 2-mode SysRem detrending (default `false` to preserve legacy 10k parity).
    pub detrend: bool,
}

impl Default for ReanalyzeConfig {
    fn default() -> Self {
        Self {
            aperture: ApertureChoice::R25,
            top_candidates: UNCAPPED_TOP_CANDIDATES,
            min_chi2_red: 4.0,
            sys_floor_frac: 0.006,
            export_csv: false,
            write_outputs: true,
            force_include_star_id: None,
            detrend: false,
        }
    }
}

/// Compact summary of one statistically qualifying candidate saved into `analysis/all_candidates.json`
/// so deep uncapped archives preserve EVERY qualifying transit / microlensing / variable signal
/// (even when `proof_packets.json` keeps only the top display slice).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QualifyingCandidateEntry {
    pub star_id: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ra_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dec_deg: Option<f64>,
    pub median_ab_mag: f32,
    pub ref_snr: f32,
    pub chi2_red: f32,
    pub eta: f32,
    pub amp_mag: f32,
    pub max_dip_sigma: f32,
    pub max_spike_sigma: f32,
    pub dip_screen_snr: f32,
    pub dip_screen_depth: f32,
    pub bright_screen_snr: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpochMeta {
    pub epoch_idx: usize,
    pub source_uri: String,
    pub obs_id: String,
    pub start_time: String,
    pub hours_since_start: f64,
    pub filter: Option<String>,
    pub raw_bytes: u64,
    pub shift_x: f64,
    pub shift_y: f64,
    pub rotation_arcsec: f64,
    pub align_rms_px: f64,
    pub zeropoint_scale: f64,
    pub matched_align_stars: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LightCurvePoint {
    pub epoch_idx: usize,
    pub hours: f64,
    pub flux: f32,
    pub flux_err: f32,
    pub rel_flux: f32,
    pub ab_mag: f32,
    pub dx_px: f32,
    pub dy_px: f32,
    pub dq_clean: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonStarCurve {
    pub star_id: usize,
    pub x: f64,
    pub y: f64,
    pub distance_px: f64,
    pub median_ab_mag: f32,
    pub rel_fluxes: Vec<f32>,
}

/// Self-contained scientific Proof Packet for one variable / transit / microlensing candidate.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProofPacket {
    pub star_id: usize,
    pub classification: String,
    /// Canonical 7-group discovery taxonomy (`planet_or_lens`, `solar_system_mover`,
    /// `explosion_transient`, `stellar_flare`, `eclipsing_binary`, `pulsating_rotating_variable`,
    /// `unexplained_signal`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_group: Option<DiscoveryGroup>,
    /// Physical mechanism / evidence badge explaining WHY this object was grouped there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_badge: Option<EvidenceBadge>,
    /// Observational confidence tier (`"HIGH"`, `"MEDIUM"`, `"LOW"`, `"VETOED"`, or
    /// `"INSUFFICIENT"`) produced by the single authoritative engine in `src/confidence.rs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    /// Machine-readable reason codes explaining why this packet was promoted, capped at
    /// `MEDIUM`/`LOW`, or hard-vetoed (`VETOED`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confidence_reasons: Vec<String>,
    /// Monotonic confidence policy version (`CONFIDENCE_POLICY_VERSION`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_policy_version: Option<u32>,
    /// Explicit PSF photometry cross-check state (`CONFIRMED`, `CONTRADICTED`, `UNAVAILABLE`,
    /// or `INSUFFICIENT_SAMPLES`) for the primary event on this star.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psf_evidence: Option<crate::confidence::ChannelEvidence>,
    /// Explicit genuine DIA (`FLAG_HAS_DIA`) cross-check state (`CONFIRMED`, `CONTRADICTED`,
    /// `UNAVAILABLE`, or `INSUFFICIENT_SAMPLES`) for the primary event on this star.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dia_evidence: Option<crate::confidence::ChannelEvidence>,
    pub vetting_status: String,
    pub aperture_used: String,
    pub catalog_digest: String,
    pub snapshot_digest: String,
    pub x_ref: f64,
    pub y_ref: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ra_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dec_deg: Option<f64>,
    pub ra_v1: Option<f64>,
    pub dec_v1: Option<f64>,
    pub median_ab_mag: f32,
    pub median_snr: f32,
    pub amplitude_mag: f32,
    pub var_chi2_red: f32,
    pub von_neumann_eta: f32,
    pub max_dip_sigma: f32,
    pub max_spike_sigma: f32,
    pub aperture_blend_ratio: f32,
    pub fwhm_px: f32,
    pub sharpness: f32,
    pub roundness: f32,
    pub is_extended: bool,
    pub centroid_rms_px: f32,
    pub event_centroid_shift_px: f32,
    pub ref_epoch: Option<usize>,
    pub min_epoch: usize,
    pub max_epoch: usize,
    pub planet_analysis: PlanetAnalysis,
    pub light_curve: Vec<LightCurvePoint>,
    pub comparison_stars: Vec<ComparisonStarCurve>,
    pub stamp_size: usize,
    pub stamp_ref: Vec<f32>,
    pub stamp_min: Vec<f32>,
    pub stamp_max: Vec<f32>,
    pub stamp_diff: Vec<f32>,
    /// Per-epoch neighbor-stripped `stamp_size x stamp_size` Roman pixel frames aligned 1-to-1
    /// with `light_curve` for real looping pixel videos (zero neighboring stars).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub epoch_stamps: Vec<Vec<f32>>,
}

/// Compact per-epoch isolated `15x15` Roman pixel cutouts stored ONLY for flagged
/// candidate/variable stars (`analysis/candidate_stamps.json`), enabling real looping star
/// pixel videos across infill passes while keeping GitHub shards lightweight (~100-500 KB).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CandidateStampStore {
    pub schema_version: u32,
    pub stamp_size: usize,
    /// `star_id` -> (`obs_id` -> neighbor-stripped `stamp_size x stamp_size` pixel array)
    pub stars: BTreeMap<usize, BTreeMap<String, Vec<f32>>>,
}

/// Applies a smooth radial mask (`r <= 3.6 px` full, cosine taper to `0` at `5.0 px`) so
/// outer neighboring stars outside the PSF core are suppressed.
pub fn isolate_stamp_radial(raw: &[f32], sz: usize) -> Vec<f32> {
    if sz == 0 || raw.len() < sz * sz {
        return Vec::new();
    }
    let half = (sz as f32 - 1.0) * 0.5;
    let mut isolated = Vec::with_capacity(sz * sz);
    for y in 0..sz {
        for x in 0..sz {
            let r = (x as f32 - half).hypot(y as f32 - half);
            let w = if r <= 3.6 {
                1.0
            } else if r >= 5.0 {
                0.0
            } else {
                let t = (r - 3.6) / 1.4;
                0.5 * (1.0 + (std::f32::consts::PI * t).cos())
            };
            let v = raw[y * sz + x] * w;
            isolated.push((v * 100.0).round() / 100.0);
        }
    }
    isolated
}

pub fn load_candidate_stamp_store(archive: &RomanArchive) -> Option<CandidateStampStore> {
    let p = archive.analysis_dir().join("candidate_stamps.json");
    let bytes = fs::read(p).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackfillStampsReport {
    pub archive_dir: String,
    pub target_stars: usize,
    pub epochs_fetched: usize,
    pub frames_added: usize,
    pub total_stars_in_store: usize,
    pub elapsed_sec: f64,
}

/// Backfills missing per-epoch isolated `15x15` Roman F146 pixel frames into
/// `analysis/candidate_stamps.json` for all `proof_packets.json` stars (plus up to `extra_buffer`
/// top qualifying candidates from `all_candidates.json` when present) without altering
/// `manifest.json`, `snapshotDigest`, `catalogDigest`, `blob_ref.json`, `verification.json`, or
/// contributor attribution.
pub fn backfill_candidate_stamps(
    shard_dir: &Path,
    cache_dir: &Path,
    extra_buffer: usize,
) -> io::Result<BackfillStampsReport> {
    backfill_candidate_stamps_with_options(shard_dir, cache_dir, extra_buffer, 0, false)
}

/// Same as [`backfill_candidate_stamps`], with support for `release_ref.json` / `.json.gz`
/// pre-analyzed shards, optional `--max-epochs` sampling (preserving exact event frames on
/// planet/lens, flare, and outburst packets), and gzipped `candidate_stamps.json.gz` output.
pub fn backfill_candidate_stamps_with_options(
    shard_dir: &Path,
    cache_dir: &Path,
    extra_buffer: usize,
    max_epochs: usize,
    gzip_output: bool,
) -> io::Result<BackfillStampsReport> {
    use flate2::read::GzDecoder;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    let t_start = Instant::now();
    let shard_analysis = shard_dir.join("analysis");
    let pp_gz_path = shard_analysis.join("proof_packets.json.gz");
    let pp_raw_path = shard_analysis.join("proof_packets.json");
    let pp_was_gz = pp_gz_path.exists();

    let mut packets: Vec<ProofPacket> = if pp_was_gz {
        let f = fs::File::open(&pp_gz_path)?;
        serde_json::from_reader(GzDecoder::new(f)).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Failed to parse {}: {e}", pp_gz_path.display()),
            )
        })?
    } else if pp_raw_path.exists() {
        serde_json::from_slice(&fs::read(&pp_raw_path)?).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Failed to parse {}: {e}", pp_raw_path.display()),
            )
        })?
    } else {
        Vec::new()
    };

    let is_release_backed = !crate::blob::is_thin_shard(shard_dir)
        && !shard_dir.join("catalog.rcc1").exists()
        && shard_dir.join("release_ref.json").exists();

    let (hydrated_dir, is_thin, archive_opt, manifest, catalog) = if is_release_backed {
        let manifest: crate::archive::ArchiveManifest =
            serde_json::from_slice(&fs::read(shard_dir.join("manifest.json"))?).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Failed to parse manifest.json: {e}"),
                )
            })?;
        let cat: Vec<crate::archive::ArchiveStar> = packets
            .iter()
            .map(|p| crate::archive::ArchiveStar {
                id: p.star_id,
                x_ref: p.x_ref,
                y_ref: p.y_ref,
                ra_deg: p.ra_deg,
                dec_deg: p.dec_deg,
                ref_flux_r15: 1.0,
                ref_flux_r25: 1.0,
                ref_flux_r35: 1.0,
                ref_snr: p.median_snr,
                fwhm_px: p.fwhm_px,
                sharpness: p.sharpness,
                roundness: p.roundness,
                psf_chi2: 1.0,
                is_extended: p.is_extended,
            })
            .collect();
        (shard_dir.to_path_buf(), false, None, manifest, cat)
    } else {
        let hydrated_dir = crate::blob::hydrate_shard_to_cache(shard_dir, cache_dir, true)?;
        let is_thin = hydrated_dir != shard_dir;
        let archive = RomanArchive::open_existing(&hydrated_dir)?;
        let manifest = archive.load_manifest()?;
        let catalog = archive.load_catalog()?;
        (hydrated_dir, is_thin, Some(archive), manifest, catalog)
    };

    let mut target_ids: BTreeSet<usize> = packets.iter().map(|p| p.star_id).collect();
    if extra_buffer > 0 {
        let mut cand_paths = vec![shard_analysis.join("all_candidates.json")];
        if let Some(ref arc) = archive_opt {
            cand_paths.push(arc.analysis_dir().join("all_candidates.json"));
        }
        for cand_path in cand_paths {
            if let Ok(bytes) = fs::read(&cand_path) {
                if let Ok(cands) = serde_json::from_slice::<Vec<QualifyingCandidateEntry>>(&bytes) {
                    for c in cands.iter().take(extra_buffer) {
                        target_ids.insert(c.star_id);
                    }
                    break;
                }
            }
        }
    }

    let cs_gz_path = shard_analysis.join("candidate_stamps.json.gz");
    let cs_raw_path = shard_analysis.join("candidate_stamps.json");
    let mut store: CandidateStampStore = if cs_gz_path.exists() {
        fs::File::open(&cs_gz_path)
            .ok()
            .and_then(|f| serde_json::from_reader(GzDecoder::new(f)).ok())
            .unwrap_or(CandidateStampStore {
                schema_version: 1,
                stamp_size: STAMP_SIZE,
                stars: BTreeMap::new(),
            })
    } else {
        fs::read(&cs_raw_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(CandidateStampStore {
                schema_version: 1,
                stamp_size: STAMP_SIZE,
                stars: BTreeMap::new(),
            })
    };
    store.schema_version = 1;
    store.stamp_size = STAMP_SIZE;

    let target_catalog: Vec<_> = catalog
        .iter()
        .filter(|s| target_ids.contains(&s.id))
        .cloned()
        .collect();
    let id_to_tidx: HashMap<usize, usize> = target_catalog
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id, i))
        .collect();

    if target_catalog.is_empty() {
        return Ok(BackfillStampsReport {
            archive_dir: shard_dir.display().to_string(),
            target_stars: 0,
            epochs_fetched: 0,
            frames_added: 0,
            total_stars_in_store: store.stars.len(),
            elapsed_sec: (t_start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
        });
    }

    let accepted_indices: Vec<usize> = manifest
        .epochs
        .iter()
        .enumerate()
        .filter_map(|(ei, ep)| ep.alignment_accepted.then_some(ei))
        .collect();

    let selected_epoch_set: BTreeSet<usize> =
        if max_epochs > 0 && accepted_indices.len() > max_epochs {
            let mut chosen = BTreeSet::new();
            let n = accepted_indices.len();
            if max_epochs == 1 {
                chosen.insert(accepted_indices[0]);
            } else {
                for k in 0..max_epochs {
                    let pos = k * (n - 1) / (max_epochs - 1);
                    chosen.insert(accepted_indices[pos]);
                }
            }
            // Always include min_epoch & max_epoch for headline planet/lens, flare, and outburst packets
            for p in &packets {
                let is_headline = matches!(
                    p.discovery_group,
                    Some(
                        crate::planet::DiscoveryGroup::PlanetOrLens
                            | crate::planet::DiscoveryGroup::StellarFlare
                            | crate::planet::DiscoveryGroup::ExplosionTransient
                    )
                );
                if is_headline {
                    if let Some(&ei) = accepted_indices.get(p.min_epoch) {
                        chosen.insert(ei);
                    }
                    if let Some(&ei) = accepted_indices.get(p.max_epoch) {
                        chosen.insert(ei);
                    }
                }
            }
            chosen
        } else {
            accepted_indices.iter().copied().collect()
        };

    let tmp_dir = hydrated_dir.join("_backfill_stamps_tmp");
    fs::create_dir_all(&tmp_dir)?;

    let work_epochs: Vec<(usize, Vec<usize>)> = selected_epoch_set
        .iter()
        .copied()
        .filter_map(|ei| {
            let ep = &manifest.epochs[ei];
            let missing_ids: Vec<usize> = id_to_tidx
                .keys()
                .copied()
                .filter(|sid| {
                    store
                        .stars
                        .get(sid)
                        .and_then(|m| m.get(&ep.obs_id))
                        .map(|v| v.len() != STAMP_SIZE * STAMP_SIZE)
                        .unwrap_or(true)
                })
                .collect();
            if missing_ids.is_empty() {
                None
            } else {
                Some((ei, missing_ids))
            }
        })
        .collect();

    let mut epochs_fetched = 0usize;
    let mut frames_added = 0usize;
    let use_dumo = manifest.extraction_profile.use_dumo;

    type EpochStampBatch = (String, Vec<(usize, Vec<f32>)>);
    for chunk in work_epochs.chunks(8) {
        let mut results: Vec<io::Result<EpochStampBatch>> = Vec::with_capacity(chunk.len());
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunk.len());
            for (ei, missing_ids) in chunk {
                let ei = *ei;
                let ep = &manifest.epochs[ei];
                let missing_ids = missing_ids.as_slice();
                let tmp_ref = &tmp_dir;
                let tcat = &target_catalog;
                let id_map = &id_to_tidx;
                handles.push(scope.spawn(move || {
                    let mut dl = materialize_source(&ep.source_uri, tmp_ref, ei)?;
                    if !ep.input_sha256.is_empty() && dl.input_sha256 != ep.input_sha256 {
                        dl.cleanup_now();
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "SHA-256 mismatch while backfilling stamps for {}: expected {}, got {}",
                                ep.obs_id, ep.input_sha256, dl.input_sha256
                            ),
                        ));
                    }
                    let img = load_science_image(&dl.local_path)?;
                    dl.cleanup_now();

                    let (clean, valid, bg_global) = preprocess_l2_frame(&img, use_dumo);
                    let (_obs, raw_stamps) = extract_multi_aperture_epoch(
                        &clean,
                        &valid,
                        img.err.as_deref(),
                        img.dq.as_deref(),
                        img.width,
                        img.height,
                        bg_global,
                        tcat,
                        ep.affine,
                        None,
                        true,
                    );
                    let mut out_pairs = Vec::with_capacity(missing_ids.len());
                    for &sid in missing_ids {
                        if let Some(&ti) = id_map.get(&sid) {
                            if let Some(raw_st) = raw_stamps.get(ti) {
                                let mut iso = isolate_stamp_radial(raw_st, STAMP_SIZE);
                                if iso.len() == STAMP_SIZE * STAMP_SIZE {
                                    for v in &mut iso {
                                        *v = (*v * 10.0).round() / 10.0;
                                    }
                                    out_pairs.push((sid, iso));
                                }
                            }
                        }
                    }
                    Ok((ep.obs_id.clone(), out_pairs))
                }));
            }
            for h in handles {
                let res = h
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("stamp backfill worker panicked")));
                results.push(res);
            }
        });
        for res in results {
            match res {
                Ok((obs_id, pairs)) => {
                    epochs_fetched += 1;
                    for (sid, iso) in pairs {
                        store
                            .stars
                            .entry(sid)
                            .or_default()
                            .insert(obs_id.clone(), iso);
                        frames_added += 1;
                    }
                }
                Err(e) => {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return Err(e);
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp_dir);

    if frames_added > 0 {
        let store_bytes = serde_json::to_vec(&store).map_err(io::Error::other)?;
        fs::create_dir_all(&shard_analysis)?;
        let write_gz = gzip_output || pp_was_gz;
        if write_gz {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&store_bytes)?;
            fs::write(&cs_gz_path, enc.finish()?)?;
            if cs_raw_path.exists() {
                let _ = fs::remove_file(&cs_raw_path);
            }
        } else {
            fs::write(&cs_raw_path, &store_bytes)?;
        }

        if is_release_backed {
            // Update stampRef/stampMin/stampMax/stampDiff directly inside proof_packets without
            // needing raw RCE3 photometry (manifest/digests/receipts stay 100% untouched!).
            let n_pix = STAMP_SIZE * STAMP_SIZE;
            let obs_by_acc_idx: Vec<&str> = accepted_indices
                .iter()
                .map(|&ei| manifest.epochs[ei].obs_id.as_str())
                .collect();
            for p in &mut packets {
                let Some(smap) = store.stars.get(&p.star_id) else {
                    continue;
                };
                let frames: Vec<&Vec<f32>> = smap.values().filter(|v| v.len() == n_pix).collect();
                if frames.is_empty() {
                    continue;
                }
                let mut ref_st = vec![0.0f32; n_pix];
                let mut buf = Vec::with_capacity(frames.len());
                for pix in 0..n_pix {
                    buf.clear();
                    for fr in &frames {
                        buf.push(fr[pix]);
                    }
                    buf.sort_by(|a, b| a.total_cmp(b));
                    ref_st[pix] = (buf[buf.len() / 2] * 10.0).round() / 10.0;
                }
                let pick_frame = |target_acc_idx: usize| -> Vec<f32> {
                    if let Some(&obs) = obs_by_acc_idx.get(target_acc_idx) {
                        if let Some(fr) = smap.get(obs) {
                            if fr.len() == n_pix {
                                return fr.clone();
                            }
                        }
                    }
                    // Fallback to nearest available accepted epoch frame
                    let mut best: Option<(usize, &Vec<f32>)> = None;
                    for (ai, &obs) in obs_by_acc_idx.iter().enumerate() {
                        if let Some(fr) = smap.get(obs) {
                            if fr.len() == n_pix {
                                let d = ai.abs_diff(target_acc_idx);
                                if best.is_none_or(|(bd, _)| d < bd) {
                                    best = Some((d, fr));
                                }
                            }
                        }
                    }
                    best.map(|(_, fr)| fr.clone())
                        .unwrap_or_else(|| ref_st.clone())
                };
                let min_st = pick_frame(p.min_epoch);
                let max_st = pick_frame(p.max_epoch);
                let is_dip = p.max_dip_sigma >= p.max_spike_sigma;
                let evt_st = if is_dip { &min_st } else { &max_st };
                let diff_st: Vec<f32> = (0..n_pix)
                    .map(|i| ((evt_st[i] - ref_st[i]) * 10.0).round() / 10.0)
                    .collect();
                p.stamp_size = STAMP_SIZE;
                p.stamp_ref = ref_st;
                p.stamp_min = min_st;
                p.stamp_max = max_st;
                p.stamp_diff = diff_st;
            }
            let pp_bytes = serde_json::to_vec(&packets).map_err(io::Error::other)?;
            if pp_was_gz || gzip_output {
                let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                enc.write_all(&pp_bytes)?;
                fs::write(&pp_gz_path, enc.finish()?)?;
            } else {
                fs::write(&pp_raw_path, &pp_bytes)?;
            }
        } else if let Some(ref archive) = archive_opt {
            if is_thin {
                fs::create_dir_all(archive.analysis_dir())?;
                fs::write(
                    archive.analysis_dir().join("candidate_stamps.json"),
                    &store_bytes,
                )?;
            }
            let cfg = ReanalyzeConfig::default();
            let (_sum, _pkts) = reanalyze_archive(archive, &cfg)?;
            if is_thin {
                let hydrated_pp = archive.analysis_dir().join("proof_packets.json");
                if hydrated_pp.exists() {
                    fs::copy(&hydrated_pp, shard_analysis.join("proof_packets.json"))?;
                }
            }
        }
    }

    Ok(BackfillStampsReport {
        archive_dir: shard_dir.display().to_string(),
        target_stars: id_to_tidx.len(),
        epochs_fetched,
        frames_added,
        total_stars_in_store: store.stars.len(),
        elapsed_sec: (t_start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoverMovieFrame {
    pub obs_id: String,
    pub hours: f64,
    pub start_time: String,
    pub cx: f32,
    pub cy: f32,
    pub snr: f32,
    /// Base64-encoded `patch_size * patch_size` unsigned 8-bit background-subtracted real Roman
    /// F146 asteroid pixel patch (native 0.11"/px resolution).
    pub patch_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoverMovieEntry {
    pub track_id: usize,
    pub width: usize,
    pub height: usize,
    pub patch_size: usize,
    pub x0: f32,
    pub y0: f32,
    pub box_px: f32,
    pub arcsec_per_px: f32,
    /// Base64-encoded `width * height` unsigned 8-bit real Roman F146 median-combined base star map.
    pub base_sky_b64: String,
    pub frames: Vec<MoverMovieFrame>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoverMoviesStore {
    pub schema_version: u32,
    pub movies: Vec<MoverMovieEntry>,
}

fn encode_base64_u8(bytes: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((n >> 18) & 63) as usize] as char);
        out.push(TBL[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TBL[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TBL[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Extracts a real zoomed Roman F146 median base star map (`180x180`) plus cycling native-resolution
/// (`13x13`, 0.11"/px) background-subtracted asteroid pixel patches for every moving-object track in
/// `analysis/movers.json`, writing `analysis/mover_movies.json`.
pub fn backfill_mover_movies(shard_dir: &Path) -> io::Result<usize> {
    let ana_dir = shard_dir.join("analysis");
    let mov_path = ana_dir.join("movers.json");
    if !mov_path.exists() {
        return Ok(0);
    }
    let mov_rep: crate::cutout::MovingObjectSearchReport =
        serde_json::from_slice(&fs::read(&mov_path)?).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("movers.json parse error: {e}"),
            )
        })?;
    if mov_rep.tracks.is_empty() {
        return Ok(0);
    }
    let manifest: crate::archive::ArchiveManifest =
        serde_json::from_slice(&fs::read(shard_dir.join("manifest.json"))?).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("manifest.json parse error: {e}"),
            )
        })?;

    const MAP_SZ: usize = 180;
    const PATCH_SZ: usize = 13;
    let half_p = (PATCH_SZ / 2) as isize;
    let use_dumo = manifest.extraction_profile.use_dumo;

    // Collect all needed epoch indices (every track detection epoch + 7 evenly spaced ref epochs)
    let ep_by_obs: HashMap<&str, usize> = manifest
        .epochs
        .iter()
        .enumerate()
        .map(|(i, e)| (e.obs_id.as_str(), i))
        .collect();
    let acc_eps: Vec<usize> = manifest
        .epochs
        .iter()
        .enumerate()
        .filter_map(|(i, e)| e.alignment_accepted.then_some(i))
        .collect();
    let mut ref_ep_indices: Vec<usize> = Vec::new();
    let n_ref = acc_eps.len().min(7);
    for k in 0..n_ref {
        let pos = if n_ref <= 1 {
            0
        } else {
            k * (acc_eps.len() - 1) / (n_ref - 1)
        };
        ref_ep_indices.push(acc_eps[pos]);
    }

    let mut needed_eps: BTreeSet<usize> = ref_ep_indices.iter().copied().collect();
    for tr in &mov_rep.tracks {
        for pt in &tr.points {
            if let Some(&ei) = ep_by_obs.get(pt.obs_id.as_str()) {
                needed_eps.insert(ei);
            }
        }
    }

    // Precompute per-track bounding boxes in reference pixel coordinates
    struct TrackGeom {
        track_id: usize,
        x0: f64,
        y0: f64,
        box_px: f64,
        points: Vec<crate::cutout::MovingTrackPoint>,
    }
    let mut geoms: Vec<TrackGeom> = Vec::new();
    for tr in &mov_rep.tracks {
        if tr.points.len() < 2 {
            continue;
        }
        let mut xmin = f64::INFINITY;
        let mut xmax = f64::NEG_INFINITY;
        let mut ymin = f64::INFINITY;
        let mut ymax = f64::NEG_INFINITY;
        for pt in &tr.points {
            xmin = xmin.min(pt.x);
            xmax = xmax.max(pt.x);
            ymin = ymin.min(pt.y);
            ymax = ymax.max(pt.y);
        }
        let span = (xmax - xmin).max(ymax - ymin).max(96.0);
        let pad = (span * 0.14).max(36.0);
        let box_px = (span + 2.0 * pad).min(4088.0);
        let cx = 0.5 * (xmin + xmax);
        let cy = 0.5 * (ymin + ymax);
        let x0 = (cx - 0.5 * box_px).clamp(0.0, (4088.0 - box_px).max(0.0));
        let y0 = (cy - 0.5 * box_px).clamp(0.0, (4088.0 - box_px).max(0.0));
        geoms.push(TrackGeom {
            track_id: tr.track_id,
            x0,
            y0,
            box_px,
            points: tr.points.clone(),
        });
    }
    if geoms.is_empty() {
        return Ok(0);
    }

    let tmp_dir = shard_dir.join("_mover_movies_tmp");
    fs::create_dir_all(&tmp_dir)?;

    let sample_bilinear =
        |clean: &[f32], valid: &[u8], w: usize, h: usize, xf: f64, yf: f64| -> f32 {
            if !xf.is_finite() || !yf.is_finite() || xf < 0.0 || yf < 0.0 {
                return 0.0;
            }
            let x0 = xf.floor() as usize;
            let y0 = yf.floor() as usize;
            if x0 + 1 >= w || y0 + 1 >= h {
                return 0.0;
            }
            let fx = (xf - x0 as f64) as f32;
            let fy = (yf - y0 as f64) as f32;
            let i00 = y0 * w + x0;
            let i10 = i00 + 1;
            let i01 = i00 + w;
            let i11 = i01 + 1;
            if valid[i00] == 0 && valid[i10] == 0 && valid[i01] == 0 && valid[i11] == 0 {
                return 0.0;
            }
            let v00 = if valid[i00] != 0 { clean[i00] } else { 0.0 };
            let v10 = if valid[i10] != 0 { clean[i10] } else { 0.0 };
            let v01 = if valid[i01] != 0 { clean[i01] } else { 0.0 };
            let v11 = if valid[i11] != 0 { clean[i11] } else { 0.0 };
            (v00 * (1.0 - fx) + v10 * fx) * (1.0 - fy) + (v01 * (1.0 - fx) + v11 * fx) * fy
        };

    // Per-track accumulators:
    // - ref_maps[gi]: Vec<Vec<f32>> (each MAP_SZ*MAP_SZ)
    // - det_raw_patches[gi][pi]: Vec<f32> (PATCH_SZ*PATCH_SZ at detection epoch)
    // - ref_patches[gi][pi]: Vec<Vec<f32>> (PATCH_SZ*PATCH_SZ at ref epochs NOT equal to detection epoch!)
    let mut ref_maps: Vec<Vec<Vec<f32>>> = vec![Vec::new(); geoms.len()];
    let mut det_raw_patches: Vec<Vec<Option<Vec<f32>>>> =
        geoms.iter().map(|g| vec![None; g.points.len()]).collect();
    let mut ref_patches: Vec<Vec<Vec<Vec<f32>>>> = geoms
        .iter()
        .map(|g| vec![Vec::new(); g.points.len()])
        .collect();

    let needed_vec: Vec<usize> = needed_eps.into_iter().collect();
    let ref_set: BTreeSet<usize> = ref_ep_indices.iter().copied().collect();

    for chunk in needed_vec.chunks(6) {
        #[allow(clippy::type_complexity)]
        let mut batch_out: Vec<
            io::Result<(
                usize,
                Vec<Option<Vec<f32>>>,
                Vec<Vec<(usize, Vec<f32>, bool)>>,
            )>,
        > = Vec::with_capacity(chunk.len());

        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunk.len());
            for &ei in chunk {
                let ep = &manifest.epochs[ei];
                let is_ref = ref_set.contains(&ei);
                let geoms_ref = &geoms;
                let tmp_ref = &tmp_dir;
                handles.push(scope.spawn(move || {
                    let mut dl = materialize_source(&ep.source_uri, tmp_ref, ei)?;
                    let img = load_science_image(&dl.local_path)?;
                    dl.cleanup_now();
                    let (clean, valid, _bg) = preprocess_l2_frame(&img, use_dumo);
                    let w = img.width;
                    let h = img.height;
                    let aff = ep.affine;
                    let map_pt = |xr: f64, yr: f64| -> (f64, f64) {
                        (
                            aff.a0 + aff.a1 * xr + aff.a2 * yr,
                            aff.b0 + aff.b1 * xr + aff.b2 * yr,
                        )
                    };

                    let mut maps_out = Vec::with_capacity(geoms_ref.len());
                    let mut patches_out = Vec::with_capacity(geoms_ref.len());
                    for g in geoms_ref {
                        if is_ref {
                            let mut m = vec![0.0f32; MAP_SZ * MAP_SZ];
                            let step = g.box_px / MAP_SZ as f64;
                            // 2x2 supersampled box average per output pixel so stars stay sharp!
                            for oy in 0..MAP_SZ {
                                for ox in 0..MAP_SZ {
                                    let mut acc = 0.0f32;
                                    let mut max_v = 0.0f32;
                                    for sy in 0..2 {
                                        for sx in 0..2 {
                                            let xr =
                                                g.x0 + (ox as f64 + 0.25 + 0.5 * sx as f64) * step;
                                            let yr =
                                                g.y0 + (oy as f64 + 0.25 + 0.5 * sy as f64) * step;
                                            let (xf, yf) = map_pt(xr, yr);
                                            let v = sample_bilinear(&clean, &valid, w, h, xf, yf);
                                            acc += v;
                                            if v > max_v {
                                                max_v = v;
                                            }
                                        }
                                    }
                                    // Blend mean + peak so faint stars remain crisp when downsampled
                                    m[oy * MAP_SZ + ox] = 0.5 * (acc * 0.25) + 0.5 * max_v;
                                }
                            }
                            maps_out.push(Some(m));
                        } else {
                            maps_out.push(None);
                        }

                        let mut gp = Vec::new();
                        for (pi, pt) in g.points.iter().enumerate() {
                            let is_det = pt.obs_id == ep.obs_id;
                            if is_det || is_ref {
                                let mut patch = vec![0.0f32; PATCH_SZ * PATCH_SZ];
                                for dy in -half_p..=half_p {
                                    for dx in -half_p..=half_p {
                                        let xr = pt.x + dx as f64;
                                        let yr = pt.y + dy as f64;
                                        let (xf, yf) = map_pt(xr, yr);
                                        let v = sample_bilinear(&clean, &valid, w, h, xf, yf);
                                        let idx = ((dy + half_p) as usize) * PATCH_SZ
                                            + ((dx + half_p) as usize);
                                        patch[idx] = v;
                                    }
                                }
                                gp.push((pi, patch, is_det));
                            }
                        }
                        patches_out.push(gp);
                    }
                    Ok((ei, maps_out, patches_out))
                }));
            }
            for h in handles {
                batch_out.push(
                    h.join()
                        .unwrap_or_else(|_| Err(io::Error::other("mover movie worker panicked"))),
                );
            }
        });

        for res in batch_out {
            let (_ei, maps_out, patches_out) = match res {
                Ok(v) => v,
                Err(e) => {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return Err(e);
                }
            };
            for (gi, m_opt) in maps_out.into_iter().enumerate() {
                if let Some(m) = m_opt {
                    ref_maps[gi].push(m);
                }
            }
            for (gi, gp) in patches_out.into_iter().enumerate() {
                for (pi, patch, is_det) in gp {
                    if is_det {
                        det_raw_patches[gi][pi] = Some(patch);
                    } else {
                        ref_patches[gi][pi].push(patch);
                    }
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp_dir);

    let mut movies = Vec::with_capacity(geoms.len());
    for (gi, g) in geoms.iter().enumerate() {
        // Build median base star map
        let rmaps = &ref_maps[gi];
        if rmaps.is_empty() {
            continue;
        }
        let mut med_map = vec![0.0f32; MAP_SZ * MAP_SZ];
        let mut col = Vec::with_capacity(rmaps.len());
        for i in 0..(MAP_SZ * MAP_SZ) {
            col.clear();
            for m in rmaps {
                col.push(m[i]);
            }
            col.sort_by(|a, b| a.total_cmp(b));
            med_map[i] = col[col.len() / 2];
        }
        let mut sorted_sky = med_map.clone();
        sorted_sky.sort_by(|a, b| a.total_cmp(b));
        let p20 = sorted_sky[(sorted_sky.len() as f64 * 0.20) as usize];
        let p995 =
            sorted_sky[((sorted_sky.len() as f64 * 0.995) as usize).min(sorted_sky.len() - 1)];
        let span_sky = (p995 - p20).max(1e-3);
        let k_sky = 14.0f32;
        let denom_sky = k_sky.asinh();
        let base_u8: Vec<u8> = med_map
            .iter()
            .map(|&v| {
                let n = ((v - p20).max(0.0) / span_sky * k_sky).asinh() / denom_sky;
                (n.clamp(0.0, 1.0) * 255.0).round() as u8
            })
            .collect();

        // Build background-subtracted cycling asteroid patches
        let mut frames = Vec::with_capacity(g.points.len());
        for (pi, pt) in g.points.iter().enumerate() {
            let Some(raw_p) = det_raw_patches[gi][pi].as_ref() else {
                continue;
            };
            let refs = &ref_patches[gi][pi];
            let mut diff_p = vec![0.0f32; PATCH_SZ * PATCH_SZ];
            let mut buf = Vec::with_capacity(refs.len());
            let mut peak_pos = 0.0f32;
            for i in 0..(PATCH_SZ * PATCH_SZ) {
                let bg = if refs.is_empty() {
                    0.0
                } else {
                    buf.clear();
                    for rp in refs {
                        buf.push(rp[i]);
                    }
                    buf.sort_by(|a, b| a.total_cmp(b));
                    buf[buf.len() / 2]
                };
                let d = (raw_p[i] - bg).max(0.0);
                diff_p[i] = d;
                if d > peak_pos {
                    peak_pos = d;
                }
            }
            if peak_pos <= 1e-6 {
                peak_pos = 1.0;
            }
            let k_ast = 8.0f32;
            let denom_ast = k_ast.asinh();
            let patch_u8: Vec<u8> = diff_p
                .iter()
                .map(|&v| {
                    let n = ((v / peak_pos) * k_ast).asinh() / denom_ast;
                    (n.clamp(0.0, 1.0) * 255.0).round() as u8
                })
                .collect();
            let cx = ((pt.x - g.x0) / g.box_px * MAP_SZ as f64) as f32;
            let cy = ((pt.y - g.y0) / g.box_px * MAP_SZ as f64) as f32;
            frames.push(MoverMovieFrame {
                obs_id: pt.obs_id.clone(),
                hours: (pt.hours * 1000.0).round() / 1000.0,
                start_time: pt.start_time.clone(),
                cx: (cx * 10.0).round() / 10.0,
                cy: (cy * 10.0).round() / 10.0,
                snr: (pt.peak_snr as f32 * 10.0).round() / 10.0,
                patch_b64: encode_base64_u8(&patch_u8),
            });
        }
        movies.push(MoverMovieEntry {
            track_id: g.track_id,
            width: MAP_SZ,
            height: MAP_SZ,
            patch_size: PATCH_SZ,
            x0: g.x0 as f32,
            y0: g.y0 as f32,
            box_px: g.box_px as f32,
            arcsec_per_px: ((g.box_px / MAP_SZ as f64) * 0.11 * 1000.0).round() as f32 / 1000.0,
            base_sky_b64: encode_base64_u8(&base_u8),
            frames,
        });
    }

    let store = MoverMoviesStore {
        schema_version: 1,
        movies,
    };
    let n_movies = store.movies.len();
    fs::write(
        ana_dir.join("mover_movies.json"),
        serde_json::to_vec(&store).map_err(io::Error::other)?,
    )?;
    Ok(n_movies)
}

/// Minimum quiet stars required in a 1-mag bin to activate empirical excess-scatter calibration.
pub const MIN_EMPIRICAL_NOISE_BIN_STARS: usize = 15;
/// Upper safety cap on per-bin empirical systematic uncertainty floor (15%).
pub const MAX_EMPIRICAL_SYS_FLOOR_FRAC: f32 = 0.15;

/// Per-magnitude-bin empirical quiet-star photometric uncertainty calibration summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmpiricalNoiseBin {
    pub mag_min: f32,
    pub mag_max: f32,
    pub total_stars: usize,
    pub quiet_stars: usize,
    pub median_formal_err_frac: f32,
    pub median_empirical_rms_frac: f32,
    pub calibrated_sys_floor_frac: f32,
}

/// Computes per-1-mag-bin empirical quiet-star systematic floors from `(med_mag, robust_rms_frac,
/// med_formal_err_frac)` tuples. Uses MAD-clipped quiet bulk (`s_i <= s_med + 2 * MAD_s`, capped
/// at 25%) so underestimated formal errors never suppress quiet-star selection, and never shrinks
/// below `base_floor`.
pub fn compute_empirical_noise_bins(
    samples: &[(f32, f32, f32)],
    base_floor: f32,
) -> Vec<EmpiricalNoiseBin> {
    let mut by_bin: BTreeMap<i32, Vec<(f32, f32)>> = BTreeMap::new();
    for &(mag, rms_frac, formal_frac) in samples {
        if !mag.is_finite()
            || !(5.0..=35.0).contains(&mag)
            || !rms_frac.is_finite()
            || rms_frac < 0.0
            || !formal_frac.is_finite()
            || formal_frac < 0.0
        {
            continue;
        }
        by_bin
            .entry(mag.floor() as i32)
            .or_default()
            .push((rms_frac, formal_frac));
    }

    let mut bins = Vec::new();
    for (b, entries) in by_bin {
        if entries.len() < MIN_EMPIRICAL_NOISE_BIN_STARS {
            continue;
        }
        let mut scatters: Vec<f32> = entries.iter().map(|&(s, _)| s).collect();
        scatters.sort_by(|a, b| a.total_cmp(b));
        let s_med = symmetric_median_f32(&scatters);
        let mut devs: Vec<f32> = scatters.iter().map(|&s| (s - s_med).abs()).collect();
        devs.sort_by(|a, b| a.total_cmp(b));
        let mad_s = 1.4826 * symmetric_median_f32(&devs);
        let quiet_cap = (s_med + 2.0 * mad_s).min(0.25);

        let quiet: Vec<(f32, f32)> = entries
            .iter()
            .copied()
            .filter(|&(s, _)| s <= quiet_cap)
            .collect();
        if quiet.len() < MIN_EMPIRICAL_NOISE_BIN_STARS {
            continue;
        }

        let mut q_rms: Vec<f32> = quiet.iter().map(|&(s, _)| s).collect();
        let mut q_err: Vec<f32> = quiet.iter().map(|&(_, f)| f).collect();
        let mut q_excess: Vec<f32> = quiet
            .iter()
            .map(|&(s, f)| ((s as f64).powi(2) - (f as f64).powi(2)).max(0.0).sqrt() as f32)
            .collect();
        q_rms.sort_by(|a, b| a.total_cmp(b));
        q_err.sort_by(|a, b| a.total_cmp(b));
        q_excess.sort_by(|a, b| a.total_cmp(b));

        let med_emp = symmetric_median_f32(&q_rms);
        let med_formal = symmetric_median_f32(&q_err);
        let med_excess = symmetric_median_f32(&q_excess);
        let cal_raw = med_excess.max(base_floor).min(MAX_EMPIRICAL_SYS_FLOOR_FRAC);
        let round5 = |v: f32| (v * 100_000.0).round() / 100_000.0;

        bins.push(EmpiricalNoiseBin {
            mag_min: b as f32,
            mag_max: (b + 1) as f32,
            total_stars: entries.len(),
            quiet_stars: quiet.len(),
            median_formal_err_frac: round5(med_formal),
            median_empirical_rms_frac: round5(med_emp),
            calibrated_sys_floor_frac: round5(cal_raw),
        });
    }
    bins
}

/// Returns the calibrated fractional systematic floor for `mag`, falling back to `base_floor`
/// when that 1-mag bin had fewer than `MIN_EMPIRICAL_NOISE_BIN_STARS` quiet stars.
#[inline]
pub fn lookup_empirical_sys_floor(bins: &[EmpiricalNoiseBin], mag: f32, base_floor: f32) -> f32 {
    if !mag.is_finite() || bins.is_empty() {
        return base_floor;
    }
    let m_bin = mag.floor();
    for b in bins {
        if (b.mag_min - m_bin).abs() < 0.01 {
            return b.calibrated_sys_floor_frac.max(base_floor);
        }
    }
    base_floor
}

/// Computes empirical quiet-star noise bins directly from loaded epoch records (used by uncached
/// `lookup_object` when `analysis/run_summary.json` is absent so it matches `reanalyze_archive`).
#[allow(clippy::too_many_arguments)]
pub fn compute_empirical_noise_bins_from_epoch_records(
    catalog: &[ArchiveStar],
    epoch_records: &[Vec<RawStarEpoch>],
    zp_scales: &[f32],
    accepted_hours: &[f64],
    master_idx: usize,
    aperture: ApertureChoice,
    pixel_area_sr: f64,
    base_floor: f32,
) -> Vec<EmpiricalNoiseBin> {
    let n_stars = catalog.len();
    let n_epochs = epoch_records.len();
    if n_stars < MIN_EMPIRICAL_NOISE_BIN_STARS || n_epochs < 4 {
        return Vec::new();
    }
    let (visit_groups, n_visit_groups) = assign_visit_groups(accepted_hours);
    let mut fluxes = vec![0.0f32; n_epochs];
    let mut errs = vec![0.0f32; n_epochs];
    let mut cleans = vec![false; n_epochs];
    let mut samples = Vec::with_capacity(n_stars);
    let min_clean = (n_epochs * 3 / 4).max(2);

    for (si, st) in catalog.iter().enumerate() {
        let mut clean_fluxes = Vec::with_capacity(n_epochs);
        for ei in 0..n_epochs {
            let r = epoch_records[ei].get(si).copied().unwrap_or_default();
            let zp = zp_scales.get(ei).copied().unwrap_or(1.0);
            let f = r.flux(aperture) * zp;
            let fe = r.flux_err(aperture) * zp;
            let ok = r.dq_clean(aperture) && f.is_finite() && f > 0.0;
            fluxes[ei] = f;
            errs[ei] = fe;
            cleans[ei] = ok;
            if ok {
                clean_fluxes.push(f);
            }
        }
        if clean_fluxes.len() < min_clean {
            continue;
        }
        clean_fluxes.sort_by(|a, b| a.total_cmp(b));
        let ap_ref = st.ref_flux(aperture);
        let ref_anchor = if ap_ref.is_finite() && ap_ref > 0.0 {
            Some(ap_ref * zp_scales.get(master_idx).copied().unwrap_or(1.0))
        } else if cleans[master_idx] {
            Some(fluxes[master_idx])
        } else {
            None
        };
        let med_f = estimate_robust_baseline_flux_with_visits(
            &fluxes,
            &cleans,
            Some(accepted_hours),
            Some((&visit_groups, n_visit_groups)),
            ref_anchor,
        )
        .unwrap_or_else(|| symmetric_median_f32(&clean_fluxes));
        if !med_f.is_finite() || med_f <= 0.0 {
            continue;
        }
        let med_mag = flux_to_ab_mag(med_f, pixel_area_sr);
        let mut rels: Vec<f32> = (0..n_epochs)
            .filter(|&ei| cleans[ei])
            .map(|ei| fluxes[ei] / med_f)
            .collect();
        let mut ferrs: Vec<f32> = (0..n_epochs)
            .filter(|&ei| cleans[ei] && errs[ei].is_finite() && errs[ei] >= 0.0)
            .map(|ei| errs[ei] / med_f)
            .collect();
        if rels.len() < min_clean || ferrs.is_empty() {
            continue;
        }
        rels.sort_by(|a, b| a.total_cmp(b));
        ferrs.sort_by(|a, b| a.total_cmp(b));
        let med_r = symmetric_median_f32(&rels);
        let mut devs: Vec<f32> = rels.iter().map(|&r| (r - med_r).abs()).collect();
        devs.sort_by(|a, b| a.total_cmp(b));
        let robust_rms = 1.4826 * symmetric_median_f32(&devs);
        let med_formal = symmetric_median_f32(&ferrs);
        samples.push((med_mag, robust_rms, med_formal));
    }
    compute_empirical_noise_bins(&samples, base_floor)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeSeriesSummary {
    pub archive_dir: String,
    pub aperture_used: String,
    pub catalog_digest: String,
    pub snapshot_digest: String,
    pub epochs_processed: usize,
    pub epochs_alignment_rejected: usize,
    #[serde(default)]
    pub dia_epochs_available: usize,
    pub epochs_newly_ingested: usize,
    pub epochs_skipped_duplicate: usize,
    pub time_span_hours: f64,
    pub filter: Option<String>,
    pub detector: Option<String>,
    pub raw_bytes_streamed: u64,
    pub archive_bytes_total: u64,
    pub compression_ratio: f64,
    pub master_stars_monitored: usize,
    pub median_quiet_rms_pct: f64,
    pub variable_candidates_found: usize,
    pub transit_candidates_found: usize,
    pub proof_packets_saved: usize,
    pub elapsed_sec: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub empirical_noise_bins: Vec<EmpiricalNoiseBin>,
    pub epochs: Vec<EpochMeta>,
}

/// Summary of building a canonical master catalog from one reference L2 exposure.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalCatalogReport {
    pub catalog_path: String,
    pub catalog_digest: String,
    pub source_obs_id: String,
    pub input_sha256: String,
    pub filter: Option<String>,
    pub detector: Option<String>,
    pub stars_count: usize,
    pub stars_with_sky_coords: usize,
    pub conversion_megajanskys: Option<f64>,
    pub pixel_area_sr: f64,
}

/// Verification result for one independently replayed exposure.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayEpochResult {
    pub obs_id: String,
    pub input_sha256_match: bool,
    pub exact_payload_match: bool,
    pub scientific_tolerance_pass: bool,
    pub stars_compared: usize,
    pub stars_within_tolerance: usize,
    pub max_rel_flux_diff: f64,
    pub max_centroid_diff_px: f64,
    pub flag_mismatches: usize,
}

/// Complete verification report combining structural validation + independent S3 replay.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyArchiveReport {
    pub archive_dir: String,
    pub structural_valid: bool,
    pub replay_passed: bool,
    pub snapshot_digest: String,
    pub epochs_replayed: usize,
    pub structural_errors: Vec<String>,
    pub replays: Vec<ReplayEpochResult>,
}

/// Builds a canonical, deterministic `catalog.json` from one reference Roman L2 exposure
/// so independent volunteers can extract disjoint epoch slices and merge them seamlessly.
pub fn build_canonical_catalog(
    source: &str,
    out_path: &Path,
    max_stars: usize,
) -> io::Result<CanonicalCatalogReport> {
    let tmp_dir = std::env::temp_dir().join(format!("roman_cat_{}", std::process::id()));
    fs::create_dir_all(&tmp_dir)?;
    let _tmp_guard = TempDirGuard(tmp_dir.clone());
    let mut dl = materialize_source(source, &tmp_dir, 0)?;
    let img = load_science_image(&dl.local_path)?;
    dl.cleanup_now();
    if dl.is_temp {
        let _ = fs::remove_file(&dl.local_path);
    }
    let _ = fs::remove_dir_all(&tmp_dir);

    let (clean, valid, bg_global) = preprocess_l2_frame(&img, false);
    let (mut catalog, _total_detected) = detect_master_catalog(&clean, &img, max_stars);
    let (raw_obs, _) = extract_multi_aperture_epoch(
        &clean,
        &valid,
        img.err.as_deref(),
        img.dq.as_deref(),
        img.width,
        img.height,
        bg_global,
        &catalog,
        Affine2D::identity(),
        None,
        false,
    );
    for (star, r) in catalog.iter_mut().zip(raw_obs.iter()) {
        star.ref_flux_r15 = r.flux_r15;
        star.ref_flux_r25 = r.flux_r25;
        star.ref_flux_r35 = r.flux_r35;
    }

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let is_rcc1 = out_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("rcc1"));
    let out_bytes = if is_rcc1 {
        let (rcc, _) =
            crate::catalog::encode_rcc1(&catalog, crate::catalog::RCC1_DEFAULT_BLOCK_STARS)?;
        rcc
    } else {
        serde_json::to_vec(&catalog).map_err(io::Error::other)?
    };
    let digest = crate::archive::sha256_hex(&out_bytes);
    fs::write(out_path, &out_bytes)?;

    let stars_with_sky_coords = catalog
        .iter()
        .filter(|s| s.ra_deg.is_some() && s.dec_deg.is_some())
        .count();

    Ok(CanonicalCatalogReport {
        catalog_path: out_path.display().to_string(),
        catalog_digest: digest,
        source_obs_id: source_obs_id(source),
        input_sha256: dl.input_sha256.clone(),
        filter: img.filter.clone(),
        detector: img.detector.clone(),
        stars_count: catalog.len(),
        stars_with_sky_coords,
        conversion_megajanskys: img.conversion_megajanskys,
        pixel_area_sr: img.effective_pixel_area_sr(),
    })
}

/// Cached master reference frame + per-star local sky & PSF flux for self-consistent 2D DIA.
type RefFrameCache = (Vec<f32>, Vec<u8>, Vec<f32>, Vec<f32>, usize, usize);
/// Borrowed slice view of a cached master reference frame for `extract_multi_aperture_epoch`.
pub type RefFrameSlice<'a> = (&'a [f32], &'a [u8], &'a [f32], &'a [f32]);

/// Incrementally streams Roman L2 `.asdf` exposures into a persistent `v2` `RomanArchive`.
pub fn ingest_l2_series(
    sources: &[String],
    archive_dir: &Path,
    cfg: &IngestConfig,
) -> io::Result<(Option<TimeSeriesSummary>, Vec<ProofPacket>, usize, usize)> {
    if sources.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Provide at least one L2 `.asdf` exposure URL or local path",
        ));
    }

    let archive = RomanArchive::open_or_create(archive_dir)?;
    let _ = cleanup_archive_scratch(archive_dir);
    let tmp_dir = archive_dir.join(format!("_stream_tmp_{}", std::process::id()));
    fs::create_dir_all(&tmp_dir)?;
    let _tmp_dir_guard = TempDirGuard(tmp_dir.clone());

    let t_start = Instant::now();
    let (mut manifest, mut catalog) = if archive.has_manifest() {
        let m = archive.load_manifest()?;
        let profile = ExtractionProfile::for_version_and_options(
            if m.extraction_profile.is_v5() {
                crate::archive::PROFILE_VERSION_V5
            } else {
                crate::archive::PROFILE_VERSION_V4
            },
            cfg.max_stars,
            cfg.use_dumo,
        );
        let profile_digest = profile.digest();
        let actual_m_digest = m.extraction_profile.digest();
        let is_modern_rce3 =
            m.schema_version >= 2 || m.epochs.iter().any(|e| e.epoch_file.ends_with(".rce3.lz4"));
        if (is_modern_rce3 && m.profile_digest.is_empty())
            || (!m.profile_digest.is_empty()
                && (m.profile_digest != actual_m_digest || m.profile_digest != profile_digest))
        {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Archive extraction profile mismatch or missing profileDigest (existing='{}' [{} cap={} dumo={}] vs requested='{}' [{} cap={} dumo={}]). Match --max-stars/--dumo to the archive or extract into a fresh directory.",
                    m.profile_digest,
                    m.extraction_profile.algorithm_version,
                    m.extraction_profile.max_stars_cap,
                    m.extraction_profile.use_dumo,
                    profile_digest,
                    profile.algorithm_version,
                    profile.max_stars_cap,
                    profile.use_dumo
                ),
            ));
        }
        if m.epochs.iter().any(|e| e.epoch_file.ends_with(".rce2.lz4")) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Archive contains legacy RCE2 epochs incompatible with calibrated RCE3 ingestion; re-extract archive cleanly instead of mixing formats.",
            ));
        }
        let cat = archive.load_catalog()?;
        (m, cat)
    } else {
        let profile = ExtractionProfile::for_options_v5(cfg.max_stars, cfg.use_dumo);
        let profile_digest = profile.digest();
        let mut init_cat = Vec::new();
        let mut init_cat_digest = String::new();
        if let Some(ref cat_path) = cfg.canonical_catalog {
            let (stars, dig) = archive.install_canonical_catalog(cat_path)?;
            init_cat = stars;
            init_cat_digest = dig;
        }
        let m = ArchiveManifest {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            extractor_version: env!("CARGO_PKG_VERSION").to_string(),
            extraction_profile: profile.clone(),
            profile_digest: profile_digest.clone(),
            catalog_digest: init_cat_digest,
            snapshot_digest: String::new(),
            filter: None,
            detector: None,
            ra_v1: None,
            dec_v1: None,
            pixel_scale_arcsec: 0.11,
            pixel_area_sr: (0.11f64 / 3600.0).to_radians().powi(2),
            stamp_size: STAMP_SIZE,
            master_obs_id: String::new(),
            master_stars_count: init_cat.len(),
            total_detected_ref_stars: init_cat.len(),
            stamps_archived: cfg.store_stamps,
            transients_archived: false,
            ref_frame_digest: None,
            master_dia_digest: None,
            ref_diff_bootstrap_obs_ids: None,
            saturated_cores: None,
            raw_bytes_ingested_total: 0,
            archive_bytes_total: 0,
            compression_ratio: 0.0,
            epochs: Vec::new(),
        };
        (m, init_cat)
    };
    let is_v5_profile = manifest.extraction_profile.is_v5();

    let mut seen_obs = manifest.obs_id_set();
    let mut newly_ingested = 0usize;
    let want_stamps_archive =
        cfg.store_stamps && (manifest.epochs.is_empty() || manifest.stamps_archived);
    let mut pending_cand_stamps: Vec<(String, PathBuf)> = Vec::new();
    struct TmpDirGuard(PathBuf);
    impl Drop for TmpDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _tmp_dir_guard = TmpDirGuard(tmp_dir.clone());
    let mut skipped_dup = 0usize;
    let mut consecutive_align_failures = 0usize;
    // Retain ONLY the true master reference frame + its per-star local sky & PSF flux in RAM
    // for self-consistent 2D local Difference Image Analysis AND piggyback RCTD1 transients!
    let mut ref_frame_cache: Option<RefFrameCache> = None;
    let mut ref_diff_cache: Option<crate::transients::RefDiffFrame> = None;
    let mut master_obs_cache: Option<Vec<RawStarEpoch>> = None;
    let mut bootstrap_aligned_frames: Vec<Vec<f32>> = Vec::new();
    let mut bootstrap_aligned_valids: Vec<Vec<u8>> = Vec::new();
    let mut bootstrap_obs_ids: Vec<String> = Vec::new();
    let mut forced_spool = if cfg.forced_new_sources && cfg.run_analysis {
        Some(crate::transients::ForcedSpool::new(
            tmp_dir.join("forced_spool"),
        )?)
    } else {
        None
    };

    // Separate local caches:
    // 1. `_master_dia.rcm1.lz4`: ORIGINAL un-sky-subtracted master frame for bit-identical stellar DIA
    //    across split infill sessions AND STScI replay (NEVER contaminated by median transient ref!).
    // 2. `_ref_diff.rcr1.lz4`: Sky-subtracted median+MAD reference EXCLUSIVELY for `RCTD1` transients,
    //    verified against `manifest.ref_frame_digest`, with persistent `.ref_bootstrap/` across short runs!
    if !manifest.master_obs_id.is_empty() && !catalog.is_empty() {
        // Restore cached master photometry directly from the archive so differential zeropointing
        // in split/infill runs matches single-pass runs bit-for-bit without needing raw `.asdf`!
        if let Some(m_ep) = manifest
            .epochs
            .iter()
            .find(|e| e.obs_id == manifest.master_obs_id)
        {
            if let Ok(m_recs) = archive.load_epoch_records(&m_ep.epoch_file) {
                if m_recs.len() == catalog.len() {
                    master_obs_cache = Some(m_recs);
                }
            }
        }
        // Pin the existing 5-frame bootstrap set BEFORE any new interleaved `--deepen` exposures
        // are appended and sorted chronologically into `manifest.epochs`!
        if manifest.ref_diff_bootstrap_obs_ids.is_none() {
            let existing_others: Vec<String> = manifest
                .epochs
                .iter()
                .filter(|e| e.alignment_accepted && e.obs_id != manifest.master_obs_id)
                .take(4)
                .map(|e| e.obs_id.clone())
                .collect();
            if existing_others.len() == 4
                && manifest
                    .epochs
                    .iter()
                    .any(|e| e.obs_id == manifest.master_obs_id && e.alignment_accepted)
            {
                let mut pinned = Vec::with_capacity(5);
                pinned.push(manifest.master_obs_id.clone());
                pinned.extend(existing_others);
                manifest.ref_diff_bootstrap_obs_ids = Some(pinned);
            }
        }
        if let Some(ref exp_mdia_digest) = manifest.master_dia_digest {
            if let Ok(mdia) =
                crate::transients::MasterDiaRef::load_checked(archive_dir, Some(exp_mdia_digest))
            {
                if mdia.master_obs_id == manifest.master_obs_id
                    && mdia.catalog_digest == manifest.catalog_digest
                    && mdia.ref_local_bgs.len() == catalog.len()
                    && mdia.ref_flux_psf.len() == catalog.len()
                {
                    ref_frame_cache = Some((
                        mdia.clean,
                        mdia.valid,
                        mdia.ref_local_bgs,
                        mdia.ref_flux_psf,
                        mdia.width,
                        mdia.height,
                    ));
                }
            }
        }
        if let Ok(rdf) = crate::transients::RefDiffFrame::load_checked(
            archive_dir,
            manifest.ref_frame_digest.as_deref(),
        ) {
            if rdf.ref_local_bgs.len() == catalog.len() && rdf.ref_flux_psf.len() == catalog.len() {
                if rdf.frames_combined < 5 {
                    let (bf, bv) = crate::transients::load_bootstrap_frames(
                        archive_dir,
                        rdf.width,
                        rdf.height,
                    );
                    let bids = crate::transients::load_bootstrap_obs_ids(archive_dir);
                    bootstrap_aligned_frames = bf;
                    bootstrap_aligned_valids = bv;
                    if bids.len() == bootstrap_aligned_frames.len()
                        && bids.first().map(|s| s.as_str()) == Some(manifest.master_obs_id.as_str())
                    {
                        bootstrap_obs_ids = bids;
                    } else if !bootstrap_aligned_frames.is_empty() {
                        let mut fallback_ids = Vec::with_capacity(bootstrap_aligned_frames.len());
                        fallback_ids.push(manifest.master_obs_id.clone());
                        fallback_ids.extend(
                            manifest
                                .epochs
                                .iter()
                                .filter(|e| {
                                    e.alignment_accepted && e.obs_id != manifest.master_obs_id
                                })
                                .take(bootstrap_aligned_frames.len().saturating_sub(1))
                                .map(|e| e.obs_id.clone()),
                        );
                        bootstrap_obs_ids = fallback_ids;
                    }
                }
                ref_diff_cache = Some(rdf);
            }
        }
        if ref_frame_cache.is_none() || ref_diff_cache.is_none() {
            let raw_master = archive_dir
                .join("raw")
                .join(format!("{}.asdf", manifest.master_obs_id));
            let master_loaded: Option<AsdfScienceImage> = if raw_master.exists() {
                load_science_image(&raw_master).ok()
            } else if let Some(m_ep) = manifest
                .epochs
                .iter()
                .find(|e| e.obs_id == manifest.master_obs_id)
            {
                // Hydrated remote seed (e.g. `batch run --deepen` from `out/blob_cache`) lacks
                // local `_master_dia.rcm1.lz4` / `_ref_diff.rcr1.lz4` caches: stream the master
                // exposure transiently into `tmp_dir` (RAII-deleted immediately) to guarantee
                // 100% bit-identical DIA and `RCTD1` transient parity on appended epochs!
                if let Ok(mut m_dl) = materialize_source(&m_ep.source_uri, &tmp_dir, 9999) {
                    let loaded = load_science_image(&m_dl.local_path).ok();
                    m_dl.cleanup_now();
                    loaded
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(m_img) = master_loaded {
                let (m_clean, m_valid, m_bg) =
                    preprocess_l2_frame(&m_img, manifest.extraction_profile.use_dumo);
                let (m_obs, _) = extract_multi_aperture_epoch(
                    &m_clean,
                    &m_valid,
                    m_img.err.as_deref(),
                    m_img.dq.as_deref(),
                    m_img.width,
                    m_img.height,
                    m_bg,
                    &catalog,
                    Affine2D::identity(),
                    None,
                    false,
                );
                let ref_local_bgs: Vec<f32> = m_obs.iter().map(|r| r.sky_bg).collect();
                let ref_flux_psf: Vec<f32> = m_obs.iter().map(|r| r.flux_psf).collect();
                if ref_frame_cache.is_none() {
                    let mdia = crate::transients::MasterDiaRef {
                        width: m_img.width,
                        height: m_img.height,
                        master_obs_id: manifest.master_obs_id.clone(),
                        catalog_digest: manifest.catalog_digest.clone(),
                        clean: m_clean.clone(),
                        valid: m_valid.clone(),
                        ref_local_bgs: ref_local_bgs.clone(),
                        ref_flux_psf: ref_flux_psf.clone(),
                    };
                    if let Ok(mdig) = mdia.save(archive_dir) {
                        manifest.master_dia_digest = Some(mdig);
                    }
                    ref_frame_cache = Some((
                        m_clean,
                        m_valid,
                        ref_local_bgs.clone(),
                        ref_flux_psf.clone(),
                        m_img.width,
                        m_img.height,
                    ));
                }
                if master_obs_cache.is_none() {
                    master_obs_cache = Some(m_obs);
                }
                if ref_diff_cache.is_none() {
                    let (dumo_clean, dumo_valid, dumo_bg) = preprocess_l2_frame(&m_img, true);
                    let (aligned0, aligned_v0) = crate::transients::warp_frame_to_ref(
                        &dumo_clean,
                        &dumo_valid,
                        m_img.width,
                        m_img.height,
                        dumo_bg,
                        Affine2D::identity(),
                    );
                    // Reconstruct exact 5-frame median `RefDiffFrame` from the seed's pinned
                    // bootstrap epochs when >= 4 accepted non-master epochs already exist!
                    let boot_other_eps: Vec<ArchiveEpochEntry> = if let Some(ref pinned) =
                        manifest.ref_diff_bootstrap_obs_ids
                    {
                        pinned
                            .iter()
                            .skip(1)
                            .filter_map(|id| {
                                manifest
                                    .epochs
                                    .iter()
                                    .find(|e| e.obs_id == *id && e.alignment_accepted)
                                    .cloned()
                            })
                            .collect()
                    } else {
                        manifest
                            .epochs
                            .iter()
                            .filter(|e| e.alignment_accepted && e.obs_id != manifest.master_obs_id)
                            .take(4)
                            .cloned()
                            .collect()
                    };
                    let mut boot_f = vec![aligned0.clone()];
                    let mut boot_v = vec![aligned_v0.clone()];
                    let mut boot_ids = vec![manifest.master_obs_id.clone()];
                    for (bi, bep) in boot_other_eps.iter().enumerate() {
                        if let Ok(mut bdl) =
                            materialize_source(&bep.source_uri, &tmp_dir, 9000 + bi)
                        {
                            if let Ok(bimg) = load_science_image(&bdl.local_path) {
                                if bimg.width == m_img.width && bimg.height == m_img.height {
                                    let (bc, bv, bbg) = preprocess_l2_frame(&bimg, true);
                                    let (bal, bval) = crate::transients::warp_frame_to_ref(
                                        &bc,
                                        &bv,
                                        bimg.width,
                                        bimg.height,
                                        bbg,
                                        bep.affine,
                                    );
                                    boot_f.push(bal);
                                    boot_v.push(bval);
                                    boot_ids.push(bep.obs_id.clone());
                                }
                            }
                            bdl.cleanup_now();
                        }
                    }
                    if boot_f.len() == 5 {
                        let rdf = crate::transients::build_median_ref_diff(
                            m_img.width,
                            m_img.height,
                            &boot_f,
                            &boot_v,
                            ref_local_bgs,
                            ref_flux_psf,
                        );
                        if let Ok(rdig) = rdf.save(archive_dir) {
                            manifest.ref_frame_digest = Some(rdig);
                        }
                        manifest.ref_diff_bootstrap_obs_ids = Some(boot_ids);
                        crate::transients::clear_bootstrap_frames(archive_dir);
                        ref_diff_cache = Some(rdf);
                    } else {
                        for (slot, (bf, bv)) in boot_f.iter().zip(boot_v.iter()).enumerate() {
                            let _ = crate::transients::save_bootstrap_frame(
                                archive_dir,
                                slot,
                                m_img.width,
                                m_img.height,
                                bf,
                                bv,
                            );
                        }
                        let _ = crate::transients::save_bootstrap_obs_ids(archive_dir, &boot_ids);
                        bootstrap_aligned_frames = boot_f;
                        bootstrap_aligned_valids = boot_v;
                        bootstrap_obs_ids = boot_ids;
                        let rdf = crate::transients::build_median_ref_diff(
                            m_img.width,
                            m_img.height,
                            &[aligned0],
                            &[aligned_v0],
                            ref_local_bgs,
                            ref_flux_psf,
                        );
                        if let Ok(rdig) = rdf.save(archive_dir) {
                            manifest.ref_frame_digest = Some(rdig);
                        }
                        ref_diff_cache = Some(rdf);
                    }
                }
            }
        }
    }

    // Bounded parallel S3 prefetcher: overlaps `K` concurrent remote downloads + SHA-256 hashing
    // with multi-core CPU photometry while keeping peak temp disk bounded to `<= K` ASDF frames
    // and preserving exact input-order ingestion + RAII temp cleanup on any error.
    let pending_remote: Vec<(usize, String)> = sources
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            !seen_obs.contains(&source_obs_id(s))
                && (s.starts_with("http://") || s.starts_with("https://"))
        })
        .map(|(i, s)| (i, s.clone()))
        .collect();
    let prefetch_k = configured_prefetch_workers();
    let raw_cache = cfg.raw_cache_dir.clone();
    let stream_in_memory = !cfg.keep_raw && raw_cache.is_none();
    let mut prefetcher = if pending_remote.len() >= 2 && prefetch_k > 1 {
        Some(SourcePrefetcher::start(
            pending_remote,
            tmp_dir.clone(),
            if stream_in_memory {
                prefetch_k.min(3)
            } else {
                prefetch_k
            },
            stream_in_memory,
            raw_cache.clone(),
        ))
    } else {
        None
    };

    for (idx, src) in sources.iter().enumerate() {
        let obs_id = source_obs_id(src);
        if seen_obs.contains(&obs_id) {
            skipped_dup += 1;
            eprintln!(
                "[skip {}/{}] {} (already in archive)",
                idx + 1,
                sources.len(),
                obs_id
            );
            continue;
        }

        let mut dl = if let Some(ref mut pf) = prefetcher {
            if src.starts_with("http://") || src.starts_with("https://") {
                pf.take(idx)?
            } else {
                materialize_source(src, &tmp_dir, idx)?
            }
        } else if let (Some(cache), true) = (&raw_cache, src.starts_with("https://")) {
            materialize_source_cached(src, &tmp_dir, idx, cache)?
        } else if stream_in_memory && (src.starts_with("http://") || src.starts_with("https://")) {
            materialize_source_streaming(src, &tmp_dir, idx)?
        } else {
            materialize_source(src, &tmp_dir, idx)?
        };
        let img = match dl.preloaded_img.take() {
            Some(pre) => pre,
            None => load_science_image(&dl.local_path)?,
        };

        // Immediately reclaim raw `.asdf` storage (~207 MB/frame) BEFORE alignment/extraction
        // so peak disk usage stays bounded to a single frame even across 1,000+ epoch runs!
        if dl.is_temp {
            if cfg.keep_raw {
                let raw_dir = archive_dir.join("raw");
                fs::create_dir_all(&raw_dir)?;
                let dst = raw_dir.join(format!("{obs_id}.asdf"));
                let _ = fs::rename(&dl.local_path, dst);
                dl.is_temp = false;
            } else {
                dl.cleanup_now();
            }
        }

        // Enforce filter/detector compatibility when appending to an existing archive.
        if let (Some(ref mf), Some(ref f)) = (&manifest.filter, &img.filter) {
            if mf != f {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Filter mismatch on {obs_id}: archive={mf} vs exposure={f}"),
                ));
            }
        }
        if let (Some(ref md), Some(ref d)) = (&manifest.detector, &img.detector) {
            if md != d {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Detector mismatch on {obs_id}: archive={md} vs exposure={d}"),
                ));
            }
        }

        let start_str = img.start_time.clone().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Exposure {obs_id} is missing a valid ISO exposure start_time"),
            )
        })?;
        // Compute exact exposure midpoint UTC & integration time for MPC code 289 ADES astrometry
        let (mid_time_opt, exp_time_s, mjd_mid) = {
            let t_s = crate::cutout::parse_iso_seconds(&start_str);
            let t_e = img
                .end_time
                .as_deref()
                .and_then(crate::cutout::parse_iso_seconds);
            if let Some(ref mt) = img.mid_time {
                let tm = crate::cutout::parse_iso_seconds(mt).or(t_s).unwrap_or(0.0);
                let dur = match (t_s, t_e) {
                    (Some(a), Some(b)) if b > a => Some(((b - a) * 1000.0).round() / 1000.0),
                    _ => None,
                };
                (Some(mt.clone()), dur, tm / 86400.0 + 40587.0)
            } else if let (Some(a), Some(b)) = (t_s, t_e) {
                let mid = 0.5 * (a + b);
                (
                    Some(crate::cutout::format_iso_utc_from_seconds(mid)),
                    Some(((b - a).max(0.0) * 1000.0).round() / 1000.0),
                    mid / 86400.0 + 40587.0,
                )
            } else {
                let ts = t_s.unwrap_or(0.0);
                (None, None, ts / 86400.0 + 40587.0)
            }
        };
        let (clean, valid, bg_global) =
            preprocess_l2_frame(&img, manifest.extraction_profile.use_dumo);
        // Always prepare a DATA+DUMO pixel buffer for piggyback difference-image transient &
        // asteroid detection (fast movers are clipped without DUMO per Xu & Liu 2026!).
        let dumo_pair = if manifest.extraction_profile.use_dumo {
            None
        } else {
            Some(preprocess_l2_frame(&img, true))
        };
        let eff_pixel_sr = img.effective_pixel_area_sr();

        let is_master_init = catalog.is_empty();
        let mut detected_in_ref = manifest.total_detected_ref_stars;
        let (affine, align_rms, matched_n, alignment_accepted) = if is_master_init {
            let (cat, total_det) = detect_master_catalog(&clean, &img, cfg.max_stars);
            detected_in_ref = total_det;
            if cat.is_empty() {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Zero valid master stars detected in initial exposure {obs_id}"),
                ));
            }
            // P0 REPLAY FIX: Round-trip the master catalog through RCC1 quantization BEFORE
            // extracting epoch 0 so coordinates & half-precision FWHM match `verify --replay`
            // 100% bit-for-bit on both master and subsequent exposures!
            let _ = archive.save_catalog(&cat)?;
            catalog = archive.load_catalog()?;
            (Affine2D::identity(), 0.0, catalog.len(), true)
        } else {
            let (aff, rms, n_match, ok) = align_epoch_affine(
                &clean,
                img.err.as_deref(),
                img.wcs.as_ref(),
                img.width,
                img.height,
                &catalog,
                &manifest.extraction_profile,
            );
            (aff, rms, n_match, ok)
        };

        let want_stamps =
            cfg.store_stamps && (manifest.epochs.is_empty() || manifest.stamps_archived);
        // Never dump temporary 15x15 stamps for all 100k-250k stars during uncapped deep runs
        // (avoids 70-160 GB temp disk blowup on 648+ epoch sequences).
        let bulk_temp_stamps = cfg.run_analysis && catalog.len() <= 20_000;
        let extract_stamps_now = want_stamps || bulk_temp_stamps;
        let ref_slice = ref_frame_cache
            .as_ref()
            .filter(|(_, _, _, _, rw, rh)| *rw == img.width && *rh == img.height)
            .map(|(rc, rv, rbgs, rpsf, _, _)| {
                (
                    rc.as_slice(),
                    rv.as_slice(),
                    rbgs.as_slice(),
                    rpsf.as_slice(),
                )
            });
        let (mut raw_obs, stamps) = extract_multi_aperture_epoch(
            &clean,
            &valid,
            img.err.as_deref(),
            img.dq.as_deref(),
            img.width,
            img.height,
            bg_global,
            &catalog,
            affine,
            ref_slice,
            extract_stamps_now,
        );

        if is_master_init {
            for (star, r) in catalog.iter_mut().zip(raw_obs.iter_mut()) {
                star.ref_flux_r15 = r.flux_r15;
                star.ref_flux_r25 = r.flux_r25;
                star.ref_flux_r35 = r.flux_r35;
                // On the master reference epoch itself, difference image D = 0 so F_dia == F_psf!
                if r.in_bounds() && r.flux_psf.is_finite() && r.flux_psf > 0.0 {
                    r.flux_dia = r.flux_psf;
                    r.err_dia = r.err_psf;
                    r.flags |= RawStarEpoch::FLAG_HAS_DIA;
                }
            }
            manifest.catalog_digest = archive.save_catalog(&catalog)?;
            // Reload canonical quantized catalog so `ref_flux_*` in RAM also match RCC1 bit-for-bit!
            catalog = archive.load_catalog()?;
            manifest.master_obs_id = obs_id.clone();
            manifest.master_stars_count = catalog.len();
            manifest.total_detected_ref_stars = detected_in_ref;
            manifest.stamps_archived = want_stamps;
            if is_v5_profile {
                manifest.saturated_cores = Some(crate::transients::extract_saturated_cores(
                    &valid,
                    img.dq.as_deref(),
                    img.width,
                    img.height,
                ));
            }
            let ref_local_bgs: Vec<f32> = raw_obs.iter().map(|r| r.sky_bg).collect();
            let ref_flux_psf: Vec<f32> = raw_obs.iter().map(|r| r.flux_psf).collect();
            let (dumo_c, dumo_v, dumo_bg) = match dumo_pair.as_ref() {
                Some((dc, dv, dbg)) => (dc.as_slice(), dv.as_slice(), *dbg),
                None => (clean.as_slice(), valid.as_slice(), bg_global),
            };
            let (aligned0, aligned_v0) = crate::transients::warp_frame_to_ref(
                dumo_c,
                dumo_v,
                img.width,
                img.height,
                dumo_bg,
                Affine2D::identity(),
            );
            let mdia = crate::transients::MasterDiaRef {
                width: img.width,
                height: img.height,
                master_obs_id: obs_id.clone(),
                catalog_digest: manifest.catalog_digest.clone(),
                clean: clean.clone(),
                valid: valid.clone(),
                ref_local_bgs: ref_local_bgs.clone(),
                ref_flux_psf: ref_flux_psf.clone(),
            };
            if let Ok(mdig) = mdia.save(archive_dir) {
                manifest.master_dia_digest = Some(mdig);
            }
            if let Some(ref mut spool) = forced_spool {
                let al_err0 = crate::transients::warp_err_to_ref(
                    img.err.as_deref(),
                    dumo_v,
                    img.width,
                    img.height,
                    Affine2D::identity(),
                );
                spool.write_epoch(
                    &obs_id,
                    img.width,
                    img.height,
                    &aligned0,
                    &al_err0,
                    &aligned_v0,
                )?;
            }
            let _ = crate::transients::save_bootstrap_frame(
                archive_dir,
                0,
                img.width,
                img.height,
                &aligned0,
                &aligned_v0,
            );
            bootstrap_aligned_frames.push(aligned0.clone());
            bootstrap_aligned_valids.push(aligned_v0.clone());
            bootstrap_obs_ids = vec![obs_id.clone()];
            let _ = crate::transients::save_bootstrap_obs_ids(archive_dir, &bootstrap_obs_ids);
            let rdf = crate::transients::build_median_ref_diff(
                img.width,
                img.height,
                &[aligned0],
                &[aligned_v0],
                ref_local_bgs.clone(),
                ref_flux_psf.clone(),
            );
            if let Ok(rdig) = rdf.save(archive_dir) {
                manifest.ref_frame_digest = Some(rdig);
            }
            ref_diff_cache = Some(rdf);
            ref_frame_cache = Some((
                clean.clone(),
                valid.clone(),
                ref_local_bgs,
                ref_flux_psf,
                img.width,
                img.height,
            ));
            master_obs_cache = Some(raw_obs.clone());
        } else if alignment_accepted {
            // Upgrade local `_ref_diff.rcr1.lz4` from 1-frame master to 5-frame aligned median+MAD
            // across single OR split multi-session ingests via persistent `.ref_bootstrap/`!
            let needs_bootstrap = ref_diff_cache.as_ref().is_some_and(|r| {
                r.frames_combined < 5 && r.width == img.width && r.height == img.height
            });
            if needs_bootstrap && bootstrap_aligned_frames.len() < 5 {
                let (dumo_c, dumo_v, dumo_bg) = match dumo_pair.as_ref() {
                    Some((dc, dv, dbg)) => (dc.as_slice(), dv.as_slice(), *dbg),
                    None => (clean.as_slice(), valid.as_slice(), bg_global),
                };
                let (al_f, al_v) = crate::transients::warp_frame_to_ref(
                    dumo_c, dumo_v, img.width, img.height, dumo_bg, affine,
                );
                let slot = bootstrap_aligned_frames.len();
                let _ = crate::transients::save_bootstrap_frame(
                    archive_dir,
                    slot,
                    img.width,
                    img.height,
                    &al_f,
                    &al_v,
                );
                bootstrap_aligned_frames.push(al_f);
                bootstrap_aligned_valids.push(al_v);
                bootstrap_obs_ids.push(obs_id.clone());
                let _ = crate::transients::save_bootstrap_obs_ids(archive_dir, &bootstrap_obs_ids);
                if bootstrap_aligned_frames.len() == 5 {
                    if let Some(prev_rdf) = ref_diff_cache.take() {
                        let med_rdf = crate::transients::build_median_ref_diff(
                            img.width,
                            img.height,
                            &bootstrap_aligned_frames,
                            &bootstrap_aligned_valids,
                            prev_rdf.ref_local_bgs,
                            prev_rdf.ref_flux_psf,
                        );
                        if let Ok(rdig) = med_rdf.save(archive_dir) {
                            manifest.ref_frame_digest = Some(rdig);
                        }
                        if bootstrap_obs_ids.len() == 5 {
                            manifest.ref_diff_bootstrap_obs_ids = Some(bootstrap_obs_ids.clone());
                        }
                        ref_diff_cache = Some(med_rdf);
                    }
                    bootstrap_aligned_frames.clear();
                    bootstrap_aligned_frames.shrink_to_fit();
                    bootstrap_aligned_valids.clear();
                    bootstrap_aligned_valids.shrink_to_fit();
                    bootstrap_obs_ids.clear();
                    crate::transients::clear_bootstrap_frames(archive_dir);
                }
            }
        }
        if manifest.filter.is_none() {
            manifest.filter = img.filter.clone();
        }
        if manifest.detector.is_none() {
            manifest.detector = img.detector.clone();
        }
        if manifest.ra_v1.is_none() {
            manifest.ra_v1 = img.ra_v1;
            manifest.dec_v1 = img.dec_v1;
            manifest.pixel_area_sr = eff_pixel_sr;
            manifest.pixel_scale_arcsec =
                (eff_pixel_sr.sqrt().to_degrees() * 3600.0 * 10000.0).round() / 10000.0;
        }
        if manifest.master_obs_id.is_empty() {
            manifest.master_obs_id = obs_id.clone();
        }

        let (cx_new, cy_new) = affine.apply(2044.0, 2044.0);
        let shift_x = cx_new - 2044.0;
        let shift_y = cy_new - 2044.0;
        let rot_arcsec = affine.b1.atan2(affine.a1).to_degrees() * 3600.0;
        let zp_r25 = if is_master_init {
            1.0
        } else {
            compute_differential_zeropoint(
                &catalog,
                master_obs_cache.as_deref(),
                &raw_obs,
                ApertureChoice::R25,
            )
        };

        let zp_r25_est = (zp_r25 as f64 * 10000.0).round() / 10000.0;
        let zp_scale_canonical = (1.0 / zp_r25_est.max(0.5)) as f32;

        let (epoch_file, payload_sha256, artifact_sha256) =
            archive.save_epoch_records(&obs_id, &raw_obs)?;
        let (stamp_file, stamp_sha256) = if want_stamps {
            let (sf, ss) = archive.save_epoch_stamps(&obs_id, STAMP_SIZE, &stamps)?;
            (Some(sf), Some(ss))
        } else {
            if cfg.run_analysis && !stamps.is_empty() && alignment_accepted {
                let tmp_st_path = tmp_dir.join(format!("_cand_stamps_{obs_id}.bin"));
                let mut raw_bytes = Vec::with_capacity(stamps.len() * STAMP_SIZE * STAMP_SIZE * 4);
                for st in &stamps {
                    for &v in st.iter().take(STAMP_SIZE * STAMP_SIZE) {
                        raw_bytes.extend_from_slice(&v.to_le_bytes());
                    }
                }
                if fs::write(&tmp_st_path, &raw_bytes).is_ok() {
                    pending_cand_stamps.push((obs_id.clone(), tmp_st_path));
                }
            }
            (None, None)
        };

        let (
            transient_file,
            transient_sha256,
            transient_count,
            transient_total_detected,
            transient_min_retained_snr,
            transient_ref_frames,
        ) = if !is_master_init && alignment_accepted {
            if let Some(ref rdf) = ref_diff_cache {
                if rdf.width == img.width && rdf.height == img.height {
                    let (dumo_c, dumo_v, dumo_bg) = match dumo_pair.as_ref() {
                        Some((dc, dv, dbg)) => (dc.as_slice(), dv.as_slice(), *dbg),
                        None => (clean.as_slice(), valid.as_slice(), bg_global),
                    };
                    let (al_f, al_v) = crate::transients::warp_frame_to_ref(
                        dumo_c, dumo_v, img.width, img.height, dumo_bg, affine,
                    );
                    if let Some(ref mut spool) = forced_spool {
                        let al_err = crate::transients::warp_err_to_ref(
                            img.err.as_deref(),
                            dumo_v,
                            img.width,
                            img.height,
                            affine,
                        );
                        spool.write_epoch(&obs_id, img.width, img.height, &al_f, &al_err, &al_v)?;
                    }
                    if is_v5_profile {
                        let res = crate::transients::extract_diff_transients_v5(
                            &al_f,
                            &al_v,
                            rdf,
                            zp_scale_canonical,
                            mjd_mid,
                            affine,
                            img.wcs.as_ref(),
                            &catalog,
                            &manifest.catalog_digest,
                            crate::transients::RCTD1_MAX_DETECTIONS,
                        );
                        let cnt = res.epoch.detections.len();
                        let (tf, tsha) = archive.save_epoch_transients(&obs_id, &res.epoch)?;
                        manifest.transients_archived = true;
                        let ref_mult = if rdf.frames_combined >= 5 { 5 } else { 1 };
                        (
                            Some(tf),
                            Some(tsha),
                            Some(cnt),
                            Some(res.total_detected),
                            res.min_retained_snr,
                            Some(ref_mult),
                        )
                    } else {
                        let rctd = crate::transients::extract_diff_transients(
                            &al_f,
                            &al_v,
                            rdf,
                            zp_scale_canonical,
                            mjd_mid,
                            affine,
                            img.wcs.as_ref(),
                            &catalog,
                            &manifest.catalog_digest,
                        );
                        let cnt = rctd.detections.len();
                        let (tf, tsha) = archive.save_epoch_transients(&obs_id, &rctd)?;
                        manifest.transients_archived = true;
                        (Some(tf), Some(tsha), Some(cnt), None, None, None)
                    }
                } else {
                    (None, None, None, None, None, None)
                }
            } else {
                (None, None, None, None, None, None)
            }
        } else {
            (None, None, None, None, None, None)
        };

        let (ep_median_fwhm_px, ep_sky_rms) = if is_v5_profile {
            (
                estimate_epoch_median_fwhm_px(
                    &clean, &valid, img.width, img.height, &catalog, &raw_obs, affine,
                ),
                estimate_epoch_sky_rms(&raw_obs),
            )
        } else {
            (None, None)
        };

        manifest.raw_bytes_ingested_total += dl.raw_bytes;
        manifest.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: src.clone(),
            start_time: start_str,
            mid_time: mid_time_opt,
            exp_time_s,
            hours_since_start: 0.0,
            filter: img.filter.clone(),
            detector: img.detector.clone(),
            conversion_megajanskys: img.conversion_megajanskys,
            raw_bytes: dl.raw_bytes,
            input_sha256: dl.input_sha256.clone(),
            input_etag: dl.etag.clone(),
            input_version_id: dl.version_id.clone(),
            epoch_file,
            payload_sha256,
            artifact_sha256,
            stamp_file,
            stamp_sha256,
            transient_file,
            transient_sha256,
            transient_count,
            affine,
            shift_x: (shift_x * 1000.0).round() / 1000.0,
            shift_y: (shift_y * 1000.0).round() / 1000.0,
            rotation_arcsec: (rot_arcsec * 100.0).round() / 100.0,
            align_rms_px: (align_rms * 1000.0).round() / 1000.0,
            matched_align_stars: matched_n,
            alignment_accepted,
            global_sky_bg: bg_global,
            zeropoint_r25_est: zp_r25_est,
            spacecraft_pos_km: if is_v5_profile {
                img.spacecraft_xyz_km
            } else {
                None
            },
            spacecraft_vel_kms: if is_v5_profile {
                img.spacecraft_vxyz_kms
            } else {
                None
            },
            ephemeris_reference_frame: if is_v5_profile {
                img.ephemeris_reference_frame.clone()
            } else {
                None
            },
            ephemeris_time: if is_v5_profile {
                img.ephemeris_time.clone()
            } else {
                None
            },
            ephemeris_type: if is_v5_profile {
                img.ephemeris_type.clone()
            } else {
                None
            },
            median_fwhm_px: ep_median_fwhm_px,
            sky_rms: ep_sky_rms,
            transient_total_detected,
            transient_min_retained_snr,
            transient_ref_frames,
        });
        normalize_epoch_chronology(&mut manifest);
        archive.save_manifest(&mut manifest)?;
        crate::tsdb::invalidate_rcts1(&archive);
        crate::tsdb::invalidate_rcts2(&archive);
        seen_obs.insert(obs_id.clone());
        newly_ingested += 1;

        eprintln!(
            "[ingest {}/{}] {} | shift=({:+.2},{:+.2})px rot={:+.1}\" rms={:.3}px ({} stars, {}) | zp={:.4}",
            idx + 1,
            sources.len(),
            obs_id,
            shift_x,
            shift_y,
            rot_arcsec,
            align_rms,
            matched_n,
            if alignment_accepted { "OK" } else { "REJECTED" },
            zp_r25
        );

        if alignment_accepted {
            consecutive_align_failures = 0;
        } else {
            consecutive_align_failures += 1;
            if consecutive_align_failures >= 5 && idx + 1 < sources.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Aborting ingest after {consecutive_align_failures} consecutive alignment rejections (latest: {obs_id}, matched={matched_n}, rms={align_rms:.3}px). Exposures likely belong to a different sky pointing or roll angle; ingest separate visits into distinct archives."
                    ),
                ));
            }
        }
    }

    let accepted_count = manifest
        .epochs
        .iter()
        .filter(|e| e.alignment_accepted)
        .count();
    if !cfg.run_analysis || accepted_count < 2 {
        return Ok((None, Vec::new(), newly_ingested, skipped_dup));
    }
    let prev_new_sources: Option<crate::transients::NewSourceSearchReport> =
        if cfg.forced_new_sources {
            fs::read(archive.analysis_dir().join("new_sources.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
        } else {
            None
        };
    let needs_forced_backfill = cfg.forced_new_sources
        && match prev_new_sources.as_ref() {
            None => manifest.transients_archived,
            Some(ns) => ns.transients.iter().any(|tr| {
                tr.forced_light_curve.len() < accepted_count
                    || tr.forced_light_curve.iter().any(|pt| {
                        !pt.valid && pt.photometry_source == "local_advisory_forced_r25_unavailable"
                    })
            }),
        };

    if newly_ingested == 0
        && !needs_forced_backfill
        && archive.analysis_dir().join("run_summary.json").exists()
    {
        let prev_bytes = fs::read(archive.analysis_dir().join("run_summary.json"))?;
        if let Ok(mut prev) = serde_json::from_slice::<TimeSeriesSummary>(&prev_bytes) {
            prev.epochs_newly_ingested = 0;
            prev.epochs_skipped_duplicate = skipped_dup;
            prev.elapsed_sec = (t_start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
            return Ok((Some(prev), Vec::new(), 0, skipped_dup));
        }
    }

    let (mut summary, mut packets) = reanalyze_archive(&archive, &cfg.reanalyze)?;

    // Persist neighbor-stripped 15x15 per-epoch Roman pixel frames ONLY for the flagged
    // candidate/variable stars (updating existing infill candidates too!) so every candidate
    // gets a real looping pixel video without bloating shards with quiet-star cutouts!
    if !want_stamps_archive && !pending_cand_stamps.is_empty() && !packets.is_empty() {
        let mut store = load_candidate_stamp_store(&archive).unwrap_or(CandidateStampStore {
            schema_version: 1,
            stamp_size: STAMP_SIZE,
            stars: BTreeMap::new(),
        });
        store.schema_version = 1;
        store.stamp_size = STAMP_SIZE;

        let mut target_ids: BTreeSet<usize> = packets.iter().map(|p| p.star_id).collect();
        // Also capture stamps for top qualifying variable candidates (`all_candidates.json`)
        // so future zero-rescan detector upgrades retain real 15x15 Roman pixel frames even
        // when candidate rankings shift offline!
        if let Ok(all_bytes) = fs::read(archive.analysis_dir().join("all_candidates.json")) {
            if let Ok(all_cands) =
                serde_json::from_slice::<Vec<QualifyingCandidateEntry>>(&all_bytes)
            {
                for cand in all_cands.iter().take(CANDIDATE_STAMP_BUFFER) {
                    target_ids.insert(cand.star_id);
                }
            }
        }
        for &existing_id in store.stars.keys() {
            target_ids.insert(existing_id);
        }
        let id_to_idx: HashMap<usize, usize> = catalog
            .iter()
            .enumerate()
            .filter(|(_, s)| target_ids.contains(&s.id))
            .map(|(i, s)| (s.id, i))
            .collect();
        let n_st = STAMP_SIZE * STAMP_SIZE;
        let bytes_per_star = n_st * 4;
        let mut updated_any = false;
        for (obs_id, tmp_st_path) in &pending_cand_stamps {
            if let Ok(raw_buf) = fs::read(tmp_st_path) {
                for (&star_id, &si) in &id_to_idx {
                    let off = si * bytes_per_star;
                    if off + bytes_per_star <= raw_buf.len() {
                        let mut raw_stamp = Vec::with_capacity(n_st);
                        for k in 0..n_st {
                            let p = off + k * 4;
                            raw_stamp.push(f32::from_le_bytes([
                                raw_buf[p],
                                raw_buf[p + 1],
                                raw_buf[p + 2],
                                raw_buf[p + 3],
                            ]));
                        }
                        let iso = isolate_stamp_radial(&raw_stamp, STAMP_SIZE);
                        store
                            .stars
                            .entry(star_id)
                            .or_default()
                            .insert(obs_id.clone(), iso);
                        updated_any = true;
                    }
                }
            }
        }
        if updated_any {
            fs::create_dir_all(archive.analysis_dir())?;
            fs::write(
                archive.analysis_dir().join("candidate_stamps.json"),
                serde_json::to_vec(&store).map_err(io::Error::other)?,
            )?;
            // Refresh proof packets offline (~20 ms) so `stampRef/Min/Max/Diff` & `epochStamps`
            // immediately reflect the newly captured isolated pixel frames!
            let (refreshed_sum, refreshed_pkts) = reanalyze_archive(&archive, &cfg.reanalyze)?;
            summary = refreshed_sum;
            packets = refreshed_pkts;
        }
    }

    if let Some(ref spool) = forced_spool {
        let mut backfill_idx = 0usize;
        let master_obs = manifest.master_obs_id.clone();
        spool.populate_new_sources_report_with_history(
            &archive,
            prev_new_sources.as_ref(),
            |ep, targets| {
                let raw_local = archive_dir.join("raw").join(format!("{}.asdf", ep.obs_id));
                let loaded_img = if raw_local.exists() {
                    let bytes = match fs::read(&raw_local) {
                        Ok(b) => b,
                        Err(_) => return Ok(None),
                    };
                    if !ep.input_sha256.is_empty() {
                        let got_sha = crate::archive::sha256_hex(&bytes);
                        if got_sha != ep.input_sha256 {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!(
                                    "Forced photometry backfill SHA-256 mismatch for {}: expected {}, got {}",
                                    ep.obs_id, ep.input_sha256, got_sha
                                ),
                            ));
                        }
                    }
                    match load_science_image(&raw_local) {
                        Ok(im) => im,
                        Err(_) => return Ok(None),
                    }
                } else {
                    backfill_idx += 1;
                    let mut dl = match materialize_source(
                        &ep.source_uri,
                        &tmp_dir,
                        50_000 + backfill_idx,
                    ) {
                        Ok(d) => d,
                        Err(_) => return Ok(None),
                    };
                    if !ep.input_sha256.is_empty() && dl.input_sha256 != ep.input_sha256 {
                        let got_sha = dl.input_sha256.clone();
                        dl.cleanup_now();
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "Forced photometry backfill SHA-256 mismatch for {}: expected {}, got {}",
                                ep.obs_id, ep.input_sha256, got_sha
                            ),
                        ));
                    }
                    let img_res = load_science_image(&dl.local_path).ok();
                    dl.cleanup_now();
                    match img_res {
                        Some(im) => im,
                        None => return Ok(None),
                    }
                };
                let (dumo_c, dumo_v, dumo_bg) = preprocess_l2_frame(&loaded_img, true);
                let aff = if ep.obs_id == master_obs {
                    Affine2D::identity()
                } else {
                    ep.affine
                };
                let (al_f, al_v) = crate::transients::warp_frame_to_ref(
                    &dumo_c,
                    &dumo_v,
                    loaded_img.width,
                    loaded_img.height,
                    dumo_bg,
                    aff,
                );
                let al_err = crate::transients::warp_err_to_ref(
                    loaded_img.err.as_deref(),
                    &dumo_v,
                    loaded_img.width,
                    loaded_img.height,
                    aff,
                );
                let mid = ep.mid_time.clone().unwrap_or_else(|| ep.start_time.clone());
                let zps = if ep.zeropoint_r25_est.is_finite() && ep.zeropoint_r25_est > 0.1 {
                    1.0 / ep.zeropoint_r25_est
                } else {
                    1.0
                };
                let mut out = Vec::with_capacity(targets.len());
                for &(ti, xr, yr) in targets {
                    out.push((
                        ti,
                        crate::transients::ForcedSpool::measure_in_memory_point(
                            &ep.obs_id,
                            loaded_img.width,
                            loaded_img.height,
                            &al_f,
                            &al_err,
                            &al_v,
                            xr,
                            yr,
                            zps,
                            mid.clone(),
                            ep.hours_since_start,
                        ),
                    ));
                }
                Ok(Some(out))
            },
        )?;
    }
    drop(forced_spool);

    summary.epochs_newly_ingested = newly_ingested;
    summary.epochs_skipped_duplicate = skipped_dup;
    summary.elapsed_sec = (t_start.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    fs::write(
        archive.analysis_dir().join("run_summary.json"),
        serde_json::to_string_pretty(&summary).unwrap(),
    )?;

    Ok((Some(summary), packets, newly_ingested, skipped_dup))
}

/// Independently verifies an archive: runs strict structural/digest validation AND
/// optionally replays `replay_count` deterministically challenged exposures directly from
/// STScI S3, checking both exact SHA-256 parity and scientific tolerance bounds.
pub fn verify_archive_with_replay(
    archive: &RomanArchive,
    replay_count: usize,
) -> io::Result<VerifyArchiveReport> {
    let val = archive.validate()?;
    let manifest = archive.load_manifest()?;
    let catalog = archive.load_catalog()?;

    if !val.valid || replay_count == 0 || manifest.epochs.is_empty() {
        return Ok(VerifyArchiveReport {
            archive_dir: archive.root().display().to_string(),
            structural_valid: val.valid,
            replay_passed: val.valid,
            snapshot_digest: manifest.snapshot_digest,
            epochs_replayed: 0,
            structural_errors: val.errors,
            replays: Vec::new(),
        });
    }

    // Post-commitment challenge selection derived deterministically from `snapshot_digest`
    // over CANONICALLY sorted epochs so reordering `manifest.epochs` can NEVER steer `--replay`!
    let mut indices: Vec<usize> = (0..manifest.epochs.len()).collect();
    indices.sort_unstable_by(|&a, &b| {
        let ea = &manifest.epochs[a];
        let eb = &manifest.epochs[b];
        ea.obs_id
            .cmp(&eb.obs_id)
            .then(ea.input_sha256.cmp(&eb.input_sha256))
            .then(ea.payload_sha256.cmp(&eb.payload_sha256))
    });
    let seed_u64 = u64::from_str_radix(
        &manifest.snapshot_digest[..manifest.snapshot_digest.len().min(16)],
        16,
    )
    .unwrap_or(0x5EED_CAFE);
    let mut state = seed_u64;
    for i in (1..indices.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = (state as usize) % (i + 1);
        indices.swap(i, j);
    }
    let chosen: Vec<usize> = indices
        .into_iter()
        .take(replay_count.min(manifest.epochs.len()))
        .collect();

    let _ = cleanup_archive_scratch(archive.root());
    let tmp_dir = std::env::temp_dir().join(format!("roman_verify_{}", std::process::id()));
    fs::create_dir_all(&tmp_dir)?;
    let _tmp_dir_guard = TempDirGuard(tmp_dir.clone());

    let mut replays = Vec::with_capacity(chosen.len());
    let mut all_pass = true;
    let cand_stamp_store = load_candidate_stamp_store(archive);

    // Load master reference frame once if any chosen non-master epoch recorded genuine DIA (`FLAG_HAS_DIA`)
    // OR archived `RCTD1` transients, so scientific replay authenticates `flux_psf`, `flux_dia`, AND `RCTD1`!
    let mut replay_ref_cache: Option<RefFrameCache> = None;
    let mut replay_master_obs: Option<Vec<RawStarEpoch>> = None;
    let mut replay_ref_diff_1: Option<crate::transients::RefDiffFrame> = None;
    let mut replay_ref_diff_5: Option<crate::transients::RefDiffFrame> = None;
    let is_v5_manifest = manifest.extraction_profile.is_v5() || manifest.has_v5_enrichments();
    let needs_transient_replay = chosen
        .iter()
        .any(|&ei| manifest.epochs[ei].transient_file.is_some());
    let needs_master_ref = is_v5_manifest
        || needs_transient_replay
        || chosen.iter().any(|&ei| {
            let ep = &manifest.epochs[ei];
            ep.obs_id != manifest.master_obs_id
                && archive
                    .load_epoch_records(&ep.epoch_file)
                    .map(|recs| recs.iter().any(|r| r.has_dia()))
                    .unwrap_or(false)
        });
    let mut master_cores_verified = !is_v5_manifest;
    if needs_master_ref {
        if let Some(m_ep) = manifest
            .epochs
            .iter()
            .find(|e| e.obs_id == manifest.master_obs_id)
        {
            if let Ok(m_dl) = materialize_source(&m_ep.source_uri, &tmp_dir, 9999) {
                if let Ok(m_img) = load_science_image(&m_dl.local_path) {
                    let (mc, mv, mbg) =
                        preprocess_l2_frame(&m_img, manifest.extraction_profile.use_dumo);
                    if is_v5_manifest {
                        let exp_cores = crate::transients::extract_saturated_cores(
                            &mv,
                            m_img.dq.as_deref(),
                            m_img.width,
                            m_img.height,
                        );
                        if manifest.saturated_cores.as_deref() == Some(exp_cores.as_slice()) {
                            master_cores_verified = true;
                        } else {
                            all_pass = false;
                        }
                    }
                    let (m_obs, _) = extract_multi_aperture_epoch(
                        &mc,
                        &mv,
                        m_img.err.as_deref(),
                        m_img.dq.as_deref(),
                        m_img.width,
                        m_img.height,
                        mbg,
                        &catalog,
                        Affine2D::identity(),
                        None,
                        false,
                    );
                    let rbgs: Vec<f32> = m_obs.iter().map(|r| r.sky_bg).collect();
                    let rpsf: Vec<f32> = m_obs.iter().map(|r| r.flux_psf).collect();
                    if needs_transient_replay {
                        let (dmc, dmv, dmbg) = preprocess_l2_frame(&m_img, true);
                        let (al0, av0) = crate::transients::warp_frame_to_ref(
                            &dmc,
                            &dmv,
                            m_img.width,
                            m_img.height,
                            dmbg,
                            Affine2D::identity(),
                        );
                        replay_ref_diff_1 = Some(crate::transients::build_median_ref_diff(
                            m_img.width,
                            m_img.height,
                            std::slice::from_ref(&al0),
                            std::slice::from_ref(&av0),
                            rbgs.clone(),
                            rpsf.clone(),
                        ));
                        let mut boot_f = vec![al0];
                        let mut boot_v = vec![av0];
                        let accepted_others: Vec<_> =
                            if let Some(ref pinned) = manifest.ref_diff_bootstrap_obs_ids {
                                if pinned.len() == 5 && pinned[0] == manifest.master_obs_id {
                                    pinned
                                        .iter()
                                        .skip(1)
                                        .filter_map(|id| {
                                            manifest
                                                .epochs
                                                .iter()
                                                .find(|e| e.obs_id == *id && e.alignment_accepted)
                                        })
                                        .collect()
                                } else {
                                    Vec::new()
                                }
                            } else {
                                manifest
                                    .epochs
                                    .iter()
                                    .filter(|e| {
                                        e.alignment_accepted && e.obs_id != manifest.master_obs_id
                                    })
                                    .take(4)
                                    .collect()
                            };
                        if accepted_others.len() == 4 {
                            for (bi, bep) in accepted_others.iter().enumerate() {
                                if let Ok(mut bdl) =
                                    materialize_source(&bep.source_uri, &tmp_dir, 9000 + bi)
                                {
                                    if let Ok(bimg) = load_science_image(&bdl.local_path) {
                                        if bimg.width == m_img.width && bimg.height == m_img.height
                                        {
                                            let (bc, bv, bbg) = preprocess_l2_frame(&bimg, true);
                                            let (bal, bval) = crate::transients::warp_frame_to_ref(
                                                &bc,
                                                &bv,
                                                bimg.width,
                                                bimg.height,
                                                bbg,
                                                bep.affine,
                                            );
                                            boot_f.push(bal);
                                            boot_v.push(bval);
                                        }
                                    }
                                    bdl.cleanup_now();
                                }
                            }
                            if boot_f.len() == 5 {
                                replay_ref_diff_5 = Some(crate::transients::build_median_ref_diff(
                                    m_img.width,
                                    m_img.height,
                                    &boot_f,
                                    &boot_v,
                                    rbgs.clone(),
                                    rpsf.clone(),
                                ));
                            }
                        }
                    }
                    replay_ref_cache = Some((mc, mv, rbgs, rpsf, m_img.width, m_img.height));
                    replay_master_obs = Some(m_obs);
                }
                if m_dl.is_temp {
                    let _ = fs::remove_file(&m_dl.local_path);
                }
            }
        }
    }

    for (ri, ei) in chosen.into_iter().enumerate() {
        let ep = &manifest.epochs[ei];
        let submitted = archive.load_epoch_records(&ep.epoch_file)?;

        let mut dl = materialize_source(&ep.source_uri, &tmp_dir, ri)?;
        let img = load_science_image(&dl.local_path)?;
        dl.cleanup_now();

        let input_sha256_match = ep.input_sha256.is_empty() || dl.input_sha256 == ep.input_sha256;
        let (clean, valid, bg_global) =
            preprocess_l2_frame(&img, manifest.extraction_profile.use_dumo);
        let is_master = ep.obs_id == manifest.master_obs_id;
        let (affine, _, _, align_accepted) = if is_master {
            (Affine2D::identity(), 0.0, catalog.len(), true)
        } else {
            align_epoch_affine(
                &clean,
                img.err.as_deref(),
                img.wcs.as_ref(),
                img.width,
                img.height,
                &catalog,
                &manifest.extraction_profile,
            )
        };
        let alignment_ok = align_accepted == ep.alignment_accepted;
        let sub_has_dia = submitted.iter().any(|r| r.has_dia());
        let ref_slice = if !is_master && sub_has_dia {
            replay_ref_cache
                .as_ref()
                .filter(|(_, _, _, _, rw, rh)| *rw == img.width && *rh == img.height)
                .map(|(rc, rv, rbgs, rpsf, _, _)| {
                    (
                        rc.as_slice(),
                        rv.as_slice(),
                        rbgs.as_slice(),
                        rpsf.as_slice(),
                    )
                })
        } else {
            None
        };
        let expected_cand_stamps: Vec<(usize, &[f32])> = cand_stamp_store
            .as_ref()
            .map(|store| {
                store
                    .stars
                    .iter()
                    .filter_map(|(&sid, by_obs)| {
                        by_obs.get(&ep.obs_id).map(|pix| (sid, pix.as_slice()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let want_stamps = !expected_cand_stamps.is_empty();
        let (mut replayed, replayed_stamps) = extract_multi_aperture_epoch(
            &clean,
            &valid,
            img.err.as_deref(),
            img.dq.as_deref(),
            img.width,
            img.height,
            bg_global,
            &catalog,
            affine,
            ref_slice,
            want_stamps,
        );
        if is_master {
            for r in &mut replayed {
                if r.in_bounds() && r.flux_psf.is_finite() && r.flux_psf > 0.0 {
                    r.flux_dia = r.flux_psf;
                    r.err_dia = r.err_psf;
                    r.flags |= RawStarEpoch::FLAG_HAS_DIA;
                }
            }
        }

        // Independently authenticate contributor-supplied isolated candidate pixel stamps
        // (`analysis/candidate_stamps.json`) directly against the replayed STScI pixels!
        let mut candidate_stamps_ok = true;
        if want_stamps {
            let expected_len = STAMP_SIZE * STAMP_SIZE;
            let id_to_idx: HashMap<usize, usize> =
                catalog.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
            for (sid, submitted_iso) in &expected_cand_stamps {
                let Some(raw_replayed) =
                    id_to_idx.get(sid).and_then(|&idx| replayed_stamps.get(idx))
                else {
                    candidate_stamps_ok = false;
                    break;
                };
                if submitted_iso.len() != expected_len || raw_replayed.len() != expected_len {
                    candidate_stamps_ok = false;
                    break;
                }
                let expected_iso = isolate_stamp_radial(raw_replayed, STAMP_SIZE);
                for (&sub_v, &exp_v) in submitted_iso.iter().zip(expected_iso.iter()) {
                    let tol = (0.05_f32).max(0.02 * exp_v.abs());
                    if !sub_v.is_finite() || (sub_v - exp_v).abs() > tol {
                        candidate_stamps_ok = false;
                        break;
                    }
                }
                if !candidate_stamps_ok {
                    break;
                }
            }
        }

        let replayed_sha = crate::archive::hash_raw_records(&replayed);
        let exact_payload_match =
            !ep.payload_sha256.is_empty() && replayed_sha == ep.payload_sha256;

        let mut within = 0usize;
        let mut max_rel = 0.0f64;
        let mut max_cent = 0.0f64;
        let mut flag_mismatches = 0usize;

        for (s, r) in submitted.iter().zip(replayed.iter()) {
            if s.flags != r.flags {
                flag_mismatches += 1;
            }
            let check_flux = |sf: f32, rf: f32, se: f32| -> (bool, f64) {
                let f_diff = (sf - rf).abs() as f64;
                let f_ref = rf.abs() as f64;
                let sig_ref = se.abs() as f64;
                let tol = (1e-4_f64).max(1e-3 * f_ref).max(0.05 * sig_ref);
                (f_diff <= tol, f_diff / f_ref.max(1e-4))
            };
            let (ok_r25, rel_r25) = check_flux(s.flux_r25, r.flux_r25, r.err_r25);
            let (ok_psf, rel_psf) = if s.has_psf_dia() {
                check_flux(s.flux_psf, r.flux_psf, r.err_psf)
            } else {
                (true, 0.0)
            };
            let (ok_dia, rel_dia) = if s.has_dia() {
                check_flux(s.flux_dia, r.flux_dia, r.err_dia)
            } else {
                (true, 0.0)
            };
            let rel = rel_r25.max(rel_psf).max(rel_dia);
            if rel > max_rel {
                max_rel = rel;
            }
            let c_diff = ((s.dx_px - r.dx_px) as f64).hypot((s.dy_px - r.dy_px) as f64);
            if c_diff > max_cent {
                max_cent = c_diff;
            }
            if ok_r25 && ok_psf && ok_dia && c_diff <= 0.01 && s.flags == r.flags {
                within += 1;
            }
        }

        // Phase 2 (`roman-l2-v5` / `ROMAN-SNAPSHOT-V4`): strictly authenticate ephemeris,
        // seeing (`median_fwhm_px`), `sky_rms`, and master `saturated_cores` against replayed STScI!
        let is_v5_replay = is_v5_manifest;
        let mut v5_telemetry_ok = !is_v5_replay || master_cores_verified;
        if is_v5_replay {
            let check_vec3 = |sub: Option<[f64; 3]>, exp: Option<[f64; 3]>, tol: f64| -> bool {
                match (sub, exp) {
                    (None, None) => true,
                    (Some(a), Some(b)) => (0..3).all(|k| (a[k] - b[k]).abs() <= tol),
                    _ => false,
                }
            };
            if !check_vec3(ep.spacecraft_pos_km, img.spacecraft_xyz_km, 1e-2)
                || !check_vec3(ep.spacecraft_vel_kms, img.spacecraft_vxyz_kms, 1e-5)
                || ep.ephemeris_reference_frame != img.ephemeris_reference_frame
                || ep.ephemeris_time != img.ephemeris_time
                || ep.ephemeris_type != img.ephemeris_type
            {
                v5_telemetry_ok = false;
            }
            // Authenticate epoch affine transform and integration time directly against replayed ASDF!
            let affine_ok = (ep.affine.a0 - affine.a0).abs() <= 0.05
                && (ep.affine.b0 - affine.b0).abs() <= 0.05
                && (ep.affine.a1 - affine.a1).abs() <= 1e-4
                && (ep.affine.a2 - affine.a2).abs() <= 1e-4
                && (ep.affine.b1 - affine.b1).abs() <= 1e-4
                && (ep.affine.b2 - affine.b2).abs() <= 1e-4;
            let replayed_start_for_exp =
                img.start_time.as_deref().unwrap_or(ep.start_time.as_str());
            let exp_dur = {
                let t_s = crate::cutout::parse_iso_seconds(replayed_start_for_exp);
                let t_e = img
                    .end_time
                    .as_deref()
                    .and_then(crate::cutout::parse_iso_seconds);
                if img.mid_time.is_some() {
                    match (t_s, t_e) {
                        (Some(a), Some(b)) if b > a => Some(((b - a) * 1000.0).round() / 1000.0),
                        _ => None,
                    }
                } else if let (Some(a), Some(b)) = (t_s, t_e) {
                    Some(((b - a).max(0.0) * 1000.0).round() / 1000.0)
                } else {
                    None
                }
            };
            let exp_time_ok = match (ep.exp_time_s, exp_dur) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() <= 1e-6,
                _ => false,
            };
            if !affine_ok || !exp_time_ok {
                v5_telemetry_ok = false;
            }
            let exp_fwhm = estimate_epoch_median_fwhm_px(
                &clean, &valid, img.width, img.height, &catalog, &replayed, affine,
            );
            let exp_sky_rms = estimate_epoch_sky_rms(&replayed);
            let fwhm_ok = match (ep.median_fwhm_px, exp_fwhm) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() <= 0.05,
                _ => false,
            };
            let sky_ok = match (ep.sky_rms, exp_sky_rms) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() <= (1e-3f32).max(0.02 * b.abs()),
                _ => false,
            };
            if !fwhm_ok || !sky_ok {
                v5_telemetry_ok = false;
            }
            if is_master {
                let exp_cores = crate::transients::extract_saturated_cores(
                    &valid,
                    img.dq.as_deref(),
                    img.width,
                    img.height,
                );
                if manifest.saturated_cores.as_deref() != Some(exp_cores.as_slice()) {
                    v5_telemetry_ok = false;
                }
            }
        }

        // Independently authenticate archived `RCTD1` transient detections against replayed raw
        // STScI pixels, exposure midpoint UTC, catalog digest prefix, and GWCS sky coordinates!
        let mut transients_ok =
            !(is_v5_replay && !is_master && ep.alignment_accepted && ep.transient_file.is_none());
        if let Some(ref tf) = ep.transient_file {
            match archive.load_epoch_transients(tf) {
                Err(_) => transients_ok = false,
                Ok(sub_rctd) => {
                    let mut exp_pref = [0u8; 16];
                    let cb = manifest.catalog_digest.as_bytes();
                    let clen = cb.len().min(16);
                    exp_pref[..clen].copy_from_slice(&cb[..clen]);
                    if sub_rctd.catalog_digest_prefix != exp_pref {
                        transients_ok = false;
                    }
                    let replayed_start = img
                        .start_time
                        .clone()
                        .unwrap_or_else(|| ep.start_time.clone());
                    let exp_mjd_opt = if let Some(ref mt) = img.mid_time {
                        crate::cutout::parse_iso_seconds(mt).map(|s| s / 86400.0 + 40587.0)
                    } else if let (Some(a), Some(b)) = (
                        crate::cutout::parse_iso_seconds(&replayed_start),
                        img.end_time
                            .as_deref()
                            .and_then(crate::cutout::parse_iso_seconds),
                    ) {
                        Some(0.5 * (a + b) / 86400.0 + 40587.0)
                    } else {
                        crate::cutout::parse_iso_seconds(&replayed_start)
                            .map(|s| (s + 0.5 * ep.exp_time_s.unwrap_or(0.0)) / 86400.0 + 40587.0)
                    };
                    if let Some(exp_mjd) = exp_mjd_opt {
                        if (sub_rctd.mjd_mid - exp_mjd).abs() * 86400.0 > 10.0 {
                            transients_ok = false;
                        }
                    }
                    if transients_ok && (is_v5_replay || !sub_rctd.detections.is_empty()) {
                        let (dumo_c, dumo_v, dumo_bg) = preprocess_l2_frame(&img, true);
                        let (al_f, al_v) = crate::transients::warp_frame_to_ref(
                            &dumo_c, &dumo_v, img.width, img.height, dumo_bg, affine,
                        );
                        let zp_r25_exact = compute_differential_zeropoint(
                            &catalog,
                            replay_master_obs.as_deref(),
                            &replayed,
                            ApertureChoice::R25,
                        );
                        if replay_master_obs.is_some()
                            && (!ep.zeropoint_r25_est.is_finite()
                                || (ep.zeropoint_r25_est - zp_r25_exact as f64).abs() > 0.05)
                        {
                            transients_ok = false;
                        }
                        let zp_scale_est = (1.0 / ep.zeropoint_r25_est.max(0.5)) as f32;
                        let zp_scale_exact = 1.0 / zp_r25_exact.max(0.5);
                        let exp_mjd = exp_mjd_opt.unwrap_or(sub_rctd.mjd_mid);
                        // Independently reconstruct full `RCTD1` detections (positions, fluxes,
                        // SNRs, and GWCS sky coordinates derived strictly from replayed `img.wcs`!)
                        // Uncapped `usize::MAX` prevents borderline #2000/#2001 SNR ties from
                        // falsely evicting a genuine archived detection across architectures.
                        let check_against_ref = |rdf: &crate::transients::RefDiffFrame,
                                                 zp_scale: f32|
                         -> bool {
                            if rdf.width != img.width || rdf.height != img.height {
                                return false;
                            }
                            let (recon, recon_total, recon_min_snr) = if is_v5_replay {
                                let res = crate::transients::extract_diff_transients_v5(
                                    &al_f,
                                    &al_v,
                                    rdf,
                                    zp_scale,
                                    exp_mjd,
                                    affine,
                                    img.wcs.as_ref(),
                                    &catalog,
                                    &manifest.catalog_digest,
                                    crate::transients::RCTD1_MAX_DETECTIONS,
                                );
                                (res.epoch, Some(res.total_detected), res.min_retained_snr)
                            } else {
                                let ep_r = crate::transients::extract_diff_transients_with_limit(
                                    &al_f,
                                    &al_v,
                                    rdf,
                                    zp_scale,
                                    exp_mjd,
                                    affine,
                                    img.wcs.as_ref(),
                                    &catalog,
                                    &manifest.catalog_digest,
                                    usize::MAX,
                                );
                                (ep_r, None, None)
                            };
                            if is_v5_replay {
                                // Authenticate RCTD1 noise & photometric scaling telemetry!
                                let sigma_tol = (0.02f32).max(0.03 * recon.sky_sigma.abs());
                                let pt_tol = (0.02f32).max(0.03 * recon.p_t.abs());
                                if !sub_rctd.sky_sigma.is_finite()
                                    || !sub_rctd.p_t.is_finite()
                                    || (sub_rctd.sky_sigma - recon.sky_sigma).abs() > sigma_tol
                                    || (sub_rctd.p_t - recon.p_t).abs() > pt_tol
                                {
                                    return false;
                                }
                                // Complete bounded detection count & completeness telemetry checks
                                if ep.transient_count != Some(sub_rctd.detections.len()) {
                                    return false;
                                }
                                if let Some(rtot) = recon_total {
                                    let tot_tol = (rtot / 100).max(2);
                                    if ep
                                        .transient_total_detected
                                        .is_none_or(|st| st.abs_diff(rtot) > tot_tol)
                                    {
                                        return false;
                                    }
                                    let exp_cnt = rtot.min(crate::transients::RCTD1_MAX_DETECTIONS);
                                    if sub_rctd.detections.len().abs_diff(exp_cnt) > tot_tol {
                                        return false;
                                    }
                                }
                                if sub_rctd.detections.is_empty() {
                                    if ep.transient_min_retained_snr.is_some() {
                                        return false;
                                    }
                                } else {
                                    let last_snr = sub_rctd.detections.last().unwrap().snr;
                                    let min_snr_ok =
                                        match (ep.transient_min_retained_snr, recon_min_snr) {
                                            (Some(a), Some(b)) => {
                                                (a - last_snr).abs() <= 0.05
                                                    && (a - b).abs() <= (0.5f32).max(0.10 * b.abs())
                                            }
                                            _ => false,
                                        };
                                    if !min_snr_ok {
                                        return false;
                                    }
                                }
                            }
                            let mut recon_matched = vec![false; recon.detections.len()];
                            for det in &sub_rctd.detections {
                                // Derive WCS availability strictly from the replayed exposure!
                                let det_has_wcs =
                                    (det.flags & crate::transients::TRANSIENT_FLAG_HAS_WCS) != 0;
                                match img.wcs.as_ref() {
                                    Some(w_k) => {
                                        if !det_has_wcs {
                                            return false;
                                        }
                                        let (dx_det, dy_det) =
                                            affine.apply(det.x_ref as f64, det.y_ref as f64);
                                        let (era, edec) = w_k.pixel_to_sky(dx_det, dy_det);
                                        let sep = crate::registry::angular_sep_arcsec(
                                            det.ra_deg,
                                            det.dec_deg,
                                            era,
                                            edec,
                                        );
                                        if !sep.is_finite() || sep > 0.25 {
                                            return false;
                                        }
                                    }
                                    None => {
                                        if det_has_wcs || det.ra_deg != 0.0 || det.dec_deg != 0.0 {
                                            return false;
                                        }
                                    }
                                }
                                // Match submitted detection against independently reconstructed
                                // detection: verify position, flux, SNR, ref_flux, morphology,
                                // dipole ratio, AND all discovery-relevant flags!
                                let disc_flag_mask = crate::transients::TRANSIENT_FLAG_BLANK_SKY
                                    | crate::transients::TRANSIENT_FLAG_NEAR_EXTENDED
                                    | crate::transients::TRANSIENT_FLAG_HAS_WCS;
                                let matched_idx =
                                    recon.detections.iter().enumerate().position(|(ri, rdet)| {
                                        if is_v5_replay && recon_matched[ri] {
                                            return false;
                                        }
                                        let dist =
                                            (rdet.x_ref - det.x_ref).hypot(rdet.y_ref - det.y_ref);
                                        let flux_tol = (5.0f32).max(0.20 * rdet.flux.abs());
                                        let snr_tol = (1.5f32).max(0.20 * rdet.snr.abs());
                                        let ref_tol = (5.0f32).max(0.25 * rdet.ref_flux.abs());
                                        let rdet_dip_q = crate::archive::f16_bits_to_f32(
                                            crate::archive::f32_to_f16_bits(rdet.neg_dipole_ratio),
                                        );
                                        let rdet_sep_q = crate::archive::f16_bits_to_f32(
                                            crate::archive::f32_to_f16_bits(
                                                rdet.nearest_star_sep_px,
                                            ),
                                        );
                                        dist <= 0.75
                                            && (det.flux - rdet.flux).abs() <= flux_tol
                                            && (det.snr - rdet.snr).abs() <= snr_tol
                                            && (det.ref_flux - rdet.ref_flux).abs() <= ref_tol
                                            && (det.flags & disc_flag_mask)
                                                == (rdet.flags & disc_flag_mask)
                                            && (det.neg_dipole_ratio < 0.35) == (rdet_dip_q < 0.35)
                                            && (det.neg_dipole_ratio - rdet_dip_q).abs() <= 0.02
                                            && (det.peak_conc - rdet.peak_conc).abs() <= 0.05
                                            && (det.nearest_star_sep_px - rdet_sep_q).abs() <= 1.0
                                    });
                                let Some(ri) = matched_idx else {
                                    return false;
                                };
                                recon_matched[ri] = true;
                                if is_v5_replay {
                                    let rdet = &recon.detections[ri];
                                    let sub_has_st = (det.flags
                                        & crate::transients::TRANSIENT_FLAG_HAS_STAMP)
                                        != 0;
                                    let rec_has_st = (rdet.flags
                                        & crate::transients::TRANSIENT_FLAG_HAS_STAMP)
                                        != 0;
                                    if sub_has_st != rec_has_st {
                                        return false;
                                    }
                                    if sub_has_st {
                                        if det.stamp_9x9.len() != 81 || rdet.stamp_9x9.len() != 81 {
                                            return false;
                                        }
                                        for (&sv, &rv) in
                                            det.stamp_9x9.iter().zip(rdet.stamp_9x9.iter())
                                        {
                                            let sv_bits = crate::archive::f32_to_f16_bits(sv);
                                            let rv_bits = crate::archive::f32_to_f16_bits(rv);
                                            let rv_q = crate::archive::f16_bits_to_f32(rv_bits);
                                            // Strict binary16 quantization check: allow at most 1-2
                                            // binary16 ULPs (~0.1%) for cross-CPU FMA rounding,
                                            // rejecting any deliberate pixel alteration!
                                            let f16_step = (rv_q.abs() / 512.0).max(1e-4);
                                            if !sv.is_finite()
                                                || (sv_bits != rv_bits
                                                    && (sv - rv_q).abs() > f16_step)
                                            {
                                                return false;
                                            }
                                        }
                                    }
                                }
                            }
                            if is_v5_replay {
                                // Prevent selective omission:
                                // - Untruncated (`recon_total <= RCTD1_MAX_DETECTIONS`): EVERY
                                //   reconstructed detection `>= 6.5σ` MUST be present!
                                // - Truncated (`recon_total > RCTD1_MAX_DETECTIONS`): every
                                //   reconstructed detection above `min_retained_snr + 1.0` MUST be present!
                                let is_truncated = recon_total
                                    .is_some_and(|rt| rt > crate::transients::RCTD1_MAX_DETECTIONS);
                                let floor_snr = if is_truncated {
                                    recon_min_snr.unwrap_or(6.0) + 1.0
                                } else {
                                    6.5
                                };
                                for (ri, rdet) in recon.detections.iter().enumerate() {
                                    if !recon_matched[ri] && rdet.snr >= floor_snr {
                                        return false;
                                    }
                                }
                            }
                            true
                        };
                        if transients_ok {
                            let ok_for_ref = |rdf_opt: Option<&crate::transients::RefDiffFrame>| {
                                rdf_opt.is_some_and(|rdf| {
                                    check_against_ref(rdf, zp_scale_est)
                                        || ((zp_scale_exact - zp_scale_est).abs() > 1e-7
                                            && check_against_ref(rdf, zp_scale_exact))
                                })
                            };
                            if is_v5_replay {
                                // Independently derive expected reference-frame provenance from
                                // `refDiffBootstrapObsIds` AND verify against that exact reference!
                                let exp_rf = manifest.expected_v5_transient_ref_frames(&ep.obs_id);
                                if ep.transient_ref_frames != Some(exp_rf) {
                                    transients_ok = false;
                                } else {
                                    match exp_rf {
                                        5 => {
                                            if !ok_for_ref(replay_ref_diff_5.as_ref()) {
                                                transients_ok = false;
                                            }
                                        }
                                        1 => {
                                            if !ok_for_ref(replay_ref_diff_1.as_ref()) {
                                                transients_ok = false;
                                            }
                                        }
                                        _ => {
                                            transients_ok = false;
                                        }
                                    }
                                }
                            } else {
                                let ok5 = ok_for_ref(replay_ref_diff_5.as_ref());
                                let ok1 = ok_for_ref(replay_ref_diff_1.as_ref());
                                if !ok5 && !ok1 {
                                    transients_ok = false;
                                }
                            }
                        }
                    }
                }
            }
        }

        let frac_ok = within as f64 / submitted.len().max(1) as f64;
        let scientific_tolerance_pass = input_sha256_match
            && alignment_ok
            && candidate_stamps_ok
            && v5_telemetry_ok
            && transients_ok
            && (exact_payload_match
                || (frac_ok >= 0.999 && flag_mismatches <= submitted.len() / 1000));
        if !scientific_tolerance_pass {
            all_pass = false;
        }

        replays.push(ReplayEpochResult {
            obs_id: ep.obs_id.clone(),
            input_sha256_match,
            exact_payload_match,
            scientific_tolerance_pass,
            stars_compared: submitted.len(),
            stars_within_tolerance: within,
            max_rel_flux_diff: (max_rel * 1e6).round() / 1e6,
            max_centroid_diff_px: (max_cent * 1e5).round() / 1e5,
            flag_mismatches,
        });
    }

    let _ = fs::remove_dir_all(&tmp_dir);

    Ok(VerifyArchiveReport {
        archive_dir: archive.root().display().to_string(),
        structural_valid: val.valid,
        replay_passed: all_pass,
        snapshot_digest: manifest.snapshot_digest,
        epochs_replayed: replays.len(),
        structural_errors: val.errors,
        replays,
    })
}

/// Cadence-aware leave-one-out single-epoch outlier detector shared across Pass 2 pre-screening,
/// Pass 4 `reanalyze_archive`, and `benchmark_archive`.
///
/// Over short cadences (`n_good < 100`, e.g. 35-ep Bulge), a 1-frame outlier leaves a quiet star
/// (`l1o_chi2_red < 1.8`) with `second_abs_z < 3.0`. Over long cadences (`n_good >= 100`, e.g.
/// 648-ep LMC), Gaussian white noise routinely produces 1–2 random `3.0–3.6σ` points, so we scale
/// the threshold by the extreme-value expectation `sqrt(2 ln N)` and also flag extreme single-frame
/// spikes/dropouts (`max_abs_z >= 8.0`) whose runner-up is both `< 4.5σ` and `< 25%` of the peak.
fn is_pure_single_epoch_z(
    n_good: usize,
    l1o_chi2_red: f64,
    max_abs_z: f64,
    second_abs_z: f64,
) -> bool {
    if n_good < 6 || !l1o_chi2_red.is_finite() || l1o_chi2_red >= 1.8 {
        return false;
    }
    let z_thr = if n_good >= 100 {
        (2.0 * (n_good as f64).ln()).sqrt().max(3.5)
    } else {
        3.0
    };
    second_abs_z < z_thr
        || (max_abs_z >= 8.0 && second_abs_z < 4.5 && second_abs_z < max_abs_z * 0.25)
}

/// Checks whether a sorted list of clean-epoch indices contains at least one temporally coherent
/// pair (`b - a <= 2` clean epochs) on long cadences (`n_good >= 60`). On short cadences
/// (`n_good < 60`), any `>= 2` participating epochs pass so sparse 35-ep eclipses stay intact.
fn has_coherent_epoch_pair(clean_idxs: &[usize], n_good: usize) -> bool {
    if clean_idxs.len() < 2 {
        return false;
    }
    if n_good < 60 {
        return true;
    }
    clean_idxs
        .windows(2)
        .any(|w| w[1].saturating_sub(w[0]) <= 2)
}

/// Runs differential zeropointing, variability vetting, all-star BLS screening,
/// blended Paczyński microlensing fitting, and Proof Packet generation completely offline
/// from a condensed `RomanArchive` (strictly excluding `dq_clean == false` and alignment-rejected epochs!).
pub fn reanalyze_archive(
    archive: &RomanArchive,
    cfg: &ReanalyzeConfig,
) -> io::Result<(TimeSeriesSummary, Vec<ProofPacket>)> {
    let t0 = Instant::now();
    let mut manifest = archive.load_manifest()?;
    let catalog = archive.load_catalog()?;

    normalize_epoch_chronology(&mut manifest);
    let accepted_entries: Vec<&ArchiveEpochEntry> = manifest
        .epochs
        .iter()
        .filter(|e| e.alignment_accepted)
        .collect();
    let epochs_alignment_rejected = manifest.epochs.len() - accepted_entries.len();

    if accepted_entries.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Archive at {} has only {} alignment-accepted epoch(s); at least 2 are required",
                archive.root().display(),
                accepted_entries.len()
            ),
        ));
    }

    let n_epochs = accepted_entries.len();
    let n_stars = catalog.len();

    let mut epoch_metas: Vec<EpochMeta> = Vec::with_capacity(n_epochs);
    let mut zp_scales: Vec<f32> = Vec::with_capacity(n_epochs);
    let ref_epoch_idx: Option<usize> = accepted_entries
        .iter()
        .position(|ep| ep.obs_id == manifest.master_obs_id);
    let master_idx = ref_epoch_idx.unwrap_or(0);

    // Memory-bounded streaming strategy:
    // - Small shards (`n_stars * n_epochs <= 4_000_000`, e.g., 10k x 35 = 350k): keep epochs in RAM
    //   for instant single-pass analysis (~100 MB peak).
    // - Deep uncapped archives (`n_stars * n_epochs > 4_000_000`, e.g., 226k x 795): stream epoch
    //   files in 4,096-star blocks so peak RAM stays under ~250 MB on 16 GiB laptops/Mac Minis!
    let keep_all_epochs_in_ram = n_stars.saturating_mul(n_epochs) <= 4_000_000;
    let mut loaded_epochs: Vec<Vec<RawStarEpoch>> = Vec::new();
    let master_recs_owned: Vec<RawStarEpoch>;

    if keep_all_epochs_in_ram {
        loaded_epochs.reserve(n_epochs);
        for ep in &accepted_entries {
            let recs = archive.load_epoch_records(&ep.epoch_file)?;
            if recs.len() != n_stars {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Epoch {} star count {} != catalog size {}",
                        ep.obs_id,
                        recs.len(),
                        n_stars
                    ),
                ));
            }
            loaded_epochs.push(recs);
        }
        master_recs_owned = Vec::new();
    } else {
        master_recs_owned = archive.load_epoch_records(&accepted_entries[master_idx].epoch_file)?;
        if master_recs_owned.len() != n_stars {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Master epoch {} star count {} != catalog size {}",
                    accepted_entries[master_idx].obs_id,
                    master_recs_owned.len(),
                    n_stars
                ),
            ));
        }
    }

    // Pass 1: Compute identical-estimator differential zeropoints (and optional 2D spatial
    // zeropoint planes when `cfg.detrend` is active) once per epoch, and track genuine DIA coverage.
    let mut zp_planes: Vec<crate::detrend::SpatialZeropointPlane> = Vec::with_capacity(n_epochs);
    let mut dia_epochs_available = 0usize;
    for (ei, ep) in accepted_entries.iter().enumerate() {
        let (zp, plane, ep_has_dia) = if ei == master_idx {
            let has_dia = if keep_all_epochs_in_ram {
                loaded_epochs[ei].iter().any(|r| r.has_dia())
            } else {
                master_recs_owned.iter().any(|r| r.has_dia())
            };
            (
                1.0,
                crate::detrend::SpatialZeropointPlane::default(),
                has_dia,
            )
        } else if keep_all_epochs_in_ram {
            let has_dia = loaded_epochs[ei].iter().any(|r| r.has_dia());
            let z = compute_differential_zeropoint(
                &catalog,
                Some(&loaded_epochs[master_idx]),
                &loaded_epochs[ei],
                cfg.aperture,
            );
            let pl = if cfg.detrend {
                crate::detrend::SpatialZeropointPlane::fit(
                    &catalog,
                    Some(&loaded_epochs[master_idx]),
                    &loaded_epochs[ei],
                    cfg.aperture,
                )
            } else {
                crate::detrend::SpatialZeropointPlane {
                    c0: z as f64,
                    c1: 0.0,
                    c2: 0.0,
                    stars_used: 0,
                }
            };
            (z, pl, has_dia)
        } else {
            let recs = archive.load_epoch_records(&ep.epoch_file)?;
            if recs.len() != n_stars {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Epoch {} star count {} != catalog size {}",
                        ep.obs_id,
                        recs.len(),
                        n_stars
                    ),
                ));
            }
            let has_dia = recs.iter().any(|r| r.has_dia());
            let z = compute_differential_zeropoint(
                &catalog,
                Some(&master_recs_owned),
                &recs,
                cfg.aperture,
            );
            let pl = if cfg.detrend {
                crate::detrend::SpatialZeropointPlane::fit(
                    &catalog,
                    Some(&master_recs_owned),
                    &recs,
                    cfg.aperture,
                )
            } else {
                crate::detrend::SpatialZeropointPlane {
                    c0: z as f64,
                    c1: 0.0,
                    c2: 0.0,
                    stars_used: 0,
                }
            };
            (z, pl, has_dia)
        };
        if ep_has_dia {
            dia_epochs_available += 1;
        }
        zp_scales.push(zp);
        zp_planes.push(plane);

        epoch_metas.push(EpochMeta {
            epoch_idx: ei,
            source_uri: ep.source_uri.clone(),
            obs_id: ep.obs_id.clone(),
            start_time: ep.start_time.clone(),
            hours_since_start: ep.hours_since_start,
            filter: ep.filter.clone(),
            raw_bytes: ep.raw_bytes,
            shift_x: ep.shift_x,
            shift_y: ep.shift_y,
            rotation_arcsec: ep.rotation_arcsec,
            align_rms_px: ep.align_rms_px,
            zeropoint_scale: (zp as f64 * 10000.0).round() / 10000.0,
            matched_align_stars: ep.matched_align_stars,
        });
    }
    drop(master_recs_owned);

    // P1.4 FIX: Fail closed when `--aperture dia` is requested on an archive lacking genuine
    // difference-image photometry (e.g., incremental runs where `raw/<master>.asdf` was purged).
    if cfg.aperture == ApertureChoice::Dia && dia_epochs_available < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Archive {} has only {dia_epochs_available} epoch(s) with genuine DIA photometry (at least 2 required for --aperture dia). Re-ingest in a single multi-epoch session or retain the master frame with --keep-raw.",
                archive.root().display()
            ),
        ));
    }

    let hours_vec: Vec<f64> = epoch_metas.iter().map(|e| e.hours_since_start).collect();

    #[derive(Clone)]
    struct StarScore {
        si: usize,
        chi2_red: f32,
        eta: f32,
        amp_mag: f32,
        max_dip_sig: f32,
        max_spike_sig: f32,
        bls_screen_snr: f32,
        bls_screen_depth: f32,
        bright_screen_snr: f32,
        med_f: f32,
        med_mag: f32,
        min_ep: usize,
        max_ep: usize,
    }

    let mut star_scores: Vec<StarScore> = Vec::new();
    let accepted_hours: Vec<f64> = accepted_entries
        .iter()
        .map(|e| e.hours_since_start)
        .collect();
    let (epoch_visit_groups, n_visit_groups) = assign_visit_groups(&accepted_hours);
    let mut median_fluxes = vec![0.0f32; n_stars];
    let mut median_mags = vec![25.0f32; n_stars];
    let mut star_var_chi2 = vec![-1.0f32; n_stars];
    let mut star_max_spike_sig = vec![0.0f32; n_stars];
    let mut all_rms_pct: Vec<f64> = Vec::with_capacity(n_stars);
    let mut quiet_rms_pct: Vec<f64> = Vec::with_capacity(n_stars);
    let mut transit_candidates_found = 0usize;

    let mut epoch_clean_cnt = vec![0usize; n_epochs];
    let mut epoch_dip_cnt = vec![0usize; n_epochs];
    let mut epoch_dip2pct_cnt = vec![0usize; n_epochs];
    let mut epoch_spike_cnt = vec![0usize; n_epochs];
    let mut epoch_spike2pct_cnt = vec![0usize; n_epochs];
    let mut epoch_dip_fracs: Vec<Vec<f64>> = vec![Vec::new(); n_epochs];
    let mut epoch_spike_fracs: Vec<Vec<f64>> = vec![Vec::new(); n_epochs];

    // Pass 2: High-speed star-major RCTS2 read path (when packed, valid, and aperture error
    // column is preserved by RCTS2 — R15/R35 lack separate error columns in RCTS2 and stream
    // raw RCE3 epoch files so empirical noise calibration & screening use exact aperture errors).
    let rcts2_supports_aperture = matches!(
        cfg.aperture,
        ApertureChoice::R25 | ApertureChoice::Psf | ApertureChoice::Dia
    );
    let mut rcts2_reader = if !keep_all_epochs_in_ram
        && rcts2_supports_aperture
        && crate::tsdb::rcts2_matches_manifest(archive, &manifest)
    {
        crate::tsdb::Rcts2Reader::open(&archive.root().join("timeseries.rcts2")).ok()
    } else {
        None
    };

    // Dynamically size streaming blocks to ~1.4 GB of float buffers (`160M` star-epochs) so deep
    // uncapped 648-epoch LMC archives (~240k stars) load in 1–2 streaming passes instead of 10–59
    // redundant full-archive LZ4 disk reads, while staying well within 16 GiB RAM (and freeing
    // `blk_*` immediately before Pass 3).
    let dynamic_block_stars: usize = (160_000_000usize / n_epochs.max(1)).clamp(4_096, 300_000);
    let mut blk_flux: Vec<Vec<f32>> = Vec::new();
    let mut blk_err: Vec<Vec<f32>> = Vec::new();
    let mut blk_clean: Vec<Vec<bool>> = Vec::new();
    let mut loaded_block: Option<(usize, usize)> = None;
    let block_ranges: Vec<(usize, usize, Option<usize>)> = if let Some(ref rdr) = rcts2_reader {
        (0..rdr.block_count)
            .map(|bi| {
                let s0 = bi * rdr.stars_per_block;
                let s1 = (s0 + rdr.stars_per_block).min(n_stars);
                (s0, s1, Some(bi))
            })
            .collect()
    } else {
        let block_size = if keep_all_epochs_in_ram {
            n_stars.max(1)
        } else {
            dynamic_block_stars
        };
        (0..n_stars)
            .step_by(block_size)
            .map(|s0| (s0, (s0 + block_size).min(n_stars), None))
            .collect()
    };

    // Pass 1a (`det-v10`): Empirical quiet-star photometric uncertainty calibration per 1-mag bin.
    // Measures actual epoch-to-epoch MAD scatter of quiet stars in each magnitude bin and inflates
    // underestimated formal error floors before variability screening and template fitting (strictly
    // offline on archived RCE3 records; zero rescan and never shrinks below `cfg.sys_floor_frac`).
    // When `cfg.detrend` is active (`n_epochs >= 10`), also trains a 4-mode `SysRemBasis` from up
    // to 512 quiet high-SNR reference stars on the first loaded block and applies it BEFORE both
    // empirical noise calibration and Pass 2 screening so correlated detector jitter/ramps never
    // inflate the noise floor above shallow microlensing/transit regimes!
    let mut early_sysrem_basis: Option<crate::detrend::SysRemBasis> = None;
    let empirical_noise_bins: Vec<EmpiricalNoiseBin> =
        if n_stars >= MIN_EMPIRICAL_NOISE_BIN_STARS && n_epochs >= 4 {
            let mut noise_samples: Vec<(f32, f32, f32)> = Vec::with_capacity(n_stars);
            let min_clean_pre = (n_epochs * 3 / 4).max(2);
            for &(block_start, block_end, rcts2_bi) in &block_ranges {
                let b_len = block_end - block_start;
                blk_flux.clear();
                blk_err.clear();
                blk_clean.clear();
                blk_flux.resize_with(b_len, || vec![0.0f32; n_epochs]);
                blk_err.resize_with(b_len, || vec![0.0f32; n_epochs]);
                blk_clean.resize_with(b_len, || vec![false; n_epochs]);

                if let (Some(bi), Some(ref mut rdr)) = (rcts2_bi, rcts2_reader.as_mut()) {
                    let (_s0, stars_pts) = rdr.read_block(bi)?;
                    for (bi_loc, pts) in stars_pts.iter().enumerate() {
                        let st = &catalog[block_start + bi_loc];
                        for (ei, pt) in pts.iter().enumerate() {
                            let zp = if cfg.detrend {
                                zp_planes[ei].eval(st.x_ref, st.y_ref)
                            } else {
                                zp_scales[ei]
                            };
                            blk_flux[bi_loc][ei] = pt.flux(cfg.aperture) * zp;
                            blk_err[bi_loc][ei] = pt.err(cfg.aperture) * zp;
                            blk_clean[bi_loc][ei] = pt.dq_clean(cfg.aperture);
                        }
                    }
                } else {
                    for (ei, ep) in accepted_entries.iter().enumerate() {
                        let zp_scalar = zp_scales[ei];
                        let plane = zp_planes[ei];
                        let recs_guard;
                        let recs: &[RawStarEpoch] = if keep_all_epochs_in_ram {
                            &loaded_epochs[ei]
                        } else {
                            recs_guard = archive.load_epoch_records(&ep.epoch_file)?;
                            &recs_guard
                        };
                        for (bi_loc, r) in recs[block_start..block_end].iter().enumerate() {
                            let zp = if cfg.detrend {
                                let st = &catalog[block_start + bi_loc];
                                plane.eval(st.x_ref, st.y_ref)
                            } else {
                                zp_scalar
                            };
                            blk_flux[bi_loc][ei] = r.flux(cfg.aperture) * zp;
                            blk_err[bi_loc][ei] = r.flux_err(cfg.aperture) * zp;
                            blk_clean[bi_loc][ei] = r.dq_clean(cfg.aperture);
                        }
                    }
                }

                loaded_block = Some((block_start, block_end));

                // Train early SysRem basis once on the first block when `--detrend` is on.
                // Strictly require spike-free quiet reference stars (`max_rel_dev <= 3.5 * mad_rms`)
                // so a genuine transit or microlensing star can NEVER contaminate the SysRem basis!
                if cfg.detrend && n_epochs >= 10 && early_sysrem_basis.is_none() {
                    let mut cand_refs: Vec<(f32, usize, f32)> = Vec::new();
                    for bi in 0..b_len {
                        let st = &catalog[block_start + bi];
                        if st.is_extended || st.ref_snr < 35.0 {
                            continue;
                        }
                        let mut clean_f: Vec<f32> = (0..n_epochs)
                            .filter(|&ei| {
                                blk_clean[bi][ei]
                                    && blk_flux[bi][ei].is_finite()
                                    && blk_flux[bi][ei] > 0.0
                            })
                            .map(|ei| blk_flux[bi][ei])
                            .collect();
                        if clean_f.len() < min_clean_pre {
                            continue;
                        }
                        clean_f.sort_by(|a, b| a.total_cmp(b));
                        let mf = symmetric_median_f32(&clean_f);
                        if !mf.is_finite() || mf <= 0.0 {
                            continue;
                        }
                        let mut devs: Vec<f32> =
                            clean_f.iter().map(|&v| (v / mf - 1.0).abs()).collect();
                        devs.sort_by(|a, b| a.total_cmp(b));
                        let mad_rms = 1.4826 * symmetric_median_f32(&devs);
                        let max_dev = devs.last().copied().unwrap_or(1.0);
                        let max_allowed_dev = (mad_rms * 3.5).clamp(0.004, 0.12);
                        if mad_rms.is_finite() && mad_rms <= 0.06 && max_dev <= max_allowed_dev {
                            cand_refs.push((mad_rms, bi, mf));
                        }
                    }
                    // Deterministic quietest-first selection (up to 512 spike-free reference stars).
                    cand_refs.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    let take_n = cand_refs.len().min(512);
                    if take_n >= 25 {
                        let mut ref_rels = Vec::with_capacity(take_n);
                        let mut ref_errs = Vec::with_capacity(take_n);
                        let mut ref_cleans = Vec::with_capacity(take_n);
                        let sys_f = cfg.sys_floor_frac;
                        for &(_, bi, mf) in cand_refs.iter().take(take_n) {
                            let se = mf * sys_f;
                            ref_rels.push(
                                blk_flux[bi]
                                    .iter()
                                    .map(|&f| if mf > 0.0 { f / mf } else { 1.0 })
                                    .collect(),
                            );
                            ref_errs.push(
                                blk_err[bi]
                                    .iter()
                                    .map(|&e| ((e * e + se * se).sqrt() / mf.max(1e-6)).max(0.001))
                                    .collect(),
                            );
                            ref_cleans.push(blk_clean[bi].clone());
                        }
                        let n_modes = if take_n >= 100 { 4 } else { 2 };
                        let basis = crate::detrend::SysRemBasis::fit(
                            &ref_rels,
                            &ref_errs,
                            &ref_cleans,
                            n_modes,
                        );
                        if !basis.modes.is_empty() {
                            early_sysrem_basis = Some(basis);
                        }
                    }
                }

                let n_threads_p1a = configured_worker_threads().max(1);
                let p1a_chunk = b_len.div_ceil(n_threads_p1a).max(64);
                let early_sr_ref = early_sysrem_basis.as_ref();
                let eval_p1a = |c0: usize, c1: usize| -> Vec<(f32, f32, f32)> {
                    let mut local = Vec::with_capacity(c1 - c0);
                    let mut tmp_rel = vec![1.0f32; n_epochs];
                    let mut tmp_err = vec![0.02f32; n_epochs];
                    for bi in c0..c1 {
                        let si = block_start + bi;
                        let mut clean_fluxes: Vec<f32> = (0..n_epochs)
                            .filter(|&ei| {
                                blk_clean[bi][ei]
                                    && blk_flux[bi][ei].is_finite()
                                    && blk_flux[bi][ei] > 0.0
                            })
                            .map(|ei| blk_flux[bi][ei])
                            .collect();
                        if clean_fluxes.len() < min_clean_pre {
                            continue;
                        }
                        clean_fluxes.sort_by(|a, b| a.total_cmp(b));
                        let ap_ref = catalog[si].ref_flux(cfg.aperture);
                        let ref_anchor = if ap_ref.is_finite() && ap_ref > 0.0 {
                            Some(ap_ref * zp_scales[master_idx])
                        } else if blk_clean[bi][master_idx]
                            && blk_flux[bi][master_idx].is_finite()
                            && blk_flux[bi][master_idx] > 0.0
                        {
                            Some(blk_flux[bi][master_idx])
                        } else {
                            None
                        };
                        let med_f = estimate_robust_baseline_flux_with_visits(
                            &blk_flux[bi],
                            &blk_clean[bi],
                            Some(&accepted_hours),
                            Some((&epoch_visit_groups, n_visit_groups)),
                            ref_anchor,
                        )
                        .unwrap_or_else(|| symmetric_median_f32(&clean_fluxes));
                        if !med_f.is_finite() || med_f <= 0.0 {
                            continue;
                        }
                        let med_mag = flux_to_ab_mag(med_f, manifest.pixel_area_sr);
                        for ei in 0..n_epochs {
                            tmp_rel[ei] = blk_flux[bi][ei] / med_f;
                            let fe = blk_err[bi][ei] / med_f;
                            tmp_err[ei] = (fe * fe + cfg.sys_floor_frac * cfg.sys_floor_frac)
                                .sqrt()
                                .max(0.001);
                        }
                        if let Some(sb) = early_sr_ref {
                            sb.apply_in_place(&mut tmp_rel, &tmp_err, &blk_clean[bi]);
                        }
                        let mut rels: Vec<f32> = (0..n_epochs)
                            .filter(|&ei| {
                                blk_clean[bi][ei]
                                    && blk_flux[bi][ei].is_finite()
                                    && blk_flux[bi][ei] > 0.0
                                    && tmp_rel[ei].is_finite()
                                    && tmp_rel[ei] > 0.0
                            })
                            .map(|ei| tmp_rel[ei])
                            .collect();
                        let mut ferrs: Vec<f32> = (0..n_epochs)
                            .filter(|&ei| {
                                blk_clean[bi][ei]
                                    && blk_flux[bi][ei].is_finite()
                                    && blk_flux[bi][ei] > 0.0
                                    && blk_err[bi][ei].is_finite()
                                    && blk_err[bi][ei] >= 0.0
                            })
                            .map(|ei| blk_err[bi][ei] / med_f)
                            .collect();
                        if rels.len() < min_clean_pre || ferrs.is_empty() {
                            continue;
                        }
                        rels.sort_by(|a, b| a.total_cmp(b));
                        ferrs.sort_by(|a, b| a.total_cmp(b));
                        let med_r = symmetric_median_f32(&rels);
                        let mut devs: Vec<f32> = rels.iter().map(|&r| (r - med_r).abs()).collect();
                        devs.sort_by(|a, b| a.total_cmp(b));
                        let robust_rms = 1.4826 * symmetric_median_f32(&devs);
                        let med_formal = symmetric_median_f32(&ferrs);
                        local.push((med_mag, robust_rms, med_formal));
                    }
                    local
                };
                let p1a_batches: Vec<Vec<(f32, f32, f32)>> = if p1a_chunk >= b_len {
                    vec![eval_p1a(0, b_len)]
                } else {
                    std::thread::scope(|s| {
                        let mut handles = Vec::new();
                        let mut c0 = 0usize;
                        while c0 < b_len {
                            let c1 = (c0 + p1a_chunk).min(b_len);
                            let ef = &eval_p1a;
                            handles.push(s.spawn(move || ef(c0, c1)));
                            c0 = c1;
                        }
                        handles.into_iter().map(|h| h.join().unwrap()).collect()
                    })
                };
                for batch in p1a_batches {
                    noise_samples.extend(batch);
                }
            }
            compute_empirical_noise_bins(&noise_samples, cfg.sys_floor_frac)
        } else {
            Vec::new()
        };

    for (block_start, block_end, rcts2_bi) in block_ranges {
        let b_len = block_end - block_start;
        // Reuse the Pass 1a loaded block directly when it matches `(block_start, block_end)`
        // (eliminates the entire second full-archive disk read on single-block chips!).
        if loaded_block != Some((block_start, block_end)) {
            blk_flux.clear();
            blk_err.clear();
            blk_clean.clear();
            blk_flux.resize_with(b_len, || vec![0.0f32; n_epochs]);
            blk_err.resize_with(b_len, || vec![0.0f32; n_epochs]);
            blk_clean.resize_with(b_len, || vec![false; n_epochs]);

            if let (Some(bi), Some(ref mut rdr)) = (rcts2_bi, rcts2_reader.as_mut()) {
                let (_s0, stars_pts) = rdr.read_block(bi)?;
                for (bi_loc, pts) in stars_pts.iter().enumerate() {
                    let st = &catalog[block_start + bi_loc];
                    for (ei, pt) in pts.iter().enumerate() {
                        let zp = if cfg.detrend {
                            zp_planes[ei].eval(st.x_ref, st.y_ref)
                        } else {
                            zp_scales[ei]
                        };
                        blk_flux[bi_loc][ei] = pt.flux(cfg.aperture) * zp;
                        blk_err[bi_loc][ei] = pt.err(cfg.aperture) * zp;
                        blk_clean[bi_loc][ei] = pt.dq_clean(cfg.aperture);
                    }
                }
            } else {
                for (ei, ep) in accepted_entries.iter().enumerate() {
                    let zp_scalar = zp_scales[ei];
                    let plane = zp_planes[ei];
                    let recs_guard;
                    let recs: &[RawStarEpoch] = if keep_all_epochs_in_ram {
                        &loaded_epochs[ei]
                    } else {
                        recs_guard = archive.load_epoch_records(&ep.epoch_file)?;
                        &recs_guard
                    };
                    for (bi_loc, r) in recs[block_start..block_end].iter().enumerate() {
                        let zp = if cfg.detrend {
                            let st = &catalog[block_start + bi_loc];
                            plane.eval(st.x_ref, st.y_ref)
                        } else {
                            zp_scalar
                        };
                        blk_flux[bi_loc][ei] = r.flux(cfg.aperture) * zp;
                        blk_err[bi_loc][ei] = r.flux_err(cfg.aperture) * zp;
                        blk_clean[bi_loc][ei] = r.dq_clean(cfg.aperture);
                    }
                }
            }
            loaded_block = Some((block_start, block_end));
        }

        // Parallelize per-block star scoring (`estimate_robust_baseline_flux`, integrated
        // matched-filter screen, periodic BLS fold screen, and L1O single-epoch check) across
        // worker threads with exact deterministic chunk-order reduction (~6-7x faster on 648+ ep).
        struct BlockChunkOut {
            star_updates: Vec<(usize, f32, f32, f32, f32)>,
            all_rms_pct: Vec<f64>,
            quiet_rms_pct: Vec<f64>,
            epoch_clean_cnt: Vec<usize>,
            epoch_dip_cnt: Vec<usize>,
            epoch_dip2pct_cnt: Vec<usize>,
            epoch_spike_cnt: Vec<usize>,
            epoch_spike2pct_cnt: Vec<usize>,
            epoch_dip_fracs: Vec<Vec<f64>>,
            epoch_spike_fracs: Vec<Vec<f64>>,
            transit_hits: usize,
            star_scores: Vec<StarScore>,
        }

        let n_score_threads = configured_worker_threads().max(1);
        let chunk_sz = if n_score_threads <= 1 || b_len < 256 {
            b_len.max(1)
        } else {
            b_len.div_ceil(n_score_threads).max(64)
        };
        let eval_chunk = |bi_start: usize, bi_end: usize| -> BlockChunkOut {
            let mut out = BlockChunkOut {
                star_updates: Vec::with_capacity(bi_end - bi_start),
                all_rms_pct: Vec::new(),
                quiet_rms_pct: Vec::new(),
                epoch_clean_cnt: vec![0usize; n_epochs],
                epoch_dip_cnt: vec![0usize; n_epochs],
                epoch_dip2pct_cnt: vec![0usize; n_epochs],
                epoch_spike_cnt: vec![0usize; n_epochs],
                epoch_spike2pct_cnt: vec![0usize; n_epochs],
                epoch_dip_fracs: vec![Vec::new(); n_epochs],
                epoch_spike_fracs: vec![Vec::new(); n_epochs],
                transit_hits: 0,
                star_scores: Vec::new(),
            };
            let mut l_rel_buf = vec![1.0f32; n_epochs];
            let mut l_err_buf = vec![0.02f32; n_epochs];
            let mut l_dip_eps: Vec<(usize, f64)> = Vec::with_capacity(n_epochs);
            let mut l_dip2_eps: Vec<usize> = Vec::with_capacity(n_epochs);
            let mut l_spike_eps: Vec<(usize, f64)> = Vec::with_capacity(n_epochs);
            let mut l_spike2_eps: Vec<usize> = Vec::with_capacity(n_epochs);

            for bi in bi_start..bi_end {
                let si = block_start + bi;
                let mut clean_fluxes: Vec<f32> = (0..n_epochs)
                    .filter(|&ei| {
                        blk_clean[bi][ei] && blk_flux[bi][ei].is_finite() && blk_flux[bi][ei] > 0.0
                    })
                    .map(|ei| blk_flux[bi][ei])
                    .collect();
                if clean_fluxes.len() < (n_epochs * 3 / 4).max(2) {
                    continue;
                }
                clean_fluxes.sort_by(|a, b| a.total_cmp(b));
                let ap_ref = catalog[si].ref_flux(cfg.aperture);
                let ref_anchor = if ap_ref.is_finite() && ap_ref > 0.0 {
                    Some(ap_ref * zp_scales[master_idx])
                } else if blk_clean[bi][master_idx]
                    && blk_flux[bi][master_idx].is_finite()
                    && blk_flux[bi][master_idx] > 0.0
                {
                    Some(blk_flux[bi][master_idx])
                } else {
                    None
                };
                let med_f = estimate_robust_baseline_flux_with_visits(
                    &blk_flux[bi],
                    &blk_clean[bi],
                    Some(&accepted_hours),
                    Some((&epoch_visit_groups, n_visit_groups)),
                    ref_anchor,
                )
                .unwrap_or_else(|| symmetric_median_f32(&clean_fluxes));
                let med_mag = flux_to_ab_mag(med_f, manifest.pixel_area_sr);

                let eff_sys_floor =
                    lookup_empirical_sys_floor(&empirical_noise_bins, med_mag, cfg.sys_floor_frac);
                let sys_err = med_f * eff_sys_floor;

                for ei in 0..n_epochs {
                    let f = blk_flux[bi][ei];
                    let fe = blk_err[bi][ei];
                    let sig = (fe * fe + sys_err * sys_err).sqrt().max(1e-6);
                    l_rel_buf[ei] = if med_f > 0.0 { f / med_f } else { 1.0 };
                    l_err_buf[ei] = if med_f > 0.0 { sig / med_f } else { 0.02 };
                }
                if let Some(ref sb) = early_sysrem_basis {
                    sb.apply_in_place(&mut l_rel_buf, &l_err_buf, &blk_clean[bi]);
                }

                let rels: Vec<f64> = (0..n_epochs)
                    .filter(|&ei| {
                        blk_clean[bi][ei]
                            && blk_flux[bi][ei].is_finite()
                            && blk_flux[bi][ei] > 0.0
                            && l_rel_buf[ei].is_finite()
                            && l_rel_buf[ei] > 0.0
                    })
                    .map(|ei| l_rel_buf[ei] as f64)
                    .collect();
                if rels.len() < 2 {
                    out.star_updates.push((si, med_f, med_mag, 0.0, 0.0));
                    continue;
                }
                let mean_r = rels.iter().sum::<f64>() / rels.len() as f64;
                let var_r = rels.iter().map(|r| (r - mean_r).powi(2)).sum::<f64>()
                    / (rels.len() - 1).max(1) as f64;
                out.all_rms_pct.push(var_r.sqrt() * 100.0);

                let diff_sq = rels.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>()
                    / (rels.len() - 1).max(1) as f64;
                let eta = if var_r > 1e-9 {
                    (diff_sq / var_r) as f32
                } else {
                    2.0
                };

                let mut chi2 = 0.0f64;
                let mut n_good = 0usize;
                let mut max_dip_sig = 0.0f32;
                let mut max_spike_sig = 0.0f32;
                let mut max_abs_dev = 0.0f64;
                let mut second_abs_dev = 0.0f64;
                let mut min_f = f32::INFINITY;
                let mut max_f = f32::NEG_INFINITY;
                let mut min_ep = 0usize;
                let mut max_ep = 0usize;

                l_dip_eps.clear();
                l_dip2_eps.clear();
                l_spike_eps.clear();
                l_spike2_eps.clear();
                for ei in 0..n_epochs {
                    let raw_f = blk_flux[bi][ei];
                    if !blk_clean[bi][ei] || !raw_f.is_finite() || raw_f <= 0.0 {
                        continue;
                    }
                    let rel_v = l_rel_buf[ei];
                    if !rel_v.is_finite() || rel_v <= 0.0 {
                        continue;
                    }
                    let f = rel_v * med_f;
                    let sig = (l_err_buf[ei] * med_f).max(1e-6);
                    let dev = (f - med_f) / sig;
                    if catalog[si].ref_snr >= 25.0 {
                        out.epoch_clean_cnt[ei] += 1;
                        let rel_r = rel_v as f64;
                        if dev <= -2.5 {
                            l_dip_eps.push((ei, (1.0 - rel_r).max(0.0)));
                        }
                        if rel_r <= 0.98 {
                            l_dip2_eps.push(ei);
                        }
                        if dev >= 2.5 {
                            l_spike_eps.push((ei, (rel_r - 1.0).max(0.0)));
                        }
                        if rel_r >= 1.02 {
                            l_spike2_eps.push(ei);
                        }
                    }
                    let ad = (dev as f64).abs();
                    if ad >= max_abs_dev {
                        second_abs_dev = max_abs_dev;
                        max_abs_dev = ad;
                    } else if ad > second_abs_dev {
                        second_abs_dev = ad;
                    }
                    chi2 += (dev as f64) * (dev as f64);
                    n_good += 1;
                    if -dev > max_dip_sig {
                        max_dip_sig = -dev;
                    }
                    if dev > max_spike_sig {
                        max_spike_sig = dev;
                    }
                    if f < min_f {
                        min_f = f;
                        min_ep = ei;
                    }
                    if f > max_f {
                        max_f = f;
                        max_ep = ei;
                    }
                }
                if n_good < 2 || min_f <= 0.0 {
                    out.star_updates.push((si, med_f, med_mag, 0.0, 0.0));
                    continue;
                }
                let max_iso_eps = (n_good / 4).max(2);
                if l_dip_eps.len() <= max_iso_eps {
                    for &(ei, frac) in &l_dip_eps {
                        out.epoch_dip_cnt[ei] += 1;
                        out.epoch_dip_fracs[ei].push(frac);
                    }
                }
                if l_dip2_eps.len() <= max_iso_eps {
                    for &ei in &l_dip2_eps {
                        out.epoch_dip2pct_cnt[ei] += 1;
                    }
                }
                if l_spike_eps.len() <= max_iso_eps {
                    for &(ei, frac) in &l_spike_eps {
                        out.epoch_spike_cnt[ei] += 1;
                        out.epoch_spike_fracs[ei].push(frac);
                    }
                }
                if l_spike2_eps.len() <= max_iso_eps {
                    for &ei in &l_spike2_eps {
                        out.epoch_spike2pct_cnt[ei] += 1;
                    }
                }
                let chi2_red = (chi2 / (n_good - 1) as f64) as f32;
                out.star_updates
                    .push((si, med_f, med_mag, chi2_red, max_spike_sig));
                if chi2_red < 2.2 {
                    out.quiet_rms_pct.push(var_r.sqrt() * 100.0);
                }
                let amp_mag = (2.5 * (max_f / min_f).log10()).abs();

                let forced = cfg.force_include_star_id == Some(catalog[si].id);
                let l1o_chi2_red = if n_good >= 6 {
                    ((chi2 - max_abs_dev * max_abs_dev).max(0.0)) / (n_good - 2) as f64
                } else {
                    f64::INFINITY
                };
                let pure_single_epoch_pre = n_good >= 60
                    && is_pure_single_epoch_z(n_good, l1o_chi2_red, max_abs_dev, second_abs_dev);

                let mut bls_screen_snr = 0.0f32;
                let mut bls_screen_depth = 0.0f32;
                let mut bright_screen_snr = 0.0f32;
                let mut bright_screen_amp = 0.0f32;
                if catalog[si].ref_snr >= 10.0 && n_good >= 6 && !pure_single_epoch_pre {
                    if let Some(ev) = fast_integrated_event_screen(
                        &hours_vec,
                        &l_rel_buf,
                        &l_err_buf,
                        &blk_clean[bi],
                    ) {
                        bls_screen_snr = ev.dip_snr;
                        bls_screen_depth = ev.dip_depth;
                        bright_screen_snr = ev.bright_snr;
                        bright_screen_amp = ev.bright_amp;
                    }
                    let dip_trigger = if n_good >= 100 { 3.3 } else { 2.5 };
                    if (bls_screen_snr >= 4.0 || max_dip_sig >= dip_trigger || chi2_red >= 1.8)
                        && catalog[si].ref_snr >= 15.0
                    {
                        if let Some((snr, depth)) =
                            fast_bls_screen(&hours_vec, &l_rel_buf, &l_err_buf, &blk_clean[bi])
                        {
                            if snr > bls_screen_snr {
                                bls_screen_snr = snr;
                                bls_screen_depth = depth;
                            }
                        }
                    }
                    if bls_screen_snr >= 6.0 && bls_screen_depth < 0.05 {
                        out.transit_hits += 1;
                    }
                }

                let passes_var = chi2_red >= cfg.min_chi2_red && (0.008..=15.0).contains(&amp_mag);
                let passes_bls = bls_screen_snr >= 5.5 && amp_mag <= 15.0;
                let passes_bright = bright_screen_snr >= 5.5 && bright_screen_amp >= 0.012;
                if forced
                    || ((passes_bls || passes_bright || (passes_var && !pure_single_epoch_pre))
                        && catalog[si].ref_snr >= 10.0)
                {
                    out.star_scores.push(StarScore {
                        si,
                        chi2_red,
                        eta,
                        amp_mag,
                        max_dip_sig,
                        max_spike_sig,
                        bls_screen_snr,
                        bls_screen_depth,
                        bright_screen_snr,
                        med_f,
                        med_mag,
                        min_ep,
                        max_ep,
                    });
                }
            }
            out
        };

        let chunk_outs: Vec<BlockChunkOut> = if chunk_sz >= b_len {
            vec![eval_chunk(0, b_len)]
        } else {
            std::thread::scope(|s| {
                let mut handles = Vec::new();
                let mut b0 = 0usize;
                while b0 < b_len {
                    let b1 = (b0 + chunk_sz).min(b_len);
                    handles.push(s.spawn(move || eval_chunk(b0, b1)));
                    b0 = b1;
                }
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            })
        };

        for mut co in chunk_outs {
            for (si, med_f, med_mag, chi2_red, max_spike_sig) in co.star_updates {
                median_fluxes[si] = med_f;
                median_mags[si] = med_mag;
                star_var_chi2[si] = chi2_red;
                star_max_spike_sig[si] = max_spike_sig;
            }
            all_rms_pct.append(&mut co.all_rms_pct);
            quiet_rms_pct.append(&mut co.quiet_rms_pct);
            transit_candidates_found += co.transit_hits;
            star_scores.append(&mut co.star_scores);
            for ei in 0..n_epochs {
                epoch_clean_cnt[ei] += co.epoch_clean_cnt[ei];
                epoch_dip_cnt[ei] += co.epoch_dip_cnt[ei];
                epoch_dip2pct_cnt[ei] += co.epoch_dip2pct_cnt[ei];
                epoch_spike_cnt[ei] += co.epoch_spike_cnt[ei];
                epoch_spike2pct_cnt[ei] += co.epoch_spike2pct_cnt[ei];
                epoch_dip_fracs[ei].append(&mut co.epoch_dip_fracs[ei]);
                epoch_spike_fracs[ei].append(&mut co.epoch_spike_fracs[ei]);
            }
        }
    }
    drop(blk_flux);
    drop(blk_err);
    drop(blk_clean);

    let rms_pool = if !quiet_rms_pct.is_empty() {
        &mut quiet_rms_pct
    } else {
        &mut all_rms_pct
    };
    rms_pool.sort_by(|a, b| a.total_cmp(b));
    let median_quiet_rms_pct = if rms_pool.is_empty() {
        0.0
    } else {
        (rms_pool[rms_pool.len() / 2] * 100.0).round() / 100.0
    };

    // Flag chip-wide systematic dip AND positive-excursion epochs: in Gaussian noise only 0.62%
    // of stars deviate beyond ±2.5σ on any given epoch; >= 3.5% beyond ±2.5σ OR >= 12% deviating
    // > 2% across >= 50 clean stars is a clear chip-wide systematic (background/zeropoint/persistence).
    let epoch_sys_dip: Vec<bool> = (0..n_epochs)
        .map(|ei| {
            epoch_clean_cnt[ei] >= 50
                && ((epoch_dip_cnt[ei] as f64 / epoch_clean_cnt[ei] as f64) >= 0.035
                    || (epoch_dip2pct_cnt[ei] as f64 / epoch_clean_cnt[ei] as f64) >= 0.12)
        })
        .collect();
    let epoch_med_dip_frac: Vec<f64> = epoch_dip_fracs
        .into_iter()
        .map(|mut v| {
            if v.is_empty() {
                0.0
            } else {
                v.sort_by(|a, b| a.total_cmp(b));
                v[v.len() / 2]
            }
        })
        .collect();
    let epoch_med_spike_frac: Vec<f64> = epoch_spike_fracs
        .into_iter()
        .map(|mut v| {
            if v.is_empty() {
                0.0
            } else {
                v.sort_by(|a, b| a.total_cmp(b));
                v[v.len() / 2]
            }
        })
        .collect();
    let epoch_sys_spike: Vec<bool> = (0..n_epochs)
        .map(|ei| {
            if epoch_clean_cnt[ei] < 50 {
                return false;
            }
            let n_cl = epoch_clean_cnt[ei] as f64;
            let spk_frac = epoch_spike_cnt[ei] as f64 / n_cl;
            let spk2_frac = epoch_spike2pct_cnt[ei] as f64 / n_cl;
            let dip2_frac = epoch_dip2pct_cnt[ei] as f64 / n_cl;
            // Require an asymmetric chip-wide positive jump so symmetric crowded-field scatter
            // does not falsely flag normal exposures.
            (spk_frac >= 0.05 && epoch_spike_cnt[ei] >= 2 * epoch_dip_cnt[ei])
                || (spk2_frac >= 0.15 && dip2_frac < 0.05)
        })
        .collect();

    star_scores.sort_by(|a, b| {
        let smooth_a = 1.0 / a.eta.clamp(0.15, 2.5);
        let smooth_b = 1.0 / b.eta.clamp(0.15, 2.5);
        let sa = (a.max_dip_sig.max(a.max_spike_sig) * 2.0
            + a.bls_screen_snr.max(a.bright_screen_snr) * 1.5
            + a.chi2_red.sqrt())
            * smooth_a;
        let sb = (b.max_dip_sig.max(b.max_spike_sig) * 2.0
            + b.bls_screen_snr.max(b.bright_screen_snr) * 1.5
            + b.chi2_red.sqrt())
            * smooth_b;
        sb.total_cmp(&sa).then(a.si.cmp(&b.si))
    });
    let variable_candidates_found = star_scores.len();
    // Preserve compact record of EVERY statistically qualifying candidate (uncapped!) so deep
    // uncapped chips never silently discard genuine faint candidates behind any arbitrary limit!
    let all_qualifying_candidates: Vec<QualifyingCandidateEntry> = star_scores
        .iter()
        .map(|s| QualifyingCandidateEntry {
            star_id: catalog[s.si].id,
            ra_deg: catalog[s.si].ra_deg,
            dec_deg: catalog[s.si].dec_deg,
            median_ab_mag: (s.med_mag * 100.0).round() / 100.0,
            ref_snr: (catalog[s.si].ref_snr * 10.0).round() / 10.0,
            chi2_red: (s.chi2_red * 100.0).round() / 100.0,
            eta: (s.eta * 1000.0).round() / 1000.0,
            amp_mag: (s.amp_mag * 1000.0).round() / 1000.0,
            max_dip_sigma: (s.max_dip_sig * 100.0).round() / 100.0,
            max_spike_sigma: (s.max_spike_sig * 100.0).round() / 100.0,
            dip_screen_snr: (s.bls_screen_snr * 100.0).round() / 100.0,
            dip_screen_depth: (s.bls_screen_depth * 10000.0).round() / 10000.0,
            bright_screen_snr: (s.bright_screen_snr * 100.0).round() / 100.0,
        })
        .collect();

    // Uncapped science mode (`top_candidates == 0`): fit EVERY statistically qualifying star in
    // `star_scores` with zero arbitrary 72-star shortlist truncation! When an explicit positive cap
    // `top_candidates > 0` is requested, keep the generous fit-before-truncate shortlist (`max(k, 72)`)
    // with dedicated shallow-transit and isolated-brightening queues.
    let uncapped_output = cfg.top_candidates == UNCAPPED_TOP_CANDIDATES;
    let shortlist_limit = if uncapped_output {
        star_scores.len()
    } else {
        cfg.top_candidates.max(72)
    };
    let mut picked = HashSet::<usize>::new();
    let mut top_scores: Vec<StarScore> = Vec::with_capacity(shortlist_limit + 1);

    // Always include explicitly requested target star first so archive-wide vetoes
    // (`BLENDED_BINARY`, `EPOCH_SYSTEMATIC`) can NEVER be bypassed in crowded fields!
    if let Some(target_id) = cfg.force_include_star_id {
        if let Some(sc) = star_scores.iter().find(|s| catalog[s.si].id == target_id) {
            if picked.insert(sc.si) {
                top_scores.push(sc.clone());
            }
        }
    }

    if uncapped_output {
        for sc in star_scores {
            if picked.insert(sc.si) {
                top_scores.push(sc);
            }
        }
    } else {
        let shallow_quota = (shortlist_limit / 4).max(16).min(shortlist_limit);
        let mut shallow_idx: Vec<usize> = (0..star_scores.len())
            .filter(|&i| {
                let s = &star_scores[i];
                s.bls_screen_snr >= 5.5
                    && s.bls_screen_depth > 0.0
                    && s.bls_screen_depth <= 0.042
                    && s.amp_mag <= 0.08
                    && s.max_dip_sig >= s.max_spike_sig * 0.65
            })
            .collect();
        shallow_idx.sort_by(|&a, &b| {
            star_scores[b]
                .bls_screen_snr
                .total_cmp(&star_scores[a].bls_screen_snr)
                .then(star_scores[a].amp_mag.total_cmp(&star_scores[b].amp_mag))
                .then(star_scores[a].si.cmp(&star_scores[b].si))
        });
        for i in shallow_idx.into_iter().take(shallow_quota) {
            if picked.insert(star_scores[i].si) {
                top_scores.push(star_scores[i].clone());
            }
        }

        // Dedicated isolated-brightening queue (`S_isolated = S_bright - S_dip`):
        // Strongly prioritizes positive finite-duration brightenings over symmetric periodic variables
        // that dip as strongly as they peak!
        let micro_quota = (shortlist_limit / 2)
            .max(32)
            .min(shortlist_limit.saturating_sub(top_scores.len()));
        let mut micro_idx: Vec<usize> = (0..star_scores.len())
            .filter(|&i| {
                let s = &star_scores[i];
                !picked.contains(&s.si)
                    && (s.bright_screen_snr >= 5.5
                        || (s.max_spike_sig >= 4.0
                            && s.max_spike_sig > s.max_dip_sig * 1.15
                            && s.eta < 1.85))
            })
            .collect();
        micro_idx.sort_by(|&a, &b| {
            let sa = &star_scores[a];
            let sb = &star_scores[b];
            let iso_a = sa.bright_screen_snr > sa.bls_screen_snr * 1.25
                && sa.max_spike_sig > sa.max_dip_sig * 1.15;
            let iso_b = sb.bright_screen_snr > sb.bls_screen_snr * 1.25
                && sb.max_spike_sig > sb.max_dip_sig * 1.15;
            let score_a = sa.bright_screen_snr - sa.bls_screen_snr;
            let score_b = sb.bright_screen_snr - sb.bls_screen_snr;
            iso_b
                .cmp(&iso_a)
                .then_with(|| score_b.total_cmp(&score_a))
                .then_with(|| sb.bright_screen_snr.total_cmp(&sa.bright_screen_snr))
                .then(sa.si.cmp(&sb.si))
        });
        for i in micro_idx.into_iter().take(micro_quota) {
            if picked.insert(star_scores[i].si) {
                top_scores.push(star_scores[i].clone());
            }
        }

        for sc in star_scores {
            if top_scores.len() >= shortlist_limit {
                break;
            }
            if picked.insert(sc.si) {
                top_scores.push(sc);
            }
        }
    }
    let top_indices: Vec<usize> = top_scores.iter().map(|s| s.si).collect();

    // Pre-select the 4 nearest quiet comparison stars for each top candidate (plus up to 32
    // nearby brightening neighbors within 250 px for quota-independent local brightening
    // correlation vetting) so Pass 3 streams full curves ONLY for needed stars (tiny RAM!).
    // Build 128-px 2D spatial grids over quiet stars and spiking stars so finding the exact 4
    // nearest quiet comparison stars and 32 nearest spiking neighbors across uncapped 229k-star
    // catalogs runs in O(1) cell lookups instead of O(N_top * N_catalog) (~500x faster, bit-exact).
    const GRID_CELL_PX: f64 = 128.0;
    let mut max_x = 4096.0f64;
    let mut max_y = 4096.0f64;
    for s in &catalog {
        if s.x_ref.is_finite() && s.x_ref > max_x {
            max_x = s.x_ref;
        }
        if s.y_ref.is_finite() && s.y_ref > max_y {
            max_y = s.y_ref;
        }
    }
    let grid_w = ((max_x / GRID_CELL_PX).floor() as usize) + 2;
    let grid_h = ((max_y / GRID_CELL_PX).floor() as usize) + 2;
    let cell_of = |x: f64, y: f64| -> (usize, usize) {
        let gx = ((x.max(0.0) / GRID_CELL_PX).floor() as usize).min(grid_w - 1);
        let gy = ((y.max(0.0) / GRID_CELL_PX).floor() as usize).min(grid_h - 1);
        (gx, gy)
    };
    let mut quiet_grid: Vec<Vec<(usize, f64, f64, f32)>> = vec![Vec::new(); grid_w * grid_h];
    let mut spike_grid: Vec<Vec<(usize, f64, f64)>> = vec![Vec::new(); grid_w * grid_h];
    for (j, other) in catalog.iter().enumerate() {
        if median_fluxes[j] <= 0.0 {
            continue;
        }
        let (gx, gy) = cell_of(other.x_ref, other.y_ref);
        let cidx = gy * grid_w + gx;
        if star_var_chi2[j] >= 0.0 && star_var_chi2[j] < 2.2 {
            quiet_grid[cidx].push((j, other.x_ref, other.y_ref, median_mags[j]));
        }
        if star_max_spike_sig[j] >= 3.5 {
            spike_grid[cidx].push((j, other.x_ref, other.y_ref));
        }
    }

    let find_neighbors_for = |sc: &StarScore| -> (Vec<(usize, f64)>, Vec<usize>) {
        let ms = &catalog[sc.si];
        let (cgx, cgy) = cell_of(ms.x_ref, ms.y_ref);
        let max_ring = grid_w.max(grid_h) as isize;
        let mut comp_cands: Vec<(usize, f64)> = Vec::with_capacity(16);
        for ring in 0..max_ring {
            if comp_cands.len() >= 4 {
                comp_cands.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
                comp_cands.truncate(4);
                let min_ring_dist = if ring >= 2 {
                    ((ring - 1) as f64) * GRID_CELL_PX
                } else {
                    0.0
                };
                if comp_cands[3].1 < min_ring_dist {
                    break;
                }
            }
            let x0 = (cgx as isize - ring).max(0) as usize;
            let x1 = (cgx as isize + ring).min((grid_w - 1) as isize) as usize;
            let y0 = (cgy as isize - ring).max(0) as usize;
            let y1 = (cgy as isize + ring).min((grid_h - 1) as isize) as usize;
            for gy in y0..=y1 {
                for gx in x0..=x1 {
                    if ring > 0 && gx > x0 && gx < x1 && gy > y0 && gy < y1 {
                        continue;
                    }
                    for &(j, ox, oy, omag) in &quiet_grid[gy * grid_w + gx] {
                        if j == sc.si || (omag - sc.med_mag).abs() > 0.8 {
                            continue;
                        }
                        let dist = (ox - ms.x_ref).hypot(oy - ms.y_ref);
                        if dist >= 20.0 {
                            comp_cands.push((j, dist));
                        }
                    }
                }
            }
        }
        comp_cands.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        comp_cands.truncate(4);

        let nb_ids: Vec<usize> = if sc.max_spike_sig >= 3.5 && sc.max_spike_sig > sc.max_dip_sig {
            let mut local_nb: Vec<(usize, f64)> = Vec::new();
            let rad_cells = (250.0 / GRID_CELL_PX).ceil() as isize;
            let x0 = (cgx as isize - rad_cells).max(0) as usize;
            let x1 = (cgx as isize + rad_cells).min((grid_w - 1) as isize) as usize;
            let y0 = (cgy as isize - rad_cells).max(0) as usize;
            let y1 = (cgy as isize + rad_cells).min((grid_h - 1) as isize) as usize;
            for gy in y0..=y1 {
                for gx in x0..=x1 {
                    for &(j, ox, oy) in &spike_grid[gy * grid_w + gx] {
                        if j == sc.si {
                            continue;
                        }
                        let dist = (ox - ms.x_ref).hypot(oy - ms.y_ref);
                        if dist <= 250.0 {
                            local_nb.push((j, dist));
                        }
                    }
                }
            }
            local_nb.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            local_nb.truncate(32);
            local_nb.into_iter().map(|(j, _)| j).collect()
        } else {
            Vec::new()
        };
        (comp_cands, nb_ids)
    };

    let n_threads_re = configured_worker_threads();
    let mut comp_lists: Vec<Vec<(usize, f64)>> = vec![Vec::new(); top_scores.len()];
    let mut local_bright_lists: Vec<Vec<usize>> = vec![Vec::new(); top_scores.len()];
    if top_scores.len() >= 128 && n_threads_re > 1 {
        let chunk_len = top_scores.len().div_ceil(n_threads_re);
        let ts_ref = top_scores.as_slice();
        let f_nb = &find_neighbors_for;
        std::thread::scope(|s| {
            for (ci_blk, (c_chunk, l_chunk)) in comp_lists
                .chunks_mut(chunk_len)
                .zip(local_bright_lists.chunks_mut(chunk_len))
                .enumerate()
            {
                let start = ci_blk * chunk_len;
                s.spawn(move || {
                    for (loc_i, (c_slot, l_slot)) in
                        c_chunk.iter_mut().zip(l_chunk.iter_mut()).enumerate()
                    {
                        let (c, l) = f_nb(&ts_ref[start + loc_i]);
                        *c_slot = c;
                        *l_slot = l;
                    }
                });
            }
        });
    } else {
        for (i, sc) in top_scores.iter().enumerate() {
            let (c, l) = find_neighbors_for(sc);
            comp_lists[i] = c;
            local_bright_lists[i] = l;
        }
    }

    // Place `top_scores` candidates FIRST (`0..n_top`) and extra comparison / local-brightening
    // neighbor stars AFTER (`n_top..n_needed`). Neighbors only ever read `flux_table` + `clean_table`
    // (plus `err_table` when SysRem detrending is enabled), whereas the 10 heavy multi-aperture /
    // PSF / DIA / centroid tables (`28 bytes/epoch`) are allocated ONLY for `0..n_top`. This cuts
    // Pass-3 RAM by ~6x on dense 648-epoch uncapped chips with 100% bit-exact output!
    let mut needed_vec: Vec<usize> = Vec::with_capacity(top_scores.len() * 4);
    let mut needed_pos: HashMap<usize, usize> = HashMap::with_capacity(top_scores.len() * 4);
    for sc in &top_scores {
        if let std::collections::hash_map::Entry::Vacant(e) = needed_pos.entry(sc.si) {
            let pos = needed_vec.len();
            e.insert(pos);
            needed_vec.push(sc.si);
        }
    }
    let n_top = needed_vec.len();
    let mut extra_neighbors = BTreeSet::<usize>::new();
    for i in 0..top_scores.len() {
        for &(j, _) in &comp_lists[i] {
            if !needed_pos.contains_key(&j) {
                extra_neighbors.insert(j);
            }
        }
        for &j in &local_bright_lists[i] {
            if !needed_pos.contains_key(&j) {
                extra_neighbors.insert(j);
            }
        }
    }
    for j in extra_neighbors {
        let pos = needed_vec.len();
        needed_pos.insert(j, pos);
        needed_vec.push(j);
    }
    let n_needed = needed_vec.len();
    let n_err = if cfg.detrend && n_epochs >= 10 {
        n_needed
    } else {
        n_top
    };
    let mut flux_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_needed];
    let mut clean_table: Vec<Vec<bool>> = vec![vec![false; n_epochs]; n_needed];
    let mut err_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_err];
    let mut r15_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_top];
    let mut r15_clean_table: Vec<Vec<bool>> = vec![vec![false; n_epochs]; n_top];
    let mut r35_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_top];
    let mut r35_clean_table: Vec<Vec<bool>> = vec![vec![false; n_epochs]; n_top];
    let mut psf_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_top];
    let mut psf_clean_table: Vec<Vec<bool>> = vec![vec![false; n_epochs]; n_top];
    let mut dia_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_top];
    let mut dia_clean_table: Vec<Vec<bool>> = vec![vec![false; n_epochs]; n_top];
    let mut dx_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_top];
    let mut dy_table: Vec<Vec<f32>> = vec![vec![0.0f32; n_epochs]; n_top];

    if n_needed > 0 {
        for (ei, ep) in accepted_entries.iter().enumerate() {
            let zp_scalar = zp_scales[ei];
            let plane = zp_planes[ei];
            let recs_guard;
            let recs: &[RawStarEpoch] = if keep_all_epochs_in_ram {
                &loaded_epochs[ei]
            } else {
                recs_guard = archive.load_epoch_records(&ep.epoch_file)?;
                &recs_guard
            };
            for (pos, &si) in needed_vec.iter().enumerate() {
                let zp = if cfg.detrend {
                    let st = &catalog[si];
                    plane.eval(st.x_ref, st.y_ref)
                } else {
                    zp_scalar
                };
                let r = &recs[si];
                flux_table[pos][ei] = r.flux(cfg.aperture) * zp;
                clean_table[pos][ei] = r.dq_clean(cfg.aperture);
                if pos < n_err {
                    err_table[pos][ei] = r.flux_err(cfg.aperture) * zp;
                }
                if pos < n_top {
                    r15_table[pos][ei] = r.flux_r15 * zp;
                    r15_clean_table[pos][ei] = r.dq_clean(ApertureChoice::R15);
                    r35_table[pos][ei] = r.flux_r35 * zp;
                    r35_clean_table[pos][ei] = r.dq_clean(ApertureChoice::R35);
                    psf_table[pos][ei] = if r.has_psf_dia() {
                        r.flux_psf * zp
                    } else {
                        0.0
                    };
                    psf_clean_table[pos][ei] = r.has_psf_dia() && r.dq_clean(ApertureChoice::Psf);
                    // Genuine independent DIA channel (exclude master epoch where DIA == PSF,
                    // and require explicit RCE3 PSF+DIA flags so unflagged/stale values stay UNAVAILABLE).
                    dia_table[pos][ei] = if r.has_psf_dia() && r.has_dia() {
                        r.flux_dia * zp
                    } else {
                        0.0
                    };
                    dia_clean_table[pos][ei] = ei != master_idx
                        && r.has_psf_dia()
                        && r.has_dia()
                        && r.dq_clean(ApertureChoice::Dia);
                    dx_table[pos][ei] = r.dx_px;
                    dy_table[pos][ei] = r.dy_px;
                }
            }
        }
    }
    drop(loaded_epochs);

    // Load 15x15 cutouts ONLY for the selected top candidates from full RCS1 stamp cubes
    // (if archived) OR from compact isolated `analysis/candidate_stamps.json`!
    let n_st = manifest.stamp_size * manifest.stamp_size;
    let mut cand_stamps: Vec<Vec<Option<Vec<f32>>>> = vec![vec![None; n_epochs]; top_indices.len()];
    let cand_store_opt = load_candidate_stamp_store(archive);
    if !top_indices.is_empty() {
        for (ei, ep) in accepted_entries.iter().enumerate() {
            let zp = zp_scales[ei];
            if let Some(ref sf) = ep.stamp_file {
                if let Ok((_, ep_stamps)) = archive.load_epoch_stamps(sf) {
                    for (ci, &si) in top_indices.iter().enumerate() {
                        if let Some(st) = ep_stamps.get(si) {
                            let scaled: Vec<f32> = st.iter().take(n_st).map(|&v| v * zp).collect();
                            cand_stamps[ci][ei] =
                                Some(isolate_stamp_radial(&scaled, manifest.stamp_size));
                        }
                    }
                    continue;
                }
            }
            if let Some(ref store) = cand_store_opt {
                if store.stamp_size == manifest.stamp_size {
                    for (ci, &si) in top_indices.iter().enumerate() {
                        let sid = catalog[si].id;
                        if let Some(st) = store.stars.get(&sid).and_then(|m| m.get(&ep.obs_id)) {
                            if st.len() == n_st {
                                let scaled: Vec<f32> = st
                                    .iter()
                                    .map(|&v| ((v * zp) * 100.0).round() / 100.0)
                                    .collect();
                                cand_stamps[ci][ei] = Some(scaled);
                            }
                        }
                    }
                }
            }
        }
    }

    // Optional Phase 2 SysRem basis: reuse the Pass-1a 4-mode basis when trained (ensuring exact
    // consistency between empirical floor calibration, Pass-2 screening, and Pass-4 proof packets),
    // otherwise fit from quiet comparison stars in `needed_vec` when `cfg.detrend` is active.
    let sysrem_basis = if let Some(early) = early_sysrem_basis {
        Some(early)
    } else if cfg.detrend && n_epochs >= 10 {
        let mut ref_rels = Vec::new();
        let mut ref_errs = Vec::new();
        let mut ref_cleans = Vec::new();
        for (pos, &si) in needed_vec.iter().enumerate() {
            if star_var_chi2[si] > 0.0 && star_var_chi2[si] < 2.2 && median_fluxes[si] > 0.0 {
                let mf = median_fluxes[si];
                let sys_e = mf * cfg.sys_floor_frac;
                ref_rels.push(
                    flux_table[pos]
                        .iter()
                        .map(|&f| if mf > 0.0 { f / mf } else { 1.0 })
                        .collect(),
                );
                ref_errs.push(
                    err_table[pos]
                        .iter()
                        .map(|&e| ((e * e + sys_e * sys_e).sqrt() / mf.max(1e-6)).max(0.001))
                        .collect(),
                );
                ref_cleans.push(clean_table[pos].clone());
            }
        }
        Some(crate::detrend::SysRemBasis::fit(
            &ref_rels,
            &ref_errs,
            &ref_cleans,
            4,
        ))
    } else {
        None
    };

    // Apply SysRem consistently across ALL Pass-3/4 channels (`flux_table` for targets,
    // comparison stars & local neighbors, plus `r15`/`r35`/`psf`/`dia` for candidate packets)
    // when `--detrend` is active, so un-detrended comparison stars or PSF/DIA channels can NEVER
    // falsely contradict a SysRem-detrended shallow transit or microlensing signal!
    if cfg.detrend {
        if let Some(ref sb) = sysrem_basis {
            let mut tmp_rel = vec![1.0f32; n_epochs];
            let mut tmp_err = vec![0.02f32; n_epochs];
            for (pos, &si) in needed_vec.iter().enumerate() {
                let mf = median_fluxes[si];
                if !mf.is_finite() || mf <= 0.0 {
                    continue;
                }
                let eff_floor = lookup_empirical_sys_floor(
                    &empirical_noise_bins,
                    median_mags[si],
                    cfg.sys_floor_frac,
                );
                let sys_e = mf * eff_floor;
                for ei in 0..n_epochs {
                    let f = flux_table[pos][ei];
                    let fe = err_table[pos][ei];
                    tmp_rel[ei] = f / mf;
                    tmp_err[ei] = ((fe * fe + sys_e * sys_e).sqrt() / mf).max(0.001);
                }
                sb.apply_in_place(&mut tmp_rel, &tmp_err, &clean_table[pos]);
                for ei in 0..n_epochs {
                    if clean_table[pos][ei] && tmp_rel[ei].is_finite() && tmp_rel[ei] > 0.0 {
                        flux_table[pos][ei] = tmp_rel[ei] * mf;
                    }
                }
                if pos < n_top {
                    let detrend_aux = |row: &mut [f32], mask: &[bool]| {
                        let mut vals: Vec<f32> = (0..n_epochs)
                            .filter(|&ei| mask[ei] && row[ei].is_finite() && row[ei] > 0.0)
                            .map(|ei| row[ei])
                            .collect();
                        if vals.len() < 10 {
                            return;
                        }
                        vals.sort_by(|a, b| a.total_cmp(b));
                        let amf = symmetric_median_f32(&vals);
                        if !amf.is_finite() || amf <= 0.0 {
                            return;
                        }
                        let mut arel: Vec<f32> = (0..n_epochs)
                            .map(|ei| if mask[ei] { row[ei] / amf } else { 1.0 })
                            .collect();
                        sb.apply_in_place(&mut arel, &tmp_err, mask);
                        for ei in 0..n_epochs {
                            if mask[ei] && arel[ei].is_finite() && arel[ei] > 0.0 {
                                row[ei] = arel[ei] * amf;
                            }
                        }
                    };
                    detrend_aux(&mut r15_table[pos], &r15_clean_table[pos]);
                    detrend_aux(&mut r35_table[pos], &r35_clean_table[pos]);
                    detrend_aux(&mut psf_table[pos], &psf_clean_table[pos]);
                    let dia_valid_cnt = (0..n_epochs)
                        .filter(|&ei| dia_clean_table[pos][ei] && dia_table[pos][ei].is_finite())
                        .count();
                    if dia_valid_cnt >= 10 {
                        let mut drel: Vec<f32> = (0..n_epochs)
                            .map(|ei| {
                                if dia_clean_table[pos][ei] && dia_table[pos][ei].is_finite() {
                                    (1.0 + dia_table[pos][ei] / mf).max(0.05)
                                } else {
                                    1.0
                                }
                            })
                            .collect();
                        sb.apply_in_place(&mut drel, &tmp_err, &dia_clean_table[pos]);
                        for ei in 0..n_epochs {
                            if dia_clean_table[pos][ei] && drel[ei].is_finite() {
                                dia_table[pos][ei] = (drel[ei] - 1.0) * mf;
                            }
                        }
                    }
                }
            }
        }
    }

    // Offline multi-channel transient analysis (Channel B: Solar System movers + Channel C: new-source
    // explosions/novae) directly from archived `transients/*.rctd1.lz4` with ZERO NASA re-downloads!
    // Fail closed on EVERY archived RCTD1 file (even when < 3 epochs exist!) by verifying manifest
    // SHA-256 digest, binary bounds, and mjd_mid alignment before proceeding.
    let transient_epochs_avail = accepted_entries
        .iter()
        .filter(|e| e.transient_file.is_some())
        .count();
    for ep in &accepted_entries {
        if ep.transient_file.is_some() {
            archive.verify_epoch_transient(ep)?;
        }
    }
    let mover_mask = if transient_epochs_avail >= crate::transients::MIN_MOVER_LINK_EPOCHS {
        let (_rep, mask) = crate::transients::link_movers_from_archive(
            archive,
            crate::transients::MIN_MOVER_LINK_EPOCHS,
            0.5,
            1600.0,
            cfg.write_outputs,
        )?;
        Some(mask)
    } else {
        if cfg.write_outputs {
            let adir = archive.analysis_dir();
            let _ = fs::remove_file(adir.join("movers.json"));
            let _ = fs::remove_file(adir.join("movers.ades.psv"));
        }
        None
    };
    if transient_epochs_avail >= crate::transients::MIN_NEW_SOURCE_EPOCHS {
        let _ = crate::transients::find_new_source_transients(
            archive,
            mover_mask.as_ref(),
            crate::transients::MIN_NEW_SOURCE_EPOCHS,
            cfg.write_outputs,
        )?;
    } else if cfg.write_outputs {
        let _ = fs::remove_file(archive.analysis_dir().join("new_sources.json"));
    }

    let build_packet = |ci: usize, sc: &StarScore| -> ProofPacket {
        let si = sc.si;
        let pos = needed_pos[&si];
        let ms = &catalog[si];

        let mut lc_points = Vec::with_capacity(n_epochs);
        let mut hrs = Vec::with_capacity(n_epochs);
        let mut rfl = Vec::with_capacity(n_epochs);
        let mut rer = Vec::with_capacity(n_epochs);
        let mut val_mask = Vec::with_capacity(n_epochs);

        let eff_sys_floor =
            lookup_empirical_sys_floor(&empirical_noise_bins, sc.med_mag, cfg.sys_floor_frac);
        let sys_err = sc.med_f * eff_sys_floor;
        for (ei, em) in epoch_metas.iter().enumerate() {
            let f = flux_table[pos][ei];
            let fe = err_table[pos][ei];
            let tot_err = (fe * fe + sys_err * sys_err).sqrt().max(1e-6);
            let rel_f = if sc.med_f > 0.0 { f / sc.med_f } else { 1.0 };
            let rel_e = if sc.med_f > 0.0 {
                tot_err / sc.med_f
            } else {
                0.02
            };
            let ok = clean_table[pos][ei] && f.is_finite() && f > 0.0;
            hrs.push(em.hours_since_start);
            rfl.push(rel_f);
            rer.push(rel_e);
            val_mask.push(ok);
        }

        if cfg.detrend {
            // Note: `flux_table[pos]` was already SysRem-detrended consistently across targets,
            // comparison stars, and auxiliary channels above; apply per-star 2D sub-pixel phase
            // & centroid decorrelation here.
            rfl = crate::detrend::detrend_subpixel_and_centroid(
                &rfl,
                &rer,
                &dx_table[pos],
                &dy_table[pos],
                &val_mask,
            );
        }

        for (ei, em) in epoch_metas.iter().enumerate() {
            let rel_f = rfl[ei];
            let f = if cfg.detrend && sc.med_f > 0.0 {
                rel_f * sc.med_f
            } else {
                flux_table[pos][ei]
            };
            let fe = err_table[pos][ei];
            let ok = val_mask[ei];
            lc_points.push(LightCurvePoint {
                epoch_idx: ei,
                hours: em.hours_since_start,
                flux: (f * 100.0).round() / 100.0,
                flux_err: (fe * 100.0).round() / 100.0,
                rel_flux: (rel_f * 10000.0).round() / 10000.0,
                ab_mag: (flux_to_ab_mag(f.max(1e-3), manifest.pixel_area_sr) * 1000.0).round()
                    / 1000.0,
                dx_px: (dx_table[pos][ei] * 1000.0).round() / 1000.0,
                dy_px: (dy_table[pos][ei] * 1000.0).round() / 1000.0,
                dq_clean: ok,
            });
        }

        // STRICT VALIDITY MASK: invalid/DQ-flagged epochs NEVER enter BLS or Paczynski fitting!
        let planet_analysis = analyze_light_curve(&hrs, &rfl, &rer, &val_mask, 1.0, 0.5);

        let classification = classify_proof_signal(
            &planet_analysis,
            sc.max_dip_sig,
            sc.max_spike_sig,
            sc.eta,
            sc.chi2_red,
        )
        .to_string();

        let mut ratios_blend: Vec<f32> = (0..n_epochs)
            .filter(|&ei| val_mask[ei] && r15_table[pos][ei] > 1e-3 && r35_table[pos][ei] > 1e-3)
            .map(|ei| r35_table[pos][ei] / r15_table[pos][ei])
            .collect();
        ratios_blend.sort_by(|a, b| a.total_cmp(b));
        let aperture_blend_ratio = ratios_blend
            .get(ratios_blend.len() / 2)
            .copied()
            .unwrap_or(1.0);

        let extreme_ep = if sc.max_dip_sig >= sc.max_spike_sig {
            sc.min_ep
        } else {
            sc.max_ep
        };
        let mut cent_sq = 0.0f64;
        let mut cent_n = 0usize;
        for ei in 0..n_epochs {
            if val_mask[ei] {
                let dx = dx_table[pos][ei];
                let dy = dy_table[pos][ei];
                cent_sq += (dx * dx + dy * dy) as f64;
                cent_n += 1;
            }
        }
        let centroid_rms = if cent_n > 0 {
            (cent_sq / cent_n as f64).sqrt() as f32
        } else {
            0.0
        };
        let event_shift = dx_table[pos][extreme_ep].hypot(dy_table[pos][extreme_ep]);
        let mut vetting_status = if event_shift <= 0.25 && centroid_rms <= 0.25 {
            "PASS"
        } else if event_shift <= 0.50 {
            "CHECK_CENTROID"
        } else {
            "BLEND_WARNING"
        }
        .to_string();

        // Cross-channel asteroid veto: if a confirmed moving Solar System object crossed within
        // 3.5 px of this star during its peak brightening epoch, veto the false brightening!
        if vetting_status == "PASS" && sc.max_spike_sig > sc.max_dip_sig {
            if let (Some(ref mask), Some(ep)) = (&mover_mask, accepted_entries.get(extreme_ep)) {
                if mask
                    .crossing_track_obs(&ep.obs_id, ms.x_ref, ms.y_ref, 3.5)
                    .is_some()
                {
                    vetting_status = "SOLAR_SYSTEM_CROSSING".to_string();
                }
            }
        }

        let (disc_group, ev_badge) = classify_7group_signal(
            &planet_analysis,
            &classification,
            &vetting_status,
            sc.amp_mag,
            sc.max_dip_sig,
            sc.max_spike_sig,
            sc.eta,
            sc.chi2_red,
        );

        let comparison_stars: Vec<ComparisonStarCurve> = comp_lists[ci]
            .iter()
            .map(|&(j, dist)| {
                let cpos = needed_pos[&j];
                let mf = median_fluxes[j];
                let rels: Vec<f32> = flux_table[cpos]
                    .iter()
                    .map(|&f| ((f / mf) * 10000.0).round() / 10000.0)
                    .collect();
                ComparisonStarCurve {
                    star_id: catalog[j].id,
                    x: (catalog[j].x_ref * 100.0).round() / 100.0,
                    y: (catalog[j].y_ref * 100.0).round() / 100.0,
                    distance_px: (dist * 10.0).round() / 10.0,
                    median_ab_mag: (median_mags[j] * 100.0).round() / 100.0,
                    rel_fluxes: rels,
                }
            })
            .collect();

        // Only combine valid non-missing stamps into median reference!
        let mut stamp_ref = vec![0.0f32; n_st];
        let mut stamp_min = vec![0.0f32; n_st];
        let mut stamp_max = vec![0.0f32; n_st];
        let mut stamp_diff = vec![0.0f32; n_st];
        let has_stamps = cand_stamps[ci].iter().any(|o| o.is_some());
        if has_stamps {
            let mut col_vals = Vec::with_capacity(n_epochs);
            for k in 0..n_st {
                col_vals.clear();
                for ei in 0..n_epochs {
                    if val_mask[ei] {
                        if let Some(ref st) = cand_stamps[ci][ei] {
                            col_vals.push(st[k]);
                        }
                    }
                }
                if !col_vals.is_empty() {
                    let mid = col_vals.len() / 2;
                    let (_, m, _) = col_vals.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                    stamp_ref[k] = (*m * 10.0).round() / 10.0;
                }
            }
            if let Some(ref st) = cand_stamps[ci][sc.min_ep] {
                stamp_min = st.iter().map(|&v| (v * 10.0).round() / 10.0).collect();
            }
            if let Some(ref st) = cand_stamps[ci][sc.max_ep] {
                stamp_max = st.iter().map(|&v| (v * 10.0).round() / 10.0).collect();
            }
            let extreme_stamp = if sc.max_dip_sig >= sc.max_spike_sig {
                &stamp_min
            } else {
                &stamp_max
            };
            stamp_diff = extreme_stamp
                .iter()
                .zip(stamp_ref.iter())
                .map(|(&e, &r)| ((e - r) * 10.0).round() / 10.0)
                .collect();
        }

        let epoch_stamps: Vec<Vec<f32>> = if has_stamps {
            cand_stamps[ci]
                .iter()
                .map(|o| {
                    o.as_ref()
                        .map(|st| st.iter().map(|&v| (v * 10.0).round() / 10.0).collect())
                        .unwrap_or_default()
                })
                .collect()
        } else {
            Vec::new()
        };

        let dq_clean_count = lc_points.iter().filter(|pt| pt.dq_clean).count();
        let clean_epoch_count = if planet_analysis.valid_epochs_used > 0 {
            planet_analysis.valid_epochs_used.min(dq_clean_count)
        } else {
            dq_clean_count
        };
        // Separate coverage from evidence confidence (Astra P0 #4): never auto-promote
        // ExplosionTransient to HIGH when clean coverage is below the confidence threshold
        // or when vetting did not pass!
        let confidence = if vetting_status == "PASS" {
            crate::planet::confidence_tier_for_epochs(clean_epoch_count).to_string()
        } else {
            "LOW".to_string()
        };

        ProofPacket {
            star_id: ms.id,
            classification,
            discovery_group: Some(disc_group),
            evidence_badge: Some(ev_badge),
            confidence: Some(confidence),
            confidence_reasons: Vec::new(),
            confidence_policy_version: Some(crate::confidence::CONFIDENCE_POLICY_VERSION),
            psf_evidence: None,
            dia_evidence: None,
            vetting_status,
            aperture_used: cfg.aperture.as_str().to_string(),
            catalog_digest: manifest.catalog_digest.clone(),
            snapshot_digest: manifest.snapshot_digest.clone(),
            x_ref: (ms.x_ref * 100.0).round() / 100.0,
            y_ref: (ms.y_ref * 100.0).round() / 100.0,
            ra_deg: ms.ra_deg.map(|v| (v * 1e7).round() / 1e7),
            dec_deg: ms.dec_deg.map(|v| (v * 1e7).round() / 1e7),
            ra_v1: manifest.ra_v1,
            dec_v1: manifest.dec_v1,
            median_ab_mag: (sc.med_mag * 100.0).round() / 100.0,
            median_snr: (ms.ref_snr * 10.0).round() / 10.0,
            amplitude_mag: (sc.amp_mag * 1000.0).round() / 1000.0,
            var_chi2_red: (sc.chi2_red * 100.0).round() / 100.0,
            von_neumann_eta: (sc.eta * 1000.0).round() / 1000.0,
            max_dip_sigma: (sc.max_dip_sig * 100.0).round() / 100.0,
            max_spike_sigma: (sc.max_spike_sig * 100.0).round() / 100.0,
            aperture_blend_ratio: (aperture_blend_ratio * 1000.0).round() / 1000.0,
            fwhm_px: (ms.fwhm_px * 100.0).round() / 100.0,
            sharpness: (ms.sharpness * 100.0).round() / 100.0,
            roundness: (ms.roundness * 1000.0).round() / 1000.0,
            is_extended: ms.is_extended,
            centroid_rms_px: (centroid_rms * 1000.0).round() / 1000.0,
            event_centroid_shift_px: (event_shift * 1000.0).round() / 1000.0,
            ref_epoch: ref_epoch_idx,
            min_epoch: sc.min_ep,
            max_epoch: sc.max_ep,
            planet_analysis,
            light_curve: lc_points,
            comparison_stars,
            stamp_size: manifest.stamp_size,
            stamp_ref,
            stamp_min,
            stamp_max,
            stamp_diff,
            epoch_stamps,
        }
    };

    let mut packets: Vec<ProofPacket> = if top_scores.len() >= 16 && n_threads_re > 1 {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let next_idx = AtomicUsize::new(0);
        let ts_ref = top_scores.as_slice();
        let bp = &build_packet;
        let worker_results: Vec<Vec<(usize, ProofPacket)>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..n_threads_re)
                .map(|_| {
                    let next_ref = &next_idx;
                    s.spawn(move || {
                        let mut local = Vec::new();
                        loop {
                            let ci = next_ref.fetch_add(1, Ordering::Relaxed);
                            if ci >= ts_ref.len() {
                                break;
                            }
                            local.push((ci, bp(ci, &ts_ref[ci])));
                        }
                        local
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mut slots: Vec<Option<ProofPacket>> = (0..top_scores.len()).map(|_| None).collect();
        for batch in worker_results {
            for (ci, pkt) in batch {
                slots[ci] = Some(pkt);
            }
        }
        slots.into_iter().map(Option::unwrap).collect()
    } else {
        top_scores
            .iter()
            .enumerate()
            .map(|(ci, sc)| build_packet(ci, sc))
            .collect()
    };

    // Shared pre-classification hard-veto & authoritative 3-tier confidence pass (`det-v8`):
    // 1. Chip-wide dip (`epoch_sys_dip`) AND positive-excursion (`epoch_sys_spike`) systematics,
    // 2. Correlated transit pairs (Pearson r >= 0.65 on >= 2 shared in-transit epochs),
    // 3. Multi-aperture dilution (`BLENDED_BINARY`), PSF/DIA confirmation, r15/r35 outward blends,
    //    and comparison-star co-dips across ALL dip & brightening candidates,
    // 4. Preserved ambiguous model evidence (`FitAmbiguity` + 2-pt cadence-limited dips -> MEDIUM),
    // 5. Authoritative `evaluate_stellar_confidence` assigning `HIGH / MEDIUM / LOW / VETOED / INSUFFICIENT`.
    use crate::confidence::{
        evaluate_stellar_confidence, hard_veto_from_status, ChannelEvidence, ReasonCode,
        StellarConfidenceInput,
    };

    let packet_in_tr_epochs: Vec<Vec<usize>> = packets
        .iter()
        .map(|p| {
            if let Some(ref tr) = p.planet_analysis.transit {
                let f_out = tr.model_rel_flux.iter().copied().fold(0.0f32, f32::max);
                p.light_curve
                    .iter()
                    .enumerate()
                    .filter(|&(ei, pt)| {
                        pt.dq_clean
                            && tr
                                .model_rel_flux
                                .get(ei)
                                .is_some_and(|&m| f_out > 0.0 && m < f_out * 0.99985)
                    })
                    .map(|(ei, _)| ei)
                    .collect()
            } else {
                Vec::new()
            }
        })
        .collect();

    let mut hard_vetoes: Vec<Vec<ReasonCode>> = packets
        .iter()
        .map(|p| {
            hard_veto_from_status(&p.vetting_status)
                .into_iter()
                .collect()
        })
        .collect();
    let mut ambiguity_reasons: Vec<Vec<ReasonCode>> = vec![Vec::new(); packets.len()];
    let mut psf_available = vec![false; packets.len()];
    let mut psf_confirmed = vec![false; packets.len()];
    let mut dia_confirmed = vec![false; packets.len()];
    let mut psf_evidence = vec![ChannelEvidence::Unavailable; packets.len()];
    let mut dia_evidence = vec![ChannelEvidence::Unavailable; packets.len()];
    for pi in 0..packets.len() {
        if let Some(&si) = top_indices.get(pi) {
            if let Some(&pos) = needed_pos.get(&si) {
                let has_psf = (0..n_epochs).any(|ei| {
                    psf_clean_table[pos][ei]
                        && psf_table[pos][ei].is_finite()
                        && psf_table[pos][ei] > 0.0
                });
                let has_dia = (0..n_epochs).any(|ei| {
                    dia_clean_table[pos][ei]
                        && dia_table[pos][ei].is_finite()
                        && dia_table[pos][ei] > 0.0
                });
                psf_evidence[pi] = if has_psf {
                    ChannelEvidence::InsufficientSamples
                } else {
                    ChannelEvidence::Unavailable
                };
                dia_evidence[pi] = if has_dia {
                    ChannelEvidence::InsufficientSamples
                } else {
                    ChannelEvidence::Unavailable
                };
            }
        }
    }

    let mut sys_vetoed = vec![false; packets.len()];
    let mut corr_vetoed = vec![false; packets.len()];
    for (pi, p) in packets.iter().enumerate() {
        let is_dip_dom =
            p.classification == "transit_candidate" || p.max_dip_sigma >= p.max_spike_sigma;
        if is_dip_dom {
            let in_eps = &packet_in_tr_epochs[pi];
            if p.classification == "transit_candidate" && !in_eps.is_empty() {
                let n_sys = in_eps
                    .iter()
                    .filter(|&&ei| epoch_sys_dip.get(ei).copied().unwrap_or(false))
                    .count();
                if n_sys * 5 >= in_eps.len() * 2 {
                    sys_vetoed[pi] = true;
                }
            } else if p.max_dip_sigma >= 3.5 {
                let min_rel = p
                    .light_curve
                    .iter()
                    .filter(|pt| pt.dq_clean)
                    .map(|pt| pt.rel_flux as f64)
                    .fold(1.0f64, f64::min);
                let max_dip = (1.0 - min_rel).max(0.0);
                if max_dip >= 0.008 {
                    let thr = 1.0 - 0.50 * max_dip;
                    let dip_eps: Vec<usize> = p
                        .light_curve
                        .iter()
                        .enumerate()
                        .filter(|&(_, pt)| pt.dq_clean && (pt.rel_flux as f64) <= thr)
                        .map(|(ei, _)| ei)
                        .collect();
                    if !dip_eps.is_empty() {
                        let sys_hits: Vec<usize> = dip_eps
                            .iter()
                            .copied()
                            .filter(|&ei| epoch_sys_dip.get(ei).copied().unwrap_or(false))
                            .collect();
                        let max_sys_dip = sys_hits
                            .iter()
                            .map(|&ei| epoch_med_dip_frac.get(ei).copied().unwrap_or(0.0))
                            .fold(0.0f64, f64::max);
                        // Compare against the chip's ACTUAL systematic dip amplitude so a 25%
                        // synchronized blackout vetoes 25% dips while 2% Bulge scatter never
                        // vetoes a 50% eclipsing binary!
                        let amp_compatible =
                            p.amplitude_mag <= 0.12 || max_dip <= 2.5 * max_sys_dip;
                        if amp_compatible && sys_hits.len() * 5 >= dip_eps.len() * 2 {
                            sys_vetoed[pi] = true;
                        }
                    }
                }
            }
        } else if p.max_spike_sigma >= 3.5 {
            let max_rel = p
                .light_curve
                .iter()
                .filter(|pt| pt.dq_clean)
                .map(|pt| pt.rel_flux as f64)
                .fold(1.0f64, f64::max);
            let max_spk = (max_rel - 1.0).max(0.0);
            if max_spk >= 0.012 {
                let thr = 1.0 + 0.50 * max_spk;
                let bright_eps: Vec<usize> = p
                    .light_curve
                    .iter()
                    .enumerate()
                    .filter(|&(_, pt)| pt.dq_clean && (pt.rel_flux as f64) >= thr)
                    .map(|(ei, _)| ei)
                    .collect();
                if !bright_eps.is_empty() {
                    let sys_hits: Vec<usize> = bright_eps
                        .iter()
                        .copied()
                        .filter(|&ei| epoch_sys_spike.get(ei).copied().unwrap_or(false))
                        .collect();
                    let max_sys_spk = sys_hits
                        .iter()
                        .map(|&ei| epoch_med_spike_frac.get(ei).copied().unwrap_or(0.0))
                        .fold(0.0f64, f64::max);
                    // Compare against the chip's ACTUAL positive jump amplitude so a synchronized
                    // +25% jump vetoes +25% fake flares while 2% Bulge scatter never vetoes a real
                    // +23% stellar flare!
                    let amp_compatible = p.amplitude_mag <= 0.15 || max_spk <= 2.5 * max_sys_spk;
                    if amp_compatible && sys_hits.len() * 5 >= bright_eps.len() * 2 {
                        sys_vetoed[pi] = true;
                    }
                }
            }
        }
    }
    for i in 0..packets.len() {
        if packets[i].classification != "transit_candidate" || packet_in_tr_epochs[i].len() < 2 {
            continue;
        }
        for j in (i + 1)..packets.len() {
            if packets[j].classification != "transit_candidate" || packet_in_tr_epochs[j].len() < 2
            {
                continue;
            }
            let shared = packet_in_tr_epochs[i]
                .iter()
                .filter(|ep| packet_in_tr_epochs[j].contains(ep))
                .count();
            if shared >= 2
                && (shared * 2 >= packet_in_tr_epochs[i].len()
                    || shared * 2 >= packet_in_tr_epochs[j].len())
            {
                let mut xs = Vec::new();
                let mut ys = Vec::new();
                for (a, b) in packets[i]
                    .light_curve
                    .iter()
                    .zip(packets[j].light_curve.iter())
                {
                    if a.dq_clean && b.dq_clean {
                        xs.push(a.rel_flux as f64);
                        ys.push(b.rel_flux as f64);
                    }
                }
                if xs.len() >= 6 {
                    let mx = xs.iter().sum::<f64>() / xs.len() as f64;
                    let my = ys.iter().sum::<f64>() / ys.len() as f64;
                    let mut num = 0.0;
                    let mut vx = 0.0;
                    let mut vy = 0.0;
                    for (&x, &y) in xs.iter().zip(ys.iter()) {
                        let dx = x - mx;
                        let dy = y - my;
                        num += dx * dy;
                        vx += dx * dx;
                        vy += dy * dy;
                    }
                    let denom = (vx * vy).sqrt();
                    if denom > 1e-12 && (num / denom) >= 0.65 {
                        sys_vetoed[i] = true;
                        sys_vetoed[j] = true;
                        corr_vetoed[i] = true;
                        corr_vetoed[j] = true;
                    }
                }
            }
        }
    }
    // Local pairwise brightening correlation check (`det-v10`): catches bright co-occurring
    // local positive artifacts (ghost reflections, diffraction spikes, sky-patch jumps within
    // 250 px) whose affected neighbors exceed `star_var_chi2 >= 2.2` and therefore are not
    for (pi, &is_sys) in sys_vetoed.iter().enumerate() {
        if is_sys {
            let rc = if corr_vetoed[pi] {
                ReasonCode::CorrelatedEvents
            } else {
                ReasonCode::ChipSystematic
            };
            if !hard_vetoes[pi].contains(&rc) {
                hard_vetoes[pi].push(rc);
            }
            if packets[pi].vetting_status == "PASS" {
                packets[pi].vetting_status = "EPOCH_SYSTEMATIC".to_string();
            }
        }
    }

    // Synchronized event-epoch cluster veto (`det-v11`): catches localized-region or start-of-visit
    // thermal/persistence settling ramps (e.g., M13 core `ep=3..11`) where >= 12 distinct PASS
    // brightening/microlensing packets simultaneously peak on the exact same `±1` epoch window
    // (a physical impossibility for independent astrophysical microlensing/flares!). Protects
    // genuine bright flares/supernovae whose amplitude exceeds 3x the synchronized group median.
    if n_epochs >= 6 && packets.len() >= 12 {
        let mut bright_pkt_eps: Vec<(usize, Vec<usize>, f64)> = Vec::new();
        for (pi, p) in packets.iter().enumerate() {
            let is_bright = p.vetting_status == "PASS"
                && ((p.max_spike_sigma >= 3.5
                    && p.max_spike_sigma > p.max_dip_sigma
                    && p.classification != "transit_candidate")
                    || p.planet_analysis.microlensing.is_some());
            if !is_bright {
                continue;
            }
            let max_rel = p
                .light_curve
                .iter()
                .filter(|pt| pt.dq_clean)
                .map(|pt| pt.rel_flux as f64)
                .fold(1.0f64, f64::max);
            let max_spk = (max_rel - 1.0).max(0.0);
            if max_spk < 0.015 {
                continue;
            }
            let thr = 1.0 + 0.45 * max_spk;
            let eps: Vec<usize> = p
                .light_curve
                .iter()
                .enumerate()
                .filter(|&(_, pt)| pt.dq_clean && (pt.rel_flux as f64) >= thr)
                .map(|(ei, _)| ei)
                .collect();
            if eps.len() >= 2 && eps.len() * 3 <= n_epochs {
                bright_pkt_eps.push((pi, eps, max_spk));
            }
        }
        let total_bright = bright_pkt_eps.len();
        if total_bright >= 12 {
            let mut ep_win_stars = vec![0usize; n_epochs];
            for (_, eps, _) in &bright_pkt_eps {
                let mut seen = vec![false; n_epochs];
                for &ei in eps {
                    let lo = ei.saturating_sub(1);
                    let hi = (ei + 1).min(n_epochs - 1);
                    for s in &mut seen[lo..=hi] {
                        *s = true;
                    }
                }
                for (ei, &hit) in seen.iter().enumerate() {
                    if hit {
                        ep_win_stars[ei] += 1;
                    }
                }
            }
            let is_sync_ep: Vec<bool> = ep_win_stars
                .iter()
                .map(|&cnt| cnt >= 25 || (cnt >= 12 && cnt * 4 >= total_bright))
                .collect();
            if is_sync_ep.iter().any(|&v| v) {
                let mut sync_spks: Vec<f64> = Vec::new();
                let mut flagged_pkts: Vec<(usize, f64)> = Vec::new();
                for (pi, eps, max_spk) in &bright_pkt_eps {
                    let overlap = eps.iter().filter(|&&ei| is_sync_ep[ei]).count();
                    if overlap * 5 >= eps.len() * 2 {
                        sync_spks.push(*max_spk);
                        flagged_pkts.push((*pi, *max_spk));
                    }
                }
                if sync_spks.len() >= 12 {
                    sync_spks.sort_by(|a, b| a.total_cmp(b));
                    let med_sync_spk = sync_spks[sync_spks.len() / 2].max(0.02);
                    for (pi, max_spk) in flagged_pkts {
                        if max_spk <= 3.0 * med_sync_spk {
                            if !hard_vetoes[pi].contains(&ReasonCode::ChipSystematic) {
                                hard_vetoes[pi].push(ReasonCode::ChipSystematic);
                            }
                            if packets[pi].vetting_status == "PASS" {
                                packets[pi].vetting_status = "EPOCH_SYSTEMATIC".to_string();
                            }
                        }
                    }
                }
            }
        }
    }

    // Quota-independent local brightening correlation check (`det-v10`): catches bright
    // co-occurring local positive artifacts (ghost reflections, diffraction spikes, sky-patch
    // jumps within 250 px) against ALL qualifying nearby brightening stars in `local_bright_lists`
    // (loaded independently of `top_candidates` / shortlist truncation!). Runs AFTER chip-wide
    // `EPOCH_SYSTEMATIC` so synchronized full-detector jumps keep their `EPOCH_SYSTEMATIC` label.
    let mut local_bright_corr = vec![false; packets.len()];
    for (pi, p) in packets.iter().enumerate() {
        let is_bright = p.vetting_status == "PASS"
            && p.max_spike_sigma >= 3.5
            && p.max_spike_sigma > p.max_dip_sigma
            && p.classification != "transit_candidate";
        if !is_bright {
            continue;
        }
        let max_rel = p
            .light_curve
            .iter()
            .filter(|pt| pt.dq_clean)
            .map(|pt| pt.rel_flux as f64)
            .fold(1.0f64, f64::max);
        let max_spk = (max_rel - 1.0).max(0.0);
        if max_spk < 0.015 {
            continue;
        }
        let thr = 1.0 + 0.45 * max_spk;
        let my_eps: Vec<usize> = p
            .light_curve
            .iter()
            .enumerate()
            .filter(|&(_, pt)| pt.dq_clean && (pt.rel_flux as f64) >= thr)
            .map(|(ei, _)| ei)
            .collect();
        if my_eps.len() < 2 {
            continue;
        }

        let Some(nb_list) = local_bright_lists.get(pi) else {
            continue;
        };
        for &nj in nb_list {
            let Some(&npos) = needed_pos.get(&nj) else {
                continue;
            };
            let nmf = median_fluxes[nj] as f64;
            if !nmf.is_finite() || nmf <= 0.0 {
                continue;
            }
            let nb_flux = &flux_table[npos];
            let nb_clean = &clean_table[npos];
            let mut nb_max_rel = 1.0f64;
            for ei in 0..n_epochs {
                if nb_clean[ei] && nb_flux[ei].is_finite() && nb_flux[ei] > 0.0 {
                    let r = nb_flux[ei] as f64 / nmf;
                    if r > nb_max_rel {
                        nb_max_rel = r;
                    }
                }
            }
            let nb_max_spk = (nb_max_rel - 1.0).max(0.0);
            if nb_max_spk < 0.015 {
                continue;
            }
            let nb_thr = 1.0 + 0.45 * nb_max_spk;
            let nb_eps: Vec<usize> = (0..n_epochs)
                .filter(|&ei| {
                    nb_clean[ei]
                        && nb_flux[ei].is_finite()
                        && nb_flux[ei] > 0.0
                        && (nb_flux[ei] as f64 / nmf) >= nb_thr
                })
                .collect();
            if nb_eps.len() < 2 {
                continue;
            }
            let shared_eps: Vec<usize> = my_eps
                .iter()
                .copied()
                .filter(|ep| nb_eps.contains(ep))
                .collect();
            let shared = shared_eps.len();
            if shared >= 2 && (shared * 2 >= my_eps.len() || shared * 2 >= nb_eps.len()) {
                let pearson_on_range = |lo: usize, hi: usize| -> Option<f64> {
                    let mut xs = Vec::new();
                    let mut ys = Vec::new();
                    for ei in lo..=hi {
                        let pt = &p.light_curve[ei];
                        if pt.dq_clean
                            && nb_clean[ei]
                            && nb_flux[ei].is_finite()
                            && nb_flux[ei] > 0.0
                        {
                            xs.push(pt.rel_flux as f64);
                            ys.push(nb_flux[ei] as f64 / nmf);
                        }
                    }
                    if xs.len() < 6 {
                        return None;
                    }
                    let mx = xs.iter().sum::<f64>() / xs.len() as f64;
                    let my = ys.iter().sum::<f64>() / ys.len() as f64;
                    let mut num = 0.0;
                    let mut vx = 0.0;
                    let mut vy = 0.0;
                    for (&x, &y) in xs.iter().zip(ys.iter()) {
                        let dx = x - mx;
                        let dy = y - my;
                        num += dx * dy;
                        vx += dx * dx;
                        vy += dy * dy;
                    }
                    let denom = (vx * vy).sqrt();
                    (denom > 1e-12).then_some(num / denom)
                };
                // Always check full-curve correlation; additionally check localized ±10-epoch
                // event-window correlation ONLY when BOTH stars are mutually localized to the
                // shared event epochs (so a periodic variable with many cycles never falsely
                // vetoes an isolated microlensing event while two M13 core stars sharing a
                // 9-epoch settling jump across 740 epochs are cleanly caught!).
                let r_full = pearson_on_range(0, n_epochs.saturating_sub(1)).unwrap_or(0.0);
                let mutually_localized = shared * 2 >= my_eps.len()
                    && shared * 2 >= nb_eps.len()
                    && my_eps.len() * 3 <= n_epochs
                    && nb_eps.len() * 3 <= n_epochs;
                let r_local = if mutually_localized {
                    let min_s = shared_eps.iter().copied().min().unwrap_or(0);
                    let max_s = shared_eps.iter().copied().max().unwrap_or(0);
                    let win_lo = min_s.saturating_sub(10);
                    let win_hi = (max_s + 10).min(n_epochs.saturating_sub(1));
                    pearson_on_range(win_lo, win_hi).unwrap_or(0.0)
                } else {
                    0.0
                };
                if r_full.max(r_local) >= 0.65 {
                    local_bright_corr[pi] = true;
                    break;
                }
            }
        }
    }
    for (pi, &is_corr) in local_bright_corr.iter().enumerate() {
        if is_corr {
            if !hard_vetoes[pi].contains(&ReasonCode::ComparisonCorrelated) {
                hard_vetoes[pi].push(ReasonCode::ComparisonCorrelated);
            }
            if packets[pi].vetting_status == "PASS" {
                packets[pi].vetting_status = "COMPARISON_CORRELATED".to_string();
            }
        }
    }

    // Multi-aperture dilution + independent PSF / DIA / comparison-star confirmation on ALL
    // dip-dominated AND brightening-dominated packets. Channel evidence (`psf_evidence`,
    // `dia_evidence`) is evaluated for ALL packets (including already-vetoed ones so fully
    // sampled vetoed packets report truthful CONFIRMED/CONTRADICTED rather than INSUFFICIENT_SAMPLES),
    // while vetting mutations apply strictly to previously-PASS packets.
    for (pi, pkt) in packets.iter_mut().enumerate() {
        let was_pass = pkt.vetting_status == "PASS";
        let Some(&si) = top_indices.get(pi) else {
            continue;
        };
        let Some(&pos) = needed_pos.get(&si) else {
            continue;
        };

        // --- A. Dip-dominated multi-channel vetting (transits, 2-pt dips, unexplained dimmings) ---
        let in_eps_tr = &packet_in_tr_epochs[pi];
        let is_dip_event = pkt.classification == "transit_candidate"
            || (in_eps_tr.len() >= 2 && pkt.max_dip_sigma >= pkt.max_spike_sigma * 0.75)
            || (pkt.max_dip_sigma >= 3.5 && pkt.max_dip_sigma >= pkt.max_spike_sigma);
        if is_dip_event {
            let fallback_dip_eps: Vec<usize> = if in_eps_tr.len() >= 2 {
                Vec::new()
            } else {
                let min_rel = pkt
                    .light_curve
                    .iter()
                    .filter(|pt| pt.dq_clean)
                    .map(|pt| pt.rel_flux as f64)
                    .fold(1.0f64, f64::min);
                let max_dip = (1.0 - min_rel).max(0.0);
                if max_dip >= 0.008 {
                    let thr = 1.0 - 0.40 * max_dip;
                    pkt.light_curve
                        .iter()
                        .enumerate()
                        .filter(|&(_, pt)| pt.dq_clean && (pt.rel_flux as f64) <= thr)
                        .map(|(ei, _)| ei)
                        .collect()
                } else {
                    Vec::new()
                }
            };
            let ev_eps: &[usize] = if in_eps_tr.len() >= 2 {
                in_eps_tr
            } else {
                &fallback_dip_eps
            };

            if ev_eps.len() >= 2 {
                let chan_depth = |table: &[f32], clean: &[bool]| -> Option<f64> {
                    let mut in_v = Vec::new();
                    let mut out_v = Vec::new();
                    for ei in 0..n_epochs {
                        let f = table[ei];
                        if clean[ei] && f.is_finite() && f > 0.0 {
                            if ev_eps.contains(&ei) {
                                in_v.push(f as f64);
                            } else {
                                out_v.push(f as f64);
                            }
                        }
                    }
                    if in_v.len() < 2 || out_v.len() < 4 {
                        return None;
                    }
                    in_v.sort_by(|a, b| a.total_cmp(b));
                    out_v.sort_by(|a, b| a.total_cmp(b));
                    let mo = out_v[out_v.len() / 2];
                    (mo > 0.0).then_some((mo - in_v[in_v.len() / 2]) / mo)
                };

                let d_psf_opt = chan_depth(&psf_table[pos], &psf_clean_table[pos]);
                let d_r15_opt = chan_depth(&r15_table[pos], &r15_clean_table[pos]);
                let d_r35_opt = chan_depth(&r35_table[pos], &r35_clean_table[pos]);
                let d_dia_opt = chan_depth(&dia_table[pos], &dia_clean_table[pos]);
                let d_psf = d_psf_opt.unwrap_or(0.0);
                let d_r15 = d_r15_opt.unwrap_or(0.0);
                let d_r25 = pkt
                    .planet_analysis
                    .transit
                    .as_ref()
                    .filter(|_| in_eps_tr.len() >= 2)
                    .map(|t| t.depth)
                    .or_else(|| chan_depth(&flux_table[pos], &clean_table[pos]))
                    .unwrap_or(0.0);

                let mut psf_vals: Vec<f64> = (0..n_epochs)
                    .filter_map(|ei| {
                        let f = psf_table[pos][ei];
                        if psf_clean_table[pos][ei] && f.is_finite() && f > 0.0 {
                            Some(f as f64)
                        } else {
                            None
                        }
                    })
                    .collect();
                let psf_full_dip = if psf_vals.len() >= 6 {
                    psf_vals.sort_by(|a, b| a.total_cmp(b));
                    let med = psf_vals[psf_vals.len() / 2];
                    let min_v = psf_vals[0];
                    if med > 0.0 {
                        (med - min_v) / med
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };

                let is_transit_like = pkt.classification == "transit_candidate"
                    || pkt.planet_analysis.transit.as_ref().is_some_and(|t| {
                        t.valid_in_transit >= 2
                            && t.bls_snr >= 6.0
                            && t.regime != "eclipsing_binary"
                    });

                // Check PSF contradiction FIRST so a flat-PSF instrumental artifact with a deep
                // r15 aperture dip can NEVER bypass `PSF_MISMATCH` via `BLENDED_BINARY`!
                let psf_contradicts_early =
                    d_r25 >= 0.008 && d_psf_opt.is_some_and(|dp| dp < 0.35 * d_r25);
                if d_r25 >= 0.008 {
                    if let Some(dp) = d_psf_opt {
                        psf_evidence[pi] = if dp >= 0.35 * d_r25 {
                            ChannelEvidence::Confirmed
                        } else {
                            ChannelEvidence::Contradicted
                        };
                    }
                    if let Some(dd) = d_dia_opt {
                        dia_evidence[pi] = if dd >= 0.35 * d_r25 {
                            ChannelEvidence::Confirmed
                        } else {
                            ChannelEvidence::Contradicted
                        };
                    }
                }
                if was_pass {
                    if psf_contradicts_early {
                        psf_available[pi] = true;
                        psf_confirmed[pi] = false;
                        dia_confirmed[pi] = d_dia_opt.is_some_and(|dd| dd >= 0.35 * d_r25);
                        pkt.vetting_status = "PSF_MISMATCH".to_string();
                        if !hard_vetoes[pi].contains(&ReasonCode::PsfContradicted) {
                            hard_vetoes[pi].push(ReasonCode::PsfContradicted);
                        }
                    } else if is_transit_like
                        && (d_psf > 0.045 || d_r15 > 0.045 || psf_full_dip > 0.06)
                    {
                        pkt.vetting_status = "BLENDED_BINARY".to_string();
                        pkt.classification = "eclipsing_binary".to_string();
                        pkt.discovery_group = Some(DiscoveryGroup::EclipsingBinary);
                        pkt.evidence_badge = Some(EvidenceBadge::PsfBlendedEclipse);
                        psf_available[pi] = d_psf_opt.is_some();
                        psf_confirmed[pi] = d_psf_opt.is_some_and(|dp| dp >= 0.35 * d_r25);
                        dia_confirmed[pi] = d_dia_opt.is_some_and(|dd| dd >= 0.35 * d_r25);
                    } else if d_r25 >= 0.008 {
                        psf_available[pi] = d_psf_opt.is_some();
                        psf_confirmed[pi] = d_psf_opt.is_some_and(|dp| dp >= 0.35 * d_r25);
                        dia_confirmed[pi] = d_dia_opt.is_some_and(|dd| dd >= 0.35 * d_r25);

                        let psf_contradicts = d_psf_opt.is_some_and(|dp| dp < 0.35 * d_r25);
                        let core_contradicts = d_r15_opt.is_some_and(|d15| d15 < 0.45 * d_r25);
                        let outward_blend = core_contradicts
                            || match (d_r15_opt, d_r35_opt) {
                                (Some(d15), Some(d35)) => {
                                    d35 > 2.2 * d15.max(0.001) && d15 < 0.50 * d_r25
                                }
                                _ => false,
                            };
                        let comp_correlated =
                            pkt.comparison_stars.iter().enumerate().any(|(csi, cs)| {
                                let comp_clean_row = comp_lists
                                    .get(pi)
                                    .and_then(|lst| lst.get(csi))
                                    .and_then(|&(j, _)| needed_pos.get(&j))
                                    .map(|&cpos| &clean_table[cpos]);
                                let mut c_in = Vec::new();
                                let mut c_out = Vec::new();
                                let mut co_deep_hits = 0usize;
                                for (ei, pt) in pkt.light_curve.iter().enumerate() {
                                    if !pt.dq_clean {
                                        continue;
                                    }
                                    if comp_clean_row.is_some_and(|row| !row[ei]) {
                                        continue;
                                    }
                                    let Some(&cf) = cs.rel_fluxes.get(ei) else {
                                        continue;
                                    };
                                    if !cf.is_finite() || cf <= 0.0 {
                                        continue;
                                    }
                                    if ev_eps.contains(&ei) {
                                        c_in.push(cf as f64);
                                        let t_dip = 1.0 - pt.rel_flux as f64;
                                        let c_dip = 1.0 - cf as f64;
                                        if t_dip >= 0.02 && c_dip >= 0.55 * t_dip {
                                            co_deep_hits += 1;
                                        }
                                    } else {
                                        c_out.push(cf as f64);
                                    }
                                }
                                if c_in.len() >= 2 && c_out.len() >= 4 {
                                    c_in.sort_by(|a, b| a.total_cmp(b));
                                    c_out.sort_by(|a, b| a.total_cmp(b));
                                    let c_med_out = c_out[c_out.len() / 2];
                                    let c_med_in = c_in[c_in.len() / 2];
                                    let c_depth = if c_med_out > 0.0 {
                                        (c_med_out - c_med_in) / c_med_out
                                    } else {
                                        0.0
                                    };
                                    (c_depth >= 0.50 * d_r25 && c_depth >= 0.012)
                                        || co_deep_hits >= 2
                                } else {
                                    co_deep_hits >= 2
                                }
                            });
                        if psf_contradicts || outward_blend || comp_correlated {
                            let (vstat, rc) = if comp_correlated {
                                ("COMPARISON_CORRELATED", ReasonCode::ComparisonCorrelated)
                            } else if outward_blend {
                                ("APERTURE_BLEND", ReasonCode::ApertureBlend)
                            } else {
                                ("PSF_MISMATCH", ReasonCode::PsfContradicted)
                            };
                            pkt.vetting_status = vstat.to_string();
                            if !hard_vetoes[pi].contains(&rc) {
                                hard_vetoes[pi].push(rc);
                            }
                        }
                    }
                }
            }
        }

        // --- B. Brightening-dominated multi-channel vetting (flares, lenses, outbursts, ambiguous) ---
        let is_bright_event = (!was_pass || pkt.vetting_status == "PASS")
            && (pkt.planet_analysis.flare.is_some()
                || pkt.planet_analysis.microlensing.is_some()
                || pkt.planet_analysis.ambiguity.is_some()
                || pkt.discovery_group == Some(DiscoveryGroup::ExplosionTransient)
                || (pkt.max_spike_sigma >= 4.0 && pkt.max_spike_sigma > pkt.max_dip_sigma));
        if is_bright_event {
            let mut ev_eps = Vec::new();
            let mut base_eps = Vec::new();
            let mut ev_amp = 0.0f64;

            if let Some(ref fl) = pkt.planet_analysis.flare {
                let mut base_mod: Vec<f32> = fl.model_rel_flux.clone();
                base_mod.sort_by(|a, b| a.total_cmp(b));
                let f_base = base_mod.get(base_mod.len() / 4).copied().unwrap_or(1.0) as f64;
                let peak_thresh = f_base + 0.25 * fl.amp_rel * f_base;
                let base_thresh = f_base + 0.15 * fl.amp_rel * f_base;
                ev_amp = fl.amp_rel;
                for (ei, &mv) in fl.model_rel_flux.iter().enumerate() {
                    let m = mv as f64;
                    if m >= peak_thresh {
                        ev_eps.push(ei);
                    } else if m < base_thresh {
                        base_eps.push(ei);
                    }
                }
            } else if let Some(ref ml) = pkt.planet_analysis.microlensing {
                ev_amp = (ml.a_max - 1.0).max(0.0);
                let peak_thresh = 1.0 + 0.25 * ev_amp;
                let base_thresh = 1.0 + 0.10 * ev_amp;
                for (ei, &mv) in ml.model_rel_flux.iter().enumerate() {
                    let m = mv as f64;
                    if m >= peak_thresh {
                        ev_eps.push(ei);
                    } else if m < base_thresh {
                        base_eps.push(ei);
                    }
                }
            } else {
                let mut clean_rels: Vec<f64> = pkt
                    .light_curve
                    .iter()
                    .filter(|pt| pt.dq_clean)
                    .map(|pt| pt.rel_flux as f64)
                    .collect();
                if clean_rels.len() >= 6 {
                    clean_rels.sort_by(|a, b| a.total_cmp(b));
                    let f_low = clean_rels[0];
                    let f_q25 = clean_rels[clean_rels.len() / 4];
                    let f_max = *clean_rels.last().unwrap();
                    // For sustained outbursts occupying >= 75% of the window (e.g. 6 quiescent +
                    // 18 plateau epochs), `f_q25` sits on the elevated plateau while the P1.2
                    // floor-anchored quiescent continuum sits near `1.0`. Anchor `f_base` to the
                    // quiescent floor cluster whenever >= 4 clean points sit near `f_low`!
                    let f_base = if f_q25 > 1.25 && f_low <= 1.20 && f_max > f_low + 0.05 {
                        let floor_cut = f_low + 0.20 * (f_max - f_low);
                        let floor_vals: Vec<f64> = clean_rels
                            .iter()
                            .copied()
                            .filter(|&r| r <= floor_cut)
                            .collect();
                        if floor_vals.len() >= 4 {
                            floor_vals[floor_vals.len() / 2]
                        } else {
                            f_q25
                        }
                    } else {
                        f_q25
                    };
                    if f_base > 0.0 {
                        ev_amp = (f_max - f_base) / f_base;
                        let peak_thresh = f_base + 0.30 * (f_max - f_base);
                        let base_thresh = f_base + 0.15 * (f_max - f_base);
                        for (ei, pt) in pkt.light_curve.iter().enumerate() {
                            if !pt.dq_clean {
                                continue;
                            }
                            let r = pt.rel_flux as f64;
                            if r >= peak_thresh {
                                ev_eps.push(ei);
                            } else if r <= base_thresh {
                                base_eps.push(ei);
                            }
                        }
                    }
                }
            }

            if ev_amp >= 0.015 && ev_eps.len() >= 2 && base_eps.len() >= 4 {
                let chan_bright = |table: &[f32], clean: &[bool]| -> Option<f64> {
                    let mut ev_v = Vec::new();
                    let mut ba_v = Vec::new();
                    for &ei in &ev_eps {
                        let f = table[ei];
                        if clean[ei] && f.is_finite() && f > 0.0 {
                            ev_v.push(f as f64);
                        }
                    }
                    for &ei in &base_eps {
                        let f = table[ei];
                        if clean[ei] && f.is_finite() && f > 0.0 {
                            ba_v.push(f as f64);
                        }
                    }
                    if ev_v.len() < 2 || ba_v.len() < 4 {
                        return None;
                    }
                    ev_v.sort_by(|a, b| a.total_cmp(b));
                    ba_v.sort_by(|a, b| a.total_cmp(b));
                    let med_b = ba_v[ba_v.len() / 2];
                    (med_b > 0.0).then_some((ev_v[ev_v.len() / 2] - med_b) / med_b)
                };
                let psf_amp_opt = chan_bright(&psf_table[pos], &psf_clean_table[pos]);
                let dia_amp_opt = chan_bright(&dia_table[pos], &dia_clean_table[pos]);
                if let Some(pa) = psf_amp_opt {
                    psf_evidence[pi] = if pa >= 0.30 * ev_amp {
                        ChannelEvidence::Confirmed
                    } else {
                        ChannelEvidence::Contradicted
                    };
                }
                if let Some(da) = dia_amp_opt {
                    dia_evidence[pi] = if da >= 0.30 * ev_amp {
                        ChannelEvidence::Confirmed
                    } else {
                        ChannelEvidence::Contradicted
                    };
                }
                psf_available[pi] = psf_amp_opt.is_some();
                psf_confirmed[pi] = psf_amp_opt.is_some_and(|pa| pa >= 0.30 * ev_amp);
                dia_confirmed[pi] = dia_amp_opt.is_some_and(|da| da >= 0.30 * ev_amp);

                // Symmetric DQ-clean positive comparison-star correlation veto (`det-v10`):
                // mirrors the dip co-event check so local positive systematic jumps / sky-ring
                // brightenings shared with nearby comparison stars are vetoed as
                // `COMPARISON_CORRELATED` rather than promoted as stellar flares or lenses.
                let comp_correlated = pkt.comparison_stars.iter().enumerate().any(|(csi, cs)| {
                    let comp_clean_row = comp_lists
                        .get(pi)
                        .and_then(|lst| lst.get(csi))
                        .and_then(|&(j, _)| needed_pos.get(&j))
                        .map(|&cpos| &clean_table[cpos]);
                    let mut c_in = Vec::new();
                    let mut c_out = Vec::new();
                    let mut co_bright_hits = 0usize;
                    for (ei, pt) in pkt.light_curve.iter().enumerate() {
                        if !pt.dq_clean {
                            continue;
                        }
                        if comp_clean_row.is_some_and(|row| !row[ei]) {
                            continue;
                        }
                        let Some(&cf) = cs.rel_fluxes.get(ei) else {
                            continue;
                        };
                        if !cf.is_finite() || cf <= 0.0 {
                            continue;
                        }
                        if ev_eps.contains(&ei) {
                            c_in.push(cf as f64);
                            let t_rise = pt.rel_flux as f64 - 1.0;
                            let c_rise = cf as f64 - 1.0;
                            if t_rise >= 0.02 && c_rise >= 0.55 * t_rise {
                                co_bright_hits += 1;
                            }
                        } else if base_eps.contains(&ei) {
                            c_out.push(cf as f64);
                        }
                    }
                    if c_in.len() >= 2 && c_out.len() >= 4 {
                        c_in.sort_by(|a, b| a.total_cmp(b));
                        c_out.sort_by(|a, b| a.total_cmp(b));
                        let c_med_out = c_out[c_out.len() / 2];
                        let c_med_in = c_in[c_in.len() / 2];
                        let c_amp = if c_med_out > 0.0 {
                            (c_med_in - c_med_out) / c_med_out
                        } else {
                            0.0
                        };
                        (c_amp >= 0.50 * ev_amp && c_amp >= 0.012) || co_bright_hits >= 2
                    } else {
                        co_bright_hits >= 2
                    }
                });
                let psf_contradicts = psf_amp_opt.is_some_and(|pa| pa < 0.30 * ev_amp);
                if was_pass && (comp_correlated || psf_contradicts) {
                    if comp_correlated {
                        pkt.vetting_status = "COMPARISON_CORRELATED".to_string();
                        if !hard_vetoes[pi].contains(&ReasonCode::ComparisonCorrelated) {
                            hard_vetoes[pi].push(ReasonCode::ComparisonCorrelated);
                        }
                    } else {
                        pkt.vetting_status = "PSF_MISMATCH".to_string();
                    }
                    if psf_contradicts && !hard_vetoes[pi].contains(&ReasonCode::PsfContradicted) {
                        hard_vetoes[pi].push(ReasonCode::PsfContradicted);
                    }
                }
            }
        }
    }

    // Finalize classification routing for preserved ambiguous fits (`FitAmbiguity` + 2-pt dips)
    // and evaluate authoritative 3-tier confidence (`HIGH / MEDIUM / LOW / VETOED / INSUFFICIENT`).
    for (pi, pkt) in packets.iter_mut().enumerate() {
        if pkt.vetting_status == "PASS" && hard_vetoes[pi].is_empty() {
            // Preserve PSF-confirmed 2-point cadence-limited transit dips (e.g. LMC01 #6359) in MEDIUM!
            if pkt.classification != "transit_candidate" {
                if let Some(ref tr) = pkt.planet_analysis.transit {
                    if tr.valid_in_transit == 2
                        && tr.bls_snr >= 6.0
                        && tr.regime != "eclipsing_binary"
                        && pkt.max_dip_sigma >= 3.5
                        && pkt.max_dip_sigma >= pkt.max_spike_sigma * 0.75
                        && (!psf_available[pi] || psf_confirmed[pi] || dia_confirmed[pi])
                    {
                        pkt.classification = "transit_candidate".to_string();
                        pkt.discovery_group = Some(DiscoveryGroup::PlanetOrLens);
                        pkt.evidence_badge = Some(EvidenceBadge::TransitDip);
                        if !ambiguity_reasons[pi].contains(&ReasonCode::CadenceLimited2Pt) {
                            ambiguity_reasons[pi].push(ReasonCode::CadenceLimited2Pt);
                        }
                    }
                }
            }

            // Preserve PSF/DIA-confirmed ambiguous model fits (`LENS_VS_HARMONIC`, `INCOMPLETE_BASELINE`)
            // in MEDIUM follow-up instead of dropping their astrophysics (brightening-dominated only!).
            if let Some(ref amb) = pkt.planet_analysis.ambiguity {
                let is_bright_dom = pkt.max_spike_sigma > pkt.max_dip_sigma * 1.15
                    && pkt.classification != "transit_candidate"
                    && pkt.classification != "eclipsing_binary";
                if amb.reason == "LENS_VS_HARMONIC"
                    && is_bright_dom
                    && pkt.planet_analysis.microlensing.is_none()
                    && (!psf_available[pi] || psf_confirmed[pi] || dia_confirmed[pi])
                {
                    if pkt.classification == "quiet_star" {
                        pkt.classification = "brightening_or_lens".to_string();
                    }
                    pkt.discovery_group = Some(DiscoveryGroup::PlanetOrLens);
                    pkt.evidence_badge = Some(EvidenceBadge::CompactSingleLens);
                    if !ambiguity_reasons[pi].contains(&ReasonCode::LensVsHarmonic) {
                        ambiguity_reasons[pi].push(ReasonCode::LensVsHarmonic);
                    }
                } else if amb.reason == "INCOMPLETE_BASELINE"
                    && is_bright_dom
                    && pkt.planet_analysis.flare.is_none()
                    && pkt.planet_analysis.microlensing.is_none()
                    && (!psf_available[pi] || psf_confirmed[pi] || dia_confirmed[pi])
                {
                    if pkt.classification == "quiet_star" {
                        pkt.classification = "brightening_or_lens".to_string();
                    }
                    pkt.discovery_group = Some(DiscoveryGroup::StellarFlare);
                    pkt.evidence_badge = Some(EvidenceBadge::FredStellarFlare);
                    if !ambiguity_reasons[pi].contains(&ReasonCode::IncompleteBaseline) {
                        ambiguity_reasons[pi].push(ReasonCode::IncompleteBaseline);
                    }
                }
            }
        } else if pkt.vetting_status != "PASS" && pkt.vetting_status != "BLENDED_BINARY" {
            let (grp, badge) = classify_7group_signal(
                &pkt.planet_analysis,
                &pkt.classification,
                &pkt.vetting_status,
                pkt.amplitude_mag,
                pkt.max_dip_sigma,
                pkt.max_spike_sigma,
                pkt.von_neumann_eta,
                pkt.var_chi2_red,
            );
            pkt.discovery_group = Some(grp);
            pkt.evidence_badge = Some(badge);
        }

        let dq_clean_count = pkt.light_curve.iter().filter(|pt| pt.dq_clean).count();
        let clean_epochs = if pkt.planet_analysis.valid_epochs_used > 0 {
            pkt.planet_analysis.valid_epochs_used.min(dq_clean_count)
        } else {
            dq_clean_count
        };
        let disc_group = pkt
            .discovery_group
            .unwrap_or(DiscoveryGroup::UnexplainedSignal);
        // Multi-epoch cosmic-ray / single-frame dropout gate (critical for ramp-jump-free
        // `DATA + DUMO` extraction where unmasked cosmic rays produce isolated 1-epoch spikes):
        // require >= 2 genuinely deviating DQ-clean epochs for non-template EBs, catalog-star
        // outbursts, and unexplained signals so single-exposure artifacts are vetoed cleanly.
        if (pkt.vetting_status == "PASS" || pkt.vetting_status == "BLENDED_BINARY")
            && hard_vetoes[pi].is_empty()
        {
            let eff_floor = lookup_empirical_sys_floor(
                &empirical_noise_bins,
                pkt.median_ab_mag,
                cfg.sys_floor_frac,
            );
            let mut max_dip_frac = 0.0f64;
            let mut max_bright_frac = 0.0f64;
            let mut clean_pts: Vec<(usize, f64, f64)> = Vec::with_capacity(pkt.light_curve.len());
            for pt in &pkt.light_curve {
                if !pt.dq_clean
                    || !pt.flux.is_finite()
                    || pt.flux <= 0.0
                    || !pt.rel_flux.is_finite()
                {
                    continue;
                }
                let med_f = (pt.flux / pt.rel_flux.max(1e-6)).max(1e-6);
                let tot_err = (pt.flux_err * pt.flux_err + (med_f * eff_floor).powi(2))
                    .sqrt()
                    .max(1e-6);
                let z = ((pt.flux - med_f) / tot_err) as f64;
                let rf = pt.rel_flux as f64;
                if 1.0 - rf > max_dip_frac {
                    max_dip_frac = 1.0 - rf;
                }
                if rf - 1.0 > max_bright_frac {
                    max_bright_frac = rf - 1.0;
                }
                let cidx = clean_pts.len();
                clean_pts.push((cidx, z, rf));
            }
            let dip_amp_thr = (0.20 * max_dip_frac).max(0.015);
            let bright_amp_thr = (0.20 * max_bright_frac).max(0.015);
            let mut dip_idxs: Vec<usize> = Vec::new();
            let mut bright_idxs: Vec<usize> = Vec::new();
            let mut abs_zs: Vec<f64> = Vec::with_capacity(clean_pts.len());
            for &(cidx, z, rf) in &clean_pts {
                abs_zs.push(z.abs());
                if z <= -2.5 && (1.0 - rf) >= dip_amp_thr {
                    dip_idxs.push(cidx);
                } else if z >= 2.5 && (rf - 1.0) >= bright_amp_thr {
                    bright_idxs.push(cidx);
                }
            }
            let dip_support = dip_idxs.len();
            let bright_support = bright_idxs.len();
            abs_zs.sort_by(|a, b| b.total_cmp(a));
            let max_z = abs_zs.first().copied().unwrap_or(0.0);
            let second_max_z = abs_zs.get(1).copied().unwrap_or(0.0);
            let l1o_chi2_red = if abs_zs.len() >= 4 {
                let sum_sq: f64 = abs_zs.iter().skip(1).map(|&z| z * z).sum();
                sum_sq / (abs_zs.len() - 2) as f64
            } else {
                f64::INFINITY
            };
            let pure_single_epoch =
                is_pure_single_epoch_z(abs_zs.len(), l1o_chi2_red, max_z, second_max_z);
            let has_multi_transit = pkt
                .planet_analysis
                .transit
                .as_ref()
                .is_some_and(|t| t.valid_in_transit >= 2);
            let has_eb_or_periodic_model = pkt.planet_analysis.eclipsing_binary.is_some()
                || pkt.planet_analysis.periodic.is_some();
            let has_multi_model = has_multi_transit
                || pkt.planet_analysis.microlensing.is_some()
                || pkt.planet_analysis.flare.is_some()
                || has_eb_or_periodic_model;
            let dip_coherent = has_coherent_epoch_pair(&dip_idxs, abs_zs.len());
            let bright_coherent = has_coherent_epoch_pair(&bright_idxs, abs_zs.len());
            let single_epoch_artifact = pure_single_epoch
                || match disc_group {
                    DiscoveryGroup::ExplosionTransient => bright_support < 2 || !bright_coherent,
                    DiscoveryGroup::EclipsingBinary => {
                        dip_support < 2 || (!has_eb_or_periodic_model && !dip_coherent)
                    }
                    DiscoveryGroup::UnexplainedSignal => {
                        !has_multi_model && dip_support < 2 && bright_support < 2
                    }
                    _ => false,
                };
            if single_epoch_artifact {
                pkt.vetting_status = "SINGLE_EPOCH_OUTLIER".to_string();
                hard_vetoes[pi].push(ReasonCode::SingleEpochOutlier);
            }
        }
        // Kepler/TESS/Gaia EB catalog standard (Kirk+ 2016, Prša+ 2022, Mowlavi+ 2023):
        // One-sided partial ingresses/egresses at the boundary of a short observation window
        // (missing recovery on one side) are capped at `MEDIUM` (`PARTIAL_ECLIPSE_EDGE`) rather
        // than promoted ahead of complete U/V-shaped eclipses with both ingress and egress.
        if disc_group == DiscoveryGroup::EclipsingBinary
            && is_partial_edge_eclipse(&pkt.light_curve, &pkt.planet_analysis)
            && !ambiguity_reasons[pi].contains(&ReasonCode::PartialEclipseEdge)
        {
            ambiguity_reasons[pi].push(ReasonCode::PartialEclipseEdge);
        }
        // Uncapped faint-star outburst quality guard:
        // 1. When PSF/DIA channels exist in the archive, an `ExplosionTransient` MUST be confirmed
        //    by at least one channel (never `HIGH` when both are `INSUFFICIENT_SAMPLES`).
        // 2. Real novae / supernovae / sustained outbursts show a coherent contiguous multi-epoch
        //    bright run rather than sporadic isolated hot-pixel / diffraction-spike hits on faint
        //    stars that also drop near zero (`rel_flux < 0.25`).
        if disc_group == DiscoveryGroup::ExplosionTransient {
            let channels_present = psf_evidence[pi] != ChannelEvidence::Unavailable
                || dia_evidence[pi] != ChannelEvidence::Unavailable;
            if channels_present
                && !psf_confirmed[pi]
                && !dia_confirmed[pi]
                && !ambiguity_reasons[pi].contains(&ReasonCode::MissingMorphology)
            {
                ambiguity_reasons[pi].push(ReasonCode::MissingMorphology);
            }
            let mut clean_pts: Vec<(f64, f32)> = pkt
                .light_curve
                .iter()
                .filter(|pt| pt.dq_clean && pt.hours.is_finite() && pt.rel_flux.is_finite())
                .map(|pt| (pt.hours, pt.rel_flux))
                .collect();
            clean_pts.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut max_consec_bright = 0usize;
            let mut cur_run = 0usize;
            let mut min_rel_seen = f32::INFINITY;
            for &(_, rf) in &clean_pts {
                if rf < min_rel_seen {
                    min_rel_seen = rf;
                }
                if rf >= 1.35 {
                    cur_run += 1;
                    if cur_run > max_consec_bright {
                        max_consec_bright = cur_run;
                    }
                } else {
                    cur_run = 0;
                }
            }
            let min_req_run = if clean_pts.len() >= 60 { 3 } else { 2 };
            let erratic_faint_noise = min_rel_seen < 0.25 && max_consec_bright < 4;
            if (max_consec_bright < min_req_run || erratic_faint_noise)
                && !ambiguity_reasons[pi].contains(&ReasonCode::IncompleteBaseline)
            {
                ambiguity_reasons[pi].push(ReasonCode::IncompleteBaseline);
            }
        }
        let decision = evaluate_stellar_confidence(&StellarConfidenceInput {
            discovery_group: disc_group,
            classification: &pkt.classification,
            vetting_status: &pkt.vetting_status,
            clean_epochs,
            amp_mag: pkt.amplitude_mag,
            max_dip_sigma: pkt.max_dip_sigma,
            max_spike_sigma: pkt.max_spike_sigma,
            planet_analysis: &pkt.planet_analysis,
            psf_confirmed: psf_confirmed[pi],
            dia_confirmed: dia_confirmed[pi],
            psf_available: psf_available[pi],
            hard_vetoes: hard_vetoes[pi].clone(),
            ambiguity_reasons: ambiguity_reasons[pi].clone(),
        });
        pkt.psf_evidence = Some(psf_evidence[pi]);
        pkt.dia_evidence = Some(dia_evidence[pi]);
        pkt.confidence = Some(decision.confidence_label().to_string());
        pkt.confidence_reasons = decision.reason_strings();
        pkt.confidence_policy_version = Some(decision.policy_version);
    }

    // Post-fit prioritization & retention:
    // - When `cfg.top_candidates == 0` (UNCAPPED default), retain EVERY vetted eligible discovery
    //   (`HIGH`, `MEDIUM`, or `LOW` with `classification != "quiet_star"`, plus `force_include_star_id`
    //   if requested) with zero arbitrary packet cap, while excluding rejected `VETOED`/`INSUFFICIENT`
    //   noise packets so `proof_packets.json` stays lean.
    // - When `cfg.top_candidates > 0`, rank by tier + significance and truncate to `keep_n`.
    let keep_n = cfg
        .top_candidates
        .max(usize::from(cfg.force_include_star_id.is_some()));
    if uncapped_output || packets.len() > 1 || packets.len() > keep_n {
        let packet_tier = |p: &ProofPacket| -> u8 {
            if cfg.force_include_star_id == Some(p.star_id) {
                return 0;
            }
            let conf = p.confidence.as_deref().unwrap_or("LOW");
            if conf == "VETOED" || conf == "INSUFFICIENT" {
                return 9;
            }
            let is_planet_or_lens = p.discovery_group == Some(DiscoveryGroup::PlanetOrLens)
                || matches!(
                    p.classification.as_str(),
                    "microlensing_planet_candidate"
                        | "microlensing_candidate"
                        | "transit_candidate"
                );
            let is_transient_or_flare = matches!(
                p.discovery_group,
                Some(DiscoveryGroup::ExplosionTransient | DiscoveryGroup::StellarFlare)
            );
            if is_planet_or_lens && conf == "HIGH" {
                1
            } else if is_transient_or_flare && conf == "HIGH" {
                2
            } else if is_planet_or_lens && conf == "MEDIUM" {
                3
            } else if is_transient_or_flare && conf == "MEDIUM" {
                4
            } else if is_planet_or_lens || (p.vetting_status == "BLENDED_BINARY" && conf == "HIGH")
            {
                5
            } else if conf == "HIGH" {
                6
            } else if conf == "MEDIUM" {
                7
            } else {
                8
            }
        };
        let packet_sig = |p: &ProofPacket| -> f64 {
            let ml_s = p.planet_analysis.microlensing.as_ref().map(|m| {
                // Rank microlensing by improvement over its STRONGEST credible astrophysical
                // competitor (flare, periodic sinusoid, or quadratic baseline drift)!
                let mut best_vs = m.delta_chi2;
                if let Some(df) = m.delta_chi2_vs_flare {
                    best_vs = best_vs.min(df);
                }
                if let Some(dh) = m.delta_chi2_vs_harmonic {
                    best_vs = best_vs.min(dh);
                }
                if let Some(dd) = m.delta_chi2_vs_drift {
                    best_vs = best_vs.min(dd);
                }
                best_vs.max(0.0).sqrt()
            });
            let tr_s = p.planet_analysis.transit.as_ref().map(|t| t.bls_snr);
            match p.classification.as_str() {
                "microlensing_planet_candidate" | "microlensing_candidate" => ml_s.unwrap_or(0.0),
                "transit_candidate" => tr_s.unwrap_or(0.0),
                _ => match (ml_s, tr_s) {
                    (Some(m), Some(t)) => m.max(t),
                    (Some(m), None) => m,
                    (None, Some(t)) => t,
                    (None, None) => p.max_dip_sigma.max(p.max_spike_sigma) as f64,
                },
            }
        };
        let mut order: Vec<usize> = if uncapped_output {
            (0..packets.len())
                .filter(|&i| {
                    let p = &packets[i];
                    cfg.force_include_star_id == Some(p.star_id)
                        || (matches!(p.confidence.as_deref(), Some("HIGH" | "MEDIUM" | "LOW"))
                            && p.classification != "quiet_star")
                })
                .collect()
        } else {
            (0..packets.len()).collect()
        };
        order.sort_by(|&a, &b| {
            packet_tier(&packets[a])
                .cmp(&packet_tier(&packets[b]))
                .then_with(|| packet_sig(&packets[b]).total_cmp(&packet_sig(&packets[a])))
                .then(a.cmp(&b))
        });
        if !uncapped_output {
            order.truncate(keep_n);
        }
        let kept_set: HashSet<usize> = order.iter().copied().collect();
        let mut ranked_packets = Vec::with_capacity(order.len());
        let mut old = std::mem::take(&mut packets)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| kept_set.contains(i))
            .collect::<HashMap<usize, ProofPacket>>();
        for idx in order {
            if let Some(p) = old.remove(&idx) {
                ranked_packets.push(p);
            }
        }
        packets = ranked_packets;
    }

    let analysis_dir = archive.analysis_dir();
    fs::create_dir_all(&analysis_dir)?;

    // P1.3 FIX: Stream `lightcurves.csv` in bounded 4,096-star blocks across ALL `0..n_stars`
    // directly from epoch records (never indexing `needed_vec`-sized `flux_table` with `si`!).
    if cfg.export_csv {
        let lc_path = analysis_dir.join("lightcurves.csv");
        let mut w = BufWriter::new(File::create(&lc_path)?);
        writeln!(
            w,
            "star_id,x_ref,y_ref,epoch_idx,hours,flux,flux_err,ab_mag,dx_px,dy_px,dq_clean"
        )?;
        let csv_block = 4_096usize;
        for block_start in (0..n_stars).step_by(csv_block) {
            let block_end = (block_start + csv_block).min(n_stars);
            let b_len = block_end - block_start;
            let mut cf = vec![vec![0.0f32; n_epochs]; b_len];
            let mut ce = vec![vec![0.0f32; n_epochs]; b_len];
            let mut cdx = vec![vec![0.0f32; n_epochs]; b_len];
            let mut cdy = vec![vec![0.0f32; n_epochs]; b_len];
            let mut cok = vec![vec![false; n_epochs]; b_len];
            for (ei, ep) in accepted_entries.iter().enumerate() {
                let zp_scalar = zp_scales[ei];
                let plane = zp_planes[ei];
                let recs = archive.load_epoch_records(&ep.epoch_file)?;
                for (bi_loc, r) in recs[block_start..block_end].iter().enumerate() {
                    let zp = if cfg.detrend {
                        let st = &catalog[block_start + bi_loc];
                        plane.eval(st.x_ref, st.y_ref)
                    } else {
                        zp_scalar
                    };
                    cf[bi_loc][ei] = r.flux(cfg.aperture) * zp;
                    ce[bi_loc][ei] = r.flux_err(cfg.aperture) * zp;
                    cdx[bi_loc][ei] = r.dx_px;
                    cdy[bi_loc][ei] = r.dy_px;
                    cok[bi_loc][ei] = r.dq_clean(cfg.aperture);
                }
            }
            for bi_loc in 0..b_len {
                let ms = &catalog[block_start + bi_loc];
                for (ei, em) in epoch_metas.iter().enumerate() {
                    let f = cf[bi_loc][ei];
                    writeln!(
                        w,
                        "{},{:.2},{:.2},{},{:.4},{:.4},{:.4},{:.3},{:.3},{:.3},{}",
                        ms.id,
                        ms.x_ref,
                        ms.y_ref,
                        ei,
                        em.hours_since_start,
                        f,
                        ce[bi_loc][ei],
                        flux_to_ab_mag(f.max(1e-4), manifest.pixel_area_sr),
                        cdx[bi_loc][ei],
                        cdy[bi_loc][ei],
                        cok[bi_loc][ei] as u8
                    )?;
                }
            }
        }
        w.flush()?;
    }

    if cfg.write_outputs {
        let packets_path = analysis_dir.join("proof_packets.json");
        fs::write(
            &packets_path,
            serde_json::to_vec(&packets).map_err(io::Error::other)?,
        )?;
        // Persist complete ranked index of ALL statistically qualifying candidates on deep chips
        // (only when > top_candidates so legacy 10k shards don't change tracked layout unexpectedly).
        if all_qualifying_candidates.len() > packets.len() && n_stars > 20_000 {
            let _ = fs::write(
                analysis_dir.join("all_candidates.json"),
                serde_json::to_string_pretty(&all_qualifying_candidates).unwrap(),
            );
        }
    }

    let archive_bytes_total = archive.compute_archive_bytes();
    let compression_ratio = if archive_bytes_total > 0 {
        ((manifest.raw_bytes_ingested_total as f64 / archive_bytes_total as f64) * 10.0).round()
            / 10.0
    } else {
        0.0
    };

    let summary = TimeSeriesSummary {
        archive_dir: archive
            .root()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("roman_archive")
            .to_string(),
        aperture_used: cfg.aperture.as_str().to_string(),
        catalog_digest: manifest.catalog_digest.clone(),
        snapshot_digest: manifest.snapshot_digest.clone(),
        epochs_processed: n_epochs,
        epochs_alignment_rejected,
        dia_epochs_available,
        epochs_newly_ingested: 0,
        epochs_skipped_duplicate: 0,
        time_span_hours: manifest.time_span_hours(),
        filter: manifest.filter.clone(),
        detector: manifest.detector.clone(),
        raw_bytes_streamed: manifest.raw_bytes_ingested_total,
        archive_bytes_total,
        compression_ratio,
        master_stars_monitored: n_stars,
        median_quiet_rms_pct,
        variable_candidates_found,
        transit_candidates_found,
        proof_packets_saved: packets.len(),
        elapsed_sec: (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0,
        empirical_noise_bins,
        epochs: epoch_metas,
    };
    if cfg.write_outputs {
        fs::write(
            analysis_dir.join("run_summary.json"),
            serde_json::to_string_pretty(&summary).unwrap(),
        )?;
    }

    Ok((summary, packets))
}

fn detect_master_catalog(
    clean: &[f32],
    img: &AsdfScienceImage,
    max_stars: usize,
) -> (Vec<ArchiveStar>, usize) {
    // When max_stars == 0 (uncapped science mode), run full 2-pass PSF deblending at k_sigma=6.0
    // so crowded Galactic Bulge fields extract all ~150k-250k real stars on the detector!
    let uncapped = max_stars == 0;
    let det_cfg = LinearDetectConfig {
        k_sigma: if uncapped { 6.0 } else { 10.0 },
        deblend_passes: if uncapped { 2 } else { 1 },
        ..Default::default()
    };
    let det = detect_stars_linear(
        clean,
        img.err.as_deref(),
        None,
        img.wcs.as_ref(),
        img.width,
        img.height,
        det_cfg,
    );

    let margin = 24.0;
    let min_snr = if uncapped { 10.0 } else { 18.0 };
    let mut selected: Vec<_> = det
        .stars
        .into_iter()
        .filter(|s| {
            s.x >= margin
                && s.x < (img.width as f64 - margin)
                && s.y >= margin
                && s.y < (img.height as f64 - margin)
                && s.aperture_flux > 0.0
                && s.snr >= min_snr
        })
        .collect();
    let total_detected = selected.len();

    // Deterministic total ordering: SNR descending, then y ascending, then x ascending.
    selected.sort_by(|a, b| {
        b.snr
            .total_cmp(&a.snr)
            .then(a.y.total_cmp(&b.y))
            .then(a.x.total_cmp(&b.x))
    });
    if !uncapped {
        selected.truncate(max_stars.max(10));
    }

    let catalog = selected
        .into_iter()
        .enumerate()
        .map(|(id, s)| ArchiveStar {
            id,
            x_ref: s.x,
            y_ref: s.y,
            ra_deg: s.ra_deg,
            dec_deg: s.dec_deg,
            ref_flux_r15: 0.0,
            ref_flux_r25: 0.0,
            ref_flux_r35: 0.0,
            ref_snr: s.snr,
            fwhm_px: s.fwhm_px,
            sharpness: s.sharpness,
            roundness: s.roundness,
            psf_chi2: s.psf_chi2,
            is_extended: s.is_extended,
        })
        .collect();
    (catalog, total_detected)
}

fn source_obs_id(src: &str) -> String {
    let trimmed = src.split('?').next().unwrap_or(src);
    let fname = trimmed.rsplit('/').next().unwrap_or(trimmed);
    Path::new(fname)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string()
}

fn normalize_epoch_chronology(manifest: &mut ArchiveManifest) {
    manifest.epochs.sort_by(|a, b| {
        let ta = parse_iso_utc_seconds(&a.start_time);
        let tb = parse_iso_utc_seconds(&b.start_time);
        match (ta, tb) {
            (Some(sa), Some(sb)) => sa.total_cmp(&sb).then(a.obs_id.cmp(&b.obs_id)),
            _ => a
                .start_time
                .cmp(&b.start_time)
                .then(a.obs_id.cmp(&b.obs_id)),
        }
    });
    let t0 = manifest
        .epochs
        .first()
        .and_then(|e| parse_iso_utc_seconds(&e.start_time));
    for (i, ep) in manifest.epochs.iter_mut().enumerate() {
        ep.hours_since_start = match (t0, parse_iso_utc_seconds(&ep.start_time)) {
            (Some(s0), Some(s)) => ((s - s0) / 3600.0 * 100_000.0).round() / 100_000.0,
            _ => i as f64 * 0.1,
        };
    }
}

/// Canonical per-star light-curve summary & centroid vetting statistics, shared verbatim
/// between `reanalyze_archive` and `lookup_object` so uncached lookup matches reanalysis 100%!
#[derive(Debug, Clone)]
pub struct StarCurveStats {
    pub med_f: f32,
    pub med_mag: f32,
    pub amp_mag: f32,
    pub eta: f32,
    pub chi2_red: f32,
    pub max_dip_sig: f32,
    pub max_spike_sig: f32,
    pub min_ep: usize,
    pub max_ep: usize,
    pub centroid_rms_px: f32,
    pub event_centroid_shift_px: f32,
    pub vetting_status: &'static str,
}

/// Computes exact per-star variability, magnitude, amplitude, and centroid vetting statistics
/// identically for `reanalyze_archive` and `lookup_object`.
/// Minimum inter-visit timestamp gap (hours) used to group back-to-back dither exposures into
/// equal-weight visits (9 min: cleanly separates Roman within-visit bursts ~1.4 min apart from
/// inter-visit cadences >= 12-40 min).
pub const VISIT_GAP_HOURS: f64 = 0.15;

#[inline]
pub fn symmetric_median_f32(sorted: &[f32]) -> f32 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    }
}

#[inline]
fn symmetric_median_f64(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    }
}

/// Groups finite timestamps (hours) chronologically into visits separated by gaps exceeding
/// `VISIT_GAP_HOURS`. Safe on unsorted inputs and non-finite (`NaN`/`inf`) entries: non-finite
/// entries receive `usize::MAX` and never merge neighboring finite visits.
pub fn assign_visit_groups(hours: &[f64]) -> (Vec<usize>, usize) {
    if hours.is_empty() {
        return (Vec::new(), 0);
    }
    let mut finite_idx: Vec<usize> = (0..hours.len()).filter(|&i| hours[i].is_finite()).collect();
    if finite_idx.is_empty() {
        return (vec![usize::MAX; hours.len()], 0);
    }
    finite_idx.sort_by(|&a, &b| hours[a].total_cmp(&hours[b]).then(a.cmp(&b)));
    let mut groups = vec![usize::MAX; hours.len()];
    let mut cur = 0usize;
    let mut prev_h = hours[finite_idx[0]];
    groups[finite_idx[0]] = 0;
    for &idx in finite_idx.iter().skip(1) {
        let h = hours[idx];
        if (h - prev_h) > VISIT_GAP_HOURS {
            cur += 1;
        }
        groups[idx] = cur;
        prev_h = h;
    }
    (groups, cur + 1)
}

/// Computes a time-reversal-symmetric, cadence-unbiased baseline flux using trapezoidal
/// clock-time-weighted visit medians (Voronoi time-interval weights across visits grouped by
/// `VISIT_GAP_HOURS`) when at least 4 distinct clean visits span `> 0` hours.
///
/// This guarantees every unit of clock time receives equal baseline weight regardless of
/// exposure-per-visit density (e.g. Bulge V1-V5 5-exp/0.78h vs V6-V10 2-exp/0.35h) without
/// over-weighting tightly spaced late visits, while remaining exact time-reversal symmetric and
/// unbiased on quiet stars, shallow transits, and microlensing events.
pub fn visit_weighted_median_flux(
    flux: &[f32],
    clean: &[bool],
    hours: &[f64],
    visit_groups: &[usize],
    n_visits: usize,
) -> Option<f32> {
    if flux.len() != clean.len() || flux.is_empty() {
        return None;
    }
    if n_visits >= 4 && visit_groups.len() == flux.len() && hours.len() == flux.len() {
        let mut per_visit_f: Vec<Vec<f32>> = vec![Vec::new(); n_visits];
        let mut per_visit_t: Vec<Vec<f64>> = vec![Vec::new(); n_visits];
        for i in 0..flux.len() {
            let f = flux[i];
            let h = hours[i];
            if clean[i] && f.is_finite() && f > 0.0 && h.is_finite() {
                if let Some(vg) = visit_groups.get(i).copied() {
                    if vg < n_visits {
                        per_visit_f[vg].push(f);
                        per_visit_t[vg].push(h);
                    }
                }
            }
        }
        let mut visit_pts: Vec<(f64, f32)> = Vec::with_capacity(n_visits);
        for v in 0..n_visits {
            if !per_visit_f[v].is_empty() {
                per_visit_f[v].sort_by(|a, b| a.total_cmp(b));
                per_visit_t[v].sort_by(|a, b| a.total_cmp(b));
                visit_pts.push((
                    symmetric_median_f64(&per_visit_t[v]),
                    symmetric_median_f32(&per_visit_f[v]),
                ));
            }
        }
        if visit_pts.len() >= 4 {
            visit_pts.sort_by(|a, b| a.0.total_cmp(&b.0));
            let k = visit_pts.len();
            let span = visit_pts[k - 1].0 - visit_pts[0].0;
            if span.is_finite() && span > 1e-6 {
                let mut weighted: Vec<(f32, f64)> = Vec::with_capacity(k);
                let mut total_w = 0.0f64;
                for i in 0..k {
                    let w = if i == 0 {
                        0.5 * (visit_pts[1].0 - visit_pts[0].0)
                    } else if i + 1 == k {
                        0.5 * (visit_pts[k - 1].0 - visit_pts[k - 2].0)
                    } else {
                        0.5 * (visit_pts[i + 1].0 - visit_pts[i - 1].0)
                    }
                    .max(1e-6);
                    weighted.push((visit_pts[i].1, w));
                    total_w += w;
                }
                weighted.sort_by(|a, b| a.0.total_cmp(&b.0));
                let half = 0.5 * total_w;
                let mut cum = 0.0f64;
                let mut f_lo = weighted[0].0;
                let mut f_hi = weighted[k - 1].0;
                let mut got_lo = false;
                for &(fv, w) in &weighted {
                    cum += w;
                    if !got_lo && cum >= half - 1e-12 {
                        f_lo = fv;
                        got_lo = true;
                    }
                    if cum > half + 1e-12 {
                        f_hi = fv;
                        break;
                    }
                }
                return Some(0.5 * (f_lo + f_hi));
            }
        }
    }
    let mut all_clean: Vec<f32> = (0..flux.len())
        .filter(|&i| clean[i] && flux[i].is_finite() && flux[i] > 0.0)
        .map(|i| flux[i])
        .collect();
    if all_clean.is_empty() {
        None
    } else {
        all_clean.sort_by(|a, b| a.total_cmp(b));
        Some(symmetric_median_f32(&all_clean))
    }
}

/// Single authoritative robust baseline flux estimator shared by `reanalyze_archive`,
/// `lookup_object`, and `compute_star_curve_stats_with_hours`.
///
/// Combines:
/// 1. Clock-time-weighted visit median (`visit_weighted_median_flux`),
/// 2. Time-reversal-symmetric wide-eclipse out-of-eclipse continuum guard (anchors interior
///    wide deep eclipses with a multi-visit bright shoulder to the continuum plateau, regardless
///    of eclipse phase or `master_obs_id`), and
/// 3. High-duty-cycle sustained nova / dwarf-nova outburst floor protection (P1.2) using an
///    aperture-matched `ref_anchor`.
pub fn estimate_robust_baseline_flux(
    flux: &[f32],
    clean: &[bool],
    hours: Option<&[f64]>,
    ref_anchor: Option<f32>,
) -> Option<f32> {
    estimate_robust_baseline_flux_with_visits(flux, clean, hours, None, ref_anchor)
}

fn estimate_robust_baseline_flux_with_visits(
    flux: &[f32],
    clean: &[bool],
    hours: Option<&[f64]>,
    precomputed_visits: Option<(&[usize], usize)>,
    ref_anchor: Option<f32>,
) -> Option<f32> {
    let n = flux.len();
    if n == 0 || clean.len() != n {
        return None;
    }
    let mut clean_fluxes: Vec<f32> = (0..n)
        .filter(|&i| clean[i] && flux[i].is_finite() && flux[i] > 0.0)
        .map(|i| flux[i])
        .collect();
    if clean_fluxes.is_empty() {
        return None;
    }
    clean_fluxes.sort_by(|a, b| a.total_cmp(b));

    let owned_visits: Option<(Vec<usize>, usize)> = if precomputed_visits.is_some() {
        None
    } else {
        hours.filter(|h| h.len() == n).map(assign_visit_groups)
    };
    let (vgroups_ref, n_vgroups): (Option<&[usize]>, usize) = match precomputed_visits {
        Some((vg, nv)) => (Some(vg), nv),
        None => match owned_visits.as_ref() {
            Some((vg, nv)) => (Some(vg.as_slice()), *nv),
            None => (None, 0),
        },
    };

    let mut med_f = match (hours.filter(|h| h.len() == n), vgroups_ref) {
        (Some(hrs), Some(vg)) => visit_weighted_median_flux(flux, clean, hrs, vg, n_vgroups)
            .unwrap_or_else(|| symmetric_median_f32(&clean_fluxes)),
        _ => symmetric_median_f32(&clean_fluxes),
    };

    let min_clean = clean_fluxes[0];
    let max_clean = *clean_fluxes.last().unwrap();
    let raw_amp_mag = (2.5 * (max_clean / min_clean).log10()).abs();
    if raw_amp_mag < 0.65 {
        return Some(med_f);
    }

    // 1. Time-reversal-symmetric wide-eclipse out-of-eclipse continuum guard:
    // Fires ONLY when the chronological visit/exposure series shows a strictly interior deep
    // minimum flanked by meaningful recovery on BOTH sides AND a multi-visit bright continuum
    // plateau (>= 88% of max). Completely independent of `ref_anchor` / `master_obs_id` so early
    // and late wide eclipses behave identically, while monotonic outbursts (`min` at start) never
    // trigger it.
    if med_f < max_clean * 0.85 {
        let plateau_thr = max_clean * 0.88;
        let mut plateau_vals: Vec<f32> = Vec::new();
        let mut plateau_visits: HashSet<usize> = HashSet::new();

        // Build chronological series of visit medians (when >= 4 clean visits) or clean exposures.
        let series: Vec<f32> =
            if let (Some(hrs), Some(vg)) = (hours.filter(|h| h.len() == n), vgroups_ref) {
                if n_vgroups >= 4 {
                    let mut per_vf: Vec<Vec<f32>> = vec![Vec::new(); n_vgroups];
                    let mut per_vt: Vec<Vec<f64>> = vec![Vec::new(); n_vgroups];
                    for i in 0..n {
                        let f = flux[i];
                        let h = hrs[i];
                        if clean[i] && f.is_finite() && f > 0.0 && h.is_finite() {
                            if f >= plateau_thr {
                                plateau_vals.push(f);
                                if vg[i] < n_vgroups {
                                    plateau_visits.insert(vg[i]);
                                }
                            }
                            if vg[i] < n_vgroups {
                                per_vf[vg[i]].push(f);
                                per_vt[vg[i]].push(h);
                            }
                        }
                    }
                    let mut vpts: Vec<(f64, f32)> = Vec::with_capacity(n_vgroups);
                    for v in 0..n_vgroups {
                        if !per_vf[v].is_empty() {
                            per_vf[v].sort_by(|a, b| a.total_cmp(b));
                            per_vt[v].sort_by(|a, b| a.total_cmp(b));
                            vpts.push((
                                symmetric_median_f64(&per_vt[v]),
                                symmetric_median_f32(&per_vf[v]),
                            ));
                        }
                    }
                    vpts.sort_by(|a, b| a.0.total_cmp(&b.0));
                    vpts.into_iter().map(|(_, f)| f).collect()
                } else {
                    let mut pts: Vec<(f64, f32)> = (0..n)
                        .filter(|&i| {
                            clean[i] && flux[i].is_finite() && flux[i] > 0.0 && hrs[i].is_finite()
                        })
                        .map(|i| {
                            if flux[i] >= plateau_thr {
                                plateau_vals.push(flux[i]);
                            }
                            (hrs[i], flux[i])
                        })
                        .collect();
                    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
                    pts.into_iter().map(|(_, f)| f).collect()
                }
            } else {
                (0..n)
                    .filter(|&i| clean[i] && flux[i].is_finite() && flux[i] > 0.0)
                    .map(|i| {
                        if flux[i] >= plateau_thr {
                            plateau_vals.push(flux[i]);
                        }
                        flux[i]
                    })
                    .collect()
            };

        let has_plateau = (n_vgroups >= 4 && plateau_visits.len() >= 2)
            || (n_vgroups < 4 && plateau_vals.len() >= 4);
        if has_plateau && series.len() >= 4 && plateau_vals.len() >= 2 {
            let s_min = series.iter().copied().fold(f32::INFINITY, f32::min);
            let s_max = series.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let first_min = series
                .iter()
                .position(|&v| (v - s_min).abs() <= 1e-6 * s_max.max(1.0))
                .unwrap_or(0);
            let last_min = series
                .iter()
                .rposition(|&v| (v - s_min).abs() <= 1e-6 * s_max.max(1.0))
                .unwrap_or(first_min);
            if first_min > 0 && last_min + 1 < series.len() {
                let before_max = series[..first_min]
                    .iter()
                    .copied()
                    .fold(f32::NEG_INFINITY, f32::max);
                let after_max = series[last_min + 1..]
                    .iter()
                    .copied()
                    .fold(f32::NEG_INFINITY, f32::max);
                let span_f = (s_max - s_min).max(0.0);
                if span_f > 0.0
                    && (before_max - s_min) >= 0.15 * span_f
                    && (after_max - s_min) >= 0.15 * span_f
                {
                    plateau_vals.sort_by(|a, b| a.total_cmp(b));
                    return Some(symmetric_median_f32(&plateau_vals));
                }
            }
        }
    }

    // 2. High-duty-cycle sustained outburst baseline protection (P1.2):
    // If a classical nova / dwarf-nova outburst occupies >= 50% of exposures, anchor `med_f` to
    // the quiescent faint floor ONLY when:
    // - `anchor` actually sits at the faint floor (`anchor <= min_clean * 2.2`, immune to a single
    //   cosmic-ray `max_clean` skewing `d_lo < d_hi`),
    // - there is a genuine multi-epoch quiescent floor (`>= max(2, 5% of clean epochs)`), AND
    // - the upper bulk of the light curve (`p85_clean`) is genuinely elevated (`>= 1.8 * floor`).
    if raw_amp_mag >= 0.8 && med_f > min_clean * 1.8 {
        let first_clean_f = if let Some(hrs) = hours.filter(|h| h.len() == n) {
            (0..n)
                .filter(|&i| clean[i] && flux[i].is_finite() && flux[i] > 0.0 && hrs[i].is_finite())
                .min_by(|&a, &b| hrs[a].total_cmp(&hrs[b]).then(a.cmp(&b)))
                .map(|i| flux[i])
        } else {
            (0..n)
                .find(|&i| clean[i] && flux[i].is_finite() && flux[i] > 0.0)
                .map(|i| flux[i])
        };
        let anchor = ref_anchor
            .filter(|v| v.is_finite() && *v > 0.0)
            .or(first_clean_f)
            .unwrap_or(med_f);
        let p85_idx = ((clean_fluxes.len() - 1) * 85) / 100;
        let p85_clean = clean_fluxes[p85_idx];
        let d_lo = (anchor / min_clean).ln().abs();
        let d_hi = (anchor / p85_clean.max(min_clean)).ln().abs();
        if anchor <= min_clean * 2.2 && d_lo < d_hi {
            let floor_vals: Vec<f32> = clean_fluxes
                .iter()
                .copied()
                .filter(|&v| v <= min_clean * 2.0)
                .collect();
            let min_floor_pts = (clean_fluxes.len() / 20).max(2);
            if floor_vals.len() >= min_floor_pts {
                let floor_med = symmetric_median_f32(&floor_vals);
                if p85_clean >= floor_med * 1.8 {
                    med_f = floor_med;
                }
            }
        }
    }

    Some(med_f)
}

/// Evaluates whether an eclipsing-binary light curve captures only a one-sided partial ingress or
/// egress at the edge of the observation window (missing meaningful recovery on one side),
/// following Kepler/TESS/Gaia EB catalog vetting standards (Kirk+ 2016, Prša+ 2022, Mowlavi+ 2023).
pub fn is_partial_edge_eclipse(
    light_curve: &[LightCurvePoint],
    planet_analysis: &PlanetAnalysis,
) -> bool {
    if planet_analysis
        .transit
        .as_ref()
        .is_some_and(|t| t.period_hr.is_some() && t.bls_snr >= 8.0)
    {
        return false;
    }

    let mut pts: Vec<(f64, f64, f64)> = light_curve
        .iter()
        .filter(|pt| {
            pt.dq_clean && pt.hours.is_finite() && pt.rel_flux.is_finite() && pt.rel_flux > 0.0
        })
        .map(|pt| {
            // Convert `flux_err` into `rel_flux` units: `sigma(rel_flux) = (flux_err / flux) * rel_flux`
            // (i.e. `flux_err / med_f`), avoiding 1/rel_flux error inflation inside deep eclipses!
            let sigma_rf = if pt.flux.is_finite()
                && pt.flux > 0.0
                && pt.flux_err.is_finite()
                && pt.flux_err > 0.0
            {
                ((pt.flux_err / pt.flux) as f64) * (pt.rel_flux as f64)
            } else {
                0.01 * (pt.rel_flux as f64).max(0.25)
            };
            (pt.hours, pt.rel_flux as f64, sigma_rf.clamp(0.004, 0.25))
        })
        .collect();
    if pts.len() < 4 {
        return true;
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));

    let hours: Vec<f64> = pts.iter().map(|p| p.0).collect();
    let (vgroups, n_visits) = assign_visit_groups(&hours);
    let binned_by_visit = n_visits >= 4;
    let series: Vec<(f64, f64)> = if binned_by_visit {
        let mut buckets: Vec<Vec<(f64, f64)>> = vec![Vec::new(); n_visits];
        for (i, &(_, rf, re)) in pts.iter().enumerate() {
            if vgroups[i] < n_visits {
                buckets[vgroups[i]].push((rf, re));
            }
        }
        let mut out = Vec::with_capacity(n_visits);
        for b in buckets {
            if b.is_empty() {
                continue;
            }
            let mut fs: Vec<f64> = b.iter().map(|x| x.0).collect();
            let mut es: Vec<f64> = b.iter().map(|x| x.1).collect();
            fs.sort_by(|a, b| a.total_cmp(b));
            es.sort_by(|a, b| a.total_cmp(b));
            let v_err = (symmetric_median_f64(&es) / (b.len() as f64).sqrt()).max(0.004);
            out.push((symmetric_median_f64(&fs), v_err));
        }
        out
    } else {
        pts.iter().map(|p| (p.1, p.2)).collect()
    };

    if series.len() < 4 {
        return true;
    }

    let f_min = series.iter().map(|s| s.0).fold(f64::INFINITY, f64::min);
    // Use first & last indices matching `f_min` so flat-bottomed ties stay strictly time-reversal symmetric.
    let first_min = series
        .iter()
        .position(|s| (s.0 - f_min).abs() <= 1e-9)
        .unwrap_or(0);
    let last_min = series
        .iter()
        .rposition(|s| (s.0 - f_min).abs() <= 1e-9)
        .unwrap_or(first_min);

    if first_min == 0 || last_min + 1 >= series.len() {
        return true;
    }

    // Helper: pick shoulder level symmetrically (tie-breaking equal flux by smaller error so
    // forward & reversed series produce bit-identical results). On unbinned continuous cadences
    // (`!binned_by_visit`), require >= 2 points on each side and use the 2nd-highest point so a
    // single noisy edge glitch can never fake an egress recovery!
    let shoulder_level = |slice: &[(f64, f64)]| -> Option<(f64, f64)> {
        if binned_by_visit {
            slice
                .iter()
                .copied()
                .max_by(|a, b| a.0.total_cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)))
        } else {
            if slice.len() < 2 {
                return None;
            }
            let mut sorted: Vec<(f64, f64)> = slice.to_vec();
            sorted.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.total_cmp(&b.1)));
            Some(sorted[1])
        }
    };

    let Some((before_max, before_err)) = shoulder_level(&series[..first_min]) else {
        return true;
    };
    let Some((after_max, after_err)) = shoulder_level(&series[last_min + 1..]) else {
        return true;
    };

    let depth_before = (before_max - f_min).max(0.0);
    let depth_after = (after_max - f_min).max(0.0);
    let peak_depth = depth_before.max(depth_after);
    if peak_depth <= 1e-6 {
        return true;
    }
    let min_err = series[first_min].1.max(series[last_min].1);
    let sig_before = min_err.hypot(before_err).max(0.005);
    let sig_after = min_err.hypot(after_err).max(0.005);

    let before_ok = depth_before >= 0.25 * peak_depth && depth_before >= 3.0 * sig_before;
    let after_ok = depth_after >= 0.25 * peak_depth && depth_after >= 3.0 * sig_after;
    !(before_ok && after_ok)
}

pub fn compute_star_curve_stats(
    flux: &[f32],
    err: &[f32],
    dx: &[f32],
    dy: &[f32],
    clean: &[bool],
    sys_floor_frac: f32,
    pixel_area_sr: f64,
) -> Option<StarCurveStats> {
    compute_star_curve_stats_with_hours(
        flux,
        err,
        dx,
        dy,
        clean,
        None,
        None,
        sys_floor_frac,
        pixel_area_sr,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_star_curve_stats_with_hours(
    flux: &[f32],
    err: &[f32],
    dx: &[f32],
    dy: &[f32],
    clean: &[bool],
    hours: Option<&[f64]>,
    ref_anchor: Option<f32>,
    sys_floor_frac: f32,
    pixel_area_sr: f64,
) -> Option<StarCurveStats> {
    let n = flux.len();
    if n < 2 || err.len() != n || dx.len() != n || dy.len() != n || clean.len() != n {
        return None;
    }
    let mut clean_indices: Vec<usize> = (0..n)
        .filter(|&ei| clean[ei] && flux[ei].is_finite() && flux[ei] > 0.0)
        .collect();
    if clean_indices.len() < 2 {
        return None;
    }
    if let Some(hrs) = hours.filter(|h| h.len() == n) {
        clean_indices.sort_by(|&a, &b| {
            let ha = if hrs[a].is_finite() {
                hrs[a]
            } else {
                f64::INFINITY
            };
            let hb = if hrs[b].is_finite() {
                hrs[b]
            } else {
                f64::INFINITY
            };
            ha.total_cmp(&hb).then(a.cmp(&b))
        });
    }
    let med_f = estimate_robust_baseline_flux(flux, clean, hours, ref_anchor)?;
    let med_mag = flux_to_ab_mag(med_f, pixel_area_sr);

    let rels: Vec<f64> = clean_indices
        .iter()
        .map(|&ei| (flux[ei] / med_f) as f64)
        .collect();
    let mean_r = rels.iter().sum::<f64>() / rels.len() as f64;
    let var_r =
        rels.iter().map(|r| (r - mean_r).powi(2)).sum::<f64>() / (rels.len() - 1).max(1) as f64;
    let diff_sq = rels.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>()
        / (rels.len() - 1).max(1) as f64;
    let eta = if var_r > 1e-9 {
        (diff_sq / var_r) as f32
    } else {
        2.0
    };

    let sys_err = med_f * sys_floor_frac;
    let mut chi2 = 0.0f64;
    let mut n_good = 0usize;
    let mut max_dip_sig = 0.0f32;
    let mut max_spike_sig = 0.0f32;
    let mut min_f = f32::INFINITY;
    let mut max_f = f32::NEG_INFINITY;
    let mut min_ep = 0usize;
    let mut max_ep = 0usize;
    let mut cent_sq = 0.0f64;
    let mut cent_n = 0usize;

    for ei in 0..n {
        let f = flux[ei];
        let fe = err[ei];
        if !clean[ei] || !f.is_finite() || f <= 0.0 {
            continue;
        }
        let sig = (fe * fe + sys_err * sys_err).sqrt().max(1e-6);
        let dev = (f - med_f) / sig;
        chi2 += (dev as f64) * (dev as f64);
        n_good += 1;
        if -dev > max_dip_sig {
            max_dip_sig = -dev;
        }
        if dev > max_spike_sig {
            max_spike_sig = dev;
        }
        if f < min_f {
            min_f = f;
            min_ep = ei;
        }
        if f > max_f {
            max_f = f;
            max_ep = ei;
        }
        cent_sq += (dx[ei] * dx[ei] + dy[ei] * dy[ei]) as f64;
        cent_n += 1;
    }
    if n_good < 2 || min_f <= 0.0 {
        return None;
    }
    let chi2_red = (chi2 / (n_good - 1) as f64) as f32;
    let amp_mag = (2.5 * (max_f / min_f).log10()).abs();
    let extreme_ep = if max_dip_sig >= max_spike_sig {
        min_ep
    } else {
        max_ep
    };
    let centroid_rms_px = if cent_n > 0 {
        (cent_sq / cent_n as f64).sqrt() as f32
    } else {
        0.0
    };
    let event_centroid_shift_px = dx[extreme_ep].hypot(dy[extreme_ep]);
    let vetting_status = if event_centroid_shift_px <= 0.25 && centroid_rms_px <= 0.25 {
        "PASS"
    } else if event_centroid_shift_px <= 0.50 {
        "CHECK_CENTROID"
    } else {
        "BLEND_WARNING"
    };

    Some(StarCurveStats {
        med_f,
        med_mag: (med_mag * 100.0).round() / 100.0,
        amp_mag: (amp_mag * 1000.0).round() / 1000.0,
        eta: (eta * 1000.0).round() / 1000.0,
        chi2_red: (chi2_red * 100.0).round() / 100.0,
        max_dip_sig,
        max_spike_sig,
        min_ep,
        max_ep,
        centroid_rms_px: (centroid_rms_px * 1000.0).round() / 1000.0,
        event_centroid_shift_px: (event_centroid_shift_px * 1000.0).round() / 1000.0,
        vetting_status,
    })
}

/// Canonical shared signal classifier used identically by `reanalyze_archive` and `lookup_object`.
/// Competes microlensing vs transit models and requires a genuine downward excursion below baseline
/// before promoting a transit so pure smooth brightenings NEVER trigger false transit planets!
pub fn classify_proof_signal(
    planet_analysis: &PlanetAnalysis,
    max_dip_sig: f32,
    max_spike_sig: f32,
    eta: f32,
    chi2_red: f32,
) -> &'static str {
    let clean_micro = planet_analysis
        .microlensing
        .as_ref()
        .filter(|ml| ml.a_max >= 1.015 && ml.delta_chi2 >= 20.0 && ml.outside_chi2_red <= 3.0);

    // Model competition: if the light curve is clearly brightening-dominated (+spike > 1.25x -dip)
    // and cleanly explained by a resolved Paczyński microlensing curve, microlensing wins!
    // (Prevents BLS from mistaking the flat baseline around a brightening for a fake "transit"!)
    if let Some(ml) = clean_micro {
        if max_spike_sig > max_dip_sig * 1.25 || max_dip_sig < 3.5 {
            if ml.anomaly_duration_hr.is_some() {
                return "microlensing_planet_candidate";
            }
            return "microlensing_candidate";
        }
    }

    // Transit / eclipsing-binary classification:
    // - Strong single-event dips (`max_dip_sig >= 3.5 && max_dip_sig >= max_spike_sig * 0.75`), OR
    // - Coherent shallow multi-exposure single transits (`valid_in_transit >= 3 && bls_snr >= 6.0`
    //   when no clean microlensing fit or bright flare is present, e.g., 0.3%-0.7% dips across
    //   dozens of 2-minute LMC exposures where no individual exposure exceeds 3.5σ!), OR
    // - Periodic phase-folded transits (`period_hr.is_some() && valid_in_transit >= 4 && bls_snr >= 6.5`).
    let genuine_single_dip = max_dip_sig >= 3.5 && max_dip_sig >= max_spike_sig * 0.75;
    if let Some(ref tr) = planet_analysis.transit {
        let coherent_shallow_transit = tr.valid_in_transit >= 3
            && tr.bls_snr >= 6.0
            && clean_micro.is_none()
            && max_spike_sig < 4.5
            && max_dip_sig >= 0.8
            && max_spike_sig <= max_dip_sig * 1.6;
        let periodic_folded_transit = tr.period_hr.is_some()
            && tr.valid_in_transit >= 4
            && tr.bls_snr >= 6.5
            && clean_micro.is_none()
            && max_spike_sig < 4.5
            && max_dip_sig >= 1.5
            && max_spike_sig <= max_dip_sig * 1.5;
        if genuine_single_dip && tr.regime == "eclipsing_binary" {
            return "eclipsing_binary";
        }
        if (genuine_single_dip && tr.valid_in_transit >= 3)
            || coherent_shallow_transit
            || periodic_folded_transit
        {
            if tr.bls_snr >= 6.0 && tr.regime != "eclipsing_binary" {
                return "transit_candidate";
            }
            if tr.regime == "eclipsing_binary" {
                return "eclipsing_binary";
            }
        }
    }

    if let Some(ml) = clean_micro {
        if ml.anomaly_duration_hr.is_some() {
            return "microlensing_planet_candidate";
        }
        return "microlensing_candidate";
    }

    if planet_analysis.flare.is_some() && max_spike_sig > max_dip_sig * 1.15 {
        return "stellar_flare";
    }

    if max_dip_sig >= 6.0 && max_dip_sig > max_spike_sig * 1.25 {
        "eclipsing_binary"
    } else if max_spike_sig >= 6.0 && max_spike_sig > max_dip_sig * 1.25 {
        "brightening_or_lens"
    } else if planet_analysis.periodic.is_some() || (eta < 1.1 && chi2_red >= 2.5) {
        "pulsating_variable"
    } else if chi2_red >= 4.0 {
        "variable_star"
    } else {
        "quiet_star"
    }
}

/// Maps a fitted light curve (`PlanetAnalysis` + legacy classification + vetting status) into the
/// canonical 7-group discovery taxonomy and orthogonal physical `EvidenceBadge`.
#[allow(clippy::too_many_arguments)]
pub fn classify_7group_signal(
    planet_analysis: &PlanetAnalysis,
    classification: &str,
    vetting_status: &str,
    amp_mag: f32,
    max_dip_sig: f32,
    max_spike_sig: f32,
    eta: f32,
    chi2_red: f32,
) -> (DiscoveryGroup, EvidenceBadge) {
    // Hard vetting re-routes first:
    if vetting_status == "BLENDED_BINARY" {
        return (
            DiscoveryGroup::EclipsingBinary,
            EvidenceBadge::PsfBlendedEclipse,
        );
    }
    if vetting_status == "SOLAR_SYSTEM_CROSSING" {
        return (
            DiscoveryGroup::SolarSystemMover,
            EvidenceBadge::MovingTrackAdes,
        );
    }
    if vetting_status != "PASS" {
        let badge = if max_spike_sig > max_dip_sig {
            EvidenceBadge::UnclassifiedBrightening
        } else {
            EvidenceBadge::UnclassifiedDimming
        };
        return (DiscoveryGroup::UnexplainedSignal, badge);
    }

    // Group 1: Planets & Lenses
    match classification {
        "microlensing_planet_candidate" => {
            return (DiscoveryGroup::PlanetOrLens, EvidenceBadge::BinaryCaustic);
        }
        "microlensing_candidate" => {
            return (
                DiscoveryGroup::PlanetOrLens,
                EvidenceBadge::CompactSingleLens,
            );
        }
        "transit_candidate" => {
            return (DiscoveryGroup::PlanetOrLens, EvidenceBadge::TransitDip);
        }
        _ => {}
    }

    // Group 4: Stellar Flares (explicit FRED rapid rise + exponential decay fit)
    if classification == "stellar_flare" || planet_analysis.flare.is_some() {
        return (
            DiscoveryGroup::StellarFlare,
            EvidenceBadge::FredStellarFlare,
        );
    }

    // Group 3: Explosions & Eruptive Outbursts on cataloged hosts (classical novae, dwarf novae, CVs)
    // Do not promote high-amplitude periodic variables (e.g. F4/14 #7235 with P=6.85h) as unproven
    // eruptions when a periodic variable model already explains the light curve!
    if planet_analysis.periodic.is_none()
        && (classification == "brightening_or_lens" || max_spike_sig >= 6.0)
        && amp_mag >= 0.8
        && max_spike_sig > max_dip_sig * 1.25
    {
        return (
            DiscoveryGroup::ExplosionTransient,
            EvidenceBadge::EruptiveOutburst,
        );
    }

    // Group 5: Eclipsing Binaries
    if classification == "eclipsing_binary" {
        return (DiscoveryGroup::EclipsingBinary, EvidenceBadge::DeepEclipse);
    }

    // Group 6: Pulsating & Rotating Variables
    if classification == "pulsating_variable"
        || planet_analysis.periodic.is_some()
        || (eta < 1.1 && chi2_red >= 2.5)
    {
        return (
            DiscoveryGroup::PulsatingRotatingVariable,
            EvidenceBadge::PeriodicWave,
        );
    }

    // Group 7: Unexplained Signals (default bucket for significant uncategorized variability)
    let badge = if max_spike_sig > max_dip_sig {
        EvidenceBadge::UnclassifiedBrightening
    } else {
        EvidenceBadge::UnclassifiedDimming
    };
    (DiscoveryGroup::UnexplainedSignal, badge)
}

/// Computes identical-estimator differential zeropoint scale factors across epochs,
/// shared verbatim between `reanalyze_archive` and `lookup_object`!
pub fn compute_differential_zeropoint(
    catalog: &[ArchiveStar],
    master_recs: Option<&[RawStarEpoch]>,
    recs: &[RawStarEpoch],
    ap: ApertureChoice,
) -> f32 {
    let mut ratios = Vec::with_capacity(catalog.len());
    for (si, (star, r)) in catalog.iter().zip(recs.iter()).enumerate() {
        let f_obs = r.flux(ap);
        let (f_ref, ref_clean) = match master_recs.and_then(|m| m.get(si)) {
            Some(mr) => (mr.flux(ap), mr.dq_clean(ap)),
            None => (star.ref_flux(ap), true),
        };
        if ref_clean
            && r.dq_clean(ap)
            && f_obs > 0.0
            && f_ref > 0.0
            && star.ref_snr >= 40.0
            && !star.is_extended
        {
            ratios.push(f_ref / f_obs);
        }
    }
    if ratios.len() >= 20 {
        let mid = ratios.len() / 2;
        let (_, m, _) = ratios.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
        (*m).clamp(0.85, 1.15)
    } else {
        1.0
    }
}

/// RAII guard that guarantees temporary staging directories are cleaned up even on error/panic.
struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Returns `true` if `path` or any of its ancestor components is a symlink
/// (excluding macOS standard OS-level `/tmp -> private/tmp` and `/var -> private/var` aliases).
pub fn path_has_symlink_component(path: &Path) -> bool {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp);
        if cfg!(target_os = "macos") && (cur == Path::new("/tmp") || cur == Path::new("/var")) {
            continue;
        }
        if fs::symlink_metadata(&cur)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// Sweeps any orphaned `_stream_tmp_*`, `tmp_ingest_*`, or `tmp_verify_*` staging directories
/// and stray `.hdr`/`.asdf.part` files left inside an archive directory, returning bytes freed.
/// Strictly refuses to follow or delete through symlinks or paths with symlinked ancestors.
pub fn cleanup_archive_scratch(archive_dir: &Path) -> io::Result<u64> {
    if path_has_symlink_component(archive_dir) {
        return Ok(0);
    }
    let Ok(root_md) = fs::symlink_metadata(archive_dir) else {
        return Ok(0);
    };
    if root_md.file_type().is_symlink() || !root_md.is_dir() {
        return Ok(0);
    }
    let mut freed = 0u64;
    for entry in fs::read_dir(archive_dir)?.flatten() {
        let p = entry.path();
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if md.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if md.is_dir()
            && (s.starts_with("_stream_tmp_")
                || s.starts_with("tmp_ingest_")
                || s.starts_with("tmp_verify_"))
        {
            freed += dir_bytes_recursive(&p);
            let _ = fs::remove_dir_all(&p);
        } else if md.is_file() && (s.ends_with(".hdr") || s.ends_with(".asdf.part")) {
            freed += md.len();
            let _ = fs::remove_file(&p);
        }
    }
    Ok(freed)
}

fn dir_bytes_recursive(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            total += dir_bytes_recursive(&p);
        } else if md.is_file() {
            total += md.len();
        }
    }
    total
}

/// Returns the thread count for internal CPU-bound photometry/warping passes.
/// Honors `ROMAN_THREADS` when explicitly configured (useful when running multiple detector
/// workers on the same host), otherwise defaults to `available_parallelism()`.
pub fn configured_worker_threads() -> usize {
    if let Ok(raw) = std::env::var("ROMAN_THREADS") {
        if let Ok(n) = raw.trim().parse::<usize>() {
            if n >= 1 {
                return n.min(64);
            }
        }
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(64)
}

/// Returns the concurrent S3 prefetch worker count for `ingest_l2_series` (`ROMAN_PREFETCH_WORKERS`,
/// default `4`, bounded `1..=8`).
pub fn configured_prefetch_workers() -> usize {
    if let Ok(raw) = std::env::var("ROMAN_PREFETCH_WORKERS") {
        if let Ok(n) = raw.trim().parse::<usize>() {
            return n.clamp(1, 8);
        }
    }
    4
}

struct PrefetchState {
    queue: std::collections::VecDeque<(usize, String)>,
    ready: BTreeMap<usize, io::Result<MaterializedSource>>,
    in_flight: usize,
    cancel: bool,
}

struct SourcePrefetcher {
    shared: std::sync::Arc<(std::sync::Mutex<PrefetchState>, std::sync::Condvar)>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl SourcePrefetcher {
    fn start(
        pending: Vec<(usize, String)>,
        tmp_dir: PathBuf,
        max_in_flight: usize,
        stream_in_memory: bool,
        raw_cache: Option<PathBuf>,
    ) -> Self {
        let cap = max_in_flight.clamp(1, 8);
        let shared = std::sync::Arc::new((
            std::sync::Mutex::new(PrefetchState {
                queue: pending.into_iter().collect(),
                ready: BTreeMap::new(),
                in_flight: 0,
                cancel: false,
            }),
            std::sync::Condvar::new(),
        ));
        let mut handles = Vec::with_capacity(cap);
        for _ in 0..cap {
            let sh = std::sync::Arc::clone(&shared);
            let td = tmp_dir.clone();
            let cache = raw_cache.clone();
            handles.push(std::thread::spawn(move || loop {
                let job = {
                    let (mtx, cv) = &*sh;
                    let mut st = mtx.lock().unwrap();
                    loop {
                        if st.cancel {
                            return;
                        }
                        if st.ready.len() + st.in_flight < cap {
                            if let Some(next) = st.queue.pop_front() {
                                st.in_flight += 1;
                                break next;
                            } else {
                                return;
                            }
                        }
                        st = cv.wait(st).unwrap();
                    }
                };
                let (idx, url) = job;
                let res = if let Some(ref cache) = cache {
                    materialize_source_cached(&url, &td, idx, cache)
                } else if stream_in_memory {
                    materialize_source_streaming(&url, &td, idx)
                } else {
                    materialize_source(&url, &td, idx)
                };
                let (mtx, cv) = &*sh;
                let mut st = mtx.lock().unwrap();
                st.in_flight = st.in_flight.saturating_sub(1);
                if st.cancel {
                    // Drop `res` immediately so RAII removes temp file on cancellation.
                    drop(res);
                    cv.notify_all();
                    return;
                }
                st.ready.insert(idx, res);
                cv.notify_all();
            }));
        }
        Self { shared, handles }
    }

    fn take(&mut self, idx: usize) -> io::Result<MaterializedSource> {
        let (mtx, cv) = &*self.shared;
        let mut st = mtx.lock().unwrap();
        loop {
            if let Some(res) = st.ready.remove(&idx) {
                cv.notify_all();
                return res;
            }
            if st.cancel {
                return Err(io::Error::other("SourcePrefetcher cancelled"));
            }
            st = cv.wait(st).unwrap();
        }
    }
}

impl Drop for SourcePrefetcher {
    fn drop(&mut self) {
        {
            let (mtx, cv) = &*self.shared;
            let mut st = mtx.lock().unwrap();
            st.cancel = true;
            st.queue.clear();
            st.ready.clear();
            cv.notify_all();
        }
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
        let (mtx, _) = &*self.shared;
        if let Ok(mut st) = mtx.lock() {
            st.ready.clear();
        }
    }
}

struct MaterializedSource {
    local_path: PathBuf,
    is_temp: bool,
    raw_bytes: u64,
    input_sha256: String,
    etag: Option<String>,
    version_id: Option<String>,
    preloaded_img: Option<AsdfScienceImage>,
}

/// Zero-disk remote streaming fetch: streams HTTP bytes directly into RAM while computing the
/// exact full-file SHA-256 on the fly, then decodes all ASDF science planes in memory and frees
/// the raw compressed buffer immediately (0 bytes of temp `.asdf` disk I/O, 100% bit-exact
/// `input_sha256` and `snapshotDigest`).
fn materialize_source_streaming(
    src: &str,
    tmp_dir: &Path,
    idx: usize,
) -> io::Result<MaterializedSource> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    use std::process::Stdio;

    if !(src.starts_with("http://") || src.starts_with("https://")) {
        return materialize_source(src, tmp_dir, idx);
    }

    let hdr_path = tmp_dir.join(format!("epoch_{idx:04}.hdr"));
    const MAX_STREAM_ASDF_BYTES: usize = 1024 * 1024 * 1024;
    const MAX_STREAM_ATTEMPTS: usize = 3;
    let mut last_err = String::new();
    let mut final_buf: Option<Vec<u8>> = None;
    let mut final_sha = String::new();

    for attempt in 1..=MAX_STREAM_ATTEMPTS {
        let _ = fs::remove_file(&hdr_path);
        let mut child = Command::new("curl")
            .args([
                "-fL",
                "-s",
                "-S",
                "--connect-timeout",
                "20",
                "--max-time",
                "300",
                "--retry",
                "3",
                "--retry-delay",
                "2",
                "-D",
            ])
            .arg(&hdr_path)
            .arg(src)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Failed to capture curl stdout"))?;
        let mut buf = Vec::with_capacity(8 * 1024 * 1024);
        let mut hasher = Sha256::new();
        let mut chunk = vec![0u8; 256 * 1024];
        let mut read_err: Option<io::Error> = None;
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len().saturating_add(n) > MAX_STREAM_ASDF_BYTES {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = fs::remove_file(&hdr_path);
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("Remote ASDF stream {src} exceeded 1 GiB safety bound"),
                        ));
                    }
                    hasher.update(&chunk[..n]);
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) => {
                    read_err = Some(e);
                    let _ = child.kill();
                    break;
                }
            }
        }
        let output = child.wait_with_output()?;
        if read_err.is_none() && output.status.success() && !buf.is_empty() {
            final_sha = format!("{:x}", hasher.finalize());
            final_buf = Some(buf);
            break;
        }
        let err_detail = if let Some(e) = read_err {
            e.to_string()
        } else {
            String::from_utf8_lossy(&output.stderr).trim().to_string()
        };
        last_err = format!("curl streaming failed downloading {src}: {err_detail}");
        if attempt < MAX_STREAM_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_secs(2 * attempt as u64));
        }
    }
    let Some(buf) = final_buf else {
        let _ = fs::remove_file(&hdr_path);
        return Err(io::Error::other(last_err));
    };

    let mut etag = None;
    let mut version_id = None;
    if let Ok(hdr_text) = fs::read_to_string(&hdr_path) {
        for line in hdr_text.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let val = v.trim().trim_matches('"').to_string();
                if kl == "etag" && !val.is_empty() {
                    etag = Some(val);
                } else if kl == "x-amz-version-id" && !val.is_empty() {
                    version_id = Some(val);
                }
            }
        }
    }
    let _ = fs::remove_file(&hdr_path);

    let raw_bytes = buf.len() as u64;
    let input_sha256 = final_sha;
    let img = crate::io::asdf::load_science_image_from_bytes(&buf)?;
    drop(buf);

    Ok(MaterializedSource {
        local_path: PathBuf::new(),
        is_temp: false,
        raw_bytes,
        input_sha256,
        etag,
        version_id,
        preloaded_img: Some(img),
    })
}

impl MaterializedSource {
    fn cleanup_now(&mut self) {
        if self.is_temp {
            let _ = fs::remove_file(&self.local_path);
            self.is_temp = false;
        }
    }
}

impl Drop for MaterializedSource {
    fn drop(&mut self) {
        self.cleanup_now();
    }
}

/// Like `materialize_source`, but keeps remote exposures in `cache_dir` and reuses intact copies.
fn materialize_source_cached(
    src: &str,
    tmp_dir: &Path,
    idx: usize,
    cache_dir: &Path,
) -> io::Result<MaterializedSource> {
    let remote_etag = || {
        let out = Command::new("curl")
            .args(["-fsSIL", "--connect-timeout", "20", "--max-time", "30"])
            .arg(src)
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_once(':'))
            .filter(|(k, _)| k.trim().eq_ignore_ascii_case("etag"))
            .map(|(_, v)| v.trim().trim_matches('"').to_string())
            .next_back()
    };
    if let Some((path, entry)) = crate::rawcache::lookup(cache_dir, src, remote_etag) {
        return Ok(MaterializedSource {
            local_path: path,
            is_temp: false,
            raw_bytes: entry.bytes,
            input_sha256: entry.sha256,
            etag: entry.etag,
            version_id: entry.version_id,
            preloaded_img: None,
        });
    }
    let mut dl = materialize_source(src, tmp_dir, idx)?;
    let entry = crate::rawcache::RawCacheEntry {
        source_uri: src.to_string(),
        bytes: dl.raw_bytes,
        sha256: dl.input_sha256.clone(),
        etag: dl.etag.clone(),
        version_id: dl.version_id.clone(),
    };
    match crate::rawcache::store(cache_dir, &dl.local_path, &entry) {
        Ok(path) => {
            dl.local_path = path;
            dl.is_temp = false;
        }
        // A full or read-only cache must not stop the scan.
        Err(e) => eprintln!("[raw-cache] WARN: could not keep {src}: {e}"),
    }
    Ok(dl)
}

fn materialize_source(src: &str, tmp_dir: &Path, idx: usize) -> io::Result<MaterializedSource> {
    if src.starts_with("http://") || src.starts_with("https://") {
        let out_path = tmp_dir.join(format!("epoch_{idx:04}.asdf"));
        let hdr_path = tmp_dir.join(format!("epoch_{idx:04}.hdr"));
        let status = Command::new("curl")
            .args([
                "-fL",
                "-s",
                "-S",
                "--connect-timeout",
                "20",
                "--max-time",
                "300",
                "--retry",
                "3",
                "--retry-delay",
                "2",
                "-D",
            ])
            .arg(&hdr_path)
            .arg("-o")
            .arg(&out_path)
            .arg(src)
            .status()?;
        if !status.success() {
            let _ = fs::remove_file(&hdr_path);
            let _ = fs::remove_file(&out_path);
            return Err(io::Error::other(format!("curl failed downloading {src}")));
        }
        let mut etag = None;
        let mut version_id = None;
        if let Ok(hdr_text) = fs::read_to_string(&hdr_path) {
            for line in hdr_text.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let kl = k.trim().to_ascii_lowercase();
                    let val = v.trim().trim_matches('"').to_string();
                    if kl == "etag" && !val.is_empty() {
                        etag = Some(val);
                    } else if kl == "x-amz-version-id" && !val.is_empty() {
                        version_id = Some(val);
                    }
                }
            }
        }
        let _ = fs::remove_file(&hdr_path);
        let raw_bytes = fs::metadata(&out_path)?.len();
        let input_sha256 = sha256_file(&out_path)?;
        Ok(MaterializedSource {
            local_path: out_path,
            is_temp: true,
            raw_bytes,
            input_sha256,
            etag,
            version_id,
            preloaded_img: None,
        })
    } else {
        let p = PathBuf::from(src);
        let raw_bytes = fs::metadata(&p)?.len();
        let input_sha256 = sha256_file(&p)?;
        Ok(MaterializedSource {
            local_path: p,
            is_temp: false,
            raw_bytes,
            input_sha256,
            etag: None,
            version_id: None,
            preloaded_img: None,
        })
    }
}

fn preprocess_l2_frame(img: &AsdfScienceImage, use_dumo: bool) -> (Vec<f32>, Vec<u8>, f32) {
    let n = img.width * img.height;
    let dumo_slice = if use_dumo {
        img.dumo.as_deref().filter(|d| d.len() == n)
    } else {
        None
    };
    let data = &img.data;
    let dq = img.dq.as_deref();
    let mut clean = vec![0.0f32; n];
    let mut valid = vec![0u8; n];
    let n_threads = configured_worker_threads().max(1);
    let mut sample = Vec::with_capacity(n / 64 + 1);

    if n_threads <= 1 || n < 65_536 {
        for i in 0..n {
            let v = match dumo_slice {
                Some(dm) => {
                    let u = dm[i];
                    if u.is_finite() {
                        data[i] + u
                    } else {
                        data[i]
                    }
                }
                None => data[i],
            };
            let dq_ok = dq.is_none_or(|d| (d[i] & 0x0000_0003) == 0);
            if v.is_finite() && dq_ok {
                clean[i] = v;
                valid[i] = 1;
                if (i & 63) == 0 {
                    sample.push(v);
                }
            }
        }
    } else {
        // Align chunk boundaries to multiples of 64 so `(i & 63) == 0` sampling stays bit-exact.
        let chunk = ((n / n_threads) + 63) & !63;
        let chunk = chunk.max(64);
        let mut chunk_samples: Vec<Vec<f32>> = std::thread::scope(|s| {
            let mut handles = Vec::new();
            let mut offset = 0usize;
            for (c_slice, v_slice) in clean.chunks_mut(chunk).zip(valid.chunks_mut(chunk)) {
                let start = offset;
                let len = c_slice.len();
                offset += len;
                handles.push(s.spawn(move || {
                    let mut local_s = Vec::with_capacity(len / 64 + 1);
                    let d_sub = &data[start..start + len];
                    let dm_sub = dumo_slice.map(|dm| &dm[start..start + len]);
                    let dq_sub = dq.map(|d| &d[start..start + len]);
                    for j in 0..len {
                        let v = match dm_sub {
                            Some(dm) => {
                                let u = dm[j];
                                if u.is_finite() {
                                    d_sub[j] + u
                                } else {
                                    d_sub[j]
                                }
                            }
                            None => d_sub[j],
                        };
                        let dq_ok = dq_sub.is_none_or(|d| (d[j] & 0x0000_0003) == 0);
                        if v.is_finite() && dq_ok {
                            c_slice[j] = v;
                            v_slice[j] = 1;
                            if ((start + j) & 63) == 0 {
                                local_s.push(v);
                            }
                        }
                    }
                    local_s
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for mut ls in chunk_samples.drain(..) {
            sample.append(&mut ls);
        }
    }
    let bg = if sample.is_empty() {
        0.0
    } else {
        let p40 = (sample.len() * 40) / 100;
        let (_, m, _) = sample.select_nth_unstable_by(p40, |a, b| a.total_cmp(b));
        *m
    };
    (clean, valid, bg)
}

/// Aligns Epoch `k` to the master catalog via coarse offset voting (bit-identical for same-roll
/// exposures), falling back to GWCS sky-to-pixel initialization across arbitrary roll angles
/// (e.g. `12.76°` between Program 1018 Nov 17 and Nov 29 visits), followed by unique one-to-one
/// matching, 3-sigma outlier clipping, 6-parameter 2D affine least-squares, and strict quality gates.
fn align_epoch_affine(
    clean: &[f32],
    err: Option<&[f32]>,
    wcs: Option<&crate::io::asdf::AsdfWcs>,
    w: usize,
    h: usize,
    catalog: &[ArchiveStar],
    profile: &ExtractionProfile,
) -> (Affine2D, f64, usize, bool) {
    let cfg = LinearDetectConfig {
        k_sigma: 22.0,
        deblend_passes: 1,
        ..Default::default()
    };
    let det = detect_stars_linear(clean, err, None, None, w, h, cfg);
    let mut bright_k = det.stars;
    bright_k.sort_by(|a, b| {
        b.snr
            .total_cmp(&a.snr)
            .then(a.y.total_cmp(&b.y))
            .then(a.x.total_cmp(&b.x))
    });
    bright_k.truncate(600);

    // Explicitly select the 600 highest-SNR compact reference stars rather than assuming
    // the catalog is pre-sorted (critical when using external STScI L4 catalogs!).
    let mut bright_0: Vec<&ArchiveStar> = catalog.iter().filter(|s| !s.is_extended).collect();
    if bright_0.len() < 100 {
        bright_0 = catalog.iter().collect();
    }
    bright_0.sort_by(|a, b| {
        b.ref_snr
            .total_cmp(&a.ref_snr)
            .then(a.y_ref.total_cmp(&b.y_ref))
            .then(a.x_ref.total_cmp(&b.x_ref))
    });
    bright_0.truncate(600);

    const MAX_SHIFT: isize = 64;
    const SPAN: usize = (MAX_SHIFT * 2 + 1) as usize;
    let mut votes = vec![0u32; SPAN * SPAN];
    for sk in &bright_k {
        for s0 in &bright_0 {
            let dx = (sk.x - s0.x_ref).round() as isize;
            let dy = (sk.y - s0.y_ref).round() as isize;
            if dx.abs() <= MAX_SHIFT && dy.abs() <= MAX_SHIFT {
                votes[(dy + MAX_SHIFT) as usize * SPAN + (dx + MAX_SHIFT) as usize] += 1;
            }
        }
    }

    let mut best_cnt = 0u32;
    let mut best_dx = 0.0f64;
    let mut best_dy = 0.0f64;
    for by in 0..SPAN {
        for bx in 0..SPAN {
            let c = votes[by * SPAN + bx];
            if c > best_cnt {
                best_cnt = c;
                best_dx = (bx as isize - MAX_SHIFT) as f64;
                best_dy = (by as isize - MAX_SHIFT) as f64;
            }
        }
    }

    let cell = 16usize;
    let gcols = w.div_ceil(cell) + 1;
    let grows = h.div_ceil(cell) + 1;
    let mut grid: Vec<Vec<usize>> = vec![Vec::new(); gcols * grows];
    for (i, sk) in bright_k.iter().enumerate() {
        let gx = (sk.x.max(0.0) as usize / cell).min(gcols - 1);
        let gy = (sk.y.max(0.0) as usize / cell).min(grows - 1);
        grid[gy * gcols + gx].push(i);
    }

    let refine_from_init = |mut affine: Affine2D, radii: &[f64]| -> (Affine2D, f64, usize, bool) {
        let mut last_rms = f64::INFINITY;
        let mut last_n = 0usize;
        let mut fitted_once = false;

        for &radius in radii {
            let r2 = radius * radius;
            let mut cand_matches: Vec<(usize, usize, f64)> = Vec::with_capacity(bright_0.len());
            for (i0, s0) in bright_0.iter().enumerate() {
                let (px, py) = affine.apply(s0.x_ref, s0.y_ref);
                if px < 0.0 || py < 0.0 || px >= w as f64 || py >= h as f64 {
                    continue;
                }
                let gx = (px as usize / cell).min(gcols - 1);
                let gy = (py as usize / cell).min(grows - 1);
                let mut best: Option<(usize, f64)> = None;
                for ny in gy.saturating_sub(1)..=(gy + 1).min(grows - 1) {
                    for nx in gx.saturating_sub(1)..=(gx + 1).min(gcols - 1) {
                        for &ki in &grid[ny * gcols + nx] {
                            let d2 = (bright_k[ki].x - px).powi(2) + (bright_k[ki].y - py).powi(2);
                            if d2 <= r2 && best.is_none_or(|(_, bd)| d2 < bd) {
                                best = Some((ki, d2));
                            }
                        }
                    }
                }
                if let Some((ki, d2)) = best {
                    cand_matches.push((i0, ki, d2));
                }
            }

            // Enforce strict one-to-one matching (closest distance wins per detected star `ki`).
            cand_matches.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)));
            let mut used_k: HashSet<usize> = HashSet::with_capacity(cand_matches.len());
            let mut pairs: Vec<PointPair> = Vec::with_capacity(cand_matches.len());
            for (i0, ki, _) in cand_matches {
                if used_k.insert(ki) {
                    let s0 = bright_0[i0];
                    pairs.push(((s0.x_ref, s0.y_ref), (bright_k[ki].x, bright_k[ki].y)));
                }
            }

            if let Some(fitted) = Affine2D::fit(&pairs) {
                // Iterative 3-sigma outlier rejection!
                let resids: Vec<f64> = pairs
                    .iter()
                    .map(|&((x, y), (xp, yp))| {
                        let (px, py) = fitted.apply(x, y);
                        (px - xp).hypot(py - yp)
                    })
                    .collect();
                let rms0 = (resids.iter().map(|r| r * r).sum::<f64>() / resids.len() as f64).sqrt();
                let clip_lim = (rms0 * 2.8).max(0.25);
                let inliers: Vec<PointPair> = pairs
                    .iter()
                    .zip(resids.iter())
                    .filter(|&(_, &r)| r <= clip_lim)
                    .map(|(&p, _)| p)
                    .collect();

                if let Some(refined) = Affine2D::fit(&inliers) {
                    affine = refined;
                    let sq: f64 = inliers
                        .iter()
                        .map(|&((x, y), (xp, yp))| {
                            let (px, py) = affine.apply(x, y);
                            (px - xp).powi(2) + (py - yp).powi(2)
                        })
                        .sum();
                    last_rms = (sq / inliers.len() as f64).sqrt();
                    last_n = inliers.len();
                    fitted_once = true;
                }
            }
        }

        let accepted = fitted_once
            && last_n >= profile.min_align_stars
            && last_rms.is_finite()
            && last_rms <= profile.max_align_rms_px;
        if !last_rms.is_finite() {
            last_rms = 99.0;
        }
        (affine, last_rms, last_n, accepted)
    };

    let init_trans = Affine2D {
        a0: best_dx,
        a1: 1.0,
        a2: 0.0,
        b0: best_dy,
        b1: 0.0,
        b2: 1.0,
    };
    let trans_res = refine_from_init(init_trans, &[2.5, 1.0, 0.7]);
    if trans_res.3 {
        return trans_res;
    }

    // P0.1 FIX: If coarse ±64px translation voting failed (e.g., 12.76° cross-visit roll or large
    // dither), initialize the 2D affine directly from GWCS sky-to-pixel projections and refine!
    if let Some(w_k) = wcs {
        let mut wcs_pairs: Vec<PointPair> = Vec::with_capacity(bright_0.len());
        for s0 in &bright_0 {
            if let (Some(ra), Some(dec)) = (s0.ra_deg, s0.dec_deg) {
                if let Some((gx, gy)) = w_k.sky_to_pixel(ra, dec, w, h) {
                    if gx.is_finite() && gy.is_finite() {
                        wcs_pairs.push(((s0.x_ref, s0.y_ref), (gx, gy)));
                    }
                }
            }
        }
        if let Some(init_wcs) = Affine2D::fit(&wcs_pairs) {
            let wcs_res = refine_from_init(init_wcs, &[8.0, 3.0, 1.2, 0.7]);
            if wcs_res.3 || wcs_res.2 > trans_res.2 {
                return wcs_res;
            }
        }
    }

    trans_res
}

#[inline]
fn subpixel_circle_frac(dxf: f64, dyf: f64, r: f64) -> f64 {
    let dist = dxf.hypot(dyf);
    if dist + 0.7072 <= r {
        return 1.0;
    }
    if dist - 0.7072 >= r {
        return 0.0;
    }
    let r2 = r * r;
    let mut inside = 0u32;
    for sub_y in 0..4 {
        let py = dyf - 0.375 + sub_y as f64 * 0.25;
        for sub_x in 0..4 {
            let px = dxf - 0.375 + sub_x as f64 * 0.25;
            if px * px + py * py <= r2 {
                inside += 1;
            }
        }
    }
    inside as f64 / 16.0
}

/// Fused multi-aperture (`r = 1.5, 2.5, 3.5 px`) + 2D Gaussian PSF-weighted optimal extraction
/// + self-consistent local 2D Difference Image Analysis (DIA) photometry with matched local sky
///   subtraction and photometric scale `p_t`, per-aperture propagated uncertainties, DQ bitmasks,
///   and optional bilinearly-aligned `15 x 15` cutouts.
#[allow(clippy::too_many_arguments)]
pub fn extract_multi_aperture_epoch(
    clean: &[f32],
    valid: &[u8],
    err: Option<&[f32]>,
    dq: Option<&[u32]>,
    w: usize,
    h: usize,
    bg_fallback: f32,
    catalog: &[ArchiveStar],
    affine: Affine2D,
    ref_frame: Option<RefFrameSlice<'_>>,
    extract_stamps: bool,
) -> (Vec<RawStarEpoch>, Vec<Vec<f32>>) {
    let n_stars = catalog.len();
    let n_threads = configured_worker_threads();
    let mut obs = vec![RawStarEpoch::default(); n_stars];
    let mut stamps = if extract_stamps {
        vec![Vec::new(); n_stars]
    } else {
        Vec::new()
    };

    // Phase 2: Build a spatially varying 2x2 empirical oversampled ePSF + neighbor index on real
    // Roman detector frames (>= 16 catalog stars) for simultaneous crowded-field scene photometry!
    let positions: Vec<(f64, f64)> = catalog
        .iter()
        .map(|ms| affine.apply(ms.x_ref, ms.y_ref))
        .collect();
    let epsf_grid = if n_stars >= 16 {
        let g = crate::epsf::EmpiricalPsfGrid::build(clean, valid, w, h, catalog, &positions, 2);
        if g.total_stars_used >= 10 {
            Some(g)
        } else {
            None
        }
    } else {
        None
    };
    let spatial_idx = epsf_grid
        .as_ref()
        .map(|_| crate::epsf::StarSpatialIndex::build(w, h, &positions));

    // Pass 1: Parallel per-star sky annulus, 3-aperture, Gaussian PSF, crowded ePSF, and optional
    // postage-stamp extraction (100% independent per star -> bit-exact identical across threads).
    let epsf_ref = epsf_grid.as_ref();
    let sidx_ref = spatial_idx.as_ref();
    let pos_ref = positions.as_slice();
    let pass1_chunk = |start_si: usize,
                       obs_slice: &mut [RawStarEpoch],
                       mut stamps_slice: Option<&mut [Vec<f32>]>| {
        let mut ann_vals = Vec::with_capacity(96);
        let margin = STAMP_HALF as isize + 3;
        for (loc_i, out_rec) in obs_slice.iter_mut().enumerate() {
            let si = start_si + loc_i;
            let ms = &catalog[si];
            let (tx, ty) = pos_ref[si];
            let cx = tx.round() as isize;
            let cy = ty.round() as isize;

            if cx < margin
                || cy < margin
                || (cx + margin) as usize >= w
                || (cy + margin) as usize >= h
            {
                *out_rec = RawStarEpoch::default();
                if let Some(ref mut ss) = stamps_slice {
                    ss[loc_i] = vec![0.0f32; STAMP_SIZE * STAMP_SIZE];
                }
                continue;
            }

            // Local sky annulus (`r in [5.5, 8.0] px`, 40th percentile + robust MAD scatter).
            ann_vals.clear();
            for dy in -8isize..=8 {
                let sy = (cy + dy) as usize;
                let row = sy * w;
                for dx in -8isize..=8 {
                    let r2 = (dx * dx + dy * dy) as f64;
                    if (30.25..=64.0).contains(&r2) {
                        let sx = (cx + dx) as usize;
                        if valid[row + sx] != 0 {
                            ann_vals.push(clean[row + sx]);
                        }
                    }
                }
            }
            let (local_bg, sky_rms) = if ann_vals.len() >= 10 {
                ann_vals.sort_by(|a, b| a.total_cmp(b));
                let p40 = ann_vals[(ann_vals.len() * 40) / 100];
                let p16 = ann_vals[(ann_vals.len() * 16) / 100];
                let p50 = ann_vals[ann_vals.len() / 2];
                let rms = ((p50 - p16).abs() * 1.1).max(1e-4);
                (p40, rms)
            } else {
                (bg_fallback, 1.0)
            };

            let mut clean_15 = true;
            let mut clean_25 = true;
            let mut clean_35 = true;
            let mut dq_15 = 0u32;
            let mut dq_25 = 0u32;
            let mut dq_35 = 0u32;

            let mut flux_15 = 0.0f64;
            let mut flux_25 = 0.0f64;
            let mut flux_35 = 0.0f64;
            let mut var_15 = 0.0f64;
            let mut var_25 = 0.0f64;
            let mut var_35 = 0.0f64;
            let mut area_15 = 0.0f64;
            let mut area_25 = 0.0f64;
            let mut area_35 = 0.0f64;
            let mut sum_w = 0.0f64;
            let mut sum_dx = 0.0f64;
            let mut sum_dy = 0.0f64;

            // 2D Gaussian PSF-weighted optimal extraction
            let psf_sigma = (ms.fwhm_px.clamp(1.2, 4.0) as f64) / 2.35482;
            let inv_2sig2 = 1.0 / (2.0 * psf_sigma * psf_sigma);
            let mut psf_num = 0.0f64;
            let mut psf_den = 0.0f64;
            let mut psf_wsum = 0.0f64;

            for dy in -4isize..=4 {
                let sy = (cy + dy) as usize;
                let row = sy * w;
                for dx in -4isize..=4 {
                    let sx = (cx + dx) as usize;
                    let idx = row + sx;
                    let dxf = sx as f64 - tx;
                    let dyf = sy as f64 - ty;
                    let dist = dxf.hypot(dyf);

                    let f35 = subpixel_circle_frac(dxf, dyf, 3.5);
                    if f35 <= 0.0 {
                        continue;
                    }
                    let f25 = if dist - 0.7072 < 2.5 {
                        subpixel_circle_frac(dxf, dyf, 2.5)
                    } else {
                        0.0
                    };
                    let f15 = if dist - 0.7072 < 1.5 {
                        subpixel_circle_frac(dxf, dyf, 1.5)
                    } else {
                        0.0
                    };

                    let px_dq = dq.map(|d| d[idx]).unwrap_or(0);
                    if f15 > 0.0 {
                        dq_15 |= px_dq;
                    }
                    if f25 > 0.0 {
                        dq_25 |= px_dq;
                    }
                    dq_35 |= px_dq;

                    if valid[idx] == 0 || (px_dq & 0x0000_0003) != 0 {
                        if f15 > 0.0 {
                            clean_15 = false;
                        }
                        if f25 > 0.0 {
                            clean_25 = false;
                        }
                        clean_35 = false;
                        continue;
                    }

                    let net = (clean[idx] - local_bg) as f64;
                    let sig = err
                        .map(|e| {
                            if e[idx].is_finite() && e[idx] > 0.0 {
                                e[idx] as f64
                            } else {
                                sky_rms as f64
                            }
                        })
                        .unwrap_or(sky_rms as f64);

                    flux_15 += f15 * net;
                    flux_25 += f25 * net;
                    flux_35 += f35 * net;
                    var_15 += f15 * f15 * sig * sig;
                    var_25 += f25 * f25 * sig * sig;
                    var_35 += f35 * f35 * sig * sig;
                    area_15 += f15;
                    area_25 += f25;
                    area_35 += f35;

                    if dist <= 3.0 {
                        let g = (-(dxf * dxf + dyf * dyf) * inv_2sig2).exp();
                        let inv_v = 1.0 / (sig * sig).max(1e-8);
                        psf_num += g * net * inv_v;
                        psf_den += g * g * inv_v;
                        psf_wsum += g;
                    }

                    if dist <= 1.8 {
                        let wt = net.max(0.0);
                        sum_w += wt;
                        sum_dx += wt * dxf;
                        sum_dy += wt * dyf;
                    }
                }
            }

            let n_sky = ann_vals.len().max(10) as f64;
            let bg_var_per_px = (sky_rms as f64).powi(2) / n_sky;
            var_15 += area_15 * area_15 * bg_var_per_px;
            var_25 += area_25 * area_25 * bg_var_per_px;
            var_35 += area_35 * area_35 * bg_var_per_px;

            let (mut flux_psf, mut err_psf) = if psf_den > 1e-12 && psf_wsum > 0.0 {
                let amp = psf_num / psf_den;
                let amp_err = (1.0 / psf_den).sqrt();
                ((amp * psf_wsum) as f32, (amp_err * psf_wsum) as f32)
            } else {
                (flux_25 as f32, var_25.sqrt() as f32)
            };

            // Upgrade PSF flux to empirical spatially-varying ePSF + simultaneous neighbor subtraction
            // whenever a well-sampled empirical ePSF is available on this exposure!
            if let (Some(epsf), Some(sidx)) = (epsf_ref, sidx_ref) {
                let nbrs = sidx.neighbors_within(si, tx, ty, pos_ref, 4.5, 4);
                if let Some((sf, se)) = crate::epsf::fit_crowded_scene_flux(
                    clean,
                    valid,
                    err,
                    dq,
                    w,
                    h,
                    tx,
                    ty,
                    local_bg as f64,
                    sky_rms as f64,
                    epsf,
                    &nbrs,
                ) {
                    if sf.is_finite() && sf > 0.0 && se.is_finite() && se > 0.0 {
                        flux_psf = sf;
                        err_psf = se;
                    }
                }
            }

            let dx_cent = if sum_w > 0.0 {
                (sum_dx / sum_w).clamp(-1.5, 1.5)
            } else {
                0.0
            };
            let dy_cent = if sum_w > 0.0 {
                (sum_dy / sum_w).clamp(-1.5, 1.5)
            } else {
                0.0
            };

            let mut flags = RawStarEpoch::FLAG_IN_BOUNDS | RawStarEpoch::FLAG_HAS_PSF_DIA;
            if clean_15 {
                flags |= RawStarEpoch::FLAG_CLEAN_R15;
            }
            if clean_25 {
                flags |= RawStarEpoch::FLAG_CLEAN_R25;
            }
            if clean_35 {
                flags |= RawStarEpoch::FLAG_CLEAN_R35;
            }

            *out_rec = RawStarEpoch {
                flux_r15: flux_15 as f32,
                flux_r25: flux_25 as f32,
                flux_r35: flux_35 as f32,
                err_r15: var_15.sqrt() as f32,
                err_r25: var_25.sqrt() as f32,
                err_r35: var_35.sqrt() as f32,
                sky_bg: local_bg,
                sky_rms,
                dx_px: dx_cent as f32,
                dy_px: dy_cent as f32,
                dq_r15: dq_15,
                dq_r25: dq_25,
                dq_r35: dq_35,
                flags,
                flux_psf,
                err_psf,
                // Explicitly zero until real reference-frame DIA subtraction succeeds (`FLAG_HAS_DIA`)!
                flux_dia: 0.0,
                err_dia: 0.0,
            };

            if let Some(ref mut ss) = stamps_slice {
                let mut stamp = vec![0.0f32; STAMP_SIZE * STAMP_SIZE];
                for dy in -(STAMP_HALF as isize)..=(STAMP_HALF as isize) {
                    let fy = ty + dy as f64;
                    let y0 = fy.floor() as usize;
                    let tyf = (fy - y0 as f64) as f32;
                    for dx in -(STAMP_HALF as isize)..=(STAMP_HALF as isize) {
                        let fx = tx + dx as f64;
                        let x0 = fx.floor() as usize;
                        let txf = (fx - x0 as f64) as f32;

                        let i00 = y0 * w + x0;
                        let i10 = i00 + 1;
                        let i01 = i00 + w;
                        let i11 = i01 + 1;

                        let v = if valid[i00] != 0
                            && valid[i10] != 0
                            && valid[i01] != 0
                            && valid[i11] != 0
                        {
                            let top = clean[i00] + (clean[i10] - clean[i00]) * txf;
                            let bot = clean[i01] + (clean[i11] - clean[i01]) * txf;
                            top + (bot - top) * tyf - local_bg
                        } else {
                            0.0
                        };
                        let pi = (dy + STAMP_HALF as isize) as usize * STAMP_SIZE
                            + (dx + STAMP_HALF as isize) as usize;
                        stamp[pi] = v;
                    }
                }
                ss[loc_i] = stamp;
            }
        }
    };

    if n_stars >= 1024 && n_threads > 1 {
        let chunk_len = n_stars.div_ceil(n_threads);
        std::thread::scope(|s| {
            if extract_stamps {
                for (ci, (ochunk, schunk)) in obs
                    .chunks_mut(chunk_len)
                    .zip(stamps.chunks_mut(chunk_len))
                    .enumerate()
                {
                    let start_si = ci * chunk_len;
                    let f = &pass1_chunk;
                    s.spawn(move || f(start_si, ochunk, Some(schunk)));
                }
            } else {
                for (ci, ochunk) in obs.chunks_mut(chunk_len).enumerate() {
                    let start_si = ci * chunk_len;
                    let f = &pass1_chunk;
                    s.spawn(move || f(start_si, ochunk, None));
                }
            }
        });
    } else if extract_stamps {
        pass1_chunk(0, &mut obs, Some(&mut stamps));
    } else {
        pass1_chunk(0, &mut obs, None);
    }

    // P0.2 FIX: Second-pass self-consistent 2D Local Difference Image Analysis (DIA) using
    // exact inverse affine Jacobian mapping + 2D Lanczos-3 (6x6 sinc-windowed) resampling!
    // Eliminates bilinear smoothing bias on undersampled Roman PSFs under subpixel dithers
    // AND explicitly sets `FLAG_HAS_DIA` only when a real reference frame was subtracted.
    if let Some((rc, rv, ref_local_bgs, ref_flux_psf)) = ref_frame {
        let lanczos3_w = |x: f64| -> f64 {
            let ax = x.abs();
            if ax < 1e-12 {
                1.0
            } else if ax < 3.0 {
                let px = std::f64::consts::PI * ax;
                let px3 = px / 3.0;
                (px.sin() / px) * (px3.sin() / px3)
            } else {
                0.0
            }
        };
        let sample_lanczos3 = |rx: f64, ry: f64| -> Option<f64> {
            if rx < 3.0 || ry < 3.0 || rx + 3.0 >= w as f64 || ry + 3.0 >= h as f64 {
                return None;
            }
            let x0 = rx.floor() as isize;
            let y0 = ry.floor() as isize;
            let mut wx = [0.0f64; 6];
            let mut wy = [0.0f64; 6];
            for k in 0..6 {
                wx[k] = lanczos3_w(rx - (x0 - 2 + k as isize) as f64);
                wy[k] = lanczos3_w(ry - (y0 - 2 + k as isize) as f64);
            }
            let mut sum = 0.0f64;
            let mut wtot = 0.0f64;
            for (ky, &wy_k) in wy.iter().enumerate() {
                let py = (y0 - 2 + ky as isize) as usize;
                let row = py * w;
                for (kx, &wx_k) in wx.iter().enumerate() {
                    let px = (x0 - 2 + kx as isize) as usize;
                    let idx = row + px;
                    if rv[idx] == 0 {
                        // Reject if any pixel in the central 4x4 support is invalid
                        if (1..=4).contains(&kx) && (1..=4).contains(&ky) {
                            return None;
                        }
                        continue;
                    }
                    let ww = wx_k * wy_k;
                    sum += rc[idx] as f64 * ww;
                    wtot += ww;
                }
            }
            if wtot.abs() > 1e-6 {
                Some(sum / wtot)
            } else {
                None
            }
        };

        let affine_inv = affine.inverse().unwrap_or_else(Affine2D::identity);
        let mut p_ratios = Vec::with_capacity(n_stars);
        for (si, (ms, r)) in catalog.iter().zip(obs.iter()).enumerate() {
            let f_ref = ref_flux_psf.get(si).copied().unwrap_or(0.0);
            if r.dq_clean(ApertureChoice::Psf)
                && r.flux_psf > 0.0
                && f_ref > 0.0
                && ms.ref_snr >= 40.0
                && !ms.is_extended
            {
                p_ratios.push(r.flux_psf / f_ref);
            }
        }
        let p_t = if p_ratios.len() >= 20 {
            let mid = p_ratios.len() / 2;
            let (_, m, _) = p_ratios.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
            (*m as f64).clamp(0.85, 1.15)
        } else {
            1.0
        };

        // P0/P1 DIA UPGRADE (v4): 4-basis zero-sum-preserving 2D Alard-Lupton/Bramich matched
        // kernel `K = c0*B0 + c1*∂²_x + c2*∂²_y + c3*∇²_diag` on top of Lanczos-3 resampling!
        // Skip the 20 unreachable corner pixels (`|px| + |py| > 7`) never read by `eval_basis`
        // for any `(dx, dy)` within `hypot(dxf, dyf) <= 3.5` (bit-exact identical).
        let sample_ref_patch = |cx: isize, cy: isize, r_bg: f64| -> [Option<f64>; 121] {
            let mut patch = [None; 121];
            for py in -5isize..=5 {
                let sy = cy + py;
                for px in -5isize..=5 {
                    if px.abs() + py.abs() > 7 {
                        continue;
                    }
                    let sx = cx + px;
                    let (rx, ry) = affine_inv.apply(sx as f64, sy as f64);
                    if let Some(rv_val) = sample_lanczos3(rx, ry) {
                        patch[((py + 5) * 11 + (px + 5)) as usize] = Some(rv_val - r_bg);
                    }
                }
            }
            patch
        };

        let eval_basis = |patch: &[Option<f64>; 121], px: isize, py: isize| -> Option<[f64; 4]> {
            let at = |ox: isize, oy: isize| -> Option<f64> {
                let ix = (px + ox + 5) as usize;
                let iy = (py + oy + 5) as usize;
                patch[iy * 11 + ix]
            };
            let b0 = at(0, 0)?;
            let lx = at(-1, 0)?;
            let rx = at(1, 0)?;
            let uy = at(0, -1)?;
            let dy_ = at(0, 1)?;
            let ul = at(-1, -1)?;
            let ur = at(1, -1)?;
            let dl = at(-1, 1)?;
            let dr = at(1, 1)?;
            let b1 = lx + rx - 2.0 * b0;
            let b2 = uy + dy_ - 2.0 * b0;
            let b3 = ul + ur + dl + dr - 4.0 * b0;
            Some([b0, b1, b2, b3])
        };

        // Pass 2A: Parallel per-star `sample_ref_patch` followed by exact original pixel-by-pixel
        // `f64` accumulation into `ata`/`atb` so `kernel_c` is 100% bit-exact regardless of threads!
        let kernel_star_indices: Vec<usize> = catalog
            .iter()
            .zip(obs.iter())
            .enumerate()
            .filter_map(|(si, (ms, r))| {
                if !r.dq_clean(ApertureChoice::Psf) || ms.ref_snr < 40.0 || ms.is_extended {
                    return None;
                }
                let f_ref = ref_flux_psf.get(si).copied().unwrap_or(0.0) as f64;
                if f_ref <= 1e-4 {
                    return None;
                }
                Some(si)
            })
            .collect();

        let mut kernel_patches: Vec<[Option<f64>; 121]> =
            vec![[None; 121]; kernel_star_indices.len()];
        if kernel_star_indices.len() >= 128 && n_threads > 1 {
            let chunk_len = kernel_star_indices.len().div_ceil(n_threads);
            let k_idx_ref = kernel_star_indices.as_slice();
            let sp = &sample_ref_patch;
            std::thread::scope(|s| {
                for (ci, out_chunk) in kernel_patches.chunks_mut(chunk_len).enumerate() {
                    let start = ci * chunk_len;
                    s.spawn(move || {
                        for (loc_i, slot) in out_chunk.iter_mut().enumerate() {
                            let si = k_idx_ref[start + loc_i];
                            let r_bg = ref_local_bgs.get(si).copied().unwrap_or(0.0) as f64;
                            let (tx, ty) = pos_ref[si];
                            *slot = sp(tx.round() as isize, ty.round() as isize, r_bg);
                        }
                    });
                }
            });
        } else {
            for (slot, &si) in kernel_patches.iter_mut().zip(kernel_star_indices.iter()) {
                let r_bg = ref_local_bgs.get(si).copied().unwrap_or(0.0) as f64;
                let (tx, ty) = pos_ref[si];
                *slot = sample_ref_patch(tx.round() as isize, ty.round() as isize, r_bg);
            }
        }

        let mut ata = [[0.0f64; 4]; 4];
        let mut atb = [0.0f64; 4];
        let mut n_kernel_stars = 0usize;

        for (patch, &si) in kernel_patches.iter().zip(kernel_star_indices.iter()) {
            let r = &obs[si];
            let f_ref = ref_flux_psf[si] as f64;
            let (tx, ty) = pos_ref[si];
            let cx = tx.round() as isize;
            let cy = ty.round() as isize;
            let inv_f2 = 1.0 / (f_ref * f_ref);
            let mut used_px = 0usize;
            for dy in -4isize..=4 {
                let sy = (cy + dy) as usize;
                let row = sy * w;
                for dx in -4isize..=4 {
                    let sx = (cx + dx) as usize;
                    let idx = row + sx;
                    let dxf = sx as f64 - tx;
                    let dyf = sy as f64 - ty;
                    if dxf.hypot(dyf) > 3.5 || valid[idx] == 0 {
                        continue;
                    }
                    let Some(b) = eval_basis(patch, dx, dy) else {
                        continue;
                    };
                    let net = (clean[idx] - r.sky_bg) as f64;
                    let wt = inv_f2;
                    for i in 0..4 {
                        atb[i] += wt * b[i] * net;
                        for j in 0..4 {
                            ata[i][j] += wt * b[i] * b[j];
                        }
                    }
                    used_px += 1;
                }
            }
            if used_px >= 9 {
                n_kernel_stars += 1;
            }
        }

        let kernel_c = if n_kernel_stars >= 10 && ata[0][0] > 1e-12 {
            let ridge = ata[0][0] * 1e-7;
            ata[1][1] += ridge;
            ata[2][2] += ridge;
            ata[3][3] += ridge;
            match solve_4x4(ata, atb) {
                Some(c) if c[0].is_finite() && (0.80..=1.25).contains(&c[0]) => [
                    c[0],
                    c[1].clamp(-0.35, 0.35),
                    c[2].clamp(-0.35, 0.35),
                    c[3].clamp(-0.20, 0.20),
                ],
                _ => [p_t, 0.0, 0.0, 0.0],
            }
        } else {
            [p_t, 0.0, 0.0, 0.0]
        };

        // Pass 2B: Parallel per-star DIA flux extraction (100% independent per star -> bit-exact).
        let pass2b_chunk = |start_si: usize, obs_slice: &mut [RawStarEpoch]| {
            for (loc_i, r) in obs_slice.iter_mut().enumerate() {
                if !r.in_bounds() {
                    continue;
                }
                let si = start_si + loc_i;
                let ms = &catalog[si];
                let f_ref = ref_flux_psf.get(si).copied().unwrap_or(0.0);
                let r_bg = ref_local_bgs.get(si).copied().unwrap_or(0.0) as f64;
                if f_ref <= 0.0 {
                    continue;
                }
                let (tx, ty) = pos_ref[si];
                let cx = tx.round() as isize;
                let cy = ty.round() as isize;
                let psf_sigma = (ms.fwhm_px.clamp(1.2, 4.0) as f64) / 2.35482;
                let inv_2sig2 = 1.0 / (2.0 * psf_sigma * psf_sigma);
                // Use a Nyquist-safe DIA weighting width (`dia_sigma >= 1.40 px`) paired with the
                // exact unbiased `g_dia * g_psf` normalization inside `r <= 3.5 px` so zero-sum
                // Lanczos-3 subpixel Nyquist ripples on narrow Roman PSFs cancel out!
                let dia_sigma = psf_sigma.max(1.40);
                let inv_2dia2 = 1.0 / (2.0 * dia_sigma * dia_sigma);
                let patch = sample_ref_patch(cx, cy, r_bg);

                let mut dia_num = 0.0f64;
                let mut dia_den = 0.0f64;
                let mut dia_var_num = 0.0f64;
                let mut psf_wsum = 0.0f64;

                for dy in -4isize..=4 {
                    let sy = (cy + dy) as usize;
                    let row = sy * w;
                    for dx in -4isize..=4 {
                        let sx = (cx + dx) as usize;
                        let idx = row + sx;
                        let dxf = sx as f64 - tx;
                        let dyf = sy as f64 - ty;
                        let dist = dxf.hypot(dyf);
                        if dist > 3.5 || valid[idx] == 0 {
                            continue;
                        }
                        let px_dq = dq.map(|d| d[idx]).unwrap_or(0);
                        if (px_dq & 0x0000_0003) != 0 {
                            continue;
                        }
                        let Some(b) = eval_basis(&patch, dx, dy) else {
                            continue;
                        };
                        let model_ref = kernel_c[0] * b[0]
                            + kernel_c[1] * b[1]
                            + kernel_c[2] * b[2]
                            + kernel_c[3] * b[3];
                        let net = (clean[idx] - r.sky_bg) as f64;
                        let diff = net - model_ref;

                        let sig = err
                            .map(|e| {
                                if e[idx].is_finite() && e[idx] > 0.0 {
                                    e[idx] as f64
                                } else {
                                    r.sky_rms as f64
                                }
                            })
                            .unwrap_or(r.sky_rms as f64);
                        let var_tot = (sig * sig * (1.0 + p_t * p_t)).max(1e-8);
                        let r2 = dxf * dxf + dyf * dyf;
                        let g_psf = (-r2 * inv_2sig2).exp();
                        let g_dia = (-r2 * inv_2dia2).exp();
                        let inv_v = 1.0 / var_tot;
                        dia_num += g_dia * diff * inv_v;
                        dia_den += g_dia * g_psf * inv_v;
                        dia_var_num += g_dia * g_dia * inv_v;
                        psf_wsum += g_psf;
                    }
                }

                if dia_den > 1e-12 && psf_wsum > 0.0 {
                    let delta_f = (dia_num / dia_den) * psf_wsum;
                    let err_d = (dia_var_num.sqrt() / dia_den) * psf_wsum / p_t;
                    r.flux_dia = (f_ref as f64 + delta_f / p_t).max(1e-6) as f32;
                    r.err_dia = err_d as f32;
                    r.flags |= RawStarEpoch::FLAG_HAS_DIA;
                }
            }
        };

        if n_stars >= 1024 && n_threads > 1 {
            let chunk_len = n_stars.div_ceil(n_threads);
            let f = &pass2b_chunk;
            std::thread::scope(|s| {
                for (ci, ochunk) in obs.chunks_mut(chunk_len).enumerate() {
                    let start_si = ci * chunk_len;
                    s.spawn(move || f(start_si, ochunk));
                }
            });
        } else {
            pass2b_chunk(0, &mut obs);
        }
    }

    (obs, stamps)
}

fn solve_4x4(mut a: [[f64; 4]; 4], mut b: [f64; 4]) -> Option<[f64; 4]> {
    for col in 0..4 {
        let mut pivot = col;
        let mut max_v = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            if row[col].abs() > max_v {
                max_v = row[col].abs();
                pivot = r;
            }
        }
        if max_v < 1e-18 || !max_v.is_finite() {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let diag = a[col][col];
        for r in (col + 1)..4 {
            let factor = a[r][col] / diag;
            a[r][col] = 0.0;
            for c in (col + 1)..4 {
                a[r][c] -= factor * a[col][c];
            }
            b[r] -= factor * b[col];
        }
    }
    let mut x = [0.0f64; 4];
    for i in (0..4).rev() {
        let mut s = b[i];
        for j in (i + 1)..4 {
            s -= a[i][j] * x[j];
        }
        x[i] = s / a[i][i];
        if !x[i].is_finite() {
            return None;
        }
    }
    Some(x)
}

#[inline]
pub fn flux_to_ab_mag(flux_mjy_sr: f32, pixel_sr: f64) -> f32 {
    let jy = (flux_mjy_sr.max(1e-6) as f64) * 1e6 * pixel_sr;
    (-2.5 * jy.log10() + 8.9000656) as f32
}

pub fn parse_iso_utc_seconds(s: &str) -> Option<f64> {
    let (date_part, time_part) = s.split_once('T')?;
    let mut dp = date_part.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: i64 = dp.next()?.parse().ok()?;
    let day: i64 = dp.next()?.parse().ok()?;

    let time_clean = time_part.trim_end_matches('Z');
    let mut tp = time_clean.split(':');
    let hour: f64 = tp.next()?.parse().ok()?;
    let min: f64 = tp.next()?.parse().ok()?;
    let sec: f64 = tp.next()?.parse().ok()?;

    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    Some(days as f64 * 86400.0 + hour * 3600.0 + min * 60.0 + sec)
}

/// Phase 2 (`roman-l2-v5`): deterministic per-epoch empirical seeing (`medianFwhmPx`) measured
/// from up to 256 bright, isolated, unsaturated catalog stars via Gaussian-equivalent second moments.
fn estimate_epoch_median_fwhm_px(
    clean: &[f32],
    valid: &[u8],
    w: usize,
    h: usize,
    catalog: &[ArchiveStar],
    obs: &[RawStarEpoch],
    affine: Affine2D,
) -> Option<f32> {
    let mut fwhms: Vec<f32> = Vec::with_capacity(256);
    for (s, r) in catalog.iter().zip(obs.iter()) {
        if fwhms.len() >= 256 {
            break;
        }
        if s.is_extended
            || !r.dq_clean(ApertureChoice::R25)
            || r.flux_r25 <= 0.0
            || s.ref_snr < 20.0
        {
            continue;
        }
        let (tx, ty) = affine.apply(s.x_ref, s.y_ref);
        let cx = tx.round() as isize;
        let cy = ty.round() as isize;
        if cx < 5 || cy < 5 || (cx + 5) as usize >= w || (cy + 5) as usize >= h {
            continue;
        }
        let bg = r.sky_bg;
        let mut sw = 0.0f64;
        let mut sx = 0.0f64;
        let mut sy = 0.0f64;
        let mut peak = 0.0f32;
        let mut all_valid = true;
        for dy in -4isize..=4 {
            let row = (cy + dy) as usize * w;
            for dx in -4isize..=4 {
                let idx = row + (cx + dx) as usize;
                if valid[idx] == 0 || !clean[idx].is_finite() {
                    all_valid = false;
                    break;
                }
                let v = clean[idx] - bg;
                if v > peak {
                    peak = v;
                }
            }
            if !all_valid {
                break;
            }
        }
        if !all_valid || peak <= 0.0 {
            continue;
        }
        let thresh = 0.15 * peak;
        for dy in -4isize..=4 {
            let row = (cy + dy) as usize * w;
            for dx in -4isize..=4 {
                let v = clean[row + (cx + dx) as usize] - bg;
                if v > thresh {
                    let wt = v as f64;
                    sw += wt;
                    sx += wt * dx as f64;
                    sy += wt * dy as f64;
                }
            }
        }
        if sw <= 0.0 {
            continue;
        }
        let mx = sx / sw;
        let my = sy / sw;
        let mut s2 = 0.0f64;
        for dy in -4isize..=4 {
            let row = (cy + dy) as usize * w;
            for dx in -4isize..=4 {
                let v = clean[row + (cx + dx) as usize] - bg;
                if v > thresh {
                    let wt = v as f64;
                    s2 += wt * ((dx as f64 - mx).powi(2) + (dy as f64 - my).powi(2));
                }
            }
        }
        // Analytical wing-truncation correction for a 2D Gaussian thresholded at 0.15 * peak
        // (`t = ln(1/0.15) = 1.8971`, retained variance fraction `1 - t/(e^t - 1) = 0.6652`).
        let sigma = (0.5 * s2 / (sw * 0.6652)).sqrt();
        let fwhm = (2.35482 * sigma) as f32;
        if fwhm.is_finite() && (0.5..=15.0).contains(&fwhm) {
            fwhms.push(fwhm);
        }
    }
    if fwhms.len() < 3 {
        return None;
    }
    fwhms.sort_by(|a, b| a.total_cmp(b));
    let med = fwhms[fwhms.len() / 2];
    Some((med * 1000.0).round() / 1000.0)
}

/// Phase 2 (`roman-l2-v5`): reproducible per-epoch background scatter (`skyRms`, MJy/sr)
/// taken as the median across clean in-bounds catalog stars.
fn estimate_epoch_sky_rms(obs: &[RawStarEpoch]) -> Option<f32> {
    let mut vals: Vec<f32> = obs
        .iter()
        .filter(|r| r.in_bounds() && r.sky_rms.is_finite() && r.sky_rms >= 0.0)
        .map(|r| r.sky_rms)
        .collect();
    if vals.is_empty() {
        return None;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let med = vals[vals.len() / 2];
    Some((med * 100_000.0).round() / 100_000.0)
}

/// Configuration for the end-to-end real-cadence archive injection-recovery benchmark
/// (`benchmark-archive`, strictly read-only on archived `RCE3` epochs).
#[derive(Debug, Clone)]
pub struct ArchiveBenchmarkConfig {
    pub aperture: ApertureChoice,
    pub trials: usize,
    pub seed: u64,
    pub sys_floor_frac: f32,
}

impl Default for ArchiveBenchmarkConfig {
    fn default() -> Self {
        Self {
            aperture: ApertureChoice::R25,
            trials: 12,
            seed: 2026,
            sys_floor_frac: 0.006,
        }
    }
}

/// Per-class injection-recovery or empirical null-control result on real archived Roman cadence.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveBenchmarkClassResult {
    pub class_name: String,
    pub is_null_control: bool,
    pub trials: usize,
    pub recovered_total: usize,
    pub recovered_high: usize,
    pub recovered_medium: usize,
    pub recovered_low: usize,
    pub recovery_pct: f64,
    pub high_or_medium_pct: f64,
}

/// Output summary of `benchmark-archive` running real-cadence injection-recovery and null/inverted
/// empirical false-alarm controls directly on an archived `RomanArchive` (`RCE3`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveBenchmarkReport {
    pub archive_dir: String,
    pub aperture_used: String,
    pub benchmark_scope: String,
    pub epochs_used: usize,
    pub time_span_hours: f64,
    pub quiet_pool_size: usize,
    pub trials_per_class: usize,
    pub seed: u64,
    pub empirical_noise_bins_count: usize,
    pub classes: Vec<ArchiveBenchmarkClassResult>,
}

/// Runs a strictly read-only, single-star real-cadence injection-recovery benchmark directly on
/// an existing `RomanArchive`'s actual `RCE3` timestamps, DQ masks, empirical noise bins,
/// PSF/DIA/multi-aperture/centroid channels, and quiet-star light curves. Evaluates 4 positive
/// astrophysical signal classes (2.5% transit, uniform-disk FSPL microlensing, 15% FRED flare,
/// 35% eclipsing binary) with subtype-specific recovery criteria plus 2 empirical null controls
/// (untouched quiet Roman stars and sign-inverted quiet residuals). Chip-wide `EPOCH_SYSTEMATIC`
/// and neighbor `COMPARISON_CORRELATED` vetoes are outside this single-star scope.
pub fn benchmark_archive_recovery(
    archive: &RomanArchive,
    cfg: &ArchiveBenchmarkConfig,
) -> io::Result<ArchiveBenchmarkReport> {
    use crate::confidence::{
        evaluate_stellar_confidence, Confidence, Disposition, ReasonCode, StellarConfidenceInput,
    };

    let manifest = archive.load_manifest()?;
    let catalog = archive.load_catalog()?;
    let accepted: Vec<&ArchiveEpochEntry> = manifest
        .epochs
        .iter()
        .filter(|e| e.alignment_accepted)
        .collect();
    let n_epochs = accepted.len();
    if n_epochs < 6 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Archive {} has only {n_epochs} accepted epochs (at least 6 required for benchmark-archive)",
                archive.root().display()
            ),
        ));
    }

    let mut epoch_records: Vec<Vec<RawStarEpoch>> = Vec::with_capacity(n_epochs);
    for ep in &accepted {
        epoch_records.push(archive.load_epoch_records(&ep.epoch_file)?);
    }
    let master_idx = accepted
        .iter()
        .position(|e| e.obs_id == manifest.master_obs_id)
        .unwrap_or(0);
    let master_recs = &epoch_records[master_idx];
    let compute_zps = |ap: ApertureChoice| -> Vec<f32> {
        let mut zps = Vec::with_capacity(n_epochs);
        for (ei, recs) in epoch_records.iter().enumerate() {
            if ei == master_idx {
                zps.push(1.0f32);
            } else {
                zps.push(compute_differential_zeropoint(
                    &catalog,
                    Some(master_recs),
                    recs,
                    ap,
                ));
            }
        }
        zps
    };
    let zp_scales = compute_zps(cfg.aperture);
    let zp_psf = compute_zps(ApertureChoice::Psf);
    let zp_dia = compute_zps(ApertureChoice::Dia);
    let zp_r15 = compute_zps(ApertureChoice::R15);
    let zp_r35 = compute_zps(ApertureChoice::R35);

    let hours: Vec<f64> = accepted.iter().map(|e| e.hours_since_start).collect();
    let span_hr = hours.last().copied().unwrap_or(0.0) - hours.first().copied().unwrap_or(0.0);
    if span_hr <= 1e-4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Archive time span must be positive for benchmark-archive",
        ));
    }
    let (visit_groups, n_visit_groups) = assign_visit_groups(&hours);
    let sr_per_px = if manifest.pixel_area_sr > 0.0 {
        manifest.pixel_area_sr
    } else {
        (manifest.pixel_scale_arcsec / 206_264.806_247).powi(2)
    };
    let empirical_noise_bins = compute_empirical_noise_bins_from_epoch_records(
        &catalog,
        &epoch_records,
        &zp_scales,
        &hours,
        master_idx,
        cfg.aperture,
        sr_per_px,
        cfg.sys_floor_frac,
    );

    // Select genuine quiet real Roman stars from this archive (clean >= 75%, SNR >= 25, chi2 < 2.2)
    let min_clean = (n_epochs * 3 / 4).max(6);
    struct QuietHost {
        flux: Vec<f32>,
        err: Vec<f32>,
        clean: Vec<bool>,
        psf: Vec<f32>,
        psf_clean: Vec<bool>,
        dia: Vec<f32>,
        dia_clean: Vec<bool>,
        r15: Vec<f32>,
        r15_clean: Vec<bool>,
        r35: Vec<f32>,
        r35_clean: Vec<bool>,
        dx: Vec<f32>,
        dy: Vec<f32>,
        med_f: f32,
        eff_sys_floor: f32,
        ref_anchor: Option<f32>,
    }
    let mut quiet_pool: Vec<QuietHost> = Vec::new();
    for (si, st) in catalog.iter().enumerate() {
        if st.ref_snr < 25.0 || st.is_extended {
            continue;
        }
        let mut flux = Vec::with_capacity(n_epochs);
        let mut err = Vec::with_capacity(n_epochs);
        let mut clean = Vec::with_capacity(n_epochs);
        let mut psf = Vec::with_capacity(n_epochs);
        let mut psf_clean = Vec::with_capacity(n_epochs);
        let mut dia = Vec::with_capacity(n_epochs);
        let mut dia_clean = Vec::with_capacity(n_epochs);
        let mut r15 = Vec::with_capacity(n_epochs);
        let mut r15_clean = Vec::with_capacity(n_epochs);
        let mut r35 = Vec::with_capacity(n_epochs);
        let mut r35_clean = Vec::with_capacity(n_epochs);
        let mut dx = Vec::with_capacity(n_epochs);
        let mut dy = Vec::with_capacity(n_epochs);
        let mut clean_cnt = 0usize;
        for ei in 0..n_epochs {
            let r = epoch_records[ei].get(si).copied().unwrap_or_default();
            let zp = zp_scales[ei];
            let f = r.flux(cfg.aperture) * zp;
            let fe = r.flux_err(cfg.aperture) * zp;
            let ok = r.dq_clean(cfg.aperture) && f.is_finite() && f > 0.0;
            if ok {
                clean_cnt += 1;
            }
            flux.push(f);
            err.push(fe);
            clean.push(ok);
            let fp = r.flux(ApertureChoice::Psf) * zp_psf[ei];
            psf.push(fp);
            psf_clean.push(
                r.has_psf_dia() && r.dq_clean(ApertureChoice::Psf) && fp.is_finite() && fp > 0.0,
            );
            let fd = r.flux(ApertureChoice::Dia) * zp_dia[ei];
            dia.push(fd);
            dia_clean
                .push(r.has_dia() && r.dq_clean(ApertureChoice::Dia) && fd.is_finite() && fd > 0.0);
            let f15 = r.flux(ApertureChoice::R15) * zp_r15[ei];
            r15.push(f15);
            r15_clean.push(r.dq_clean(ApertureChoice::R15) && f15.is_finite() && f15 > 0.0);
            let f35 = r.flux(ApertureChoice::R35) * zp_r35[ei];
            r35.push(f35);
            r35_clean.push(r.dq_clean(ApertureChoice::R35) && f35.is_finite() && f35 > 0.0);
            dx.push(r.dx_px);
            dy.push(r.dy_px);
        }
        if clean_cnt < min_clean {
            continue;
        }
        let ap_ref = st.ref_flux(cfg.aperture);
        let ref_anchor = if ap_ref.is_finite() && ap_ref > 0.0 {
            Some(ap_ref * zp_scales[master_idx])
        } else if clean[master_idx] {
            Some(flux[master_idx])
        } else {
            None
        };
        let Some(med_f) = estimate_robust_baseline_flux_with_visits(
            &flux,
            &clean,
            Some(&hours),
            Some((&visit_groups, n_visit_groups)),
            ref_anchor,
        ) else {
            continue;
        };
        if !med_f.is_finite() || med_f <= 0.0 {
            continue;
        }
        let med_mag = flux_to_ab_mag(med_f, sr_per_px);
        let eff_sys_floor =
            lookup_empirical_sys_floor(&empirical_noise_bins, med_mag, cfg.sys_floor_frac);
        let sys_err = med_f * eff_sys_floor;
        let mut chi2 = 0.0f64;
        for ei in 0..n_epochs {
            if !clean[ei] {
                continue;
            }
            let sig = (err[ei] * err[ei] + sys_err * sys_err).sqrt().max(1e-6);
            let dev = ((flux[ei] - med_f) / sig) as f64;
            chi2 += dev * dev;
        }
        let chi2_red = (chi2 / (clean_cnt - 1).max(1) as f64) as f32;
        if chi2_red < 2.2 {
            quiet_pool.push(QuietHost {
                flux,
                err,
                clean,
                psf,
                psf_clean,
                dia,
                dia_clean,
                r15,
                r15_clean,
                r35,
                r35_clean,
                dx,
                dy,
                med_f,
                eff_sys_floor,
                ref_anchor,
            });
        }
    }
    if quiet_pool.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Archive contains zero qualifying quiet reference stars for benchmark-archive",
        ));
    }

    #[derive(Clone, Copy)]
    enum BenchmarkTarget {
        Transit,
        Microlensing,
        Flare,
        EclipsingBinary,
        NullControl,
    }

    let trials = cfg.trials.max(1);
    let mut rng_state = cfg.seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || -> u64 {
        rng_state = rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };

    let eval_trial = |host: &QuietHost,
                      inj_flux: &[f32],
                      inj_psf: &[f32],
                      inj_dia: &[f32],
                      inj_r15: &[f32],
                      inj_r35: &[f32],
                      target: BenchmarkTarget|
     -> (bool, Option<Confidence>) {
        let med_f = estimate_robust_baseline_flux_with_visits(
            inj_flux,
            &host.clean,
            Some(&hours),
            Some((&visit_groups, n_visit_groups)),
            host.ref_anchor,
        )
        .unwrap_or(host.med_f)
        .max(1e-6);
        let sys_err = med_f * host.eff_sys_floor;
        let mut rel = Vec::with_capacity(n_epochs);
        let mut rerr = Vec::with_capacity(n_epochs);
        let mut lc_pts = Vec::with_capacity(n_epochs);
        for ei in 0..n_epochs {
            let f = inj_flux[ei];
            let tot_err = (host.err[ei] * host.err[ei] + sys_err * sys_err)
                .sqrt()
                .max(1e-6);
            let rf = f / med_f;
            let re = tot_err / med_f;
            rel.push(rf);
            rerr.push(re);
            lc_pts.push(LightCurvePoint {
                epoch_idx: ei,
                hours: hours[ei],
                flux: f,
                flux_err: host.err[ei],
                rel_flux: rf,
                ab_mag: flux_to_ab_mag(f.max(1e-3), sr_per_px),
                dx_px: host.dx[ei],
                dy_px: host.dy[ei],
                dq_clean: host.clean[ei],
            });
        }
        let pa = analyze_light_curve(&hours, &rel, &rerr, &host.clean, 1.0, 0.5);
        let Some(st) = compute_star_curve_stats_with_hours(
            inj_flux,
            &host.err,
            &host.dx,
            &host.dy,
            &host.clean,
            Some(&hours),
            host.ref_anchor,
            host.eff_sys_floor,
            sr_per_px,
        ) else {
            return (false, None);
        };
        let mut cls =
            classify_proof_signal(&pa, st.max_dip_sig, st.max_spike_sig, st.eta, st.chi2_red);
        let mut vetting_status = st.vetting_status;
        let (mut grp, _) = classify_7group_signal(
            &pa,
            cls,
            vetting_status,
            st.amp_mag,
            st.max_dip_sig,
            st.max_spike_sig,
            st.eta,
            st.chi2_red,
        );
        let mut hard_vetoes = Vec::new();
        if vetting_status != "PASS" {
            hard_vetoes.push(ReasonCode::CentroidShift);
        }
        let mut psf_available = false;
        let mut psf_confirmed = false;
        let mut dia_confirmed = false;
        let was_pass = vetting_status == "PASS";

        // Evaluate actual PSF / DIA / multi-aperture vetting channels mirroring `reanalyze_archive`.
        let is_dip_event = cls == "transit_candidate"
            || cls == "eclipsing_binary"
            || grp == DiscoveryGroup::EclipsingBinary
            || grp == DiscoveryGroup::PlanetOrLens
            || pa.transit.is_some()
            || (st.max_dip_sig >= 3.5 && st.max_dip_sig >= st.max_spike_sig * 0.75);
        if is_dip_event {
            let mut in_eps_tr: Vec<usize> = Vec::new();
            if let Some(ref tr) = pa.transit {
                for (ei, &mv) in tr.model_rel_flux.iter().enumerate() {
                    if mv < 1.0 - (tr.depth as f32) * 0.4 {
                        in_eps_tr.push(ei);
                    }
                }
            }
            let ev_eps: Vec<usize> = if in_eps_tr.len() >= 2 {
                in_eps_tr.clone()
            } else {
                let mut dipped: Vec<(usize, f32)> = lc_pts
                    .iter()
                    .enumerate()
                    .filter(|(_, pt)| pt.dq_clean && pt.rel_flux < 0.992)
                    .map(|(ei, pt)| (ei, pt.rel_flux))
                    .collect();
                dipped.sort_by(|a, b| a.1.total_cmp(&b.1));
                let n_take = dipped.len().min((n_epochs / 3).max(2));
                dipped.into_iter().take(n_take).map(|(ei, _)| ei).collect()
            };
            if ev_eps.len() >= 2 {
                let chan_depth = |table: &[f32], cl: &[bool]| -> Option<f64> {
                    let mut in_v = Vec::new();
                    let mut out_v = Vec::new();
                    for (ei, &f) in table.iter().enumerate() {
                        if !cl[ei] || !f.is_finite() || f <= 0.0 {
                            continue;
                        }
                        if ev_eps.contains(&ei) {
                            in_v.push(f as f64);
                        } else {
                            out_v.push(f as f64);
                        }
                    }
                    if in_v.len() < 2 || out_v.len() < 4 {
                        return None;
                    }
                    in_v.sort_by(|a, b| a.total_cmp(b));
                    out_v.sort_by(|a, b| a.total_cmp(b));
                    let med_out = out_v[out_v.len() / 2];
                    let med_in = in_v[in_v.len() / 2];
                    (med_out > 0.0).then_some((med_out - med_in) / med_out)
                };
                let d_psf_opt = chan_depth(inj_psf, &host.psf_clean);
                let d_r15_opt = chan_depth(inj_r15, &host.r15_clean);
                let d_r35_opt = chan_depth(inj_r35, &host.r35_clean);
                let d_dia_opt = chan_depth(inj_dia, &host.dia_clean);
                let d_r25 = pa
                    .transit
                    .as_ref()
                    .filter(|_| in_eps_tr.len() >= 2)
                    .map(|t| t.depth)
                    .or_else(|| chan_depth(inj_flux, &host.clean))
                    .unwrap_or(0.0);
                let is_transit_like = cls == "transit_candidate"
                    || pa.transit.as_ref().is_some_and(|t| {
                        t.valid_in_transit >= 2
                            && t.bls_snr >= 6.0
                            && t.regime != "eclipsing_binary"
                    });
                let psf_contradicts =
                    d_r25 >= 0.008 && d_psf_opt.is_some_and(|dp| dp < 0.35 * d_r25);
                if was_pass && d_r25 >= 0.008 {
                    psf_available = d_psf_opt.is_some();
                    psf_confirmed = d_psf_opt.is_some_and(|dp| dp >= 0.35 * d_r25);
                    dia_confirmed = d_dia_opt.is_some_and(|dd| dd >= 0.35 * d_r25);
                    if psf_contradicts {
                        vetting_status = "PSF_MISMATCH";
                        hard_vetoes.push(ReasonCode::PsfContradicted);
                    } else if is_transit_like
                        && (d_psf_opt.unwrap_or(0.0) > 0.045 || d_r15_opt.unwrap_or(0.0) > 0.045)
                    {
                        vetting_status = "BLENDED_BINARY";
                        cls = "eclipsing_binary";
                        grp = DiscoveryGroup::EclipsingBinary;
                    } else {
                        let core_contradicts = d_r15_opt.is_some_and(|d15| d15 < 0.45 * d_r25);
                        let outward_blend = core_contradicts
                            || match (d_r15_opt, d_r35_opt) {
                                (Some(d15), Some(d35)) => {
                                    d35 > 2.2 * d15.max(0.001) && d15 < 0.50 * d_r25
                                }
                                _ => false,
                            };
                        if outward_blend {
                            vetting_status = "APERTURE_BLEND";
                            hard_vetoes.push(ReasonCode::ApertureBlend);
                        }
                    }
                }
            }
        }

        let is_bright_event = vetting_status == "PASS"
            && (pa.flare.is_some()
                || pa.microlensing.is_some()
                || pa.ambiguity.is_some()
                || (st.max_spike_sig >= 4.0 && st.max_spike_sig > st.max_dip_sig));
        if is_bright_event {
            let mut ev_eps = Vec::new();
            let mut base_eps = Vec::new();
            let mut ev_amp = 0.0f64;
            if let Some(ref fl) = pa.flare {
                let mut base_mod = fl.model_rel_flux.clone();
                base_mod.sort_by(|a, b| a.total_cmp(b));
                let f_base = base_mod.get(base_mod.len() / 4).copied().unwrap_or(1.0) as f64;
                ev_amp = fl.amp_rel;
                for (ei, &mv) in fl.model_rel_flux.iter().enumerate() {
                    let m = mv as f64;
                    if m >= f_base + 0.25 * fl.amp_rel * f_base {
                        ev_eps.push(ei);
                    } else if m < f_base + 0.15 * fl.amp_rel * f_base {
                        base_eps.push(ei);
                    }
                }
            } else if let Some(ref ml) = pa.microlensing {
                ev_amp = (ml.a_max - 1.0).max(0.0);
                for (ei, &mv) in ml.model_rel_flux.iter().enumerate() {
                    let m = mv as f64;
                    if m >= 1.0 + 0.25 * ev_amp {
                        ev_eps.push(ei);
                    } else if m < 1.0 + 0.10 * ev_amp {
                        base_eps.push(ei);
                    }
                }
            }
            if ev_amp >= 0.015 && ev_eps.len() >= 2 && base_eps.len() >= 4 {
                let chan_bright = |table: &[f32], cl: &[bool]| -> Option<f64> {
                    let mut ev_v = Vec::new();
                    let mut ba_v = Vec::new();
                    for &ei in &ev_eps {
                        let f = table[ei];
                        if cl[ei] && f.is_finite() && f > 0.0 {
                            ev_v.push(f as f64);
                        }
                    }
                    for &ei in &base_eps {
                        let f = table[ei];
                        if cl[ei] && f.is_finite() && f > 0.0 {
                            ba_v.push(f as f64);
                        }
                    }
                    if ev_v.len() < 2 || ba_v.len() < 4 {
                        return None;
                    }
                    ev_v.sort_by(|a, b| a.total_cmp(b));
                    ba_v.sort_by(|a, b| a.total_cmp(b));
                    let med_b = ba_v[ba_v.len() / 2];
                    (med_b > 0.0).then_some((ev_v[ev_v.len() / 2] - med_b) / med_b)
                };
                let psf_amp_opt = chan_bright(inj_psf, &host.psf_clean);
                let dia_amp_opt = chan_bright(inj_dia, &host.dia_clean);
                psf_available = psf_amp_opt.is_some();
                psf_confirmed = psf_amp_opt.is_some_and(|p| p >= 0.30 * ev_amp);
                dia_confirmed = dia_amp_opt.is_some_and(|d| d >= 0.30 * ev_amp);
                if psf_amp_opt.is_some_and(|p| p < 0.30 * ev_amp) {
                    vetting_status = "PSF_MISMATCH";
                    hard_vetoes.push(ReasonCode::PsfContradicted);
                }
            }
        }

        let mut amb = Vec::new();
        if vetting_status == "PASS" && hard_vetoes.is_empty() && grp != DiscoveryGroup::PlanetOrLens
        {
            if let Some(ref tr) = pa.transit {
                if tr.valid_in_transit == 2
                    && tr.bls_snr >= 6.0
                    && tr.regime != "eclipsing_binary"
                    && st.max_dip_sig >= 3.5
                    && st.max_dip_sig >= st.max_spike_sig * 0.75
                    && (!psf_available || psf_confirmed || dia_confirmed)
                {
                    grp = DiscoveryGroup::PlanetOrLens;
                    amb.push(ReasonCode::CadenceLimited2Pt);
                }
            }
        }
        if grp == DiscoveryGroup::EclipsingBinary && is_partial_edge_eclipse(&lc_pts, &pa) {
            amb.push(ReasonCode::PartialEclipseEdge);
        }
        if (vetting_status == "PASS" || vetting_status == "BLENDED_BINARY")
            && hard_vetoes.is_empty()
        {
            let mut max_dip_frac = 0.0f64;
            let mut max_bright_frac = 0.0f64;
            let mut clean_pts: Vec<(usize, f64, f64)> = Vec::with_capacity(lc_pts.len());
            for pt in &lc_pts {
                if !pt.dq_clean
                    || !pt.flux.is_finite()
                    || pt.flux <= 0.0
                    || !pt.rel_flux.is_finite()
                {
                    continue;
                }
                let tot_err = (pt.flux_err * pt.flux_err + (med_f * host.eff_sys_floor).powi(2))
                    .sqrt()
                    .max(1e-6);
                let z = ((pt.flux - med_f) / tot_err) as f64;
                let rf = pt.rel_flux as f64;
                if 1.0 - rf > max_dip_frac {
                    max_dip_frac = 1.0 - rf;
                }
                if rf - 1.0 > max_bright_frac {
                    max_bright_frac = rf - 1.0;
                }
                let cidx = clean_pts.len();
                clean_pts.push((cidx, z, rf));
            }
            let dip_amp_thr = (0.20 * max_dip_frac).max(0.015);
            let bright_amp_thr = (0.20 * max_bright_frac).max(0.015);
            let mut dip_idxs: Vec<usize> = Vec::new();
            let mut bright_idxs: Vec<usize> = Vec::new();
            let mut abs_zs: Vec<f64> = Vec::with_capacity(clean_pts.len());
            for &(cidx, z, rf) in &clean_pts {
                abs_zs.push(z.abs());
                if z <= -2.5 && (1.0 - rf) >= dip_amp_thr {
                    dip_idxs.push(cidx);
                } else if z >= 2.5 && (rf - 1.0) >= bright_amp_thr {
                    bright_idxs.push(cidx);
                }
            }
            let dip_support = dip_idxs.len();
            let bright_support = bright_idxs.len();
            abs_zs.sort_by(|a, b| b.total_cmp(a));
            let max_z = abs_zs.first().copied().unwrap_or(0.0);
            let second_max_z = abs_zs.get(1).copied().unwrap_or(0.0);
            let l1o_chi2_red = if abs_zs.len() >= 4 {
                let sum_sq: f64 = abs_zs.iter().skip(1).map(|&z| z * z).sum();
                sum_sq / (abs_zs.len() - 2) as f64
            } else {
                f64::INFINITY
            };
            let pure_single_epoch =
                is_pure_single_epoch_z(abs_zs.len(), l1o_chi2_red, max_z, second_max_z);
            let has_multi_transit = pa.transit.as_ref().is_some_and(|t| t.valid_in_transit >= 2);
            let has_eb_or_periodic_model = pa.eclipsing_binary.is_some() || pa.periodic.is_some();
            let has_multi_model = has_multi_transit
                || pa.microlensing.is_some()
                || pa.flare.is_some()
                || has_eb_or_periodic_model;
            let dip_coherent = has_coherent_epoch_pair(&dip_idxs, abs_zs.len());
            let bright_coherent = has_coherent_epoch_pair(&bright_idxs, abs_zs.len());
            let single_epoch_artifact = pure_single_epoch
                || match grp {
                    DiscoveryGroup::ExplosionTransient => bright_support < 2 || !bright_coherent,
                    DiscoveryGroup::EclipsingBinary => {
                        dip_support < 2 || (!has_eb_or_periodic_model && !dip_coherent)
                    }
                    DiscoveryGroup::UnexplainedSignal => {
                        !has_multi_model && dip_support < 2 && bright_support < 2
                    }
                    _ => false,
                };
            if single_epoch_artifact {
                vetting_status = "SINGLE_EPOCH_OUTLIER";
                hard_vetoes.push(ReasonCode::SingleEpochOutlier);
            }
        }
        let clean_epochs = host.clean.iter().filter(|&&c| c).count();
        let dec = evaluate_stellar_confidence(&StellarConfidenceInput {
            discovery_group: grp,
            classification: cls,
            vetting_status,
            clean_epochs,
            amp_mag: st.amp_mag,
            max_dip_sigma: st.max_dip_sig,
            max_spike_sigma: st.max_spike_sig,
            planet_analysis: &pa,
            psf_confirmed,
            dia_confirmed,
            psf_available,
            hard_vetoes,
            ambiguity_reasons: amb,
        });
        let conf = match dec.disposition {
            Disposition::Eligible(c) => Some(c),
            _ => None,
        };
        match target {
            BenchmarkTarget::Transit => {
                let hit = conf.is_some()
                    && grp == DiscoveryGroup::PlanetOrLens
                    && pa
                        .transit
                        .as_ref()
                        .is_some_and(|t| t.regime != "eclipsing_binary")
                    && cls != "quiet_star";
                (hit, if hit { conf } else { None })
            }
            BenchmarkTarget::Microlensing => {
                let hit = conf.is_some()
                    && grp == DiscoveryGroup::PlanetOrLens
                    && pa.microlensing.is_some()
                    && cls != "quiet_star";
                (hit, if hit { conf } else { None })
            }
            BenchmarkTarget::Flare => {
                let hit = conf.is_some()
                    && grp == DiscoveryGroup::StellarFlare
                    && pa.flare.is_some()
                    && cls != "quiet_star";
                (hit, if hit { conf } else { None })
            }
            BenchmarkTarget::EclipsingBinary => {
                let hit =
                    conf.is_some() && grp == DiscoveryGroup::EclipsingBinary && cls != "quiet_star";
                (hit, if hit { conf } else { None })
            }
            BenchmarkTarget::NullControl => {
                // For null/inverted controls, count any non-quiet HIGH or MEDIUM promotion as a false alarm!
                let fp = cls != "quiet_star"
                    && matches!(conf, Some(Confidence::High | Confidence::Medium));
                (fp, if fp { conf } else { None })
            }
        }
    };

    let t_start = hours[0];
    let classes_spec: [(&str, bool, BenchmarkTarget); 6] = [
        ("transit_2p5pct", false, BenchmarkTarget::Transit),
        ("fspl_microlensing", false, BenchmarkTarget::Microlensing),
        ("fred_flare_15pct", false, BenchmarkTarget::Flare),
        (
            "eclipsing_binary_35pct",
            false,
            BenchmarkTarget::EclipsingBinary,
        ),
        ("null_quiet_roman", true, BenchmarkTarget::NullControl),
        ("inverted_quiet_roman", true, BenchmarkTarget::NullControl),
    ];

    let invert_channel = |vals: &[f32], cl: &[bool]| -> Vec<f32> {
        let mut clean_v: Vec<f32> = vals
            .iter()
            .zip(cl.iter())
            .filter_map(|(&v, &c)| (c && v.is_finite() && v > 0.0).then_some(v))
            .collect();
        if clean_v.is_empty() {
            return vals.to_vec();
        }
        clean_v.sort_by(|a, b| a.total_cmp(b));
        let med = symmetric_median_f32(&clean_v).max(1e-6);
        vals.iter()
            .zip(cl.iter())
            .map(|(&v, &c)| {
                if c && v.is_finite() && v > 0.0 {
                    med * (2.0 - v / med).clamp(0.1, 10.0)
                } else {
                    v
                }
            })
            .collect()
    };

    let mut classes = Vec::with_capacity(classes_spec.len());
    for (cname, is_null, target) in classes_spec {
        let mut rec_tot = 0usize;
        let mut rec_hi = 0usize;
        let mut rec_med = 0usize;
        let mut rec_lo = 0usize;

        for ti in 0..trials {
            let host_idx = ((next_u64() as usize).wrapping_add(ti)) % quiet_pool.len();
            let host = &quiet_pool[host_idx];
            let u_rand = (next_u64() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64));
            let clean_indices: Vec<usize> = (0..n_epochs).filter(|&ei| host.clean[ei]).collect();
            let mut mult = vec![1.0f32; n_epochs];

            match cname {
                "transit_2p5pct" => {
                    let nc = clean_indices.len();
                    let box_n = 4usize.min(nc.saturating_sub(4)).max(3).min(nc);
                    let lo_i = (nc / 5).max(1);
                    let hi_i = nc.saturating_sub(box_n + lo_i).max(lo_i);
                    let start_c =
                        lo_i + ((u_rand * (hi_i - lo_i + 1) as f64) as usize).min(hi_i - lo_i);
                    for &ei in &clean_indices[start_c..(start_c + box_n).min(nc)] {
                        mult[ei] = 0.975;
                    }
                }
                "fspl_microlensing" => {
                    let t0 = t_start + (0.28 + 0.44 * u_rand) * span_hr;
                    let te = (0.14 * span_hr).clamp(0.35, 3.0);
                    let u0 = 0.40f64;
                    let rho = 0.30f64;
                    for ei in 0..n_epochs {
                        if !host.clean[ei] {
                            continue;
                        }
                        let u = u0.hypot((hours[ei] - t0) / te);
                        mult[ei] = crate::planet::fspl_uniform_disk_exact(u, rho) as f32;
                    }
                }
                "fred_flare_15pct" => {
                    let nc = clean_indices.len();
                    let lo_i = (nc / 4).max(2);
                    let hi_i = (nc * 3 / 4).max(lo_i);
                    let peak_c =
                        lo_i + ((u_rand * (hi_i - lo_i + 1) as f64) as usize).min(hi_i - lo_i);
                    let tp = hours[clean_indices[peak_c.min(nc - 1)]];
                    let tau_r = (0.015 * span_hr).clamp(0.03, 0.15);
                    let tau_d = (0.10 * span_hr).clamp(0.25, 1.5);
                    for ei in 0..n_epochs {
                        if !host.clean[ei] {
                            continue;
                        }
                        let dt = hours[ei] - tp;
                        let prof = if dt < 0.0 {
                            (dt / tau_r).exp()
                        } else {
                            (-dt / tau_d).exp()
                        };
                        mult[ei] = (1.0 + 0.15 * prof) as f32;
                    }
                }
                "eclipsing_binary_35pct" => {
                    let t_mid = t_start + (0.32 + 0.36 * u_rand) * span_hr;
                    let sig_hr = (0.075 * span_hr).clamp(0.20, 1.2);
                    let inv2s2 = 0.5 / (sig_hr * sig_hr);
                    for ei in 0..n_epochs {
                        if !host.clean[ei] {
                            continue;
                        }
                        let g = (-(hours[ei] - t_mid).powi(2) * inv2s2).exp();
                        mult[ei] = (1.0 - 0.35 * g) as f32;
                    }
                }
                _ => {}
            }

            let (inj, inj_psf, inj_dia, inj_r15, inj_r35) = if cname == "inverted_quiet_roman" {
                (
                    invert_channel(&host.flux, &host.clean),
                    invert_channel(&host.psf, &host.psf_clean),
                    invert_channel(&host.dia, &host.dia_clean),
                    invert_channel(&host.r15, &host.r15_clean),
                    invert_channel(&host.r35, &host.r35_clean),
                )
            } else {
                let apply_m = |base: &[f32], cl: &[bool]| -> Vec<f32> {
                    base.iter()
                        .enumerate()
                        .map(|(ei, &v)| if cl[ei] { v * mult[ei] } else { v })
                        .collect()
                };
                (
                    apply_m(&host.flux, &host.clean),
                    apply_m(&host.psf, &host.psf_clean),
                    apply_m(&host.dia, &host.dia_clean),
                    apply_m(&host.r15, &host.r15_clean),
                    apply_m(&host.r35, &host.r35_clean),
                )
            };

            let (hit, conf) =
                eval_trial(host, &inj, &inj_psf, &inj_dia, &inj_r15, &inj_r35, target);
            if hit {
                rec_tot += 1;
                match conf {
                    Some(Confidence::High) => rec_hi += 1,
                    Some(Confidence::Medium) => rec_med += 1,
                    Some(Confidence::Low) => rec_lo += 1,
                    None => {}
                }
            }
        }

        let pct = |c: usize| ((c as f64 / trials as f64) * 10_000.0).round() / 100.0;
        classes.push(ArchiveBenchmarkClassResult {
            class_name: cname.to_string(),
            is_null_control: is_null,
            trials,
            recovered_total: rec_tot,
            recovered_high: rec_hi,
            recovered_medium: rec_med,
            recovered_low: rec_lo,
            recovery_pct: pct(rec_tot),
            high_or_medium_pct: pct(rec_hi + rec_med),
        });
    }

    Ok(ArchiveBenchmarkReport {
        archive_dir: archive
            .root()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("roman_archive")
            .to_string(),
        aperture_used: cfg.aperture.as_str().to_string(),
        benchmark_scope: "single_star_real_cadence_with_psf_dia_aperture_centroid_vetting_excluding_chip_and_neighbor_correlation".to_string(),
        epochs_used: n_epochs,
        time_span_hours: (span_hr * 1000.0).round() / 1000.0,
        quiet_pool_size: quiet_pool.len(),
        trials_per_class: trials,
        seed: cfg.seed,
        empirical_noise_bins_count: empirical_noise_bins.len(),
        classes,
    })
}
