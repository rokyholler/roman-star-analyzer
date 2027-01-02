//! One-Pass Piggyback Difference-Image Transients (`RCTD1`), Persistent Median Reference
//! (`_ref_diff.rcr1.lz4`), Offline Solar System Mover Linking, Supernova / New-Source
//! Transient Clustering, and Cross-Visit RA/Dec Linking (`link-visits`).

use crate::archive::{
    f16_bits_to_f32, f32_to_f16_bits, sha256_hex, ArchiveEpochEntry, ArchiveStar, RomanArchive,
};
use crate::cutout::{
    export_tracks_ades_psv, format_iso_utc_from_seconds, measure_stamp_morphology,
    MovingObjectSearchReport, MovingObjectTrack, MovingTrackPoint, OrbitReadinessAssessment,
    StampMorphology, ROMAN_NATIVE_PIXSCALE_ARCSEC,
};
use crate::epsf::StarSpatialIndex;
use crate::io::asdf::AsdfWcs;
use crate::timeseries::Affine2D;
use lz4_flex::{compress_prepend_size, decompress_size_prepended};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const RCTD1_MAGIC: &[u8; 4] = b"RTD1";
pub const RCTD1_VERSION: u32 = 1;
pub const RCTD1_HEADER_BYTES: usize = 64;
pub const RCTD1_RECORD_BYTES: usize = 48;
pub const RCTD1_STAMP_SIZE: usize = 9;
pub const RCTD1_MAX_STAMPS: usize = 256;
pub const RCTD1_MAX_DETECTIONS: usize = 2_000;
pub const RCTD1_MAX_RAW_BYTES: usize = RCTD1_HEADER_BYTES
    + RCTD1_MAX_DETECTIONS * RCTD1_RECORD_BYTES
    + RCTD1_MAX_STAMPS * (4 + RCTD1_STAMP_SIZE * RCTD1_STAMP_SIZE * 2);
pub const RCTD1_MAX_COMPRESSED_BYTES: usize = 2 * 1024 * 1024;

pub const RCR1_MAGIC: &[u8; 4] = b"RCR1";
pub const RCR1_VERSION: u32 = 1;
pub const RCM1_MAGIC: &[u8; 4] = b"RCM1";
pub const RCM1_VERSION: u32 = 1;
pub const RCR1_MAX_COMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
pub const RCR1_MAX_RAW_BYTES: usize = 512 * 1024 * 1024;
pub const RCR1_MAX_DIM: usize = 8_192;

pub const TRANSIENT_FLAG_NEAR_EXTENDED: u16 = 1 << 0;
pub const TRANSIENT_FLAG_BLANK_SKY: u16 = 1 << 1;
pub const TRANSIENT_FLAG_HAS_STAMP: u16 = 1 << 2;
pub const TRANSIENT_FLAG_HAS_WCS: u16 = 1 << 3;
pub const RCTD1_ALLOWED_FLAGS_MASK: u16 = TRANSIENT_FLAG_NEAR_EXTENDED
    | TRANSIENT_FLAG_BLANK_SKY
    | TRANSIENT_FLAG_HAS_STAMP
    | TRANSIENT_FLAG_HAS_WCS;

/// Canonical shared minimum epoch thresholds for offline multi-channel transient analysis.
pub const MIN_MOVER_LINK_EPOCHS: usize = 5;
pub const MIN_NEW_SOURCE_EPOCHS: usize = 3;

fn check_lz4_prepended_len(bytes: &[u8], max_raw: usize, label: &str) -> io::Result<usize> {
    if bytes.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label}: compressed payload shorter than 4-byte size prefix"),
        ));
    }
    let declared = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if declared > max_raw {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label}: declared uncompressed size {declared} exceeds limit {max_raw}"),
        ));
    }
    Ok(declared)
}

fn safe_atomic_write_in_dir(dir: &Path, filename: &str, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let dir_md = fs::symlink_metadata(dir)?;
    if dir_md.file_type().is_symlink() || !dir_md.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Refusing to write inside symlinked or non-directory path: {}",
                dir.display()
            ),
        ));
    }
    let canon_dir = fs::canonicalize(dir)?;
    let target = dir.join(filename);
    if let Ok(tmd) = fs::symlink_metadata(&target) {
        if tmd.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Refusing to overwrite symlinked file: {}", target.display()),
            ));
        }
    }
    let pid = std::process::id();
    let mut tmp = None;
    for attempt in 0..32u32 {
        let cand = dir.join(format!(".{filename}.tmp.{pid}.{attempt}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&cand)
        {
            Ok(mut f) => {
                f.write_all(bytes)?;
                f.sync_all().ok();
                tmp = Some(cand);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let Some(tmp_path) = tmp else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("Could not allocate exclusive temporary file for {filename}"),
        ));
    };
    let canon_tmp = fs::canonicalize(&tmp_path)?;
    if !canon_tmp.starts_with(&canon_dir) {
        let _ = fs::remove_file(&tmp_path);
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Temporary file escaped target directory",
        ));
    }
    if let Err(e) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

/// One PSF-shaped `> 6σ` difference-image transient detection captured during streaming L2 ingest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rctd1Detection {
    pub x_ref: f32,
    pub y_ref: f32,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub flux: f32,
    pub snr: f32,
    pub ref_flux: f32,
    pub peak_conc: f32,
    pub roundness: f32,
    pub neg_dipole_ratio: f32,
    pub nearest_star_sep_px: f32,
    pub flags: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stamp_9x9: Vec<f32>,
}

/// Decoded per-epoch `RCTD1` transient catalog.
#[derive(Debug, Clone)]
pub struct Rctd1Epoch {
    pub mjd_mid: f64,
    pub sky_sigma: f32,
    pub p_t: f32,
    pub catalog_digest_prefix: [u8; 16],
    pub detections: Vec<Rctd1Detection>,
}

/// Encodes an `Rctd1Epoch` into an LZ4-compressed binary `RCTD1` payload (~10-50 KB/epoch).
pub fn encode_rctd1(ep: &Rctd1Epoch) -> Vec<u8> {
    let n_dets = ep.detections.len().min(RCTD1_MAX_DETECTIONS);
    let mut n_stamps = 0usize;
    let stamp_len = RCTD1_STAMP_SIZE * RCTD1_STAMP_SIZE;
    for d in ep.detections.iter().take(n_dets) {
        if d.stamp_9x9.len() == stamp_len && n_stamps < RCTD1_MAX_STAMPS {
            n_stamps += 1;
        }
    }

    let raw_len = RCTD1_HEADER_BYTES + n_dets * RCTD1_RECORD_BYTES + n_stamps * (4 + stamp_len * 2);
    let mut raw = Vec::with_capacity(raw_len);

    // 64-byte header
    raw.extend_from_slice(RCTD1_MAGIC);
    raw.extend_from_slice(&RCTD1_VERSION.to_le_bytes());
    raw.extend_from_slice(&ep.mjd_mid.to_le_bytes());
    raw.extend_from_slice(&ep.sky_sigma.to_le_bytes());
    raw.extend_from_slice(&ep.p_t.to_le_bytes());
    raw.extend_from_slice(&(n_dets as u32).to_le_bytes());
    raw.extend_from_slice(&(n_stamps as u32).to_le_bytes());
    raw.extend_from_slice(&ep.catalog_digest_prefix);
    raw.extend_from_slice(&[0u8; 16]);
    debug_assert_eq!(raw.len(), RCTD1_HEADER_BYTES);

    // 48-byte fixed records
    let mut stamp_indices = Vec::with_capacity(n_stamps);
    for (i, d) in ep.detections.iter().take(n_dets).enumerate() {
        let has_stamp = d.stamp_9x9.len() == stamp_len && stamp_indices.len() < RCTD1_MAX_STAMPS;
        if has_stamp {
            stamp_indices.push(i);
        }
        let mut fl = d.flags;
        if has_stamp {
            fl |= TRANSIENT_FLAG_HAS_STAMP;
        } else {
            fl &= !TRANSIENT_FLAG_HAS_STAMP;
        }
        raw.extend_from_slice(&d.x_ref.to_le_bytes());
        raw.extend_from_slice(&d.y_ref.to_le_bytes());
        raw.extend_from_slice(&d.ra_deg.to_le_bytes());
        raw.extend_from_slice(&d.dec_deg.to_le_bytes());
        raw.extend_from_slice(&d.flux.to_le_bytes());
        raw.extend_from_slice(&d.snr.to_le_bytes());
        raw.extend_from_slice(&d.ref_flux.to_le_bytes());
        raw.extend_from_slice(&d.peak_conc.to_le_bytes());
        raw.extend_from_slice(&f32_to_f16_bits(d.roundness).to_le_bytes());
        raw.extend_from_slice(&f32_to_f16_bits(d.neg_dipole_ratio).to_le_bytes());
        raw.extend_from_slice(&f32_to_f16_bits(d.nearest_star_sep_px).to_le_bytes());
        raw.extend_from_slice(&fl.to_le_bytes());
    }

    // Optional 9x9 float16 difference stamps
    for idx in stamp_indices {
        raw.extend_from_slice(&(idx as u32).to_le_bytes());
        for &v in &ep.detections[idx].stamp_9x9 {
            raw.extend_from_slice(&f32_to_f16_bits(v).to_le_bytes());
        }
    }

    compress_prepend_size(&raw)
}

/// Decodes an LZ4-compressed `RCTD1` transient catalog with strict pre-allocation bounds,
/// finite-value checks, and stamp-index integrity validation.
pub fn decode_rctd1(bytes: &[u8]) -> io::Result<Rctd1Epoch> {
    if bytes.len() > RCTD1_MAX_COMPRESSED_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "RCTD1 compressed payload {} exceeds safety limit {RCTD1_MAX_COMPRESSED_BYTES}",
                bytes.len()
            ),
        ));
    }
    check_lz4_prepended_len(bytes, RCTD1_MAX_RAW_BYTES, "RCTD1")?;
    let raw = decompress_size_prepended(bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("RCTD1 lz4: {e}")))?;
    if raw.len() < RCTD1_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RCTD1 payload shorter than header",
        ));
    }
    if &raw[0..4] != RCTD1_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid RCTD1 magic",
        ));
    }
    let version = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    if version != RCTD1_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Unsupported RCTD1 version {version}"),
        ));
    }
    let mjd_mid = f64::from_le_bytes(raw[8..16].try_into().unwrap());
    let sky_sigma = f32::from_le_bytes(raw[16..20].try_into().unwrap());
    let p_t = f32::from_le_bytes(raw[20..24].try_into().unwrap());
    if !mjd_mid.is_finite() || !sky_sigma.is_finite() || !p_t.is_finite() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RCTD1 header contains non-finite values",
        ));
    }
    let n_dets = u32::from_le_bytes(raw[24..28].try_into().unwrap()) as usize;
    let n_stamps = u32::from_le_bytes(raw[28..32].try_into().unwrap()) as usize;
    let mut catalog_digest_prefix = [0u8; 16];
    catalog_digest_prefix.copy_from_slice(&raw[32..48]);

    if n_dets > RCTD1_MAX_DETECTIONS || n_stamps > RCTD1_MAX_STAMPS || n_stamps > n_dets {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RCTD1 detection/stamp counts exceed safety limits",
        ));
    }
    let stamp_len = RCTD1_STAMP_SIZE * RCTD1_STAMP_SIZE;
    let dets_bytes = n_dets
        .checked_mul(RCTD1_RECORD_BYTES)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCTD1 size overflow"))?;
    let stamps_bytes = n_stamps
        .checked_mul(4 + stamp_len * 2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCTD1 stamp size overflow"))?;
    let expected_len = RCTD1_HEADER_BYTES
        .checked_add(dets_bytes)
        .and_then(|v| v.checked_add(stamps_bytes))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCTD1 total overflow"))?;
    if raw.len() != expected_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("RCTD1 length {} != expected {expected_len}", raw.len()),
        ));
    }

    let mut detections = Vec::with_capacity(n_dets);
    let mut off = RCTD1_HEADER_BYTES;
    for _ in 0..n_dets {
        let r = &raw[off..off + RCTD1_RECORD_BYTES];
        let det = Rctd1Detection {
            x_ref: f32::from_le_bytes(r[0..4].try_into().unwrap()),
            y_ref: f32::from_le_bytes(r[4..8].try_into().unwrap()),
            ra_deg: f64::from_le_bytes(r[8..16].try_into().unwrap()),
            dec_deg: f64::from_le_bytes(r[16..24].try_into().unwrap()),
            flux: f32::from_le_bytes(r[24..28].try_into().unwrap()),
            snr: f32::from_le_bytes(r[28..32].try_into().unwrap()),
            ref_flux: f32::from_le_bytes(r[32..36].try_into().unwrap()),
            peak_conc: f32::from_le_bytes(r[36..40].try_into().unwrap()),
            roundness: f16_bits_to_f32(u16::from_le_bytes([r[40], r[41]])),
            neg_dipole_ratio: f16_bits_to_f32(u16::from_le_bytes([r[42], r[43]])),
            nearest_star_sep_px: f16_bits_to_f32(u16::from_le_bytes([r[44], r[45]])),
            flags: u16::from_le_bytes([r[46], r[47]]),
            stamp_9x9: Vec::new(),
        };
        if !det.x_ref.is_finite()
            || !det.y_ref.is_finite()
            || !det.ra_deg.is_finite()
            || !det.dec_deg.is_finite()
            || !det.flux.is_finite()
            || !det.snr.is_finite()
            || !det.ref_flux.is_finite()
            || !det.peak_conc.is_finite()
            || !det.roundness.is_finite()
            || !det.neg_dipole_ratio.is_finite()
            || !det.nearest_star_sep_px.is_finite()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "RCTD1 record contains non-finite scientific fields",
            ));
        }
        if (det.flags & !RCTD1_ALLOWED_FLAGS_MASK) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "RCTD1 record contains undefined flag bits: 0x{:04x}",
                    det.flags
                ),
            ));
        }
        detections.push(det);
        off += RCTD1_RECORD_BYTES;
    }

    let mut seen_stamps = HashSet::<usize>::with_capacity(n_stamps);
    for _ in 0..n_stamps {
        let idx = u32::from_le_bytes(raw[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        if idx >= n_dets {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("RCTD1 stamp index {idx} out of range (n_dets={n_dets})"),
            ));
        }
        if !seen_stamps.insert(idx) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("RCTD1 duplicate stamp index {idx}"),
            ));
        }
        let mut st = Vec::with_capacity(stamp_len);
        for _ in 0..stamp_len {
            let v = f16_bits_to_f32(u16::from_le_bytes([raw[off], raw[off + 1]]));
            if !v.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCTD1 stamp contains non-finite pixel value",
                ));
            }
            st.push(v);
            off += 2;
        }
        detections[idx].stamp_9x9 = st;
    }

    for (i, det) in detections.iter().enumerate() {
        let flag_set = (det.flags & TRANSIENT_FLAG_HAS_STAMP) != 0;
        let has_data = !det.stamp_9x9.is_empty();
        if flag_set != has_data {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "RCTD1 detection {i} HAS_STAMP flag ({flag_set}) disagrees with attached stamp ({has_data})"
                ),
            ));
        }
    }

    Ok(Rctd1Epoch {
        mjd_mid,
        sky_sigma,
        p_t,
        catalog_digest_prefix,
        detections,
    })
}

/// Persistent local **original master** DIA reference (`_master_dia.rcm1.lz4`, gitignored &
/// excluded from shared shards). Keeps the exact un-sky-subtracted master exposure pixels,
/// validity mask, and master per-star local sky & PSF fluxes SEPARATE from the sky-subtracted
/// median transient reference (`_ref_diff.rcr1.lz4`) so split-session infill produces bit-identical
/// stellar DIA photometry and 100% exact STScI replay!
#[derive(Debug, Clone)]
pub struct MasterDiaRef {
    pub width: usize,
    pub height: usize,
    pub master_obs_id: String,
    pub catalog_digest: String,
    pub clean: Vec<f32>,
    pub valid: Vec<u8>,
    pub ref_local_bgs: Vec<f32>,
    pub ref_flux_psf: Vec<f32>,
}

impl MasterDiaRef {
    pub const FILENAME: &'static str = "_master_dia.rcm1.lz4";

    pub fn save(&self, archive_root: &Path) -> io::Result<String> {
        let n_px = self
            .width
            .checked_mul(self.height)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "MasterDiaRef overflow"))?;
        let n_stars = self.ref_local_bgs.len();
        if self.clean.len() != n_px
            || self.valid.len() != n_px
            || self.ref_flux_psf.len() != n_stars
            || self.width > RCR1_MAX_DIM
            || self.height > RCR1_MAX_DIM
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "MasterDiaRef dimension mismatch",
            ));
        }
        let obs_b = self.master_obs_id.as_bytes();
        let cat_b = self.catalog_digest.as_bytes();
        let raw_cap = 28 + obs_b.len() + cat_b.len() + n_px * 5 + n_stars * 8;
        let mut raw = Vec::with_capacity(raw_cap);
        raw.extend_from_slice(RCM1_MAGIC);
        raw.extend_from_slice(&RCM1_VERSION.to_le_bytes());
        raw.extend_from_slice(&(self.width as u32).to_le_bytes());
        raw.extend_from_slice(&(self.height as u32).to_le_bytes());
        raw.extend_from_slice(&(n_stars as u32).to_le_bytes());
        raw.extend_from_slice(&(obs_b.len() as u32).to_le_bytes());
        raw.extend_from_slice(&(cat_b.len() as u32).to_le_bytes());
        raw.extend_from_slice(obs_b);
        raw.extend_from_slice(cat_b);
        for &v in &self.clean {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&self.valid);
        for &v in &self.ref_local_bgs {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for &v in &self.ref_flux_psf {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        let comp = compress_prepend_size(&raw);
        let digest = sha256_hex(&comp);
        safe_atomic_write_in_dir(archive_root, Self::FILENAME, &comp)?;
        Ok(digest)
    }

    pub fn load(archive_root: &Path) -> io::Result<Self> {
        Self::load_checked(archive_root, None)
    }

    pub fn load_checked(archive_root: &Path, expected_digest: Option<&str>) -> io::Result<Self> {
        let path = archive_root.join(Self::FILENAME);
        let md = fs::symlink_metadata(&path)?;
        if md.file_type().is_symlink() || !md.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Refusing to read symlinked MasterDiaRef",
            ));
        }
        if md.len() > RCR1_MAX_COMPRESSED_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "MasterDiaRef compressed file exceeds safety limit",
            ));
        }
        let comp = fs::read(&path)?;
        if let Some(exp) = expected_digest {
            let got = sha256_hex(&comp);
            if got != exp {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("MasterDiaRef digest mismatch: expected {exp}, got {got}"),
                ));
            }
        }
        check_lz4_prepended_len(&comp, RCR1_MAX_RAW_BYTES, "RCM1")?;
        let raw = decompress_size_prepended(&comp)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("RCM1 lz4: {e}")))?;
        if raw.len() < 28 || &raw[0..4] != RCM1_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid RCM1 master DIA reference file",
            ));
        }
        let ver = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        if ver != RCM1_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unsupported RCM1 version {ver}"),
            ));
        }
        let width = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
        let height = u32::from_le_bytes(raw[12..16].try_into().unwrap()) as usize;
        let n_stars = u32::from_le_bytes(raw[16..20].try_into().unwrap()) as usize;
        let obs_len = u32::from_le_bytes(raw[20..24].try_into().unwrap()) as usize;
        let cat_len = u32::from_le_bytes(raw[24..28].try_into().unwrap()) as usize;
        if width == 0
            || height == 0
            || width > RCR1_MAX_DIM
            || height > RCR1_MAX_DIM
            || obs_len > 1024
            || cat_len > 256
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "RCM1 header dimensions out of bounds",
            ));
        }
        let n_px = width
            .checked_mul(height)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCM1 n_px overflow"))?;
        let expected = 28usize
            .checked_add(obs_len)
            .and_then(|v| v.checked_add(cat_len))
            .and_then(|v| v.checked_add(n_px.checked_mul(5)?))
            .and_then(|v| v.checked_add(n_stars.checked_mul(8)?))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCM1 size overflow"))?;
        if raw.len() != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("RCM1 length {} != expected {expected}", raw.len()),
            ));
        }
        let mut off = 28;
        let master_obs_id = String::from_utf8(raw[off..off + obs_len].to_vec())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        off += obs_len;
        let catalog_digest = String::from_utf8(raw[off..off + cat_len].to_vec())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        off += cat_len;
        let mut clean = Vec::with_capacity(n_px);
        for _ in 0..n_px {
            let v = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            if !v.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCM1 contains non-finite clean pixel",
                ));
            }
            clean.push(v);
            off += 4;
        }
        let valid = raw[off..off + n_px].to_vec();
        off += n_px;
        let mut ref_local_bgs = Vec::with_capacity(n_stars);
        for _ in 0..n_stars {
            let v = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            if !v.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCM1 contains non-finite ref_local_bg",
                ));
            }
            ref_local_bgs.push(v);
            off += 4;
        }
        let mut ref_flux_psf = Vec::with_capacity(n_stars);
        for _ in 0..n_stars {
            let v = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            if !v.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCM1 contains non-finite ref_flux_psf",
                ));
            }
            ref_flux_psf.push(v);
            off += 4;
        }
        Ok(Self {
            width,
            height,
            master_obs_id,
            catalog_digest,
            clean,
            valid,
            ref_local_bgs,
            ref_flux_psf,
        })
    }
}

/// Persists aligned bootstrap frames in `archive_root/.ref_bootstrap/` across short multi-session
/// ingests until 5 eligible frames accumulate to build a 5-frame median `RefDiffFrame`.
pub fn save_bootstrap_frame(
    archive_root: &Path,
    slot_idx: usize,
    width: usize,
    height: usize,
    aligned: &[f32],
    valid: &[u8],
) -> io::Result<()> {
    let n_px = width
        .checked_mul(height)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bootstrap overflow"))?;
    if aligned.len() != n_px || valid.len() != n_px || width > RCR1_MAX_DIM || height > RCR1_MAX_DIM
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bootstrap frame dimension mismatch",
        ));
    }
    let boot_dir = archive_root.join(".ref_bootstrap");
    if let Ok(md) = fs::symlink_metadata(&boot_dir) {
        if md.file_type().is_symlink() || !md.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Refusing to follow symlinked .ref_bootstrap directory",
            ));
        }
    } else {
        fs::create_dir(&boot_dir)?;
    }
    let mut raw = Vec::with_capacity(12 + n_px * 5);
    raw.extend_from_slice(b"RCB1");
    raw.extend_from_slice(&(width as u32).to_le_bytes());
    raw.extend_from_slice(&(height as u32).to_le_bytes());
    for &v in aligned {
        raw.extend_from_slice(&v.to_le_bytes());
    }
    raw.extend_from_slice(valid);
    let comp = compress_prepend_size(&raw);
    safe_atomic_write_in_dir(&boot_dir, &format!("frame_{slot_idx:02}.rcb1.lz4"), &comp)
}

pub fn load_bootstrap_frames(
    archive_root: &Path,
    expected_w: usize,
    expected_h: usize,
) -> (Vec<Vec<f32>>, Vec<Vec<u8>>) {
    let mut frames = Vec::new();
    let mut valids = Vec::new();
    let boot_dir = archive_root.join(".ref_bootstrap");
    let Ok(md) = fs::symlink_metadata(&boot_dir) else {
        return (frames, valids);
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return (frames, valids);
    }
    for slot in 0..5usize {
        let p = boot_dir.join(format!("frame_{slot:02}.rcb1.lz4"));
        let Ok(fmd) = fs::symlink_metadata(&p) else {
            continue;
        };
        if fmd.file_type().is_symlink() || !fmd.is_file() || fmd.len() > RCR1_MAX_COMPRESSED_BYTES {
            continue;
        }
        let Ok(comp) = fs::read(&p) else { continue };
        if check_lz4_prepended_len(&comp, RCR1_MAX_RAW_BYTES, "RCB1").is_err() {
            continue;
        }
        let Ok(raw) = decompress_size_prepended(&comp) else {
            continue;
        };
        if raw.len() < 12 || &raw[0..4] != b"RCB1" {
            continue;
        }
        let w = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
        let h = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
        if w != expected_w || h != expected_h {
            continue;
        }
        let Some(n_px) = w.checked_mul(h) else {
            continue;
        };
        let Some(exp) = n_px.checked_mul(5).and_then(|v| v.checked_add(12)) else {
            continue;
        };
        if raw.len() != exp {
            continue;
        }
        let mut al = Vec::with_capacity(n_px);
        let mut off = 12;
        for _ in 0..n_px {
            al.push(f32::from_le_bytes(raw[off..off + 4].try_into().unwrap()));
            off += 4;
        }
        let vl = raw[off..off + n_px].to_vec();
        frames.push(al);
        valids.push(vl);
    }
    (frames, valids)
}

pub fn save_bootstrap_obs_ids(archive_root: &Path, obs_ids: &[String]) -> io::Result<()> {
    let boot_dir = archive_root.join(".ref_bootstrap");
    if let Ok(md) = fs::symlink_metadata(&boot_dir) {
        if md.file_type().is_symlink() || !md.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Refusing to write bootstrap obsIds into symlink/non-directory",
            ));
        }
    } else {
        fs::create_dir(&boot_dir)?;
    }
    let bytes = serde_json::to_vec(obs_ids).map_err(io::Error::other)?;
    safe_atomic_write_in_dir(&boot_dir, "obs_ids.json", &bytes)
}

pub fn load_bootstrap_obs_ids(archive_root: &Path) -> Vec<String> {
    let boot_dir = archive_root.join(".ref_bootstrap");
    let Ok(md) = fs::symlink_metadata(&boot_dir) else {
        return Vec::new();
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return Vec::new();
    }
    let p = boot_dir.join("obs_ids.json");
    let Ok(fmd) = fs::symlink_metadata(&p) else {
        return Vec::new();
    };
    if fmd.file_type().is_symlink() || !fmd.is_file() || fmd.len() > 65_536 {
        return Vec::new();
    }
    fs::read(&p)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
}

pub fn clear_bootstrap_frames(archive_root: &Path) {
    let boot_dir = archive_root.join(".ref_bootstrap");
    if let Ok(md) = fs::symlink_metadata(&boot_dir) {
        if !md.file_type().is_symlink() && md.is_dir() {
            let _ = fs::remove_dir_all(&boot_dir);
        }
    }
}

/// Persistent local difference-image reference (`_ref_diff.rcr1.lz4`, ~35 MB, gitignored &
/// stripped on contribution export). Guarantees 100% genuine `FLAG_HAS_DIA = 1` AND clean
/// cosmic-ray/asteroid-free piggyback `RCTD1` extraction across multi-pass infill sessions!
#[derive(Debug, Clone)]
pub struct RefDiffFrame {
    pub width: usize,
    pub height: usize,
    pub frames_combined: u32,
    pub sky_sigma: f32,
    pub ref_med: Vec<f32>,
    pub ref_mad: Vec<f32>,
    pub valid: Vec<u8>,
    pub ref_local_bgs: Vec<f32>,
    pub ref_flux_psf: Vec<f32>,
}

impl RefDiffFrame {
    pub const FILENAME: &'static str = "_ref_diff.rcr1.lz4";

    pub fn save(&self, archive_root: &Path) -> io::Result<String> {
        let n_px = self.width * self.height;
        let n_stars = self.ref_local_bgs.len();
        if self.ref_med.len() != n_px
            || self.ref_mad.len() != n_px
            || self.valid.len() != n_px
            || self.ref_flux_psf.len() != n_stars
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "RefDiffFrame dimension mismatch",
            ));
        }
        let mut raw = Vec::with_capacity(28 + n_px * 9 + n_stars * 8);
        raw.extend_from_slice(RCR1_MAGIC);
        raw.extend_from_slice(&RCR1_VERSION.to_le_bytes());
        raw.extend_from_slice(&(self.width as u32).to_le_bytes());
        raw.extend_from_slice(&(self.height as u32).to_le_bytes());
        raw.extend_from_slice(&self.frames_combined.to_le_bytes());
        raw.extend_from_slice(&self.sky_sigma.to_le_bytes());
        raw.extend_from_slice(&(n_stars as u32).to_le_bytes());
        for &v in &self.ref_med {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for &v in &self.ref_mad {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&self.valid);
        for &v in &self.ref_local_bgs {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for &v in &self.ref_flux_psf {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        let comp = compress_prepend_size(&raw);
        let digest = sha256_hex(&comp);
        safe_atomic_write_in_dir(archive_root, Self::FILENAME, &comp)?;
        Ok(digest)
    }

    pub fn load(archive_root: &Path) -> io::Result<Self> {
        Self::load_checked(archive_root, None)
    }

    pub fn load_checked(archive_root: &Path, expected_digest: Option<&str>) -> io::Result<Self> {
        let path = archive_root.join(Self::FILENAME);
        let md = fs::symlink_metadata(&path)?;
        if md.file_type().is_symlink() || !md.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Refusing to read symlinked RCR1 reference file",
            ));
        }
        if md.len() > RCR1_MAX_COMPRESSED_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "RCR1 compressed file exceeds safety limit",
            ));
        }
        let comp = fs::read(&path)?;
        if let Some(exp) = expected_digest {
            let got = sha256_hex(&comp);
            if got != exp {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("RCR1 digest mismatch: expected {exp}, got {got}"),
                ));
            }
        }
        check_lz4_prepended_len(&comp, RCR1_MAX_RAW_BYTES, "RCR1")?;
        let raw = decompress_size_prepended(&comp)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("RCR1 lz4: {e}")))?;
        if raw.len() < 28 || &raw[0..4] != RCR1_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid RCR1 reference file",
            ));
        }
        let ver = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        if ver != RCR1_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unsupported RCR1 version {ver}"),
            ));
        }
        let width = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
        let height = u32::from_le_bytes(raw[12..16].try_into().unwrap()) as usize;
        if width == 0 || height == 0 || width > RCR1_MAX_DIM || height > RCR1_MAX_DIM {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "RCR1 dimensions out of bounds",
            ));
        }
        let frames_combined = u32::from_le_bytes(raw[16..20].try_into().unwrap());
        let sky_sigma = f32::from_le_bytes(raw[20..24].try_into().unwrap());
        if !sky_sigma.is_finite() || sky_sigma < 0.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "RCR1 contains non-finite or negative sky_sigma",
            ));
        }
        let n_stars = u32::from_le_bytes(raw[24..28].try_into().unwrap()) as usize;
        let n_px = width
            .checked_mul(height)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCR1 n_px overflow"))?;
        let expected =
            28usize
                .checked_add(n_px.checked_mul(9).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "RCR1 px overflow")
                })?)
                .and_then(|v| v.checked_add(n_stars.checked_mul(8)?))
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RCR1 size overflow"))?;
        if raw.len() != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("RCR1 length {} != expected {expected}", raw.len()),
            ));
        }
        let mut off = 28;
        let mut ref_med = Vec::with_capacity(n_px);
        for _ in 0..n_px {
            let v = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            if !v.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCR1 contains non-finite ref_med pixel",
                ));
            }
            ref_med.push(v);
            off += 4;
        }
        let mut ref_mad = Vec::with_capacity(n_px);
        for _ in 0..n_px {
            let v = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            if !v.is_finite() || v < 0.0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCR1 contains non-finite or negative ref_mad pixel",
                ));
            }
            ref_mad.push(v);
            off += 4;
        }
        let valid = raw[off..off + n_px].to_vec();
        off += n_px;
        let mut ref_local_bgs = Vec::with_capacity(n_stars);
        for _ in 0..n_stars {
            let v = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            if !v.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCR1 contains non-finite ref_local_bg",
                ));
            }
            ref_local_bgs.push(v);
            off += 4;
        }
        let mut ref_flux_psf = Vec::with_capacity(n_stars);
        for _ in 0..n_stars {
            let v = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
            if !v.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RCR1 contains non-finite ref_flux_psf",
                ));
            }
            ref_flux_psf.push(v);
            off += 4;
        }
        Ok(Self {
            width,
            height,
            frames_combined,
            sky_sigma,
            ref_med,
            ref_mad,
            valid,
            ref_local_bgs,
            ref_flux_psf,
        })
    }
}

/// Estimates robust sky median and `1.4826 * MAD` noise sigma from a subsampled valid pixel buffer.
pub fn estimate_sky_sigma(img: &[f32], valid: &[u8]) -> (f32, f32) {
    let mut samp = Vec::with_capacity(img.len() / 64 + 1);
    for (i, (&v, &ok)) in img.iter().zip(valid.iter()).enumerate() {
        if (i & 63) == 0 && ok != 0 && v.is_finite() {
            samp.push(v);
        }
    }
    if samp.len() < 16 {
        return (0.0, 1.0);
    }
    let mid = samp.len() / 2;
    let (_, med_ref, _) = samp.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    let med = *med_ref;
    let mut devs: Vec<f32> = samp.iter().map(|&v| (v - med).abs()).collect();
    let (_, mad_ref, _) = devs.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    let sig = (*mad_ref * 1.4826).max(1e-4);
    (med, sig)
}

/// Builds a cosmic-ray- and asteroid-free per-pixel median + MAD reference image from 1..=5
/// aligned sky-subtracted frames (`aligned_frames[k]`, `aligned_valids[k]`).
pub fn build_median_ref_diff(
    width: usize,
    height: usize,
    aligned_frames: &[Vec<f32>],
    aligned_valids: &[Vec<u8>],
    ref_local_bgs: Vec<f32>,
    ref_flux_psf: Vec<f32>,
) -> RefDiffFrame {
    let n_px = width * height;
    let nf = aligned_frames.len();
    let mut ref_med = vec![0.0f32; n_px];
    let mut ref_mad = vec![0.0f32; n_px];
    let mut valid = vec![0u8; n_px];

    if nf == 1 {
        ref_med.copy_from_slice(&aligned_frames[0]);
        valid.copy_from_slice(&aligned_valids[0]);
        let (_, sky_sig) = estimate_sky_sigma(&ref_med, &valid);
        ref_mad.fill(sky_sig);
        return RefDiffFrame {
            width,
            height,
            frames_combined: 1,
            sky_sigma: sky_sig,
            ref_med,
            ref_mad,
            valid,
            ref_local_bgs,
            ref_flux_psf,
        };
    }

    let mut vals = [0.0f32; 8];
    let mut devs = [0.0f32; 8];
    for p in 0..n_px {
        let mut cnt = 0usize;
        for f in 0..nf.min(8) {
            if aligned_valids[f][p] != 0 {
                let v = aligned_frames[f][p];
                if v.is_finite() {
                    vals[cnt] = v;
                    cnt += 1;
                }
            }
        }
        if cnt == 0 {
            continue;
        }
        valid[p] = 1;
        vals[..cnt].sort_by(|a, b| a.total_cmp(b));
        let med = vals[cnt / 2];
        ref_med[p] = med;
        for k in 0..cnt {
            devs[k] = (vals[k] - med).abs();
        }
        devs[..cnt].sort_by(|a, b| a.total_cmp(b));
        ref_mad[p] = (devs[cnt / 2] * 1.4826).max(1e-5);
    }
    let (_, sky_sig) = estimate_sky_sigma(&ref_med, &valid);
    RefDiffFrame {
        width,
        height,
        frames_combined: nf as u32,
        sky_sigma: sky_sig,
        ref_med,
        ref_mad,
        valid,
        ref_local_bgs,
        ref_flux_psf,
    }
}

/// Bilinearly warps an exposure onto the master reference pixel grid `(w, h)` via `affine`
/// (mapping master `(x, y) -> exposure (sx, sy)`) with global sky subtracted.
pub fn warp_frame_to_ref(
    src: &[f32],
    src_valid: &[u8],
    w: usize,
    h: usize,
    bg_src: f32,
    affine: Affine2D,
) -> (Vec<f32>, Vec<u8>) {
    let n = w * h;
    let mut out = vec![0.0f32; n];
    let mut out_v = vec![0u8; n];
    let is_id = (affine.a0.abs() < 1e-6)
        && (affine.b0.abs() < 1e-6)
        && ((affine.a1 - 1.0).abs() < 1e-6)
        && (affine.a2.abs() < 1e-6)
        && (affine.b1.abs() < 1e-6)
        && ((affine.b2 - 1.0).abs() < 1e-6);
    if is_id {
        for i in 0..n {
            if src_valid[i] != 0 && src[i].is_finite() {
                out[i] = src[i] - bg_src;
                out_v[i] = 1;
            }
        }
        return (out, out_v);
    }
    let wm2 = (w.saturating_sub(2)) as f64;
    let hm2 = (h.saturating_sub(2)) as f64;
    let n_threads = crate::timeseries::configured_worker_threads();
    if h >= 256 && n_threads > 1 {
        let rows_per_chunk = h.div_ceil(n_threads);
        std::thread::scope(|s| {
            for (ci, (out_chunk, ov_chunk)) in out
                .chunks_mut(rows_per_chunk * w)
                .zip(out_v.chunks_mut(rows_per_chunk * w))
                .enumerate()
            {
                let y_start = ci * rows_per_chunk;
                let chunk_rows = out_chunk.len() / w;
                s.spawn(move || {
                    for ly in 0..chunk_rows {
                        let y = y_start + ly;
                        let yf = y as f64;
                        let row_off = ly * w;
                        for x in 0..w {
                            let (sx, sy) = affine.apply(x as f64, yf);
                            if sx < 0.0 || sy < 0.0 || sx >= wm2 || sy >= hm2 {
                                continue;
                            }
                            let x0 = sx as usize;
                            let y0 = sy as usize;
                            let fx = (sx - x0 as f64) as f32;
                            let fy = (sy - y0 as f64) as f32;
                            let i00 = y0 * w + x0;
                            let i10 = i00 + 1;
                            let i01 = i00 + w;
                            let i11 = i01 + 1;
                            if src_valid[i00] != 0
                                && src_valid[i10] != 0
                                && src_valid[i01] != 0
                                && src_valid[i11] != 0
                            {
                                let v0 = src[i00] * (1.0 - fx) + src[i10] * fx;
                                let v1 = src[i01] * (1.0 - fx) + src[i11] * fx;
                                out_chunk[row_off + x] = (v0 * (1.0 - fy) + v1 * fy) - bg_src;
                                ov_chunk[row_off + x] = 1;
                            }
                        }
                    }
                });
            }
        });
        return (out, out_v);
    }
    for y in 0..h {
        let yf = y as f64;
        let row_off = y * w;
        for x in 0..w {
            let (sx, sy) = affine.apply(x as f64, yf);
            if sx < 0.0 || sy < 0.0 || sx >= wm2 || sy >= hm2 {
                continue;
            }
            let x0 = sx as usize;
            let y0 = sy as usize;
            let fx = (sx - x0 as f64) as f32;
            let fy = (sy - y0 as f64) as f32;
            let i00 = y0 * w + x0;
            let i10 = i00 + 1;
            let i01 = i00 + w;
            let i11 = i01 + 1;
            if src_valid[i00] != 0
                && src_valid[i10] != 0
                && src_valid[i01] != 0
                && src_valid[i11] != 0
            {
                let v0 = src[i00] * (1.0 - fx) + src[i10] * fx;
                let v1 = src[i01] * (1.0 - fx) + src[i11] * fx;
                out[row_off + x] = (v0 * (1.0 - fy) + v1 * fy) - bg_src;
                out_v[row_off + x] = 1;
            }
        }
    }
    (out, out_v)
}

/// Piggyback difference-image transient extractor (`~60 ms/frame`):
/// subtracts `p_t * ref_med` from the aligned `DATA + DUMO` frame, applies strict PSF-shape,
/// cosmic-ray (`peak_conc <= 0.62`, >= 2 supporting neighbors), and dipole (`neg_dipole < 0.45`)
/// vetoes, maps centroids to sub-10 mas ICRS coordinates via current-frame GWCS, and annotates
/// scene context (`nearest_star_sep_px`, `near_extended`, `blank_sky`).
#[allow(clippy::too_many_arguments)]
pub fn extract_diff_transients(
    aligned: &[f32],
    aligned_valid: &[u8],
    ref_frame: &RefDiffFrame,
    p_t: f32,
    mjd_mid: f64,
    affine: Affine2D,
    wcs: Option<&AsdfWcs>,
    catalog: &[ArchiveStar],
    catalog_digest: &str,
) -> Rctd1Epoch {
    extract_diff_transients_with_limit(
        aligned,
        aligned_valid,
        ref_frame,
        p_t,
        mjd_mid,
        affine,
        wcs,
        catalog,
        catalog_digest,
        RCTD1_MAX_DETECTIONS,
    )
}

/// Result of Phase 2 (`roman-l2-v5`) difference-image transient extraction including pre-truncation
/// completeness telemetry (`total_detected`, `min_retained_snr`).
#[derive(Debug, Clone)]
pub struct DiffExtractionResult {
    pub epoch: Rctd1Epoch,
    pub total_detected: usize,
    pub min_retained_snr: Option<f32>,
}

/// Extracts 8-connected saturated/invalid bright-star core footprints (`area >= 240 px`) once
/// from the unwarped master exposure DQ & validity planes (`Phase 2` / `ROMAN-SNAPSHOT-V4`).
pub fn extract_saturated_cores(
    valid: &[u8],
    dq: Option<&[u32]>,
    w: usize,
    h: usize,
) -> Vec<crate::archive::SaturatedCoreFootprint> {
    let n = w * h;
    if w == 0 || h == 0 || valid.len() != n {
        return Vec::new();
    }
    const SAT_DQ_BIT: u32 = 0x0000_0002;
    const MIN_CORE_AREA: usize = 240;
    let mut bad = vec![0u8; n]; // 0 = ok, 1 = invalid, 2 = saturated
    for i in 0..n {
        let is_sat = dq.is_some_and(|d| (d[i] & SAT_DQ_BIT) != 0);
        if is_sat {
            bad[i] = 2;
        } else if valid[i] == 0 {
            bad[i] = 1;
        }
    }

    let mut visited = vec![false; n];
    let mut queue: Vec<(usize, usize)> = Vec::new();
    let mut cores = Vec::new();

    for y0 in 0..h {
        for x0 in 0..w {
            let idx0 = y0 * w + x0;
            if bad[idx0] == 0 || visited[idx0] {
                continue;
            }
            visited[idx0] = true;
            queue.clear();
            queue.push((x0, y0));
            let mut q_head = 0usize;
            let mut area = 0usize;
            let mut sx = 0.0f64;
            let mut sy = 0.0f64;
            let mut xmin = x0;
            let mut xmax = x0;
            let mut ymin = y0;
            let mut ymax = y0;
            let mut has_sat = bad[idx0] == 2;
            let mut edge_touch = x0 == 0 || y0 == 0 || x0 + 1 == w || y0 + 1 == h;

            while q_head < queue.len() {
                let (cx, cy) = queue[q_head];
                q_head += 1;
                area += 1;
                sx += cx as f64;
                sy += cy as f64;
                xmin = xmin.min(cx);
                xmax = xmax.max(cx);
                ymin = ymin.min(cy);
                ymax = ymax.max(cy);
                if cx == 0 || cy == 0 || cx + 1 == w || cy + 1 == h {
                    edge_touch = true;
                }
                let y_lo = cy.saturating_sub(1);
                let y_hi = (cy + 1).min(h - 1);
                let x_lo = cx.saturating_sub(1);
                let x_hi = (cx + 1).min(w - 1);
                for ny in y_lo..=y_hi {
                    let nrow = ny * w;
                    for nx in x_lo..=x_hi {
                        let ni = nrow + nx;
                        if bad[ni] != 0 && !visited[ni] {
                            visited[ni] = true;
                            if bad[ni] == 2 {
                                has_sat = true;
                            }
                            queue.push((nx, ny));
                        }
                    }
                }
            }

            if area >= MIN_CORE_AREA {
                let cx = (sx / area as f64 * 100.0).round() / 100.0;
                let cy = (sy / area as f64 * 100.0).round() / 100.0;
                let r_eq = ((area as f64 / std::f64::consts::PI).sqrt() * 100.0).round() / 100.0;
                cores.push(crate::archive::SaturatedCoreFootprint {
                    centroid_x: cx,
                    centroid_y: cy,
                    r_eq_px: r_eq,
                    area_px: area,
                    bbox: [xmin, ymin, xmax, ymax],
                    cause: if has_sat {
                        "saturated".to_string()
                    } else {
                        "invalid_core".to_string()
                    },
                    edge_touch,
                });
            }
        }
    }

    cores.sort_by(|a, b| {
        b.area_px
            .cmp(&a.area_px)
            .then_with(|| a.centroid_x.total_cmp(&b.centroid_x))
            .then_with(|| a.centroid_y.total_cmp(&b.centroid_y))
    });
    cores.truncate(128);
    cores
}

/// Deterministic smart 256-stamp selector (`Phase 2` / `roman-l2-v5`):
/// allocates `64` top-SNR + `128` blank-sky (8×8 spatial round-robin) + `64` near-extended
/// (8×8 spatial round-robin), then backfills unused slots up to `RCTD1_MAX_STAMPS` by SNR.
pub fn select_smart_stamp_indices(dets: &[Rctd1Detection], w: usize, h: usize) -> Vec<usize> {
    let n = dets.len();
    let max_s = RCTD1_MAX_STAMPS.min(n);
    if max_s == 0 {
        return Vec::new();
    }
    let mut selected = vec![false; n];
    let mut order = Vec::with_capacity(max_s);

    // Pool A: top 64 by SNR (dets is already sorted descending by SNR)
    let pool_a_cap = 64usize.min(max_s);
    for (i, sel) in selected.iter_mut().enumerate().take(pool_a_cap) {
        *sel = true;
        order.push(i);
    }

    let cell_w = ((w.max(8)) as f32 / 8.0).max(1.0);
    let cell_h = ((h.max(8)) as f32 / 8.0).max(1.0);
    let pick_spatial_pool =
        |flag_mask: u16, quota: usize, selected: &mut [bool], order: &mut Vec<usize>| {
            let mut cells: Vec<Vec<usize>> = vec![Vec::new(); 64];
            for (i, d) in dets.iter().enumerate() {
                if selected[i] || (d.flags & flag_mask) == 0 {
                    continue;
                }
                let gx = ((d.x_ref / cell_w).floor() as isize).clamp(0, 7) as usize;
                let gy = ((d.y_ref / cell_h).floor() as isize).clamp(0, 7) as usize;
                cells[gy * 8 + gx].push(i);
            }
            let mut cursors = [0usize; 64];
            let mut added = 0usize;
            while added < quota && order.len() < max_s {
                let mut progressed = false;
                for c in 0..64 {
                    if added >= quota || order.len() >= max_s {
                        break;
                    }
                    if cursors[c] < cells[c].len() {
                        let idx = cells[c][cursors[c]];
                        cursors[c] += 1;
                        if !selected[idx] {
                            selected[idx] = true;
                            order.push(idx);
                            added += 1;
                            progressed = true;
                        }
                    }
                }
                if !progressed {
                    break;
                }
            }
        };

    // Pool B: up to 128 blank-sky detections via 8×8 spatial round-robin
    pick_spatial_pool(TRANSIENT_FLAG_BLANK_SKY, 128, &mut selected, &mut order);
    // Pool C: up to 64 near-extended detections via 8×8 spatial round-robin
    pick_spatial_pool(TRANSIENT_FLAG_NEAR_EXTENDED, 64, &mut selected, &mut order);

    // Backfill remaining slots up to RCTD1_MAX_STAMPS in descending SNR order
    for (i, sel) in selected.iter_mut().enumerate() {
        if order.len() >= max_s {
            break;
        }
        if !*sel {
            *sel = true;
            order.push(i);
        }
    }
    order.sort_unstable();
    order
}

/// Phase 2 (`roman-l2-v5`) difference-image transient extractor using smart 256-stamp
/// prioritization and returning pre-truncation completeness telemetry.
#[allow(clippy::too_many_arguments)]
pub fn extract_diff_transients_v5(
    aligned: &[f32],
    aligned_valid: &[u8],
    ref_frame: &RefDiffFrame,
    p_t: f32,
    mjd_mid: f64,
    affine: Affine2D,
    wcs: Option<&AsdfWcs>,
    catalog: &[ArchiveStar],
    catalog_digest: &str,
    max_detections: usize,
) -> DiffExtractionResult {
    extract_diff_transients_core(
        aligned,
        aligned_valid,
        ref_frame,
        p_t,
        mjd_mid,
        affine,
        wcs,
        catalog,
        catalog_digest,
        max_detections,
        true,
    )
}

/// Same difference-image transient extractor with a configurable detection cap.
/// Replay verification passes `usize::MAX` so borderline #2000/#2001 SNR ties across
/// architectures or zeropoint rounding never falsely evict a genuine archived detection.
#[allow(clippy::too_many_arguments)]
pub fn extract_diff_transients_with_limit(
    aligned: &[f32],
    aligned_valid: &[u8],
    ref_frame: &RefDiffFrame,
    p_t: f32,
    mjd_mid: f64,
    affine: Affine2D,
    wcs: Option<&AsdfWcs>,
    catalog: &[ArchiveStar],
    catalog_digest: &str,
    max_detections: usize,
) -> Rctd1Epoch {
    extract_diff_transients_core(
        aligned,
        aligned_valid,
        ref_frame,
        p_t,
        mjd_mid,
        affine,
        wcs,
        catalog,
        catalog_digest,
        max_detections,
        false,
    )
    .epoch
}

/// Flux-weighted centre of a straight, evenly lit trail through `(x0, y0)`, plus the pixels it
/// covers, or `None` when the source is compact, blended, or anything other than a clean trail.
fn measure_trail(
    diff: &[f32],
    sig_map: &[f32],
    ok_map: &[u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
) -> Option<(f64, f64, HashSet<usize>)> {
    const MAX_PIXELS: usize = 600;
    const MIN_LENGTH_PX: f64 = 6.0;
    const MAX_CROSS_RMS_PX: f64 = 1.5;
    const MIN_AXIS_RATIO: f64 = 2.0;

    // 8-connected footprint above 3 sigma around the detection.
    let mut seen = HashSet::from([y0 * w + x0]);
    let mut pixels = vec![(x0, y0)];
    let mut next = 0;
    while next < pixels.len() {
        let (x, y) = pixels[next];
        next += 1;
        for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
            for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                let i = ny * w + nx;
                if ok_map[i] != 0 && diff[i] >= 3.0 * sig_map[i] && seen.insert(i) {
                    pixels.push((nx, ny));
                }
            }
        }
        if pixels.len() > MAX_PIXELS {
            return None; // bright-star halo or other large structure
        }
    }

    let flux = |x: usize, y: usize| diff[y * w + x] as f64;
    let (mut sum, mut mx, mut my) = (0.0, 0.0, 0.0);
    for &(x, y) in &pixels {
        let f = flux(x, y);
        sum += f;
        mx += f * x as f64;
        my += f * y as f64;
    }
    if sum <= 0.0 {
        return None;
    }
    mx /= sum;
    my /= sum;
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for &(x, y) in &pixels {
        let (f, dx, dy) = (flux(x, y) / sum, x as f64 - mx, y as f64 - my);
        xx += f * dx * dx;
        xy += f * dx * dy;
        yy += f * dy * dy;
    }
    let mid = 0.5 * (xx + yy);
    let half = (0.25 * (xx - yy).powi(2) + xy * xy).sqrt();
    let (along, across) = ((mid + half).sqrt(), (mid - half).max(0.0).sqrt());
    if across > MAX_CROSS_RMS_PX || along < MIN_AXIS_RATIO * across {
        return None;
    }

    // A trail is evenly lit end to end; two neighbouring point sources leave a dark gap.
    let (ux, uy) = {
        let theta = 0.5 * (2.0 * xy).atan2(xx - yy);
        (theta.cos(), theta.sin())
    };
    let pos = |x: usize, y: usize| (x as f64 - mx) * ux + (y as f64 - my) * uy;
    let (lo, hi) = pixels
        .iter()
        .map(|&(x, y)| pos(x, y))
        .fold((f64::MAX, f64::MIN), |(l, r), p| (l.min(p), r.max(p)));
    if hi - lo < MIN_LENGTH_PX {
        return None;
    }
    let mut profile = vec![0.0f64; ((hi - lo) / 2.0).ceil().max(1.0) as usize];
    let bins = profile.len();
    for &(x, y) in &pixels {
        profile[(((pos(x, y) - lo) / 2.0) as usize).min(bins - 1)] += flux(x, y);
    }
    let brightest = profile.iter().copied().fold(0.0, f64::max);
    let inner = &profile[1..bins - 1];
    if inner.iter().any(|&b| b < 0.35 * brightest) {
        return None;
    }
    Some((mx, my, seen))
}

/// Turns each trailed moving object into ONE detection at the middle of its trail.
///
/// In a long exposure an asteroid smears over many pixels (8 px for 11"/h in the 294 s frames of
/// Program 1083). The 5x5 peak search then fires on several noise peaks along the same smear, so
/// one object linked into several parallel tracks. Compact sources are left untouched.
#[allow(clippy::too_many_arguments)]
fn merge_trailed_detections(
    dets: &mut Vec<Rctd1Detection>,
    diff: &[f32],
    sig_map: &[f32],
    ok_map: &[u8],
    w: usize,
    h: usize,
    affine: Affine2D,
    wcs: Option<&AsdfWcs>,
) {
    let mut claimed: HashSet<usize> = HashSet::new();
    dets.retain_mut(|d| {
        let (x, y) = (d.x_ref.round() as usize, d.y_ref.round() as usize);
        if claimed.contains(&(y * w + x)) {
            return false; // another peak on a brighter detection's trail
        }
        if let Some((cx, cy, pixels)) = measure_trail(diff, sig_map, ok_map, w, h, x, y) {
            claimed.extend(pixels);
            d.x_ref = cx as f32;
            d.y_ref = cy as f32;
            if let (Some(k), true) = (wcs, d.flags & TRANSIENT_FLAG_HAS_WCS != 0) {
                let (dx, dy) = affine.apply(cx, cy);
                let (ra, dec) = k.pixel_to_sky(dx, dy);
                if ra.is_finite() && dec.is_finite() {
                    (d.ra_deg, d.dec_deg) = (ra, dec);
                }
            }
        }
        true
    });
}

#[allow(clippy::too_many_arguments)]
fn extract_diff_transients_core(
    aligned: &[f32],
    aligned_valid: &[u8],
    ref_frame: &RefDiffFrame,
    p_t: f32,
    mjd_mid: f64,
    affine: Affine2D,
    wcs: Option<&AsdfWcs>,
    catalog: &[ArchiveStar],
    catalog_digest: &str,
    max_detections: usize,
    smart_stamp_priority: bool,
) -> DiffExtractionResult {
    let w = ref_frame.width;
    let h = ref_frame.height;
    let n_px = w * h;
    let mut diff = vec![0.0f32; n_px];
    let mut sig_map = vec![0.0f32; n_px];
    let mut ok_map = vec![0u8; n_px];

    let (_, cur_sky_sig) = estimate_sky_sigma(aligned, aligned_valid);
    let base_sig = cur_sky_sig.max(ref_frame.sky_sigma).max(1e-4);
    let n_threads = crate::timeseries::configured_worker_threads().min(8);

    if n_threads <= 1 || n_px < 65_536 {
        for i in 0..n_px {
            if aligned_valid[i] != 0 && ref_frame.valid[i] != 0 {
                let rv = ref_frame.ref_med[i];
                let d = aligned[i] - p_t * rv;
                if d.is_finite() {
                    diff[i] = d;
                    let s = base_sig
                        .max(2.0 * ref_frame.ref_mad[i])
                        .max(0.10 * rv.abs());
                    sig_map[i] = s;
                    ok_map[i] = 1;
                }
            }
        }
    } else {
        let chunk = n_px.div_ceil(n_threads).max(4096);
        std::thread::scope(|s| {
            let mut offset = 0usize;
            for ((d_sub, s_sub), o_sub) in diff
                .chunks_mut(chunk)
                .zip(sig_map.chunks_mut(chunk))
                .zip(ok_map.chunks_mut(chunk))
            {
                let start = offset;
                let len = d_sub.len();
                offset += len;
                let al_s = &aligned[start..start + len];
                let av_s = &aligned_valid[start..start + len];
                let rv_s = &ref_frame.valid[start..start + len];
                let rm_s = &ref_frame.ref_med[start..start + len];
                let rmd_s = &ref_frame.ref_mad[start..start + len];
                s.spawn(move || {
                    for j in 0..len {
                        if av_s[j] != 0 && rv_s[j] != 0 {
                            let rv = rm_s[j];
                            let d = al_s[j] - p_t * rv;
                            if d.is_finite() {
                                d_sub[j] = d;
                                s_sub[j] = base_sig.max(2.0 * rmd_s[j]).max(0.10 * rv.abs());
                                o_sub[j] = 1;
                            }
                        }
                    }
                });
            }
        });
    }

    let positions: Vec<(f64, f64)> = catalog.iter().map(|s| (s.x_ref, s.y_ref)).collect();
    let spatial = if !positions.is_empty() {
        Some(StarSpatialIndex::build(w, h, &positions))
    } else {
        None
    };

    let mut dets: Vec<Rctd1Detection> = Vec::new();
    let margin = 8usize;
    if w > 2 * margin && h > 2 * margin {
        let scan_rows = |y0: usize, y1: usize| -> Vec<Rctd1Detection> {
            let mut local_dets = Vec::new();
            for y in y0..y1 {
                let row = y * w;
                for x in margin..(w - margin) {
                    let idx = row + x;
                    if ok_map[idx] == 0 {
                        continue;
                    }
                    let dv = diff[idx];
                    let sv = sig_map[idx];
                    if dv < 6.0 * sv {
                        continue;
                    }
                    // Must be strict local maximum in 5x5 neighborhood
                    let mut is_max = true;
                    let mut min_5x5 = dv;
                    'nbr: for ny in (y - 2)..=(y + 2) {
                        let nrow = ny * w;
                        for nx in (x - 2)..=(x + 2) {
                            if nx == x && ny == y {
                                continue;
                            }
                            let ni = nrow + nx;
                            if ok_map[ni] == 0 {
                                is_max = false;
                                break 'nbr;
                            }
                            let nv = diff[ni];
                            if nv > dv {
                                is_max = false;
                                break 'nbr;
                            }
                            if nv < min_5x5 {
                                min_5x5 = nv;
                            }
                        }
                    }
                    if !is_max {
                        continue;
                    }

                    // Cosmic-ray veto: >= 2 of 4-connected neighbors > 0.08 * dv AND peak_conc <= 0.62
                    let n4 = [diff[idx - 1], diff[idx + 1], diff[idx - w], diff[idx + w]];
                    let support = n4.iter().filter(|&&v| v > 0.08 * dv).count();
                    if support < 2 {
                        continue;
                    }
                    let mut f_3x3 = 0.0f32;
                    let mut sx_sum = 0.0f64;
                    let mut sy_sum = 0.0f64;
                    let mut w_sum = 0.0f64;
                    for ny in (y - 1)..=(y + 1) {
                        let nrow = ny * w;
                        for nx in (x - 1)..=(x + 1) {
                            let v = diff[nrow + nx].max(0.0);
                            f_3x3 += v;
                            sx_sum += nx as f64 * v as f64;
                            sy_sum += ny as f64 * v as f64;
                            w_sum += v as f64;
                        }
                    }
                    if f_3x3 <= 0.0 || w_sum <= 0.0 {
                        continue;
                    }
                    let peak_conc = dv / f_3x3;
                    if peak_conc > 0.62 {
                        continue;
                    }

                    // Dipole veto (rejects high-PM / slight registration residuals on bright stars)
                    let neg_dipole_ratio = ((-min_5x5).max(0.0)) / dv.max(1e-6);
                    let ref_at_pos = ref_frame.ref_med[idx];
                    if neg_dipole_ratio >= 0.45 && ref_at_pos.abs() > 5.0 * base_sig {
                        continue;
                    }

                    // Simple roundness from horizontal vs vertical neighbors
                    let hx = (n4[0].max(0.0) + n4[1].max(0.0)).max(1e-5);
                    let vy = (n4[2].max(0.0) + n4[3].max(0.0)).max(1e-5);
                    let roundness = (hx - vy) / (hx + vy);

                    let cx = sx_sum / w_sum;
                    let cy = sy_sum / w_sum;
                    // Sub-10 mas astrometry via exact current-frame GWCS (`affine.apply` maps ref -> det!)
                    // Explicitly flag `TRANSIENT_FLAG_HAS_WCS` ONLY when valid GWCS exists!
                    let (ra_deg, dec_deg, has_wcs) = if let Some(w_k) = wcs {
                        let (dx_det, dy_det) = affine.apply(cx, cy);
                        let (ra, dec) = w_k.pixel_to_sky(dx_det, dy_det);
                        if ra.is_finite() && dec.is_finite() {
                            (ra, dec, true)
                        } else {
                            (0.0, 0.0, false)
                        }
                    } else {
                        (0.0, 0.0, false)
                    };

                    // Scene context via StarSpatialIndex
                    let mut nearest_sep = 99.0f32;
                    let mut flags = 0u16;
                    if has_wcs {
                        flags |= TRANSIENT_FLAG_HAS_WCS;
                    }
                    if ref_at_pos < 3.0 * base_sig {
                        flags |= TRANSIENT_FLAG_BLANK_SKY;
                    }
                    if let Some(ref sp) = spatial {
                        let nbrs = sp.neighbors_within(usize::MAX, cx, cy, &positions, 20.0, 8);
                        for (j, ox, oy) in nbrs {
                            let sep = (ox - cx).hypot(oy - cy) as f32;
                            if sep < nearest_sep {
                                nearest_sep = sep;
                            }
                            if catalog[j].is_extended
                                && sep <= 15.0 / ROMAN_NATIVE_PIXSCALE_ARCSEC as f32
                            {
                                flags |= TRANSIENT_FLAG_NEAR_EXTENDED;
                            }
                        }
                    }

                    local_dets.push(Rctd1Detection {
                        x_ref: cx as f32,
                        y_ref: cy as f32,
                        ra_deg,
                        dec_deg,
                        flux: f_3x3,
                        snr: dv / sv,
                        ref_flux: ref_at_pos,
                        peak_conc,
                        roundness,
                        neg_dipole_ratio,
                        nearest_star_sep_px: nearest_sep,
                        flags,
                        stamp_9x9: Vec::new(),
                    });
                }
            }
            local_dets
        };

        let y_start = margin;
        let y_end = h - margin;
        let total_rows = y_end - y_start;
        if n_threads <= 1 || total_rows < 64 {
            dets = scan_rows(y_start, y_end);
        } else {
            let band = total_rows.div_ceil(n_threads).max(16);
            let mut per_band: Vec<Vec<Rctd1Detection>> = std::thread::scope(|s| {
                let mut handles = Vec::new();
                let mut y0 = y_start;
                while y0 < y_end {
                    let y1 = (y0 + band).min(y_end);
                    handles.push(s.spawn(move || scan_rows(y0, y1)));
                    y0 = y1;
                }
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            for mut b in per_band.drain(..) {
                dets.append(&mut b);
            }
        }
    }

    // Keep top max_detections by SNR (with deterministic spatial tie-break) and attach 9x9 stamps
    dets.sort_by(|a, b| {
        b.snr
            .total_cmp(&a.snr)
            .then_with(|| a.x_ref.total_cmp(&b.x_ref))
            .then_with(|| a.y_ref.total_cmp(&b.y_ref))
    });
    merge_trailed_detections(&mut dets, &diff, &sig_map, &ok_map, w, h, affine, wcs);
    let total_detected = dets.len();
    if max_detections < dets.len() {
        dets.truncate(max_detections);
    }
    let min_retained_snr = dets.last().map(|d| (d.snr * 100.0).round() / 100.0);

    let stamp_indices: Vec<usize> = if smart_stamp_priority {
        select_smart_stamp_indices(&dets, w, h)
    } else {
        (0..dets.len().min(RCTD1_MAX_STAMPS)).collect()
    };
    let half = (RCTD1_STAMP_SIZE / 2) as isize;
    for idx in stamp_indices {
        let det = &mut dets[idx];
        let cx = det.x_ref.round() as isize;
        let cy = det.y_ref.round() as isize;
        let mut st = Vec::with_capacity(RCTD1_STAMP_SIZE * RCTD1_STAMP_SIZE);
        for dy in -half..=half {
            let yy = (cy + dy).clamp(0, (h - 1) as isize) as usize;
            for dx in -half..=half {
                let xx = (cx + dx).clamp(0, (w - 1) as isize) as usize;
                st.push(diff[yy * w + xx]);
            }
        }
        det.stamp_9x9 = st;
        det.flags |= TRANSIENT_FLAG_HAS_STAMP;
    }

    let mut prefix = [0u8; 16];
    let bytes = catalog_digest.as_bytes();
    let n_copy = bytes.len().min(16);
    prefix[..n_copy].copy_from_slice(&bytes[..n_copy]);

    DiffExtractionResult {
        epoch: Rctd1Epoch {
            mjd_mid,
            sky_sigma: base_sig,
            p_t,
            catalog_digest_prefix: prefix,
            detections: dets,
        },
        total_detected,
        min_retained_snr,
    }
}

/// Checks if a reference-frame pixel `(x_ref, y_ref)` falls inside any saturated bright-star
/// halo recorded in `manifest.saturated_cores`.
fn inside_saturated_core_halo(
    cores: Option<&[crate::archive::SaturatedCoreFootprint]>,
    x_ref: f64,
    y_ref: f64,
    r_mult: f64,
    pad_px: f64,
) -> bool {
    let Some(list) = cores else {
        return false;
    };
    list.iter().any(|c| {
        let r = r_mult * c.r_eq_px + pad_px;
        (x_ref - c.centroid_x).powi(2) + (y_ref - c.centroid_y).powi(2) <= r * r
    })
}

/// Selects spatially diversified mover-seeding indices per exposure: top `top_snr_cap` by SNR
/// plus up to `total_cap - top_snr_cap` additional detections distributed via 8×8 spatial
/// round-robin so bright-star halos never starve fainter moving asteroids across the chip!
fn select_diverse_mover_seeds(
    dets: &[Rctd1Detection],
    top_snr_cap: usize,
    total_cap: usize,
) -> Vec<usize> {
    let n = dets.len();
    let limit = total_cap.min(n);
    if limit == 0 {
        return Vec::new();
    }
    let mut selected = vec![false; n];
    let mut out = Vec::with_capacity(limit);
    let top_n = top_snr_cap.min(limit);
    for (i, s) in selected.iter_mut().enumerate().take(top_n) {
        *s = true;
        out.push(i);
    }
    if out.len() >= limit {
        return out;
    }
    let mut cells: Vec<Vec<usize>> = vec![Vec::new(); 64];
    for (i, d) in dets.iter().enumerate().skip(top_n) {
        let gx = ((d.x_ref / 511.0).floor() as isize).clamp(0, 7) as usize;
        let gy = ((d.y_ref / 511.0).floor() as isize).clamp(0, 7) as usize;
        cells[gy * 8 + gx].push(i);
    }
    let mut cursors = [0usize; 64];
    while out.len() < limit {
        let mut progressed = false;
        for c in 0..64 {
            if out.len() >= limit {
                break;
            }
            if cursors[c] < cells[c].len() {
                let idx = cells[c][cursors[c]];
                cursors[c] += 1;
                if !selected[idx] {
                    selected[idx] = true;
                    out.push(idx);
                    progressed = true;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    out
}

/// Mask of `(epoch_idx / obs_id, x_ref, y_ref)` Solar System mover positions used to veto
/// `SOLAR_SYSTEM_CROSSING` false brightenings on stellar light curves!
#[derive(Debug, Clone, Default)]
pub struct MoverCrossingMask {
    /// Per-epoch list of `(x_ref, y_ref, track_id)`.
    by_epoch: HashMap<usize, Vec<(f64, f64, usize)>>,
    /// Per-obs_id list of `(x_ref, y_ref, track_id)` (immune to mixed pre/post-RCTD1 epoch subsets).
    by_obs_id: HashMap<String, Vec<(f64, f64, usize)>>,
}

impl MoverCrossingMask {
    pub fn from_report(report: &MovingObjectSearchReport) -> Self {
        let mut by_epoch: HashMap<usize, Vec<(f64, f64, usize)>> = HashMap::new();
        let mut by_obs_id: HashMap<String, Vec<(f64, f64, usize)>> = HashMap::new();
        for tr in &report.tracks {
            for pt in &tr.points {
                by_epoch
                    .entry(pt.frame_index)
                    .or_default()
                    .push((pt.x, pt.y, tr.track_id));
                by_obs_id
                    .entry(pt.obs_id.clone())
                    .or_default()
                    .push((pt.x, pt.y, tr.track_id));
            }
        }
        Self {
            by_epoch,
            by_obs_id,
        }
    }

    /// Returns `Some(track_id)` if any confirmed moving object passed within `radius_px` of
    /// `(star_x, star_y)` during `epoch_idx`.
    pub fn crossing_track(
        &self,
        epoch_idx: usize,
        star_x: f64,
        star_y: f64,
        radius_px: f64,
    ) -> Option<usize> {
        let pts = self.by_epoch.get(&epoch_idx)?;
        let r2 = radius_px * radius_px;
        for &(mx, my, tid) in pts {
            if (mx - star_x).powi(2) + (my - star_y).powi(2) <= r2 {
                return Some(tid);
            }
        }
        None
    }

    /// Returns `Some(track_id)` if any confirmed moving object passed within `radius_px` of
    /// `(star_x, star_y)` during exposure `obs_id`.
    pub fn crossing_track_obs(
        &self,
        obs_id: &str,
        star_x: f64,
        star_y: f64,
        radius_px: f64,
    ) -> Option<usize> {
        let pts = self.by_obs_id.get(obs_id)?;
        let r2 = radius_px * radius_px;
        for &(mx, my, tid) in pts {
            if (mx - star_x).powi(2) + (my - star_y).powi(2) <= r2 {
                return Some(tid);
            }
        }
        None
    }
}

/// Classifies a moving Solar System object's preliminary sky-plane rate regime and neutral
/// threat status. Per NASA/JPL CNEOS criteria, NEO/PHA safety cannot be determined from
/// angular rate alone — threat status stays neutral (`Unassessed · Needs Orbit`) until a
/// multi-day orbit or JPL Horizons (`-211`) match provides orbital elements.
pub fn classify_mover_regime_and_threat(speed_arcsec_hr: f64) -> (&'static str, &'static str) {
    if !speed_arcsec_hr.is_finite() || speed_arcsec_hr <= 0.0 {
        return ("Unknown Rate", "Unassessed · Needs Orbit");
    }
    if speed_arcsec_hr < 8.0 {
        ("Slow / Outer-Belt Rate", "Unassessed · Needs Orbit")
    } else if speed_arcsec_hr <= 55.0 {
        ("Main-Belt-Like Rate", "Unassessed · Needs Orbit")
    } else if speed_arcsec_hr <= 110.0 {
        ("Elevated Rate", "Unassessed · Follow-up")
    } else {
        ("Fast Rate · Possible NEO", "Watch · Needs Orbit")
    }
}

/// Per-detection detector-coordinate recurrence diagnostics computed strictly downstream from
/// `manifest.json` per-epoch affine transforms and `transients/*.rctd1.lz4` (ZERO rescanning!).
struct DetectorRecurrenceIndex {
    /// True when the archive's accepted epochs have non-trivial telescope dithering (>= 0.75 px).
    has_dithering: bool,
    /// Per `(epoch_idx, det_idx)`: raw detector coordinates `(x_det, y_det)` via `ep.affine.apply`.
    det_xy: Vec<Vec<(f64, f64)>>,
    /// Per `(epoch_idx, det_idx)`: true when `>= 3` distinct exposures have a detection within
    /// `0.45` detector pixels (bad pixels, hot pixels, persistence, saturated-star halos).
    det_recurs_3plus: Vec<Vec<bool>>,
    /// Per `(epoch_idx, det_idx)`: true when `det_recurs_3plus` AND the detector-coincident
    /// exposures span `> 0.75` reference pixels (proving the residual tracks the detector dither!).
    det_tracks_dither: Vec<Vec<bool>>,
}

fn build_detector_recurrence_index(
    accepted: &[&crate::archive::ArchiveEpochEntry],
    epochs_data: &[Rctd1Epoch],
) -> DetectorRecurrenceIndex {
    const DET_RECUR_RADIUS_PX: f64 = 0.45;
    const DET_RECUR_R2: f64 = DET_RECUR_RADIUS_PX * DET_RECUR_RADIUS_PX;
    const SKY_DITHER_THRESH_PX: f64 = 0.75;

    let centers: Vec<(f64, f64)> = accepted
        .iter()
        .map(|ep| ep.affine.apply(2044.0, 2044.0))
        .collect();
    let mut max_center_shift2 = 0.0f64;
    for i in 0..centers.len() {
        for j in (i + 1)..centers.len() {
            let d2 = (centers[i].0 - centers[j].0).powi(2) + (centers[i].1 - centers[j].1).powi(2);
            if d2 > max_center_shift2 {
                max_center_shift2 = d2;
            }
        }
    }
    let has_dithering = max_center_shift2 >= SKY_DITHER_THRESH_PX * SKY_DITHER_THRESH_PX;

    type DetGridCell = (usize, f64, f64, f64, f64);
    let mut det_xy = Vec::with_capacity(epochs_data.len());
    let mut grid: std::collections::HashMap<(i32, i32), Vec<DetGridCell>> =
        std::collections::HashMap::new();
    for (ei, rctd) in epochs_data.iter().enumerate() {
        let aff = accepted[ei].affine;
        let mut row = Vec::with_capacity(rctd.detections.len());
        for d in &rctd.detections {
            let (xd, yd) = aff.apply(d.x_ref as f64, d.y_ref as f64);
            row.push((xd, yd));
            if xd.is_finite() && yd.is_finite() {
                let gx = xd.floor() as i32;
                let gy = yd.floor() as i32;
                grid.entry((gx, gy)).or_default().push((
                    ei,
                    xd,
                    yd,
                    d.x_ref as f64,
                    d.y_ref as f64,
                ));
            }
        }
        det_xy.push(row);
    }

    let mut det_recurs_3plus = Vec::with_capacity(epochs_data.len());
    let mut det_tracks_dither = Vec::with_capacity(epochs_data.len());
    let mut seen_epochs: Vec<usize> = Vec::new();

    for (ei, rctd) in epochs_data.iter().enumerate() {
        let mut rec_row = vec![false; rctd.detections.len()];
        let mut dither_row = vec![false; rctd.detections.len()];
        for (di, d) in rctd.detections.iter().enumerate() {
            let (xd, yd) = det_xy[ei][di];
            if !xd.is_finite() || !yd.is_finite() {
                continue;
            }
            let gx = xd.floor() as i32;
            let gy = yd.floor() as i32;
            let xr0 = d.x_ref as f64;
            let yr0 = d.y_ref as f64;
            seen_epochs.clear();
            seen_epochs.push(ei);
            let mut max_ref_d2 = 0.0f64;

            for dy_c in -1..=1 {
                for dx_c in -1..=1 {
                    if let Some(bucket) = grid.get(&(gx + dx_c, gy + dy_c)) {
                        for &(ej, xdj, ydj, xrj, yrj) in bucket {
                            if ej == ei {
                                continue;
                            }
                            let dd2 = (xdj - xd).powi(2) + (ydj - yd).powi(2);
                            if dd2 <= DET_RECUR_R2 {
                                if !seen_epochs.contains(&ej) {
                                    seen_epochs.push(ej);
                                }
                                let rd2 = (xrj - xr0).powi(2) + (yrj - yr0).powi(2);
                                if rd2 > max_ref_d2 {
                                    max_ref_d2 = rd2;
                                }
                            }
                        }
                    }
                }
            }
            if seen_epochs.len() >= 3 {
                rec_row[di] = true;
                if max_ref_d2 > SKY_DITHER_THRESH_PX * SKY_DITHER_THRESH_PX {
                    dither_row[di] = true;
                }
            }
        }
        det_recurs_3plus.push(rec_row);
        det_tracks_dither.push(dither_row);
    }

    DetectorRecurrenceIndex {
        has_dithering,
        det_xy,
        det_recurs_3plus,
        det_tracks_dither,
    }
}

/// Links constant-velocity moving Solar System objects directly from archived `transients/*.rctd1.lz4`
/// files with ZERO raw `.asdf` downloads, writes `analysis/movers.json` & `analysis/movers.ades.psv`
/// (Roman MPC code `289`), and returns the report + `MoverCrossingMask`.
pub fn link_movers_from_archive(
    archive: &RomanArchive,
    min_frames: usize,
    min_speed_px_hr: f64,
    max_speed_px_hr: f64,
    write_outputs: bool,
) -> io::Result<(MovingObjectSearchReport, MoverCrossingMask)> {
    let manifest = archive.load_manifest()?;
    let accepted: Vec<_> = manifest
        .epochs
        .iter()
        .filter(|e| e.alignment_accepted && e.transient_file.is_some())
        .collect();

    let detector = manifest
        .detector
        .clone()
        .unwrap_or_else(|| "WFI01".to_string());
    let filter = manifest
        .filter
        .clone()
        .unwrap_or_else(|| "F146".to_string());

    let base_req_frames = min_frames.max(MIN_MOVER_LINK_EPOCHS);
    // Cadence-scaled minimum track length: on long high-cadence sequences (> 80 epochs, e.g.
    // 216-648 ep LMC or 728-1468 ep M13), a fixed 5-frame floor produces combinatorial 5-point
    // chance alignments across thousands of background residuals, whereas real moving objects
    // crossing the chip produce dense contiguous arcs. Short sequences (<= 80 ep) stay unchanged.
    let req_frames = if accepted.len() >= 500 {
        base_req_frames.max(9)
    } else if accepted.len() >= 150 {
        base_req_frames.max(7)
    } else if accepted.len() > 80 {
        base_req_frames.max(6)
    } else {
        base_req_frames
    };
    if accepted.len() < req_frames {
        if write_outputs {
            let adir = archive.analysis_dir();
            let _ = fs::remove_file(adir.join("movers.json"));
            let _ = fs::remove_file(adir.join("movers.ades.psv"));
        }
        let empty = MovingObjectSearchReport {
            detector,
            filter,
            frames_scanned: accepted.len(),
            baseline_hours: manifest.time_span_hours(),
            transients_per_frame: Vec::new(),
            tracks: Vec::new(),
        };
        return Ok((empty, MoverCrossingMask::default()));
    }

    let mut epochs_data = Vec::with_capacity(accepted.len());
    let mut raw_mid_secs: Vec<Option<f64>> = Vec::with_capacity(accepted.len());
    let mut mid_isos = Vec::with_capacity(accepted.len());
    let mut transients_per_frame = Vec::with_capacity(accepted.len());

    for ep in &accepted {
        let tf = ep.transient_file.as_deref().unwrap();
        let rctd = archive.load_epoch_transients(tf)?;
        transients_per_frame.push(rctd.detections.len());
        let (mid_sec, iso) = if let Some(ref mt) = ep.mid_time {
            (crate::cutout::parse_iso_seconds(mt), mt.clone())
        } else if rctd.mjd_mid > 40_000.0 {
            let s = (rctd.mjd_mid - 40587.0) * 86400.0;
            (Some(s), format_iso_utc_from_seconds(s))
        } else {
            (
                crate::cutout::parse_iso_seconds(&ep.start_time),
                ep.start_time.clone(),
            )
        };
        raw_mid_secs.push(mid_sec);
        mid_isos.push(iso);
        epochs_data.push(rctd);
    }

    // Use consistent midpoint-UTC timebase for velocity fitting AND ADES export!
    let t0_mid = raw_mid_secs.first().copied().flatten();
    let t0_start = accepted[0].hours_since_start;
    let hrs: Vec<f64> = accepted
        .iter()
        .enumerate()
        .map(|(i, ep)| match (t0_mid, raw_mid_secs[i]) {
            (Some(s0), Some(s)) => (s - s0) / 3600.0,
            _ => ep.hours_since_start - t0_start,
        })
        .collect();

    let n_fr = epochs_data.len();
    let baseline_hours = hrs.last().copied().unwrap_or(0.0);
    let seed_pairs = crate::cutout::build_moving_seed_pairs(&hrs);
    let det_idx = build_detector_recurrence_index(&accepted, &epochs_data);
    let sat_cores = manifest.saturated_cores.as_deref();

    // Precompute saturated-halo + recurrence validity mask AND a flat 16-px spatial grid per epoch
    // so the `d2 <= 9.0` (3 px) neighbor search across seed pairs is O(1) instead of O(2,000)
    // (~10,000x faster on dense 648-epoch LMC archives, 100% bit-exact!).
    const MOVER_CELL_PX: f64 = 16.0;
    const MOVER_GRID_W: usize = 260; // covers [-16, 4144] px cleanly
    let cell_coord = |v: f64| -> usize {
        (((v + 16.0) / MOVER_CELL_PX).floor() as isize).clamp(0, (MOVER_GRID_W - 1) as isize)
            as usize
    };
    let mut epoch_valid: Vec<Vec<bool>> = Vec::with_capacity(n_fr);
    let mut epoch_grids: Vec<Vec<Vec<(usize, f64, f64)>>> = Vec::with_capacity(n_fr);
    for (fc, ep_c) in epochs_data.iter().enumerate() {
        let mut vrow = vec![false; ep_c.detections.len()];
        let mut grid: Vec<Vec<(usize, f64, f64)>> = vec![Vec::new(); MOVER_GRID_W * MOVER_GRID_W];
        for (jc, dc) in ep_c.detections.iter().enumerate() {
            let xr = dc.x_ref as f64;
            let yr = dc.y_ref as f64;
            if det_idx.det_recurs_3plus[fc][jc]
                || !xr.is_finite()
                || !yr.is_finite()
                || inside_saturated_core_halo(sat_cores, xr, yr, 1.15, 4.0)
            {
                continue;
            }
            vrow[jc] = true;
            let gx = cell_coord(xr);
            let gy = cell_coord(yr);
            grid[gy * MOVER_GRID_W + gx].push((jc, xr, yr));
        }
        epoch_valid.push(vrow);
        epoch_grids.push(grid);
    }

    struct RawTrack {
        matched: Vec<(usize, usize)>,
        mx: f64,
        my: f64,
        fvx: f64,
        fvy: f64,
        rms: f64,
    }

    let search_seed_pair = |fa: usize, fb: usize| -> Vec<RawTrack> {
        let mut local_tracks = Vec::new();
        let dt_ab = hrs[fb] - hrs[fa];
        if dt_ab <= 1e-4 {
            return local_tracks;
        }
        let dets_a = &epochs_data[fa].detections;
        let dets_b = &epochs_data[fb].detections;
        let seeds_a = select_diverse_mover_seeds(dets_a, 200, 400);
        let seeds_b = select_diverse_mover_seeds(dets_b, 200, 400);

        for &ia in &seeds_a {
            if !epoch_valid[fa][ia] {
                continue;
            }
            let da = &dets_a[ia];
            for &ib in &seeds_b {
                if !epoch_valid[fb][ib] {
                    continue;
                }
                let db = &dets_b[ib];
                let vx = (db.x_ref - da.x_ref) as f64 / dt_ab;
                let vy = (db.y_ref - da.y_ref) as f64 / dt_ab;
                let spd = vx.hypot(vy);
                if spd < min_speed_px_hr || spd > max_speed_px_hr {
                    continue;
                }
                let mut matched = Vec::with_capacity(n_fr);
                matched.push((fa, ia));
                matched.push((fb, ib));
                for (fc, grid_c) in epoch_grids.iter().enumerate() {
                    if fc == fa || fc == fb {
                        continue;
                    }
                    let dt = hrs[fc] - hrs[fa];
                    let px = da.x_ref as f64 + vx * dt;
                    let py = da.y_ref as f64 + vy * dt;
                    if !(-5.0..=4093.0).contains(&px) || !(-5.0..=4093.0).contains(&py) {
                        continue;
                    }
                    let gx = cell_coord(px);
                    let gy = cell_coord(py);
                    let gx0 = gx.saturating_sub(1);
                    let gx1 = (gx + 1).min(MOVER_GRID_W - 1);
                    let gy0 = gy.saturating_sub(1);
                    let gy1 = (gy + 1).min(MOVER_GRID_W - 1);
                    let mut best: Option<(usize, f64)> = None;
                    for cy in gy0..=gy1 {
                        let row_off = cy * MOVER_GRID_W;
                        for cx in gx0..=gx1 {
                            for &(jc, xrc, yrc) in &grid_c[row_off + cx] {
                                let d2 = (xrc - px).powi(2) + (yrc - py).powi(2);
                                if d2 <= 9.0
                                    && best.is_none_or(|(bj, bd)| d2 < bd || (d2 == bd && jc < bj))
                                {
                                    best = Some((jc, d2));
                                }
                            }
                        }
                    }
                    if let Some((jc, _)) = best {
                        matched.push((fc, jc));
                    }
                }
                if matched.len() < req_frames {
                    continue;
                }
                // On long high-cadence sequences (> 80 epochs), require coherent temporal duty
                // cycle across the track's frame span so 7 sparse noise hits spread over 500 empty
                // exposures cannot link into a false-positive mover track.
                if n_fr > 80 && matched.len() < 12 {
                    let first_fc = matched.iter().map(|&(fc, _)| fc).min().unwrap_or(0);
                    let last_fc = matched.iter().map(|&(fc, _)| fc).max().unwrap_or(first_fc);
                    let span_frames = (last_fc - first_fc + 1).max(1);
                    if matched.len() * 4 < span_frames {
                        continue;
                    }
                }
                // Zero-rescan detector-recurrence & stationary-pair track veto (Astra P0 #1):
                // Real moving objects never repeat the same raw detector pixel (<= 0.45 px) across
                // two exposures, never sit frozen within 0.10 ref px across >= 0.5 h, must span
                // >= 3 distinct detector positions (> 1.0 px apart), and must visit >= 4 distinct
                // sky/reference positions (> 0.35 px apart) so 2- or 3-clump static defect
                // staircases (e.g. F6/12 tracks joining two frozen clumps across visits) cannot pass!
                let mut has_bad_pair = false;
                let mut distinct_det_pos: Vec<(f64, f64)> = Vec::new();
                let mut distinct_ref_pos: Vec<(f64, f64)> = Vec::new();
                for idx_i in 0..matched.len() {
                    let (fi, ji) = matched[idx_i];
                    let (xdi, ydi) = det_idx.det_xy[fi][ji];
                    let di_rec = &epochs_data[fi].detections[ji];
                    if !distinct_det_pos
                        .iter()
                        .any(|&(px, py)| (px - xdi).powi(2) + (py - ydi).powi(2) <= 1.0)
                    {
                        distinct_det_pos.push((xdi, ydi));
                    }
                    let (xri, yri) = (di_rec.x_ref as f64, di_rec.y_ref as f64);
                    if !distinct_ref_pos
                        .iter()
                        .any(|&(px, py)| (px - xri).powi(2) + (py - yri).powi(2) <= 0.35 * 0.35)
                    {
                        distinct_ref_pos.push((xri, yri));
                    }
                    for &(fj, jj) in &matched[(idx_i + 1)..] {
                        let (xdj, ydj) = det_idx.det_xy[fj][jj];
                        if (xdj - xdi).powi(2) + (ydj - ydi).powi(2) <= 0.45 * 0.45 {
                            has_bad_pair = true;
                            break;
                        }
                        let dj_rec = &epochs_data[fj].detections[jj];
                        let dt_pair = (hrs[fj] - hrs[fi]).abs();
                        if dt_pair >= 0.5
                            && ((dj_rec.x_ref - di_rec.x_ref) as f64).powi(2)
                                + ((dj_rec.y_ref - di_rec.y_ref) as f64).powi(2)
                                <= 0.10 * 0.10
                        {
                            has_bad_pair = true;
                            break;
                        }
                    }
                    if has_bad_pair {
                        break;
                    }
                }
                if has_bad_pair || distinct_det_pos.len() < 3 || distinct_ref_pos.len() < 4 {
                    continue;
                }
                // Linear least-squares fit of (x(t), y(t))
                let nm = matched.len() as f64;
                let mt = matched.iter().map(|&(fc, _)| hrs[fc]).sum::<f64>() / nm;
                let mx = matched
                    .iter()
                    .map(|&(fc, jc)| epochs_data[fc].detections[jc].x_ref as f64)
                    .sum::<f64>()
                    / nm;
                let my = matched
                    .iter()
                    .map(|&(fc, jc)| epochs_data[fc].detections[jc].y_ref as f64)
                    .sum::<f64>()
                    / nm;
                let mut stt = 0.0;
                let mut stx = 0.0;
                let mut sty = 0.0;
                for &(fc, jc) in &matched {
                    let dt = hrs[fc] - mt;
                    stt += dt * dt;
                    stx += dt * (epochs_data[fc].detections[jc].x_ref as f64 - mx);
                    sty += dt * (epochs_data[fc].detections[jc].y_ref as f64 - my);
                }
                if stt <= 1e-8 {
                    continue;
                }
                let fvx = stx / stt;
                let fvy = sty / stt;
                let fspd = fvx.hypot(fvy);
                if fspd < min_speed_px_hr || fspd > max_speed_px_hr {
                    continue;
                }
                let mut sq = 0.0;
                for &(fc, jc) in &matched {
                    let dt = hrs[fc] - mt;
                    let d = &epochs_data[fc].detections[jc];
                    let ex = d.x_ref as f64 - (mx + fvx * dt);
                    let ey = d.y_ref as f64 - (my + fvy * dt);
                    sq += ex * ex + ey * ey;
                }
                let rms = (sq / nm).sqrt();
                if rms <= 1.25 {
                    local_tracks.push(RawTrack {
                        matched,
                        mx,
                        my,
                        fvx,
                        fvy,
                        rms,
                    });
                }
            }
        }
        local_tracks
    };

    let n_threads_mv = crate::timeseries::configured_worker_threads();
    let mut raw_tracks: Vec<RawTrack> = if seed_pairs.len() >= 2 && n_threads_mv > 1 {
        let mut per_pair: Vec<Vec<RawTrack>> = (0..seed_pairs.len()).map(|_| Vec::new()).collect();
        let chunk_len = seed_pairs.len().div_ceil(n_threads_mv);
        let sp_ref = seed_pairs.as_slice();
        let search_fn = &search_seed_pair;
        std::thread::scope(|s| {
            for (ci_blk, chunk) in per_pair.chunks_mut(chunk_len).enumerate() {
                let start = ci_blk * chunk_len;
                s.spawn(move || {
                    for (loc_i, slot) in chunk.iter_mut().enumerate() {
                        let (fa, fb) = sp_ref[start + loc_i];
                        *slot = search_fn(fa, fb);
                    }
                });
            }
        });
        per_pair.into_iter().flatten().collect()
    } else {
        seed_pairs
            .iter()
            .flat_map(|&(fa, fb)| search_seed_pair(fa, fb))
            .collect()
    };

    raw_tracks.sort_by(|a, b| {
        b.matched
            .len()
            .cmp(&a.matched.len())
            .then_with(|| a.rms.total_cmp(&b.rms))
    });
    let mut used = HashSet::<(usize, usize)>::new();
    let mut tracks = Vec::new();
    let mut track_has_wcs: Vec<bool> = Vec::new();
    // Determine detector bounds independently of detection coordinates: use archived reference
    // frame dimensions if present, otherwise standard Roman WFI 4088x4088 dimensions.
    let (det_w, det_h) =
        RefDiffFrame::load_checked(archive.root(), manifest.ref_frame_digest.as_deref())
            .ok()
            .map(|rf| (rf.width as f64, rf.height as f64))
            .unwrap_or((4088.0, 4088.0));
    let border_margin = if det_w >= 256.0 && det_h >= 256.0 {
        28.0
    } else {
        4.0
    };
    for RawTrack {
        matched,
        mx,
        my,
        fvx,
        fvy,
        rms,
    } in raw_tracks
    {
        let overlap = matched.iter().filter(|k| used.contains(k)).count();
        if overlap * 2 >= matched.len() {
            continue;
        }
        let mut pts = Vec::with_capacity(matched.len());
        let mut snrs = Vec::with_capacity(matched.len());
        let mut all_wcs = true;
        let mut clean_stamps = 0usize;
        let mut bad_stamps = 0usize;
        let mut best_clean_stamp: Vec<f32> = Vec::new();
        let mut best_clean_stamp_snr = f64::NEG_INFINITY;
        for &(fc, jc) in &matched {
            let d = &epochs_data[fc].detections[jc];
            if d.stamp_9x9.len() == 81 {
                let trail_px = fvx.hypot(fvy) * accepted[fc].exp_time_s.unwrap_or(0.0) / 3600.0;
                if stamp_is_column_or_spike_artifact(&d.stamp_9x9)
                    && !stamp_trails_along(&d.stamp_9x9, fvx, fvy, trail_px)
                {
                    bad_stamps += 1;
                } else {
                    clean_stamps += 1;
                    if (d.snr as f64) > best_clean_stamp_snr {
                        best_clean_stamp_snr = d.snr as f64;
                        best_clean_stamp = d.stamp_9x9.clone();
                    }
                }
            }
            // Strictly trust ONLY the verified `TRANSIENT_FLAG_HAS_WCS` bit (never accept
            // arbitrary nonzero coordinates without explicit WCS provenance!).
            let pt_has_wcs = (d.flags & TRANSIENT_FLAG_HAS_WCS) != 0
                && d.ra_deg.is_finite()
                && d.dec_deg.is_finite();
            if !pt_has_wcs {
                all_wcs = false;
            }
            snrs.push(d.snr as f64);
            pts.push(MovingTrackPoint {
                frame_index: fc,
                obs_id: accepted[fc].obs_id.clone(),
                start_time: mid_isos[fc].clone(),
                hours: (hrs[fc] * 10000.0).round() / 10000.0,
                x: (d.x_ref as f64 * 100.0).round() / 100.0,
                y: (d.y_ref as f64 * 100.0).round() / 100.0,
                ra_deg: if pt_has_wcs {
                    (d.ra_deg * 1e6).round() / 1e6
                } else {
                    0.0
                },
                dec_deg: if pt_has_wcs {
                    (d.dec_deg * 1e6).round() / 1e6
                } else {
                    0.0
                },
                peak_snr: (d.snr as f64 * 10.0).round() / 10.0,
                flux: (d.flux as f64 * 10.0).round() / 10.0,
            });
        }
        pts.sort_by_key(|p| p.frame_index);
        let disp_px = (pts.last().unwrap().x - pts[0].x).hypot(pts.last().unwrap().y - pts[0].y);
        // Reject tiny dither-wobble tracks and detector-border artifacts (`gbtds_f2_wfi18` x~20px
        // dither jitter had disp=4.2px, rms=0.99px -> ratio 4.2, vs real asteroids > 100-2400!).
        let disp_to_rms = disp_px / rms.max(0.05);
        if disp_px < 6.0 || disp_to_rms < 12.0 {
            continue;
        }
        if mx < border_margin
            || mx > det_w - border_margin
            || my < border_margin
            || my > det_h - border_margin
        {
            continue;
        }
        // Reject tracks whose only retained cutouts are proven column/spike artifacts.
        if bad_stamps > 0 && clean_stamps == 0 {
            continue;
        }
        for &k in &matched {
            used.insert(k);
        }
        snrs.sort_by(|a, b| a.total_cmp(b));
        let med_snr = snrs[snrs.len() / 2];
        let mid_pt = &pts[pts.len() / 2];

        // Inverse-variance (`SNR^2`) weighted refit (`det-v10`):
        // - Always refine `(vx, vy)` in pixel space with `w_i = snr_i.clamp(3.0, 200.0)^2`.
        // - When all detections carry valid GWCS coordinates (`all_wcs`), project onto the exact
        //   gnomonic TAN tangent plane `(xi, eta)` centered at the circular mean `(ra0, dec0)`
        //   (exact across RA 0/360 seam & up to |dec| = 89.99 deg) and refit with `w_i = snr_i^2`
        //   to measure true sky-plane velocity and tangent-plane astrometric RMS!
        let mut w_sum = 0.0f64;
        let mut tw_sum = 0.0f64;
        let mut xw_sum = 0.0f64;
        let mut yw_sum = 0.0f64;
        for &(fc, jc) in &matched {
            let d = &epochs_data[fc].detections[jc];
            let w = (d.snr as f64).clamp(3.0, 200.0).powi(2);
            w_sum += w;
            tw_sum += w * hrs[fc];
            xw_sum += w * d.x_ref as f64;
            yw_sum += w * d.y_ref as f64;
        }
        let (fvx_w, fvy_w, rms_px_w) = if w_sum > 0.0 {
            let mt_w = tw_sum / w_sum;
            let mx_w = xw_sum / w_sum;
            let my_w = yw_sum / w_sum;
            let mut stt_w = 0.0;
            let mut stx_w = 0.0;
            let mut sty_w = 0.0;
            for &(fc, jc) in &matched {
                let d = &epochs_data[fc].detections[jc];
                let w = (d.snr as f64).clamp(3.0, 200.0).powi(2);
                let dt = hrs[fc] - mt_w;
                stt_w += w * dt * dt;
                stx_w += w * dt * (d.x_ref as f64 - mx_w);
                sty_w += w * dt * (d.y_ref as f64 - my_w);
            }
            if stt_w > 1e-8 {
                let vx_w = stx_w / stt_w;
                let vy_w = sty_w / stt_w;
                let mut wsq = 0.0;
                for &(fc, jc) in &matched {
                    let d = &epochs_data[fc].detections[jc];
                    let w = (d.snr as f64).clamp(3.0, 200.0).powi(2);
                    let dt = hrs[fc] - mt_w;
                    let ex = d.x_ref as f64 - (mx_w + vx_w * dt);
                    let ey = d.y_ref as f64 - (my_w + vy_w * dt);
                    wsq += w * (ex * ex + ey * ey);
                }
                (vx_w, vy_w, (wsq / w_sum).sqrt())
            } else {
                (fvx, fvy, rms)
            }
        } else {
            (fvx, fvy, rms)
        };

        let (tangent_speed_opt, tangent_rms_opt, sky_disp_arcsec) = if all_wcs {
            let mut sum_u = [0.0f64; 3];
            for &(fc, jc) in &matched {
                let d = &epochs_data[fc].detections[jc];
                let u = sky_to_unit_vec(d.ra_deg, d.dec_deg);
                sum_u[0] += u[0];
                sum_u[1] += u[1];
                sum_u[2] += u[2];
            }
            if let Some(u0) = normalize3(sum_u) {
                let ra0 = u0[1].atan2(u0[0]);
                let dec0 = u0[2].clamp(-1.0, 1.0).asin();
                let e_east = [-ra0.sin(), ra0.cos(), 0.0];
                let e_north = [-dec0.sin() * ra0.cos(), -dec0.sin() * ra0.sin(), dec0.cos()];
                let mut tw = 0.0;
                let mut xiw = 0.0;
                let mut etaw = 0.0;
                let mut ws = 0.0;
                let mut proj: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(matched.len());
                for &(fc, jc) in &matched {
                    let d = &epochs_data[fc].detections[jc];
                    let u = sky_to_unit_vec(d.ra_deg, d.dec_deg);
                    let denom = dot3(u, u0);
                    if denom > 0.1 {
                        let xi = (dot3(u, e_east) / denom).to_degrees() * 3600.0;
                        let eta = (dot3(u, e_north) / denom).to_degrees() * 3600.0;
                        let w = (d.snr as f64).clamp(3.0, 200.0).powi(2);
                        ws += w;
                        tw += w * hrs[fc];
                        xiw += w * xi;
                        etaw += w * eta;
                        proj.push((hrs[fc], xi, eta, w));
                    }
                }
                if proj.len() == matched.len() && ws > 0.0 {
                    let mt_t = tw / ws;
                    let mxi = xiw / ws;
                    let meta = etaw / ws;
                    let mut stt = 0.0;
                    let mut stxi = 0.0;
                    let mut steta = 0.0;
                    for &(t, xi, eta, w) in &proj {
                        let dt = t - mt_t;
                        stt += w * dt * dt;
                        stxi += w * dt * (xi - mxi);
                        steta += w * dt * (eta - meta);
                    }
                    if stt > 1e-8 {
                        let vxi = stxi / stt;
                        let veta = steta / stt;
                        let mut wsq = 0.0;
                        for &(t, xi, eta, w) in &proj {
                            let dt = t - mt_t;
                            let ex = xi - (mxi + vxi * dt);
                            let ey = eta - (meta + veta * dt);
                            wsq += w * (ex * ex + ey * ey);
                        }
                        let t_spd = vxi.hypot(veta);
                        let t_rms = (wsq / ws).sqrt();
                        let s_disp = crate::registry::angular_sep_arcsec(
                            pts[0].ra_deg,
                            pts[0].dec_deg,
                            pts.last().unwrap().ra_deg,
                            pts.last().unwrap().dec_deg,
                        );
                        (Some(t_spd), Some(t_rms), s_disp)
                    } else {
                        (None, None, disp_px * ROMAN_NATIVE_PIXSCALE_ARCSEC)
                    }
                } else {
                    (None, None, disp_px * ROMAN_NATIVE_PIXSCALE_ARCSEC)
                }
            } else {
                (None, None, disp_px * ROMAN_NATIVE_PIXSCALE_ARCSEC)
            }
        } else {
            (None, None, disp_px * ROMAN_NATIVE_PIXSCALE_ARCSEC)
        };

        let spd = fvx_w.hypot(fvy_w);
        let speed_arcsec_hr = tangent_speed_opt.unwrap_or(spd * ROMAN_NATIVE_PIXSCALE_ARCSEC);
        let rms_eval = rms_px_w.min(rms);
        let conf_dec = crate::confidence::evaluate_mover_confidence(
            pts.len(),
            all_wcs,
            rms_eval,
            disp_px,
            med_snr,
            clean_stamps,
        );
        track_has_wcs.push(all_wcs);
        // Never allow duplicate manifest obs_ids to conceal a missing ephemeris record:
        // drop any ambiguous duplicated obs_id from `epochs_by_obs` so orbit readiness fails closed!
        let mut obs_counts: HashMap<&str, usize> = HashMap::new();
        for e in &accepted {
            *obs_counts.entry(e.obs_id.as_str()).or_insert(0) += 1;
        }
        let epochs_by_obs: HashMap<&str, &ArchiveEpochEntry> = accepted
            .iter()
            .filter(|e| obs_counts.get(e.obs_id.as_str()).copied().unwrap_or(0) == 1)
            .map(|e| (e.obs_id.as_str(), *e))
            .collect();
        let morphology = measure_stamp_morphology(&best_clean_stamp);
        let mut track = MovingObjectTrack {
            track_id: tracks.len() + 1,
            matched_frames: pts.len(),
            total_frames: n_fr,
            speed_px_per_hour: (spd * 100.0).round() / 100.0,
            speed_arcsec_per_hour: (speed_arcsec_hr * 100.0).round() / 100.0,
            vx_px_per_hour: (fvx_w * 100.0).round() / 100.0,
            vy_px_per_hour: (fvy_w * 100.0).round() / 100.0,
            total_displacement_px: (disp_px * 100.0).round() / 100.0,
            total_displacement_arcsec: (sky_disp_arcsec * 100.0).round() / 100.0,
            linear_rms_px: (rms_eval * 1000.0).round() / 1000.0,
            median_snr: (med_snr * 10.0).round() / 10.0,
            mid_x: (mx * 100.0).round() / 100.0,
            mid_y: (my * 100.0).round() / 100.0,
            mid_ra_deg: if all_wcs { mid_pt.ra_deg } else { 0.0 },
            mid_dec_deg: if all_wcs { mid_pt.dec_deg } else { 0.0 },
            has_wcs: Some(all_wcs),
            clean_stamp_count: Some(clean_stamps),
            confidence: Some(conf_dec.confidence_label().to_string()),
            confidence_reasons: conf_dec.reason_strings(),
            confidence_policy_version: Some(conf_dec.policy_version),
            morphology,
            orbit_readiness: None,
            tangent_rms_arcsec: tangent_rms_opt.map(|v| (v * 10_000.0).round() / 10_000.0),
            tangent_speed_arcsec_hr: tangent_speed_opt.map(|v| (v * 100.0).round() / 100.0),
            points: pts,
        };
        track.orbit_readiness = Some(assess_mover_orbit_readiness(&track, &epochs_by_obs));
        tracks.push(track);
    }

    let report = MovingObjectSearchReport {
        detector,
        filter,
        frames_scanned: n_fr,
        baseline_hours: (baseline_hours * 1000.0).round() / 1000.0,
        transients_per_frame,
        tracks,
    };
    let mask = MoverCrossingMask::from_report(&report);

    if write_outputs {
        let adir = archive.analysis_dir();
        fs::create_dir_all(&adir)?;
        fs::write(
            adir.join("movers.json"),
            serde_json::to_string_pretty(&report).map_err(io::Error::other)?,
        )?;
        // Suppress any track lacking valid GWCS sky coordinates from ADES astrometric export
        // so fictitious `(0°, 0°)` coordinates are NEVER written to MPC ADES PSV!
        let wcs_tracks: Vec<MovingObjectTrack> = report
            .tracks
            .iter()
            .zip(track_has_wcs.iter())
            .filter(|&(_, &ok)| ok)
            .map(|(t, _)| t.clone())
            .collect();
        let suppressed = report.tracks.len().saturating_sub(wcs_tracks.len());
        let ades_report = MovingObjectSearchReport {
            tracks: wcs_tracks,
            ..report.clone()
        };
        let mut ades = export_tracks_ades_psv(&ades_report);
        if suppressed > 0 {
            ades.push_str(&format!(
                "# remarks: {suppressed} track(s) suppressed from ADES export due to missing WCS\n"
            ));
        }
        fs::write(adir.join("movers.ades.psv"), ades)?;
    }

    Ok((report, mask))
}

/// One stationary new-source / explosive transient candidate (Supernova, Nova, TDE, CV)
/// discovered from archived `RCTD1` difference detections (blank sky or near extended galaxy).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSourceTransient {
    pub transient_id: usize,
    pub discovery_group: String,
    pub evidence_badge: String,
    #[serde(default)]
    pub has_wcs: bool,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub x_ref: f64,
    pub y_ref: f64,
    pub pos_std_px: f64,
    pub matched_epochs: usize,
    pub total_epochs: usize,
    pub first_obs_id: String,
    pub last_obs_id: String,
    pub first_time_utc: String,
    pub last_time_utc: String,
    pub peak_snr: f64,
    pub median_flux: f64,
    pub ref_flux: f64,
    pub near_extended_host: bool,
    pub blank_sky: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distinct_det_placements: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean_stamp_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confidence_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_policy_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morphology: Option<StampMorphology>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forced_light_curve: Vec<ForcedEpochPhotometry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stamp_9x9: Vec<f32>,
}

/// One epoch of local advisory fixed-position forced aperture photometry (`r = 2.5 px` aperture
/// minus `[5.5, 8.0] px` local annulus median) measured across ALL spooled exposures (including
/// non-detections) when `--forced-new-sources` is enabled. Never alters `snapshotDigest` or `RCTD1`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForcedEpochPhotometry {
    pub obs_id: String,
    pub mid_time_utc: String,
    pub hours_since_start: f64,
    pub flux_r25: f64,
    pub err_r25: f64,
    pub snr: f64,
    pub upper_limit_3sig: f64,
    pub sky_bg: f64,
    pub valid: bool,
    pub detected: bool,
    pub photometry_source: String,
}

/// Report emitted by `find-transients` (`analysis/new_sources.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSourceSearchReport {
    pub detector: String,
    pub filter: String,
    pub frames_scanned: usize,
    pub transients: Vec<NewSourceTransient>,
}

/// True when a stretched stamp is the smear this motion should leave: the exposure is long enough
/// to trail the object (`trail_px >= 3`) and the stamp points within 20 degrees of its direction.
fn stamp_trails_along(stamp: &[f32], vx: f64, vy: f64, trail_px: f64) -> bool {
    if stamp.len() != 81 || !trail_px.is_finite() || trail_px < 3.0 {
        return false;
    }
    let floor = 0.10 * stamp[40].max(0.0);
    let (mut sum, mut xx, mut xy, mut yy) = (0.0f64, 0.0, 0.0, 0.0);
    for (i, &v) in stamp.iter().enumerate() {
        if v.is_finite() && v > floor {
            let (dx, dy) = ((i % 9) as f64 - 4.0, (i / 9) as f64 - 4.0);
            sum += v as f64;
            xx += v as f64 * dx * dx;
            xy += v as f64 * dx * dy;
            yy += v as f64 * dy * dy;
        }
    }
    if sum <= 0.0 {
        return false;
    }
    let stamp_angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    // Directions are axes, not arrows: compare modulo 180 degrees.
    (stamp_angle - vy.atan2(vx)).cos().abs() >= 20f64.to_radians().cos()
}

/// Rejects 1-pixel detector-column / diffraction-spike artifacts in stationary `stamp_9x9`
/// cutouts (e.g., `gbtds_f1_wfi12` vertical spike: 72.2 vertical flux vs 8.3 horizontal flux)
/// while preserving round point-source supernovae/novae (`FWHM ~ 1.9 px`).
pub fn stamp_is_column_or_spike_artifact(stamp: &[f32]) -> bool {
    if stamp.len() != 81 {
        return false;
    }
    let at = |r: usize, c: usize| -> f64 {
        let v = stamp[r * 9 + c] as f64;
        if v.is_finite() {
            v
        } else {
            0.0
        }
    };
    let center = at(4, 4);
    if center <= 0.0 {
        return true;
    }
    // Reject compact dipole / sharp negative-trough background-step artifacts (e.g. F5/04
    // `-15.74` negative residual vs `+27.47` peak, or F6/12 horizontal boundary step).
    let mut min_pix = f64::INFINITY;
    for r in 2..=6 {
        for c in 2..=6 {
            let v = at(r, c);
            if v < min_pix {
                min_pix = v;
            }
        }
    }
    if min_pix < -0.50 * center {
        return true;
    }
    let v_nbrs = at(3, 4).max(0.0) + at(5, 4).max(0.0);
    let h_nbrs = at(4, 3).max(0.0) + at(4, 5).max(0.0);
    let major_nbr = v_nbrs.max(h_nbrs);
    let minor_nbr = v_nbrs.min(h_nbrs).max(0.05 * center);
    if major_nbr > 4.5 * minor_nbr {
        return true;
    }
    let thresh = 0.10 * center;
    let (mut sw, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for r in 1..=7 {
        for c in 1..=7 {
            let w = at(r, c);
            if w > thresh {
                sw += w;
                sx += w * (c as f64 - 4.0);
                sy += w * (r as f64 - 4.0);
            }
        }
    }
    if sw <= 0.0 {
        return false;
    }
    let mx = sx / sw;
    let my = sy / sw;
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for r in 1..=7 {
        for c in 1..=7 {
            let w = at(r, c);
            if w > thresh {
                let dx = (c as f64 - 4.0) - mx;
                let dy = (r as f64 - 4.0) - my;
                sxx += w * dx * dx;
                syy += w * dy * dy;
                sxy += w * dx * dy;
            }
        }
    }
    let ixx = sxx / sw + 0.08;
    let iyy = syy / sw + 0.08;
    let ixy = sxy / sw;
    let tr = ixx + iyy;
    let disc = ((ixx - iyy).powi(2) + 4.0 * ixy * ixy).sqrt();
    let lam_max = 0.5 * (tr + disc);
    let lam_min = (0.5 * (tr - disc)).max(1e-6);
    (lam_max / lam_min).sqrt() > 2.8
}

/// Clusters stationary (`< 0.5 px`, `std_xy < 0.35 px`) blank-sky or host-galaxy new sources
/// across `>= min_epochs` (default 3) consecutive/clean exposures from `transients/*.rctd1.lz4`,
/// strictly excluding any detections belonging to Group 2 moving objects!
pub fn find_new_source_transients(
    archive: &RomanArchive,
    mover_mask: Option<&MoverCrossingMask>,
    min_epochs: usize,
    write_outputs: bool,
) -> io::Result<NewSourceSearchReport> {
    let manifest = archive.load_manifest()?;
    let accepted: Vec<_> = manifest
        .epochs
        .iter()
        .filter(|e| e.alignment_accepted && e.transient_file.is_some())
        .collect();
    let detector = manifest
        .detector
        .clone()
        .unwrap_or_else(|| "WFI01".to_string());
    let filter = manifest
        .filter
        .clone()
        .unwrap_or_else(|| "F146".to_string());

    let req = min_epochs.max(MIN_NEW_SOURCE_EPOCHS);
    if accepted.len() < req {
        if write_outputs {
            let _ = fs::remove_file(archive.analysis_dir().join("new_sources.json"));
        }
        return Ok(NewSourceSearchReport {
            detector,
            filter,
            frames_scanned: accepted.len(),
            transients: Vec::new(),
        });
    }

    struct Cluster {
        sx: f64,
        sy: f64,
        s_sin_ra: f64,
        s_cos_ra: f64,
        sdec: f64,
        xs: Vec<f64>,
        ys: Vec<f64>,
        det_pts: Vec<(f64, f64)>,
        epochs: Vec<usize>,
        fluxes: Vec<f64>,
        ref_fluxes: Vec<f64>,
        peak_snr: f64,
        near_ext: bool,
        blank_sky: bool,
        all_wcs: bool,
        best_stamp: Vec<f32>,
        clean_stamp_count: usize,
        has_bad_stamp: bool,
    }

    let mut epochs_data = Vec::with_capacity(accepted.len());
    let mut mid_isos = Vec::with_capacity(accepted.len());
    for ep in &accepted {
        let tf = ep.transient_file.as_deref().unwrap();
        epochs_data.push(archive.load_epoch_transients(tf)?);
        mid_isos.push(ep.mid_time.clone().unwrap_or_else(|| ep.start_time.clone()));
    }
    let det_idx = build_detector_recurrence_index(&accepted, &epochs_data);

    let mut clusters: Vec<Cluster> = Vec::new();
    let mut cluster_grid: std::collections::HashMap<(i32, i32), Vec<usize>> =
        std::collections::HashMap::new();

    for (ei, rctd) in epochs_data.iter().enumerate() {
        for (di, d) in rctd.detections.iter().enumerate() {
            // Strict stationary new-source gates: clean dipole, non-negative reference background
            // (rejecting flat negative reference defects like F3/12 -5.1 & F6/12 -2.9), NOT a
            // detector-fixed dither-tracking bad pixel, blank sky or near extended galaxy,
            // away from chip edges, and NOT linked to a Solar System mover!
            if d.neg_dipole_ratio >= 0.35
                || d.ref_flux < -0.5
                || det_idx.det_tracks_dither[ei][di]
                || inside_saturated_core_halo(
                    manifest.saturated_cores.as_deref(),
                    d.x_ref as f64,
                    d.y_ref as f64,
                    1.35,
                    6.0,
                )
                || d.x_ref < 20.0
                || d.y_ref < 20.0
                || d.x_ref > 4068.0
                || d.y_ref > 4068.0
            {
                continue;
            }
            let is_blank = (d.flags & TRANSIENT_FLAG_BLANK_SKY) != 0;
            let near_ext = (d.flags & TRANSIENT_FLAG_NEAR_EXTENDED) != 0;
            let det_has_wcs = (d.flags & TRANSIENT_FLAG_HAS_WCS) != 0
                && d.ra_deg.is_finite()
                && d.dec_deg.is_finite();
            if !is_blank && !near_ext {
                continue;
            }
            if let Some(mask) = mover_mask {
                if mask
                    .crossing_track(ei, d.x_ref as f64, d.y_ref as f64, 3.5)
                    .is_some()
                {
                    continue;
                }
            }

            let dx = d.x_ref as f64;
            let dy = d.y_ref as f64;
            let det_pt = det_idx.det_xy[ei][di];
            let mut matched_ci = None;
            let mut best_d2 = 0.75 * 0.75; // match within 0.75 px
            let cgx = (dx / 2.0).floor() as i32;
            let cgy = (dy / 2.0).floor() as i32;
            for oy in -1..=1 {
                for ox in -1..=1 {
                    if let Some(bucket) = cluster_grid.get(&(cgx + ox, cgy + oy)) {
                        for &ci in bucket {
                            let cl = &clusters[ci];
                            if cl.epochs.last() == Some(&ei) {
                                continue;
                            }
                            let mx = cl.sx / cl.xs.len() as f64;
                            let my = cl.sy / cl.ys.len() as f64;
                            let d2 = (dx - mx).powi(2) + (dy - my).powi(2);
                            if d2 < best_d2
                                || (d2 == best_d2 && matched_ci.is_none_or(|prev| ci > prev))
                            {
                                best_d2 = d2;
                                matched_ci = Some(ci);
                            }
                        }
                    }
                }
            }
            let det_stamp_has = d.stamp_9x9.len() == 81;
            let det_stamp_bad = det_stamp_has && stamp_is_column_or_spike_artifact(&d.stamp_9x9);
            let det_stamp_clean = det_stamp_has && !det_stamp_bad;
            if let Some(ci) = matched_ci {
                let cl = &mut clusters[ci];
                cl.sx += dx;
                cl.sy += dy;
                let ra_rad = d.ra_deg.to_radians();
                cl.s_sin_ra += ra_rad.sin();
                cl.s_cos_ra += ra_rad.cos();
                cl.sdec += d.dec_deg;
                cl.xs.push(dx);
                cl.ys.push(dy);
                cl.det_pts.push(det_pt);
                cl.epochs.push(ei);
                cl.fluxes.push(d.flux as f64);
                cl.ref_fluxes.push(d.ref_flux as f64);
                cl.near_ext |= near_ext;
                cl.blank_sky &= is_blank;
                cl.all_wcs &= det_has_wcs;
                if det_stamp_clean {
                    cl.clean_stamp_count += 1;
                }
                cl.has_bad_stamp |= det_stamp_bad;
                if d.snr as f64 > cl.peak_snr {
                    cl.peak_snr = d.snr as f64;
                    if det_stamp_has {
                        cl.best_stamp = d.stamp_9x9.clone();
                    }
                } else if cl.best_stamp.len() != 81 && det_stamp_has {
                    cl.best_stamp = d.stamp_9x9.clone();
                }
            } else {
                let ra_rad = d.ra_deg.to_radians();
                let new_ci = clusters.len();
                cluster_grid.entry((cgx, cgy)).or_default().push(new_ci);
                clusters.push(Cluster {
                    sx: dx,
                    sy: dy,
                    s_sin_ra: ra_rad.sin(),
                    s_cos_ra: ra_rad.cos(),
                    sdec: d.dec_deg,
                    xs: vec![dx],
                    ys: vec![dy],
                    det_pts: vec![det_pt],
                    epochs: vec![ei],
                    fluxes: vec![d.flux as f64],
                    ref_fluxes: vec![d.ref_flux as f64],
                    peak_snr: d.snr as f64,
                    near_ext,
                    blank_sky: is_blank,
                    all_wcs: det_has_wcs,
                    best_stamp: d.stamp_9x9.clone(),
                    clean_stamp_count: usize::from(det_stamp_clean),
                    has_bad_stamp: det_stamp_bad,
                });
            }
        }
    }

    let mut transients = Vec::new();
    for mut cl in clusters {
        if cl.epochs.len() < req {
            continue;
        }
        // Require a retained 9x9 cutout stamp for morphology vetting (missing stamps MUST NOT
        // silently pass morphology checks — Astra P0 #3!).
        if cl.best_stamp.len() != 81 || cl.has_bad_stamp {
            continue;
        }
        if stamp_is_column_or_spike_artifact(&cl.best_stamp) {
            continue;
        }
        // Count distinct detector placements (>= 0.45 px separation on detector).
        let mut distinct_det: Vec<(f64, f64)> = Vec::new();
        for &(dx_p, dy_p) in &cl.det_pts {
            if !distinct_det
                .iter()
                .any(|&(ux, uy)| (dx_p - ux).powi(2) + (dy_p - uy).powi(2) < 0.45 * 0.45)
            {
                distinct_det.push((dx_p, dy_p));
            }
        }
        let distinct_det_placements = distinct_det.len();
        // On dithered Roman visits, a genuine sky-fixed transient MUST appear at >= 2 distinct
        // detector placements (>= 0.45 px apart on the detector); a cluster pinned to one single
        // detector pixel across repeated dithers is a detector defect!
        if det_idx.has_dithering && distinct_det_placements < 2 {
            continue;
        }
        let n = cl.xs.len() as f64;
        let mx = cl.sx / n;
        let my = cl.sy / n;
        let var = cl
            .xs
            .iter()
            .zip(cl.ys.iter())
            .map(|(&x, &y)| (x - mx).powi(2) + (y - my).powi(2))
            .sum::<f64>()
            / n;
        let pos_std = var.sqrt();
        if pos_std >= 0.35 {
            continue;
        }
        cl.fluxes.sort_by(|a, b| a.total_cmp(b));
        cl.ref_fluxes.sort_by(|a, b| a.total_cmp(b));
        let med_ref_flux = cl.ref_fluxes[cl.ref_fluxes.len() / 2];
        let morphology = measure_stamp_morphology(&cl.best_stamp);
        let conf_dec = crate::confidence::evaluate_new_source_confidence_with_stamp(
            cl.epochs.len(),
            distinct_det_placements,
            cl.all_wcs,
            pos_std,
            cl.peak_snr,
            cl.clean_stamp_count,
            med_ref_flux,
            morphology.as_ref(),
            &cl.best_stamp,
        );
        let first_ei = cl.epochs[0];
        let last_ei = *cl.epochs.last().unwrap();
        transients.push(NewSourceTransient {
            transient_id: transients.len() + 1,
            discovery_group: "explosion_transient".to_string(),
            evidence_badge: "NEW_SOURCE_TRANSIENT".to_string(),
            has_wcs: cl.all_wcs,
            ra_deg: if cl.all_wcs {
                let mean_ra = cl
                    .s_sin_ra
                    .atan2(cl.s_cos_ra)
                    .to_degrees()
                    .rem_euclid(360.0);
                let rounded = (mean_ra * 1e6).round() / 1e6;
                if rounded >= 360.0 {
                    0.0
                } else {
                    rounded
                }
            } else {
                0.0
            },
            dec_deg: if cl.all_wcs {
                ((cl.sdec / n) * 1e6).round() / 1e6
            } else {
                0.0
            },
            x_ref: (mx * 100.0).round() / 100.0,
            y_ref: (my * 100.0).round() / 100.0,
            pos_std_px: (pos_std * 1000.0).round() / 1000.0,
            matched_epochs: cl.epochs.len(),
            total_epochs: accepted.len(),
            first_obs_id: accepted[first_ei].obs_id.clone(),
            last_obs_id: accepted[last_ei].obs_id.clone(),
            first_time_utc: mid_isos[first_ei].clone(),
            last_time_utc: mid_isos[last_ei].clone(),
            peak_snr: (cl.peak_snr * 10.0).round() / 10.0,
            median_flux: (cl.fluxes[cl.fluxes.len() / 2] * 10.0).round() / 10.0,
            ref_flux: (med_ref_flux * 10.0).round() / 10.0,
            near_extended_host: cl.near_ext,
            blank_sky: cl.blank_sky,
            distinct_det_placements: Some(distinct_det_placements),
            clean_stamp_count: Some(cl.clean_stamp_count),
            confidence: Some(conf_dec.confidence_label().to_string()),
            confidence_reasons: conf_dec.reason_strings(),
            confidence_policy_version: Some(conf_dec.policy_version),
            morphology,
            forced_light_curve: Vec::new(),
            stamp_9x9: cl.best_stamp,
        });
    }

    transients.sort_by(|a, b| b.peak_snr.total_cmp(&a.peak_snr));
    for (i, t) in transients.iter_mut().enumerate() {
        t.transient_id = i + 1;
    }

    let report = NewSourceSearchReport {
        detector,
        filter,
        frames_scanned: accepted.len(),
        transients,
    };
    if write_outputs {
        let adir = archive.analysis_dir();
        fs::create_dir_all(&adir)?;
        fs::write(
            adir.join("new_sources.json"),
            serde_json::to_string_pretty(&report).map_err(io::Error::other)?,
        )?;
    }
    Ok(report)
}

/// Evaluates whether a moving-object track satisfies ALL prerequisites for real spacecraft-centric
/// Roman L2 orbit determination (midpoint UTC, finite L2 observer position & velocity, single
/// consistent ephemeris reference frame, valid WCS/astrometric RMS, and a multi-tracklet or >= 6 h
/// arc). Threat status stays strictly neutral until an external orbit solution is computed.
pub fn assess_mover_orbit_readiness(
    track: &MovingObjectTrack,
    epochs_by_obs: &HashMap<&str, &ArchiveEpochEntry>,
) -> OrbitReadinessAssessment {
    let mut has_mid_time = !track.points.is_empty();
    let mut has_observer_state = !track.points.is_empty();
    let mut has_reference_frame = !track.points.is_empty();
    let mut frames_set: BTreeSet<String> = BTreeSet::new();
    let mut times_sec: Vec<f64> = Vec::with_capacity(track.points.len());
    let mut seen_obs: HashSet<&str> = HashSet::with_capacity(track.points.len());
    let mut has_duplicate_obs_id = false;

    let mut all_coords_finite = !track.points.is_empty();
    for pt in &track.points {
        if !seen_obs.insert(pt.obs_id.as_str()) {
            has_duplicate_obs_id = true;
        }
        if !pt.ra_deg.is_finite() || !pt.dec_deg.is_finite() {
            all_coords_finite = false;
        }
        let Some(ep) = epochs_by_obs.get(pt.obs_id.as_str()) else {
            has_mid_time = false;
            has_observer_state = false;
            has_reference_frame = false;
            continue;
        };
        match ep
            .mid_time
            .as_deref()
            .and_then(crate::cutout::parse_iso_seconds)
        {
            Some(sec) => times_sec.push(sec),
            None => has_mid_time = false,
        }
        let pos_ok = ep.spacecraft_pos_km.is_some_and(|p| {
            p.iter().all(|v| v.is_finite())
                && (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() > 1e3
        });
        let vel_ok = ep.spacecraft_vel_kms.is_some_and(|v| {
            v.iter().all(|x| x.is_finite())
                && (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() > 1e-4
        });
        if !pos_ok || !vel_ok {
            has_observer_state = false;
        }
        match ep
            .ephemeris_reference_frame
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(rf) => {
                frames_set.insert(rf.to_ascii_uppercase());
            }
            None => has_reference_frame = false,
        }
    }
    if frames_set.len() != 1 {
        has_reference_frame = false;
    }

    let has_astrometric_rms = track.has_wcs == Some(true)
        && all_coords_finite
        && track.linear_rms_px.is_finite()
        && (0.0..=2.0).contains(&track.linear_rms_px);

    times_sec.sort_by(|a, b| a.total_cmp(b));
    let arc_hours = if times_sec.len() >= 2 {
        (times_sec[times_sec.len() - 1] - times_sec[0]).max(0.0) / 3600.0
    } else if track.points.len() >= 2 {
        let mut hrs: Vec<f64> = track.points.iter().map(|p| p.hours).collect();
        hrs.sort_by(|a, b| a.total_cmp(b));
        (hrs[hrs.len() - 1] - hrs[0]).max(0.0)
    } else {
        0.0
    };
    let tracklet_count = if times_sec.is_empty() {
        usize::from(!track.points.is_empty())
    } else {
        let mut cnt = 1usize;
        for w in times_sec.windows(2) {
            if (w[1] - w[0]) >= 2.0 * 3600.0 {
                cnt += 1;
            }
        }
        cnt
    };
    let unique_obs: BTreeSet<&str> = track.points.iter().map(|p| p.obs_id.as_str()).collect();
    let has_multi_tracklet_arc =
        !has_duplicate_obs_id && unique_obs.len() >= 5 && (arc_hours >= 6.0 || tracklet_count >= 2);

    let mut missing = Vec::new();
    if has_duplicate_obs_id {
        missing.push("duplicate_observation_ids".to_string());
    }
    if !has_mid_time {
        missing.push("missing_mid_time_utc".to_string());
    }
    if !has_observer_state {
        missing.push("missing_observer_state_vector".to_string());
    }
    if !has_reference_frame {
        if frames_set.len() > 1 {
            missing.push("inconsistent_ephemeris_reference_frames".to_string());
        } else {
            missing.push("missing_ephemeris_reference_frame".to_string());
        }
    }
    if !has_astrometric_rms {
        missing.push("missing_valid_wcs_or_astrometric_rms".to_string());
    }
    if !has_multi_tracklet_arc {
        missing.push("insufficient_arc_or_single_tracklet".to_string());
    }

    let ready_for_orbit_fit = !has_duplicate_obs_id
        && has_mid_time
        && has_observer_state
        && has_reference_frame
        && has_astrometric_rms
        && has_multi_tracklet_arc;

    OrbitReadinessAssessment {
        ready_for_orbit_fit,
        has_mid_time,
        has_observer_state,
        has_reference_frame,
        has_astrometric_rms,
        has_multi_tracklet_arc,
        arc_hours: (arc_hours * 1000.0).round() / 1000.0,
        tracklet_count,
        reference_frames: frames_set.into_iter().collect(),
        missing_requirements: missing,
        threat_status_policy:
            "Unassessed · Needs Orbit (external orbit determination required before NEO/PHA classification)"
                .to_string(),
    }
}

/// Magic header for temporary tiled LZ4 forced-photometry scratch spool files.
pub const FSP1_MAGIC: &[u8; 4] = b"FSP1";
pub const FSP1_TILE_SIZE: usize = 256;

/// Warps an L2 pixel error plane onto the reference frame grid via bilinear variance propagation
/// matching `warp_frame_to_ref`, returning `(warped_err)` of length `width * height`.
pub fn warp_err_to_ref(
    err: Option<&[f32]>,
    valid: &[u8],
    width: usize,
    height: usize,
    affine: Affine2D,
) -> Vec<f32> {
    let n = width * height;
    let Some(err_plane) = err.filter(|e| e.len() == n) else {
        return vec![0.0f32; n];
    };
    let mut out = vec![0.0f32; n];
    let w_i = width as i32;
    let h_i = height as i32;
    for yr in 0..height {
        let yf = yr as f64;
        for xr in 0..width {
            let (xd, yd) = affine.apply(xr as f64, yf);
            let x0 = xd.floor() as i32;
            let y0 = yd.floor() as i32;
            if x0 < 0 || y0 < 0 || x0 + 1 >= w_i || y0 + 1 >= h_i {
                continue;
            }
            let fx = (xd - x0 as f64) as f32;
            let fy = (yd - y0 as f64) as f32;
            let i00 = y0 as usize * width + x0 as usize;
            let i10 = i00 + 1;
            let i01 = i00 + width;
            let i11 = i01 + 1;
            if valid[i00] == 0 || valid[i10] == 0 || valid[i01] == 0 || valid[i11] == 0 {
                continue;
            }
            let e00 = err_plane[i00];
            let e10 = err_plane[i10];
            let e01 = err_plane[i01];
            let e11 = err_plane[i11];
            if !e00.is_finite() || !e10.is_finite() || !e01.is_finite() || !e11.is_finite() {
                continue;
            }
            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;
            let var = (w00 * e00).powi(2)
                + (w10 * e10).powi(2)
                + (w01 * e01).powi(2)
                + (w11 * e11).powi(2);
            out[yr * width + xr] = var.max(0.0).sqrt();
        }
    }
    out
}

#[derive(Debug, Clone)]
struct ForcedSpoolEpoch {
    obs_id: String,
    path: PathBuf,
    width: usize,
    height: usize,
    nx_tiles: usize,
    ny_tiles: usize,
    tile_index: Vec<(u64, u32)>,
}

/// Bounded-RAM, LZ4-compressed `256x256`-tiled temporary scratch spool for optional
/// `--forced-new-sources` fixed-position photometry across all ingested exposures.
/// Implements `Drop` so temporary spool files are ALWAYS deleted on completion, error, or panic!
pub struct ForcedSpool {
    spool_dir: PathBuf,
    epochs: Vec<ForcedSpoolEpoch>,
}

impl ForcedSpool {
    pub fn new(spool_dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&spool_dir)?;
        Ok(Self {
            spool_dir,
            epochs: Vec::new(),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.epochs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.epochs.len()
    }

    pub fn spool_dir(&self) -> &Path {
        &self.spool_dir
    }

    /// Compresses and writes one aligned epoch (`data`, `err`, `valid`) as independent `256x256`
    /// LZ4 tiles so later forced photometry seeks ONLY the `1..4` tiles around each transient.
    pub fn write_epoch(
        &mut self,
        obs_id: &str,
        width: usize,
        height: usize,
        data: &[f32],
        err: &[f32],
        valid: &[u8],
    ) -> io::Result<()> {
        let n = width.saturating_mul(height);
        if width == 0
            || height == 0
            || width > RCR1_MAX_DIM
            || height > RCR1_MAX_DIM
            || data.len() != n
            || err.len() != n
            || valid.len() != n
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid forced-spool frame dimensions or plane lengths",
            ));
        }
        let nx_tiles = width.div_ceil(FSP1_TILE_SIZE);
        let ny_tiles = height.div_ceil(FSP1_TILE_SIZE);
        let ntiles = nx_tiles * ny_tiles;
        let file_idx = self.epochs.len();
        let path = self.spool_dir.join(format!("ep_{file_idx:04}.fsp1"));
        let mut f = fs::File::create(&path)?;

        let header_bytes = 24usize + ntiles * 12;
        f.write_all(&vec![0u8; header_bytes])?;

        let mut tile_index = Vec::with_capacity(ntiles);
        let mut raw_tile = Vec::with_capacity(FSP1_TILE_SIZE * FSP1_TILE_SIZE * 9);
        let mut cur_offset = header_bytes as u64;

        for ty in 0..ny_tiles {
            let y0 = ty * FSP1_TILE_SIZE;
            let th = (height - y0).min(FSP1_TILE_SIZE);
            for tx in 0..nx_tiles {
                let x0 = tx * FSP1_TILE_SIZE;
                let tw = (width - x0).min(FSP1_TILE_SIZE);
                raw_tile.clear();
                for r in 0..th {
                    let row_off = (y0 + r) * width + x0;
                    for c in 0..tw {
                        raw_tile.extend_from_slice(&data[row_off + c].to_le_bytes());
                    }
                }
                for r in 0..th {
                    let row_off = (y0 + r) * width + x0;
                    for c in 0..tw {
                        raw_tile.extend_from_slice(&err[row_off + c].to_le_bytes());
                    }
                }
                for r in 0..th {
                    let row_off = (y0 + r) * width + x0;
                    raw_tile.extend_from_slice(&valid[row_off..row_off + tw]);
                }
                let comp = compress_prepend_size(&raw_tile);
                f.write_all(&comp)?;
                tile_index.push((cur_offset, comp.len() as u32));
                cur_offset += comp.len() as u64;
            }
        }

        // Write header + tile byte-offset index at offset 0.
        f.seek(SeekFrom::Start(0))?;
        let mut hdr = Vec::with_capacity(header_bytes);
        hdr.extend_from_slice(FSP1_MAGIC);
        hdr.extend_from_slice(&(width as u32).to_le_bytes());
        hdr.extend_from_slice(&(height as u32).to_le_bytes());
        hdr.extend_from_slice(&(FSP1_TILE_SIZE as u32).to_le_bytes());
        hdr.extend_from_slice(&(nx_tiles as u32).to_le_bytes());
        hdr.extend_from_slice(&(ny_tiles as u32).to_le_bytes());
        for &(off, len) in &tile_index {
            hdr.extend_from_slice(&off.to_le_bytes());
            hdr.extend_from_slice(&len.to_le_bytes());
        }
        f.write_all(&hdr)?;
        f.flush()?;

        self.epochs.push(ForcedSpoolEpoch {
            obs_id: obs_id.to_string(),
            path,
            width,
            height,
            nx_tiles,
            ny_tiles,
            tile_index,
        });
        Ok(())
    }

    /// Reads ONLY the `1..4` compressed `256x256` tiles overlapping `[x0..=x1, y0..=y1]` and
    /// extracts fixed-position forced aperture photometry (`r = 2.5 px` minus `[5.5, 8.0] px`
    /// local annulus median) for a single target on one spooled epoch.
    fn measure_epoch_point(
        ep: &ForcedSpoolEpoch,
        x_ref: f64,
        y_ref: f64,
        zp_scale: f64,
        mid_time_utc: String,
        hours_since_start: f64,
    ) -> io::Result<ForcedEpochPhotometry> {
        let ann_out: f64 = 8.0;
        let ann_in: f64 = 5.5;
        let ap_r: f64 = 2.5;
        let r_pad = (ann_out.ceil() as i32) + 1;
        let ix_min = (x_ref.floor() as i32 - r_pad).max(0) as usize;
        let iy_min = (y_ref.floor() as i32 - r_pad).max(0) as usize;
        let ix_max = (x_ref.ceil() as i32 + r_pad).min(ep.width as i32 - 1);
        let iy_max = (y_ref.ceil() as i32 + r_pad).min(ep.height as i32 - 1);

        if ix_max < ix_min as i32 || iy_max < iy_min as i32 {
            return Ok(ForcedEpochPhotometry {
                obs_id: ep.obs_id.clone(),
                mid_time_utc,
                hours_since_start,
                flux_r25: 0.0,
                err_r25: 0.0,
                snr: 0.0,
                upper_limit_3sig: 0.0,
                sky_bg: 0.0,
                valid: false,
                detected: false,
                photometry_source: "local_advisory_forced_r25".to_string(),
            });
        }
        let ix_max = ix_max as usize;
        let iy_max = iy_max as usize;

        let tx0 = ix_min / FSP1_TILE_SIZE;
        let tx1 = (ix_max / FSP1_TILE_SIZE).min(ep.nx_tiles - 1);
        let ty0 = iy_min / FSP1_TILE_SIZE;
        let ty1 = (iy_max / FSP1_TILE_SIZE).min(ep.ny_tiles - 1);

        let mut f = fs::File::open(&ep.path)?;
        let mut ap_vals: Vec<(f64, f64)> = Vec::with_capacity(32);
        let mut ap_total_px = 0usize;
        let mut ann_vals: Vec<f64> = Vec::with_capacity(128);

        for ty in ty0..=ty1 {
            let tile_y0 = ty * FSP1_TILE_SIZE;
            let th = (ep.height - tile_y0).min(FSP1_TILE_SIZE);
            for tx in tx0..=tx1 {
                let tile_x0 = tx * FSP1_TILE_SIZE;
                let tw = (ep.width - tile_x0).min(FSP1_TILE_SIZE);
                let tidx = ty * ep.nx_tiles + tx;
                let (off, clen) = ep.tile_index[tidx];
                f.seek(SeekFrom::Start(off))?;
                let mut comp = vec![0u8; clen as usize];
                f.read_exact(&mut comp)?;
                let raw = decompress_size_prepended(&comp).map_err(|e| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("FSP1 lz4: {e}"))
                })?;
                let npix = tw * th;
                if raw.len() != npix * 9 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "FSP1 tile byte length mismatch",
                    ));
                }
                let err_off = npix * 4;
                let val_off = npix * 8;

                let py_start = iy_min.max(tile_y0);
                let py_end = iy_max.min(tile_y0 + th - 1);
                let px_start = ix_min.max(tile_x0);
                let px_end = ix_max.min(tile_x0 + tw - 1);

                for py in py_start..=py_end {
                    let dy = py as f64 - y_ref;
                    let r = py - tile_y0;
                    for px in px_start..=px_end {
                        let dx = px as f64 - x_ref;
                        let dist = dx.hypot(dy);
                        if dist > ann_out {
                            continue;
                        }
                        let c = px - tile_x0;
                        let idx = r * tw + c;
                        let is_v = raw[val_off + idx] != 0;
                        if dist <= ap_r {
                            ap_total_px += 1;
                            if is_v {
                                let d = f32::from_le_bytes([
                                    raw[idx * 4],
                                    raw[idx * 4 + 1],
                                    raw[idx * 4 + 2],
                                    raw[idx * 4 + 3],
                                ]) as f64;
                                let e = f32::from_le_bytes([
                                    raw[err_off + idx * 4],
                                    raw[err_off + idx * 4 + 1],
                                    raw[err_off + idx * 4 + 2],
                                    raw[err_off + idx * 4 + 3],
                                ]) as f64;
                                if d.is_finite() {
                                    ap_vals
                                        .push((d, if e.is_finite() && e > 0.0 { e } else { 0.0 }));
                                }
                            }
                        } else if dist >= ann_in && is_v {
                            let d = f32::from_le_bytes([
                                raw[idx * 4],
                                raw[idx * 4 + 1],
                                raw[idx * 4 + 2],
                                raw[idx * 4 + 3],
                            ]) as f64;
                            if d.is_finite() {
                                ann_vals.push(d);
                            }
                        }
                    }
                }
            }
        }

        let valid =
            ap_total_px >= 12 && ap_vals.len() * 4 >= ap_total_px * 3 && ann_vals.len() >= 12;
        if !valid {
            return Ok(ForcedEpochPhotometry {
                obs_id: ep.obs_id.clone(),
                mid_time_utc,
                hours_since_start,
                flux_r25: 0.0,
                err_r25: 0.0,
                snr: 0.0,
                upper_limit_3sig: 0.0,
                sky_bg: 0.0,
                valid: false,
                detected: false,
                photometry_source: "local_advisory_forced_r25".to_string(),
            });
        }

        ann_vals.sort_by(|a, b| a.total_cmp(b));
        let sky_bg = ann_vals[ann_vals.len() / 2];
        let mut abs_dev: Vec<f64> = ann_vals.iter().map(|&v| (v - sky_bg).abs()).collect();
        abs_dev.sort_by(|a, b| a.total_cmp(b));
        let bg_sigma = (1.4826 * abs_dev[abs_dev.len() / 2]).max(1e-4);

        let n_ap = ap_vals.len() as f64;
        let n_ann = ann_vals.len() as f64;
        let raw_flux: f64 = ap_vals.iter().map(|&(d, _)| d - sky_bg).sum();
        let err_plane_var: f64 = ap_vals.iter().map(|&(_, e)| e * e).sum();
        let bg_var = n_ap * bg_sigma * bg_sigma * (1.0 + n_ap / n_ann);
        let raw_err = (err_plane_var + bg_var).max(1e-12).sqrt();

        let scale = if zp_scale.is_finite() && zp_scale > 0.0 {
            zp_scale
        } else {
            1.0
        };
        let flux_r25 = raw_flux * scale;
        let err_r25 = raw_err * scale;
        let snr = flux_r25 / err_r25;
        let upper_limit_3sig = 3.0 * err_r25;

        Ok(ForcedEpochPhotometry {
            obs_id: ep.obs_id.clone(),
            mid_time_utc,
            hours_since_start: (hours_since_start * 10000.0).round() / 10000.0,
            flux_r25: (flux_r25 * 100.0).round() / 100.0,
            err_r25: (err_r25 * 100.0).round() / 100.0,
            snr: (snr * 100.0).round() / 100.0,
            upper_limit_3sig: (upper_limit_3sig * 100.0).round() / 100.0,
            sky_bg: (sky_bg * 1000.0).round() / 1000.0,
            valid: true,
            detected: snr >= 3.0,
            photometry_source: "local_advisory_forced_r25".to_string(),
        })
    }

    /// Measures fixed-position forced aperture photometry directly from an in-memory warped
    /// `(data, err, valid)` frame (used to backfill earlier epochs during incremental/split
    /// `--forced-new-sources` ingests without losing pre-existing history!).
    #[allow(clippy::too_many_arguments)]
    pub fn measure_in_memory_point(
        obs_id: &str,
        width: usize,
        height: usize,
        data: &[f32],
        err: &[f32],
        valid_plane: &[u8],
        x_ref: f64,
        y_ref: f64,
        zp_scale: f64,
        mid_time_utc: String,
        hours_since_start: f64,
    ) -> ForcedEpochPhotometry {
        let ann_out: f64 = 8.0;
        let ann_in: f64 = 5.5;
        let ap_r: f64 = 2.5;
        let r_pad = (ann_out.ceil() as i32) + 1;
        let ix_min = (x_ref.floor() as i32 - r_pad).max(0) as usize;
        let iy_min = (y_ref.floor() as i32 - r_pad).max(0) as usize;
        let ix_max = (x_ref.ceil() as i32 + r_pad).min(width as i32 - 1);
        let iy_max = (y_ref.ceil() as i32 + r_pad).min(height as i32 - 1);
        if ix_max < ix_min as i32 || iy_max < iy_min as i32 {
            return ForcedEpochPhotometry {
                obs_id: obs_id.to_string(),
                mid_time_utc,
                hours_since_start,
                flux_r25: 0.0,
                err_r25: 0.0,
                snr: 0.0,
                upper_limit_3sig: 0.0,
                sky_bg: 0.0,
                valid: false,
                detected: false,
                photometry_source: "local_advisory_forced_r25".to_string(),
            };
        }
        let ix_max = ix_max as usize;
        let iy_max = iy_max as usize;
        let mut ap_vals: Vec<(f64, f64)> = Vec::with_capacity(32);
        let mut ap_total_px = 0usize;
        let mut ann_vals: Vec<f64> = Vec::with_capacity(128);
        for py in iy_min..=iy_max {
            let dy = py as f64 - y_ref;
            for px in ix_min..=ix_max {
                let dx = px as f64 - x_ref;
                let dist = dx.hypot(dy);
                if dist > ann_out {
                    continue;
                }
                let idx = py * width + px;
                let is_v = valid_plane[idx] != 0;
                if dist <= ap_r {
                    ap_total_px += 1;
                    if is_v {
                        let d = data[idx] as f64;
                        let e = err[idx] as f64;
                        if d.is_finite() {
                            ap_vals.push((d, if e.is_finite() && e > 0.0 { e } else { 0.0 }));
                        }
                    }
                } else if dist >= ann_in && is_v {
                    let d = data[idx] as f64;
                    if d.is_finite() {
                        ann_vals.push(d);
                    }
                }
            }
        }
        let valid =
            ap_total_px >= 12 && ap_vals.len() * 4 >= ap_total_px * 3 && ann_vals.len() >= 12;
        if !valid {
            return ForcedEpochPhotometry {
                obs_id: obs_id.to_string(),
                mid_time_utc,
                hours_since_start,
                flux_r25: 0.0,
                err_r25: 0.0,
                snr: 0.0,
                upper_limit_3sig: 0.0,
                sky_bg: 0.0,
                valid: false,
                detected: false,
                photometry_source: "local_advisory_forced_r25".to_string(),
            };
        }
        ann_vals.sort_by(|a, b| a.total_cmp(b));
        let sky_bg = ann_vals[ann_vals.len() / 2];
        let mut abs_dev: Vec<f64> = ann_vals.iter().map(|&v| (v - sky_bg).abs()).collect();
        abs_dev.sort_by(|a, b| a.total_cmp(b));
        let bg_sigma = (1.4826 * abs_dev[abs_dev.len() / 2]).max(1e-4);
        let n_ap = ap_vals.len() as f64;
        let n_ann = ann_vals.len() as f64;
        let raw_flux: f64 = ap_vals.iter().map(|&(d, _)| d - sky_bg).sum();
        let err_plane_var: f64 = ap_vals.iter().map(|&(_, e)| e * e).sum();
        let bg_var = n_ap * bg_sigma * bg_sigma * (1.0 + n_ap / n_ann);
        let raw_err = (err_plane_var + bg_var).max(1e-12).sqrt();
        let scale = if zp_scale.is_finite() && zp_scale > 0.0 {
            zp_scale
        } else {
            1.0
        };
        let flux_r25 = raw_flux * scale;
        let err_r25 = raw_err * scale;
        let snr = flux_r25 / err_r25;
        let upper_limit_3sig = 3.0 * err_r25;
        ForcedEpochPhotometry {
            obs_id: obs_id.to_string(),
            mid_time_utc,
            hours_since_start: (hours_since_start * 10000.0).round() / 10000.0,
            flux_r25: (flux_r25 * 100.0).round() / 100.0,
            err_r25: (err_r25 * 100.0).round() / 100.0,
            snr: (snr * 100.0).round() / 100.0,
            upper_limit_3sig: (upper_limit_3sig * 100.0).round() / 100.0,
            sky_bg: (sky_bg * 1000.0).round() / 1000.0,
            valid: true,
            detected: snr >= 3.0,
            photometry_source: "local_advisory_forced_r25".to_string(),
        }
    }

    /// Attaches local advisory forced aperture light curves across ALL accepted exposures
    /// (preserving prior forced-photometry history across incremental/split ingests, re-measuring
    /// historical epochs when centroids shift and verified inputs are available, emitting explicit
    /// `valid: false` entries for unavailable historical epochs so curves never silently truncate,
    /// and propagating integrity errors such as SHA-256 mismatches!).
    pub fn populate_new_sources_report_with_history<F>(
        &self,
        archive: &RomanArchive,
        prior_report: Option<&NewSourceSearchReport>,
        mut backfill_epoch: F,
    ) -> io::Result<usize>
    where
        F: FnMut(
            &ArchiveEpochEntry,
            &[(usize, f64, f64)],
        ) -> io::Result<Option<Vec<(usize, ForcedEpochPhotometry)>>>,
    {
        let ns_path = archive.analysis_dir().join("new_sources.json");
        if !ns_path.exists() {
            return Ok(0);
        }
        let raw = fs::read(&ns_path)?;
        let mut report: NewSourceSearchReport =
            serde_json::from_slice(&raw).map_err(io::Error::other)?;
        if report.transients.is_empty() {
            return Ok(0);
        }
        let manifest = archive.load_manifest()?;
        let mut accepted_eps: Vec<&ArchiveEpochEntry> = manifest
            .epochs
            .iter()
            .filter(|e| e.alignment_accepted)
            .collect();
        accepted_eps.sort_by(|a, b| {
            a.hours_since_start
                .total_cmp(&b.hours_since_start)
                .then(a.obs_id.cmp(&b.obs_id))
        });
        let ep_meta: HashMap<&str, &ArchiveEpochEntry> = accepted_eps
            .iter()
            .map(|e| (e.obs_id.as_str(), *e))
            .collect();
        let spool_by_obs: HashMap<&str, &ForcedSpoolEpoch> = self
            .epochs
            .iter()
            .map(|se| (se.obs_id.as_str(), se))
            .collect();

        // 1. Seed per-transient history:
        //    - Exact centroid match (<= 1e-6 px): reuse directly without re-measuring.
        //    - Shifted centroid (<= 1.0 px): keep in `fallback_maps` only if backfill is unavailable,
        //      so refreshed centroids re-measure identically to a one-shot ingest when inputs exist!
        let mut per_tr_maps: Vec<HashMap<String, ForcedEpochPhotometry>> =
            Vec::with_capacity(report.transients.len());
        let mut fallback_maps: Vec<HashMap<String, ForcedEpochPhotometry>> =
            Vec::with_capacity(report.transients.len());
        for tr in &report.transients {
            let mut by_obs: HashMap<String, ForcedEpochPhotometry> = HashMap::new();
            let mut fallback_obs: HashMap<String, ForcedEpochPhotometry> = HashMap::new();
            if let Some(prev) = prior_report {
                if let Some(prev_tr) = prev
                    .transients
                    .iter()
                    .find(|pt| (pt.x_ref - tr.x_ref).hypot(pt.y_ref - tr.y_ref) <= 1.0)
                {
                    let exact_centroid = (prev_tr.x_ref - tr.x_ref).abs() <= 1e-6
                        && (prev_tr.y_ref - tr.y_ref).abs() <= 1e-6;
                    for pt in &prev_tr.forced_light_curve {
                        if !pt.valid
                            && pt.photometry_source == "local_advisory_forced_r25_unavailable"
                        {
                            // Retry backfilling previously unavailable epochs if inputs were restored.
                            continue;
                        }
                        if let Some(m_ep) = ep_meta.get(pt.obs_id.as_str()) {
                            let mut kept = pt.clone();
                            kept.mid_time_utc = m_ep
                                .mid_time
                                .clone()
                                .unwrap_or_else(|| m_ep.start_time.clone());
                            kept.hours_since_start =
                                (m_ep.hours_since_start * 10000.0).round() / 10000.0;
                            if exact_centroid {
                                by_obs.insert(pt.obs_id.clone(), kept);
                            } else {
                                fallback_obs.insert(pt.obs_id.clone(), kept);
                            }
                        }
                    }
                }
            }
            for ep in &accepted_eps {
                if let Some(se) = spool_by_obs.get(ep.obs_id.as_str()) {
                    let mid = ep.mid_time.clone().unwrap_or_else(|| ep.start_time.clone());
                    let zps = if ep.zeropoint_r25_est.is_finite() && ep.zeropoint_r25_est > 0.1 {
                        1.0 / ep.zeropoint_r25_est
                    } else {
                        1.0
                    };
                    let meas = Self::measure_epoch_point(
                        se,
                        tr.x_ref,
                        tr.y_ref,
                        zps,
                        mid,
                        ep.hours_since_start,
                    )?;
                    by_obs.insert(ep.obs_id.clone(), meas);
                }
            }
            per_tr_maps.push(by_obs);
            fallback_maps.push(fallback_obs);
        }

        // 2. Backfill any accepted manifest epochs missing from exact history & current spool.
        //    - Integrity error (e.g. SHA-256 mismatch): propagate `Err` immediately (fail closed!).
        //    - Historical exposure missing/unavailable (`Ok(None)`): fall back to shifted-centroid
        //      cache if present, otherwise emit an explicit `valid: false` entry so the forced
        //      light curve ALWAYS stays 1:1 with `accepted_eps` and never silently truncates!
        for ep in &accepted_eps {
            let needed: Vec<(usize, f64, f64)> = report
                .transients
                .iter()
                .enumerate()
                .filter(|(ti, _)| !per_tr_maps[*ti].contains_key(&ep.obs_id))
                .map(|(ti, tr)| (ti, tr.x_ref, tr.y_ref))
                .collect();
            if !needed.is_empty() {
                match backfill_epoch(ep, &needed)? {
                    Some(filled) => {
                        for (ti, meas) in filled {
                            per_tr_maps[ti].insert(ep.obs_id.clone(), meas);
                        }
                    }
                    None => {
                        let mid = ep.mid_time.clone().unwrap_or_else(|| ep.start_time.clone());
                        let hrs = (ep.hours_since_start * 10000.0).round() / 10000.0;
                        for (ti, _, _) in needed {
                            let entry = fallback_maps[ti].remove(&ep.obs_id).unwrap_or_else(|| {
                                ForcedEpochPhotometry {
                                    obs_id: ep.obs_id.clone(),
                                    mid_time_utc: mid.clone(),
                                    hours_since_start: hrs,
                                    flux_r25: 0.0,
                                    err_r25: 0.0,
                                    snr: 0.0,
                                    upper_limit_3sig: 0.0,
                                    sky_bg: 0.0,
                                    valid: false,
                                    detected: false,
                                    photometry_source: "local_advisory_forced_r25_unavailable"
                                        .to_string(),
                                }
                            });
                            per_tr_maps[ti].insert(ep.obs_id.clone(), entry);
                        }
                    }
                }
            }
        }

        // 3. Emit complete chronologically sorted forced light curves (exact 1:1 with accepted_eps)!
        for (ti, tr) in report.transients.iter_mut().enumerate() {
            let mut lc = Vec::with_capacity(accepted_eps.len());
            for ep in &accepted_eps {
                if let Some(meas) = per_tr_maps[ti].remove(&ep.obs_id) {
                    lc.push(meas);
                }
            }
            tr.forced_light_curve = lc;
        }

        fs::write(
            &ns_path,
            serde_json::to_string_pretty(&report).map_err(io::Error::other)?,
        )?;
        Ok(report.transients.len())
    }

    pub fn populate_new_sources_report(&self, archive: &RomanArchive) -> io::Result<usize> {
        self.populate_new_sources_report_with_history(archive, None, |_, _| Ok(None))
    }
}

impl Drop for ForcedSpool {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.spool_dir);
    }
}

/// One cross-visit new-source supernova / nova candidate found by comparing separate-roll
/// Roman visits (`link-visits`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossVisitNewSource {
    pub discovery_group: String,
    pub evidence_badge: String,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub appearing_visit: String,
    pub absent_visit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub appearing_filter: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub absent_filter: String,
    #[serde(default)]
    pub same_filter: bool,
    #[serde(default)]
    pub sensitivity_validated: bool,
    pub star_id_in_appearing: usize,
    pub snr_in_appearing: f32,
    pub ref_flux_r25: f32,
    pub near_extended_host: bool,
}

/// Per-visit metadata summary emitted by N-visit multi-band `link-visits`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitSummary {
    pub label: String,
    pub archive_path: String,
    pub filter: String,
    pub detector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid_time_utc: Option<String>,
    pub star_count: usize,
    pub sensitivity_flux_8sig: f32,
}

/// Minimum number of matched, MAD-clipped high-SNR (`>= 40`) non-extended steady catalog stars
/// required to declare an inter-visit same-filter differential zeropoint calibrated.
pub const MIN_CROSS_VISIT_CALIBRATION_STARS: usize = 25;

/// Same-filter differential zeropoint ratio between two linked visits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandZeropointPair {
    pub filter: String,
    pub visit_a: String,
    pub visit_b: String,
    pub matched_stars: usize,
    #[serde(default)]
    pub calibration_stars: usize,
    #[serde(default)]
    pub calibrated: bool,
    #[serde(default)]
    pub zp_ratio: Option<f64>,
    #[serde(default)]
    pub zp_ratio_err: Option<f64>,
}

/// One visit/band observation in a deduplicated N-visit multi-band light curve.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitBandObservation {
    pub visit_label: String,
    pub filter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid_time_utc: Option<String>,
    pub detected: bool,
    pub inside_footprint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flux_r25: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snr: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ab_mag: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flux_limit_8sig: Option<f32>,
}

/// Deduplicated N-visit, multi-band (`F087..F213`) sky-matched transient light curve.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiVisitSourceLightCurve {
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub peak_snr: f32,
    pub filters_detected: Vec<String>,
    pub n_visits_detected: usize,
    pub n_visits_absent_in_footprint: usize,
    pub same_filter_validated: bool,
    pub near_extended_host: bool,
    pub observations: Vec<VisitBandObservation>,
}

/// Calibrated cross-visit flux brightening on an already-catalogued star or extended host galaxy
/// (e.g. a supernova exploding inside a pre-existing host galaxy such as Roman's `AT2026amqr`!).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossVisitBrightening {
    pub discovery_group: String,
    pub evidence_badge: String,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub baseline_visit: String,
    pub bright_visit: String,
    pub filter: String,
    pub star_id_in_baseline: usize,
    pub star_id_in_bright: usize,
    pub host_embedded: bool,
    pub flux_baseline_r25: f32,
    pub flux_bright_cal_r25: f32,
    pub flux_ratio_r25: f32,
    pub flux_ratio_r15: f32,
    pub delta_mag: f32,
    pub brightening_snr: f32,
    pub snr_in_bright: f32,
}

/// Output summary of `link-visits` (`sky_links/<region>_crossvisit.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossVisitLinkReport {
    pub visit_archives: Vec<String>,
    pub matched_star_pairs: usize,
    #[serde(default)]
    pub inter_visit_zp_ratio: Option<f64>,
    #[serde(default)]
    pub inter_visit_zp_err: Option<f64>,
    pub cross_visit_new_sources: Vec<CrossVisitNewSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cross_visit_brightenings: Vec<CrossVisitBrightening>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visits: Vec<VisitSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub band_zeropoints: Vec<BandZeropointPair>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub multi_visit_sources: Vec<MultiVisitSourceLightCurve>,
}

#[inline]
fn sky_to_unit_vec(ra_deg: f64, dec_deg: f64) -> [f64; 3] {
    let ra = ra_deg.to_radians();
    let dec = dec_deg.to_radians();
    let cd = dec.cos();
    [cd * ra.cos(), cd * ra.sin(), dec.sin()]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot3(v, v).sqrt();
    if !n.is_finite() || n < 1e-15 {
        return None;
    }
    Some([v[0] / n, v[1] / n, v[2] / n])
}

/// Links `N >= 2` separate-roll Roman visit archives across any Roman WFI filters (`F087`, `F106`,
/// `F129`, `F146`, `F184`, `F213`) purely by spherical ICRS sky coordinates (`<= 0.25"`, immune
/// to `RA 359.99° / 0.01°` wrap-around and polar distortion!), computes per-filter differential
/// zeropoints, validates rotated detector footprints and `8σ` limiting sensitivity, and emits
/// both backwards-compatible pairwise `crossVisitNewSources` and deduplicated N-visit multi-band
/// `multiVisitSources` light curves!
pub fn link_visits_cross_match(
    visit_dirs: &[PathBuf],
    out_path: Option<&Path>,
) -> io::Result<CrossVisitLinkReport> {
    if visit_dirs.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "link-visits requires at least 2 visit archive directories",
        ));
    }

    struct LoadedVisit {
        orig_idx: usize,
        label: String,
        path_str: String,
        filter: String,
        detector: String,
        mid_time_utc: Option<String>,
        sort_sec: Option<f64>,
        pixel_area_sr: f64,
        catalog: Vec<ArchiveStar>,
        sky_stars: Vec<(f64, f64, [f64; 3], usize)>,
        grid: HashMap<(i64, i64, i64), Vec<usize>>,
        c_hat: [f64; 3],
        east_hat: [f64; 3],
        north_hat: [f64; 3],
        sky_to_px: Option<Affine2D>,
        lo_x: f64,
        hi_x: f64,
        lo_y: f64,
        hi_y: f64,
        sensitivity_flux_8sig: f32,
        saturated_cores: Vec<crate::archive::SaturatedCoreFootprint>,
    }

    impl LoadedVisit {
        fn project_px(&self, ra_deg: f64, dec_deg: f64) -> Option<(f64, f64)> {
            let aff = self.sky_to_px?;
            let p = sky_to_unit_vec(ra_deg, dec_deg);
            let denom = dot3(p, self.c_hat);
            if !denom.is_finite() || denom <= 0.5 {
                return None;
            }
            let u = (dot3(p, self.east_hat) / denom).to_degrees();
            let v = (dot3(p, self.north_hat) / denom).to_degrees();
            let (ax, ay) = aff.apply(u, v);
            (ax.is_finite() && ay.is_finite()).then_some((ax, ay))
        }

        fn inside_footprint(&self, ra_deg: f64, dec_deg: f64) -> bool {
            let Some((ax, ay)) = self.project_px(ra_deg, dec_deg) else {
                return false;
            };
            ax >= self.lo_x && ax <= self.hi_x && ay >= self.lo_y && ay <= self.hi_y
        }

        fn inside_saturated_core(&self, ra_deg: f64, dec_deg: f64) -> bool {
            if self.saturated_cores.is_empty() {
                return false;
            }
            let Some((ax, ay)) = self.project_px(ra_deg, dec_deg) else {
                return false;
            };
            for core in &self.saturated_cores {
                let rad = (core.r_eq_px * 1.5 + 8.0).max(16.0);
                let dx = ax - core.centroid_x;
                let dy = ay - core.centroid_y;
                if dx * dx + dy * dy <= rad * rad {
                    return true;
                }
                let pad = 8.0;
                if ax >= core.bbox[0] as f64 - pad
                    && ax <= core.bbox[2] as f64 + pad
                    && ay >= core.bbox[1] as f64 - pad
                    && ay <= core.bbox[3] as f64 + pad
                {
                    return true;
                }
            }
            false
        }

        fn nearest_star_and_host(
            &self,
            ra_deg: f64,
            dec_deg: f64,
            cell_rad: f64,
        ) -> (f64, Option<usize>, bool) {
            let p = sky_to_unit_vec(ra_deg, dec_deg);
            let gx = (p[0] / cell_rad).floor() as i64;
            let gy = (p[1] / cell_rad).floor() as i64;
            let gz = (p[2] / cell_rad).floor() as i64;
            let mut best_sep = f64::INFINITY;
            let mut best_idx = None;
            let mut near_ext = false;
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if let Some(bucket) = self.grid.get(&(gx + dx, gy + dy, gz + dz)) {
                            for &si in bucket {
                                let (ara, adec, _, orig_i) = self.sky_stars[si];
                                let sep =
                                    crate::registry::angular_sep_arcsec(ra_deg, dec_deg, ara, adec);
                                if sep < best_sep {
                                    best_sep = sep;
                                    best_idx = Some(orig_i);
                                }
                                if sep <= 15.0 && self.catalog[orig_i].is_extended {
                                    near_ext = true;
                                }
                            }
                        }
                    }
                }
            }
            (best_sep, best_idx, near_ext)
        }
    }

    let cell_rad = (16.0_f64 / 3600.0).to_radians();
    let solve3 = |mut m: [[f64; 3]; 3], mut rhs: [f64; 3]| -> Option<[f64; 3]> {
        for col in 0..3 {
            let mut piv = col;
            for r in (col + 1)..3 {
                if m[r][col].abs() > m[piv][col].abs() {
                    piv = r;
                }
            }
            if m[piv][col].abs() < 1e-18 {
                return None;
            }
            m.swap(col, piv);
            rhs.swap(col, piv);
            let diag = m[col][col];
            for r in (col + 1)..3 {
                let f = m[r][col] / diag;
                for c in col..3 {
                    m[r][c] -= f * m[col][c];
                }
                rhs[r] -= f * rhs[col];
            }
        }
        let mut sol = [0.0f64; 3];
        for r in (0..3).rev() {
            let mut sum = rhs[r];
            for c in (r + 1)..3 {
                sum -= m[r][c] * sol[c];
            }
            sol[r] = sum / m[r][r];
        }
        Some(sol)
    };

    let mut visits: Vec<LoadedVisit> = Vec::with_capacity(visit_dirs.len());
    for (orig_idx, dir) in visit_dirs.iter().enumerate() {
        let arc = RomanArchive::open_existing(dir)?;
        let manifest = arc.load_manifest()?;
        let catalog = arc.load_catalog()?;
        let label = dir
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("visit_{orig_idx}"));
        let filter = manifest
            .filter
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let mut ep_filters = BTreeSet::new();
                for e in &manifest.epochs {
                    if let Some(f) = e
                        .filter
                        .as_deref()
                        .map(|s| s.trim().to_ascii_uppercase())
                        .filter(|s| !s.is_empty())
                    {
                        ep_filters.insert(f);
                    }
                }
                if ep_filters.len() == 1 {
                    ep_filters.into_iter().next()
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "UNKNOWN".to_string());
        let detector = manifest
            .detector
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "WFI01".to_string());
        let (mid_time_utc, sort_sec) = {
            let mut best: Option<(f64, String)> = None;
            let iter = manifest
                .epochs
                .iter()
                .filter(|e| e.alignment_accepted)
                .chain(manifest.epochs.iter().take(usize::from(
                    !manifest.epochs.iter().any(|e| e.alignment_accepted),
                )));
            for e in iter {
                let iso = e.mid_time.clone().unwrap_or_else(|| e.start_time.clone());
                if let Some(sec) = crate::cutout::parse_iso_seconds(&iso) {
                    if best.as_ref().is_none_or(|(bs, _)| sec < *bs) {
                        best = Some((sec, iso));
                    }
                } else if best.is_none() {
                    best = Some((f64::INFINITY, iso));
                }
            }
            match best {
                Some((sec, iso)) if sec.is_finite() => (Some(iso), Some(sec)),
                Some((_, iso)) => (Some(iso), None),
                None => (None, None),
            }
        };

        let mut x_min = f64::INFINITY;
        let mut x_max = f64::NEG_INFINITY;
        let mut y_min = f64::INFINITY;
        let mut y_max = f64::NEG_INFINITY;
        let mut sum_u = [0.0f64; 3];
        let mut sky_stars = Vec::with_capacity(catalog.len());
        let mut lim8_samples: Vec<f32> = Vec::new();
        for (i, s) in catalog.iter().enumerate() {
            if !s.is_extended
                && s.ref_snr >= 8.0
                && s.ref_flux_r25 > 0.0
                && s.ref_flux_r25.is_finite()
            {
                let f8 = 8.0 * s.ref_flux_r25 / s.ref_snr;
                if f8.is_finite() && f8 > 0.0 {
                    lim8_samples.push(f8);
                }
            }
            if let (Some(ra), Some(dec)) = (s.ra_deg, s.dec_deg) {
                if ra.is_finite() && dec.is_finite() && (-90.0..=90.0).contains(&dec) {
                    let uv = sky_to_unit_vec(ra, dec);
                    sum_u[0] += uv[0];
                    sum_u[1] += uv[1];
                    sum_u[2] += uv[2];
                    x_min = x_min.min(s.x_ref);
                    x_max = x_max.max(s.x_ref);
                    y_min = y_min.min(s.y_ref);
                    y_max = y_max.max(s.y_ref);
                    sky_stars.push((ra, dec, uv, i));
                }
            }
        }
        lim8_samples.sort_by(|a, b| a.total_cmp(b));
        let sensitivity_flux_8sig = if lim8_samples.is_empty() {
            0.0
        } else {
            // 10th percentile empirical 8-sigma point-source flux limit for this visit.
            lim8_samples[lim8_samples.len() / 10]
        };

        let c_hat = normalize3(sum_u).unwrap_or([1.0, 0.0, 0.0]);
        let east_hat = if c_hat[2].abs() < 0.9999 {
            normalize3([-c_hat[1], c_hat[0], 0.0]).unwrap_or([0.0, 1.0, 0.0])
        } else {
            normalize3(cross3([0.0, 1.0, 0.0], c_hat)).unwrap_or([1.0, 0.0, 0.0])
        };
        let north_hat = normalize3(cross3(c_hat, east_hat)).unwrap_or([0.0, 0.0, 1.0]);

        let sky_to_px: Option<Affine2D> = if sky_stars.len() >= 3 {
            let mut ata = [[0.0f64; 3]; 3];
            let mut bx = [0.0f64; 3];
            let mut by = [0.0f64; 3];
            for &(_, _, uv, orig_i) in &sky_stars {
                let denom = dot3(uv, c_hat);
                if denom <= 0.5 {
                    continue;
                }
                let u = (dot3(uv, east_hat) / denom).to_degrees();
                let v = (dot3(uv, north_hat) / denom).to_degrees();
                let row = [1.0, u, v];
                let sx = catalog[orig_i].x_ref;
                let sy = catalog[orig_i].y_ref;
                for r in 0..3 {
                    bx[r] += row[r] * sx;
                    by[r] += row[r] * sy;
                    for c in 0..3 {
                        ata[r][c] += row[r] * row[c];
                    }
                }
            }
            match (solve3(ata, bx), solve3(ata, by)) {
                (Some(px), Some(py)) => Some(Affine2D {
                    a0: px[0],
                    a1: px[1],
                    a2: px[2],
                    b0: py[0],
                    b1: py[1],
                    b2: py[2],
                }),
                _ => None,
            }
        } else {
            None
        };

        let mut grid: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
        for (si, &(_, _, uv, _)) in sky_stars.iter().enumerate() {
            let gx = (uv[0] / cell_rad).floor() as i64;
            let gy = (uv[1] / cell_rad).floor() as i64;
            let gz = (uv[2] / cell_rad).floor() as i64;
            grid.entry((gx, gy, gz)).or_default().push(si);
        }

        let pad_px = 20.0;
        let lo_x = (x_min + pad_px).max(pad_px);
        let hi_x = (x_max - pad_px).min(4088.0 - pad_px);
        let lo_y = (y_min + pad_px).max(pad_px);
        let hi_y = (y_max - pad_px).min(4088.0 - pad_px);

        visits.push(LoadedVisit {
            orig_idx,
            label,
            path_str: dir.display().to_string(),
            filter,
            detector,
            mid_time_utc,
            sort_sec,
            pixel_area_sr: manifest.pixel_area_sr,
            catalog,
            sky_stars,
            grid,
            c_hat,
            east_hat,
            north_hat,
            sky_to_px,
            lo_x,
            hi_x,
            lo_y,
            hi_y,
            sensitivity_flux_8sig,
            saturated_cores: manifest.saturated_cores.clone().unwrap_or_default(),
        });
    }

    // Guarantee globally unique visit labels even under adversarial basenames like
    // `["common", "common", "common#0"]`!
    let mut used_labels: HashSet<String> = HashSet::with_capacity(visits.len());
    for v in &mut visits {
        if used_labels.insert(v.label.clone()) {
            continue;
        }
        let base = v.label.clone();
        let mut suffix = 1usize;
        loop {
            let cand = format!("{base}#{suffix}");
            if used_labels.insert(cand.clone()) {
                v.label = cand;
                break;
            }
            suffix += 1;
        }
    }

    // Strict total order: timestamped visits sorted chronologically first, untimestamped visits
    // preserved in caller order (never an intransitive partial comparator!).
    visits.sort_by(|a, b| {
        a.sort_sec
            .is_none()
            .cmp(&b.sort_sec.is_none())
            .then_with(|| {
                a.sort_sec
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&b.sort_sec.unwrap_or(f64::INFINITY))
            })
            .then_with(|| a.orig_idx.cmp(&b.orig_idx))
    });

    let mut primary_matched_pairs = 0usize;
    let mut primary_inter_zp: Option<f64> = None;
    let mut primary_inter_zp_err: Option<f64> = None;
    let mut band_zeropoints: Vec<BandZeropointPair> = Vec::new();
    let mut new_sources: Vec<CrossVisitNewSource> = Vec::new();
    let mut brightenings: Vec<CrossVisitBrightening> = Vec::new();

    let sym_median_f64 = |sorted: &[f64]| -> f64 {
        let n = sorted.len();
        if n == 0 {
            return 0.0;
        }
        if n % 2 == 1 {
            sorted[n / 2]
        } else {
            0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
        }
    };

    let compute_mad_clipped_zp = |ratios: &[f64]| -> Option<(f64, f64, usize)> {
        let mut vals: Vec<f64> = ratios
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
            .collect();
        if vals.len() < MIN_CROSS_VISIT_CALIBRATION_STARS {
            return None;
        }
        vals.sort_by(|a, b| a.total_cmp(b));
        let med0 = sym_median_f64(&vals);
        let mut devs0: Vec<f64> = vals.iter().map(|v| (v - med0).abs()).collect();
        devs0.sort_by(|a, b| a.total_cmp(b));
        let mad0 = sym_median_f64(&devs0);
        let sigma0 = 1.4826 * mad0;
        let clip_tol = if sigma0 > 1e-12 {
            3.0 * sigma0
        } else {
            // Exact/noiseless fixture: reject discordant outliers while keeping identical ratios.
            1e-9
        };
        let mut clipped: Vec<f64> = vals
            .into_iter()
            .filter(|v| (v - med0).abs() <= clip_tol)
            .collect();
        if clipped.len() < MIN_CROSS_VISIT_CALIBRATION_STARS {
            return None;
        }
        clipped.sort_by(|a, b| a.total_cmp(b));
        let med1 = sym_median_f64(&clipped);
        let mut devs1: Vec<f64> = clipped.iter().map(|v| (v - med1).abs()).collect();
        devs1.sort_by(|a, b| a.total_cmp(b));
        let mad1 = sym_median_f64(&devs1);
        let zp_err = 1.4826 * mad1 / (clipped.len() as f64).sqrt();
        Some((med1, zp_err, clipped.len()))
    };

    let round_sig_f64 = |v: f64, sig_figs: i32| -> f64 {
        if !v.is_finite() || v == 0.0 {
            return 0.0;
        }
        let exp = v.abs().log10().floor() as i32;
        let power = (sig_figs - 1 - exp).clamp(-300, 300);
        let scale = 10.0f64.powi(power);
        if !scale.is_finite() || scale == 0.0 {
            return v;
        }
        let r = (v * scale).round() / scale;
        if r.is_finite() && r != 0.0 {
            r
        } else {
            v
        }
    };

    for vi in 0..visits.len() {
        for vj in (vi + 1)..visits.len() {
            let va = &visits[vi];
            let vb = &visits[vj];
            // Never fabricate same-filter validation when either visit lacks a known filter!
            let same_filter =
                va.filter != "UNKNOWN" && vb.filter != "UNKNOWN" && va.filter == vb.filter;

            // Robust inter-visit WCS shift registration: estimate any constant (dRA*cosDec, dDec)
            // L2 astrometric zero-point offset between Visit B and Visit A from bright (`SNR>=40`)
            // matches within 1.5", so a 0.3–1.0" commissioning WCS shift never turns steady stars
            // into false `NEW_SOURCE_TRANSIENT`s!
            let (wcs_dra_arcsec, wcs_ddec_arcsec) = {
                let mut dras = Vec::new();
                let mut ddecs = Vec::new();
                for sb in &vb.catalog {
                    if sb.is_extended || sb.ref_snr < 40.0 {
                        continue;
                    }
                    let (Some(ra), Some(dec)) = (sb.ra_deg, sb.dec_deg) else {
                        continue;
                    };
                    if !ra.is_finite() || !dec.is_finite() {
                        continue;
                    }
                    let (sep, best_a, _) = va.nearest_star_and_host(ra, dec, cell_rad);
                    if sep <= 1.5 {
                        if let Some(ai) = best_a {
                            let sa = &va.catalog[ai];
                            if let (Some(ra_a), Some(dec_a)) = (sa.ra_deg, sa.dec_deg) {
                                let mut dra = ra_a - ra;
                                if dra > 180.0 {
                                    dra -= 360.0;
                                } else if dra < -180.0 {
                                    dra += 360.0;
                                }
                                let cosd = dec_a.to_radians().cos().max(1e-4);
                                dras.push(dra * cosd * 3600.0);
                                ddecs.push((dec_a - dec) * 3600.0);
                            }
                        }
                    }
                }
                if dras.len() >= 15 {
                    dras.sort_by(|a, b| a.total_cmp(b));
                    ddecs.sort_by(|a, b| a.total_cmp(b));
                    let med_ra = sym_median_f64(&dras);
                    let med_dec = sym_median_f64(&ddecs);
                    let mut dev_ra: Vec<f64> = dras.iter().map(|&v| (v - med_ra).abs()).collect();
                    let mut dev_dec: Vec<f64> =
                        ddecs.iter().map(|&v| (v - med_dec).abs()).collect();
                    dev_ra.sort_by(|a, b| a.total_cmp(b));
                    dev_dec.sort_by(|a, b| a.total_cmp(b));
                    let mad_ra = sym_median_f64(&dev_ra) * 1.4826;
                    let mad_dec = sym_median_f64(&dev_dec) * 1.4826;
                    if mad_ra <= 0.35 && mad_dec <= 0.35 {
                        (med_ra.clamp(-2.0, 2.0), med_dec.clamp(-2.0, 2.0))
                    } else {
                        (0.0, 0.0)
                    }
                } else {
                    (0.0, 0.0)
                }
            };
            let register_to_a = |ra: f64, dec: f64| -> (f64, f64) {
                if wcs_dra_arcsec == 0.0 && wcs_ddec_arcsec == 0.0 {
                    return (ra, dec);
                }
                let cosd = dec.to_radians().cos().max(1e-4);
                let ra_reg = (ra + (wcs_dra_arcsec / 3600.0) / cosd).rem_euclid(360.0);
                let dec_reg = (dec + wcs_ddec_arcsec / 3600.0).clamp(-90.0, 90.0);
                (ra_reg, dec_reg)
            };

            // Enforce strict one-to-one Visit A <-> Visit B calibration matching (`det-v10`):
            // if multiple Visit B detections fall within 0.25" of the same Visit A star, retain
            // only the closest unique Visit B match (tie-break by smaller `bi`) so duplicate
            // associations can never inflate `matched_stars` or the 25-star calibration gate!
            let mut best_match_by_a: std::collections::BTreeMap<usize, (f64, usize, Option<f64>)> =
                std::collections::BTreeMap::new();
            let mut unmatched_candidates: Vec<(usize, f64, f64, bool)> = Vec::new();

            // Pass 1: Match steady stars within 0.25" (after WCS offset registration) to compute
            // the exact inter-visit differential zeropoint ratio (`flux_A / flux_B`) BEFORE
            // sensitivity filtering and host-embedded brightening checks!
            for (bi, sb) in vb.catalog.iter().enumerate() {
                let (Some(ra), Some(dec)) = (sb.ra_deg, sb.dec_deg) else {
                    continue;
                };
                if !ra.is_finite() || !dec.is_finite() {
                    continue;
                }
                let (ra_reg, dec_reg) = register_to_a(ra, dec);
                let (best_sep, best_a_idx, near_ext) =
                    va.nearest_star_and_host(ra_reg, dec_reg, cell_rad);
                if best_sep <= 0.25 {
                    if let Some(ai) = best_a_idx {
                        let sa = &va.catalog[ai];
                        let zp_opt = if same_filter
                            && !sa.is_extended
                            && !sb.is_extended
                            && sa.ref_snr >= 40.0
                            && sb.ref_snr >= 40.0
                            && sa.ref_flux_r25 > 0.0
                            && sb.ref_flux_r25 > 0.0
                        {
                            Some((sa.ref_flux_r25 / sb.ref_flux_r25) as f64)
                        } else {
                            None
                        };
                        let replace = match best_match_by_a.get(&ai) {
                            None => true,
                            Some(&(cur_sep, cur_bi, _)) => {
                                best_sep < cur_sep || (best_sep == cur_sep && bi < cur_bi)
                            }
                        };
                        if replace {
                            best_match_by_a.insert(ai, (best_sep, bi, zp_opt));
                        }
                    }
                } else if best_sep > 0.50
                    && !sb.is_extended
                    && sb.ref_snr >= 8.0
                    && va.inside_footprint(ra_reg, dec_reg)
                    && !va.inside_saturated_core(ra_reg, dec_reg)
                    && !vb.inside_saturated_core(ra, dec)
                {
                    unmatched_candidates.push((bi, ra, dec, near_ext));
                }
            }

            let matched_pairs = best_match_by_a.len();
            let zp_ratios: Vec<f64> = best_match_by_a
                .values()
                .filter_map(|&(_, _, z)| z)
                .collect();

            let zp_cal = compute_mad_clipped_zp(&zp_ratios);
            let zp_raw = zp_cal.map(|(z, _, _)| z);
            let zp_reported = zp_raw.map(|z| {
                if z >= 0.01 {
                    (z * 10000.0).round() / 10000.0
                } else {
                    round_sig_f64(z, 6)
                }
            });
            let zp_err_reported = zp_cal.map(|(_, e, _)| {
                if e == 0.0 {
                    0.0
                } else if e >= 1e-4 {
                    (e * 1_000_000.0).round() / 1_000_000.0
                } else {
                    round_sig_f64(e, 6)
                }
            });
            let cal_stars = zp_cal.map(|(_, _, n)| n).unwrap_or(0);

            // Pass 2: Evaluate unmatched sources using Visit A's exact unrounded photometric flux
            // scale (`sb.ref_flux_r25 * z_exact`). If fewer than `MIN_CROSS_VISIT_CALIBRATION_STARS`
            // (25) MAD-clipped steady high-SNR stars calibrated the inter-visit zeropoint
            // (`zp_raw.is_none()`), NEVER default to ZP=1.0 to fabricate `sensitivity_validated`!
            for (bi, ra, dec, near_ext) in unmatched_candidates {
                let sb = &vb.catalog[bi];
                let sens_ok = if same_filter && va.sensitivity_flux_8sig > 0.0 {
                    if let Some(z_exact) = zp_raw {
                        let flux_in_a_scale = (sb.ref_flux_r25 as f64) * z_exact;
                        let ok = flux_in_a_scale >= (va.sensitivity_flux_8sig as f64);
                        if !ok {
                            continue;
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                new_sources.push(CrossVisitNewSource {
                    discovery_group: "explosion_transient".to_string(),
                    evidence_badge: "NEW_SOURCE_TRANSIENT".to_string(),
                    ra_deg: (ra * 1e6).round() / 1e6,
                    dec_deg: (dec * 1e6).round() / 1e6,
                    appearing_visit: vb.label.clone(),
                    absent_visit: va.label.clone(),
                    appearing_filter: vb.filter.clone(),
                    absent_filter: va.filter.clone(),
                    same_filter,
                    sensitivity_validated: sens_ok,
                    star_id_in_appearing: sb.id,
                    snr_in_appearing: (sb.ref_snr * 10.0).round() / 10.0,
                    ref_flux_r25: (sb.ref_flux_r25 * 10.0).round() / 10.0,
                    near_extended_host: near_ext,
                });
            }

            // Pass 3: Host-embedded & matched-source calibrated brightening detection (`det-v11`).
            // Catches supernovae (like Roman's `AT2026amqr` in NGC 6811), novae, and large-amplitude
            // outbursts sitting inside pre-existing extended host galaxies or faint stars that were
            // already in Visit A's catalog! Strictly gated on validated same-filter ZP calibration.
            if same_filter {
                if let Some(z_exact) = zp_raw {
                    for (&ai, &(_, bi, _)) in &best_match_by_a {
                        let sa = &va.catalog[ai];
                        let sb = &vb.catalog[bi];
                        let (Some(ra), Some(dec)) = (sb.ra_deg, sb.dec_deg) else {
                            continue;
                        };
                        if sb.ref_snr < 10.0
                            || sa.ref_flux_r25 <= 0.0
                            || sb.ref_flux_r25 <= 0.0
                            || sa.ref_snr <= 0.0
                        {
                            continue;
                        }
                        let (ra_reg, dec_reg) = register_to_a(ra, dec);
                        if va.inside_saturated_core(ra_reg, dec_reg)
                            || vb.inside_saturated_core(ra, dec)
                        {
                            continue;
                        }
                        let f_a = sa.ref_flux_r25 as f64;
                        let f_b_cal = (sb.ref_flux_r25 as f64) * z_exact;
                        let ratio_r25 = f_b_cal / f_a;
                        let ratio_r15 = if sa.ref_flux_r15 > 0.0 && sb.ref_flux_r15 > 0.0 {
                            ((sb.ref_flux_r15 as f64) * z_exact) / (sa.ref_flux_r15 as f64)
                        } else {
                            ratio_r25
                        };
                        if ratio_r25 < 1.40 && ratio_r15 < 1.45 {
                            continue;
                        }
                        let err_a = f_a / (sa.ref_snr as f64).max(1.0);
                        let err_b = f_b_cal / (sb.ref_snr as f64).max(1.0);
                        let sys_err = 0.04 * f_a;
                        let comb_err = (err_a * err_a + err_b * err_b + sys_err * sys_err).sqrt();
                        let snr_r25 = (f_b_cal - f_a) / comb_err.max(1e-6);
                        let snr_r15 = if sa.ref_flux_r15 > 0.0 && sb.ref_flux_r15 > 0.0 {
                            let f15_a = sa.ref_flux_r15 as f64;
                            let f15_b = (sb.ref_flux_r15 as f64) * z_exact;
                            let e15_a = f15_a / (sa.ref_snr as f64).max(1.0);
                            let e15_b = f15_b / (sb.ref_snr as f64).max(1.0);
                            let s15 = 0.05 * f15_a;
                            (f15_b - f15_a)
                                / (e15_a * e15_a + e15_b * e15_b + s15 * s15).sqrt().max(1e-6)
                        } else {
                            snr_r25
                        };
                        let bright_snr = snr_r25.max(snr_r15);
                        if bright_snr < 6.0 {
                            continue;
                        }
                        let eff_ratio = ratio_r25.max(ratio_r15);
                        let delta_mag = -2.5 * eff_ratio.log10();
                        brightenings.push(CrossVisitBrightening {
                            discovery_group: "explosion_transient".to_string(),
                            evidence_badge: "HOST_OR_STAR_BRIGHTENING".to_string(),
                            ra_deg: (ra * 1e6).round() / 1e6,
                            dec_deg: (dec * 1e6).round() / 1e6,
                            baseline_visit: va.label.clone(),
                            bright_visit: vb.label.clone(),
                            filter: vb.filter.clone(),
                            star_id_in_baseline: sa.id,
                            star_id_in_bright: sb.id,
                            host_embedded: sa.is_extended || sb.is_extended,
                            flux_baseline_r25: (f_a * 10.0).round() as f32 / 10.0,
                            flux_bright_cal_r25: (f_b_cal * 10.0).round() as f32 / 10.0,
                            flux_ratio_r25: (ratio_r25 * 1000.0).round() as f32 / 1000.0,
                            flux_ratio_r15: (ratio_r15 * 1000.0).round() as f32 / 1000.0,
                            delta_mag: (delta_mag * 1000.0).round() as f32 / 1000.0,
                            brightening_snr: (bright_snr * 10.0).round() as f32 / 10.0,
                            snr_in_bright: (sb.ref_snr * 10.0).round() / 10.0,
                        });
                    }
                }
            }

            if vi == 0 && vj == 1 {
                primary_matched_pairs = matched_pairs;
                primary_inter_zp = zp_reported;
                primary_inter_zp_err = zp_err_reported;
            }
            // Always record every same-filter visit pair (even when `matched_pairs == 0`) so
            // uncalibrated pairs are explicitly visible instead of silently omitted.
            if same_filter {
                band_zeropoints.push(BandZeropointPair {
                    filter: va.filter.clone(),
                    visit_a: va.label.clone(),
                    visit_b: vb.label.clone(),
                    matched_stars: matched_pairs,
                    calibration_stars: cal_stars,
                    calibrated: zp_reported.is_some(),
                    zp_ratio: zp_reported,
                    zp_ratio_err: zp_err_reported,
                });
            }
        }
    }

    new_sources.sort_by(|a, b| b.snr_in_appearing.total_cmp(&a.snr_in_appearing));

    // Deduplicate ALL cross-visit new sources across ALL N visits BEFORE capping `new_sources`
    // so pairwise combinations never prematurely evict distinct physical transients!
    struct SkyCluster {
        sum_u: [f64; 3],
        ra_rep: f64,
        dec_rep: f64,
        peak_snr: f32,
        same_filter_validated: bool,
        near_extended_host: bool,
    }
    let mut clusters: Vec<SkyCluster> = Vec::new();
    for ns in &new_sources {
        let uv = sky_to_unit_vec(ns.ra_deg, ns.dec_deg);
        let mut hit = None;
        for (ci, cl) in clusters.iter().enumerate() {
            if crate::registry::angular_sep_arcsec(ns.ra_deg, ns.dec_deg, cl.ra_rep, cl.dec_rep)
                <= 0.35
            {
                hit = Some(ci);
                break;
            }
        }
        if let Some(ci) = hit {
            let cl = &mut clusters[ci];
            cl.sum_u[0] += uv[0];
            cl.sum_u[1] += uv[1];
            cl.sum_u[2] += uv[2];
            if ns.snr_in_appearing > cl.peak_snr {
                cl.peak_snr = ns.snr_in_appearing;
            }
            cl.same_filter_validated |= ns.same_filter && ns.sensitivity_validated;
            cl.near_extended_host |= ns.near_extended_host;
        } else {
            clusters.push(SkyCluster {
                sum_u: uv,
                ra_rep: ns.ra_deg,
                dec_rep: ns.dec_deg,
                peak_snr: ns.snr_in_appearing,
                same_filter_validated: ns.same_filter && ns.sensitivity_validated,
                near_extended_host: ns.near_extended_host,
            });
        }
    }

    let mut multi_visit_sources: Vec<MultiVisitSourceLightCurve> =
        Vec::with_capacity(clusters.len());
    for cl in clusters {
        let mean_u = normalize3(cl.sum_u).unwrap_or_else(|| sky_to_unit_vec(cl.ra_rep, cl.dec_rep));
        let ra_mean = mean_u[1].atan2(mean_u[0]).to_degrees().rem_euclid(360.0);
        let dec_mean = mean_u[2].clamp(-1.0, 1.0).asin().to_degrees();
        let ra_deg = {
            let r = (ra_mean * 1e6).round() / 1e6;
            if r >= 360.0 {
                0.0
            } else {
                r
            }
        };
        let dec_deg = (dec_mean * 1e6).round() / 1e6;

        let mut observations = Vec::with_capacity(visits.len());
        let mut filters_set = BTreeSet::new();
        let mut n_det = 0usize;
        let mut n_abs = 0usize;
        let mut near_ext = cl.near_extended_host;
        let mut peak_snr = cl.peak_snr;

        for v in &visits {
            let inside = v.inside_footprint(ra_deg, dec_deg);
            let (sep, best_i, ext_hit) = v.nearest_star_and_host(ra_deg, dec_deg, cell_rad);
            near_ext |= ext_hit;
            if sep <= 0.35 {
                if let Some(si) = best_i {
                    let s = &v.catalog[si];
                    n_det += 1;
                    filters_set.insert(v.filter.clone());
                    if s.ref_snr > peak_snr {
                        peak_snr = s.ref_snr;
                    }
                    let ab_mag = if s.ref_flux_r25 > 0.0 && v.pixel_area_sr > 0.0 {
                        let f_jy = (s.ref_flux_r25 as f64) * v.pixel_area_sr * 1e6;
                        if f_jy > 0.0 && f_jy.is_finite() {
                            Some(
                                ((-2.5 * (f_jy / 3631.0).log10()) * 1000.0).round() as f32 / 1000.0,
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    observations.push(VisitBandObservation {
                        visit_label: v.label.clone(),
                        filter: v.filter.clone(),
                        mid_time_utc: v.mid_time_utc.clone(),
                        detected: true,
                        inside_footprint: true,
                        flux_r25: Some((s.ref_flux_r25 * 10.0).round() / 10.0),
                        snr: Some((s.ref_snr * 10.0).round() / 10.0),
                        ab_mag,
                        flux_limit_8sig: if v.sensitivity_flux_8sig > 0.0 {
                            Some((v.sensitivity_flux_8sig * 10.0).round() / 10.0)
                        } else {
                            None
                        },
                    });
                    continue;
                }
            }
            if inside {
                n_abs += 1;
            }
            observations.push(VisitBandObservation {
                visit_label: v.label.clone(),
                filter: v.filter.clone(),
                mid_time_utc: v.mid_time_utc.clone(),
                detected: false,
                inside_footprint: inside,
                flux_r25: None,
                snr: None,
                ab_mag: None,
                flux_limit_8sig: if v.sensitivity_flux_8sig > 0.0 {
                    Some((v.sensitivity_flux_8sig * 10.0).round() / 10.0)
                } else {
                    None
                },
            });
        }

        multi_visit_sources.push(MultiVisitSourceLightCurve {
            ra_deg,
            dec_deg,
            peak_snr: (peak_snr * 10.0).round() / 10.0,
            filters_detected: filters_set.into_iter().collect(),
            n_visits_detected: n_det,
            n_visits_absent_in_footprint: n_abs,
            same_filter_validated: cl.same_filter_validated,
            near_extended_host: near_ext,
            observations,
        });
    }
    multi_visit_sources.sort_by(|a, b| b.peak_snr.total_cmp(&a.peak_snr));

    let visit_summaries: Vec<VisitSummary> = visits
        .iter()
        .map(|v| VisitSummary {
            label: v.label.clone(),
            archive_path: v.path_str.clone(),
            filter: v.filter.clone(),
            detector: v.detector.clone(),
            mid_time_utc: v.mid_time_utc.clone(),
            star_count: v.catalog.len(),
            sensitivity_flux_8sig: (v.sensitivity_flux_8sig * 10.0).round() / 10.0,
        })
        .collect();

    brightenings.sort_by(|a, b| b.brightening_snr.total_cmp(&a.brightening_snr));
    let report = CrossVisitLinkReport {
        visit_archives: visits.iter().map(|v| v.path_str.clone()).collect(),
        matched_star_pairs: primary_matched_pairs,
        inter_visit_zp_ratio: primary_inter_zp,
        inter_visit_zp_err: primary_inter_zp_err,
        cross_visit_new_sources: new_sources,
        cross_visit_brightenings: brightenings,
        visits: visit_summaries,
        band_zeropoints,
        multi_visit_sources,
    };

    if let Some(p) = out_path {
        if let Some(par) = p.parent() {
            if !par.as_os_str().is_empty() {
                fs::create_dir_all(par)?;
            }
        }
        fs::write(
            p,
            serde_json::to_string_pretty(&report).map_err(io::Error::other)?,
        )?;
    }

    Ok(report)
}
