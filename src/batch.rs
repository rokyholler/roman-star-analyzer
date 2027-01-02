//! Citizen-science survey sector discovery and resumable multi-sector batch workflow.
//!
//! Eliminates manual STScI S3 URL hunting and shell glue by providing:
//! - `list_survey_sectors`: lists canonical Roman public survey sectors and compares against
//!   `inventory/community_inventory.json` to identify open/unscanned targets.
//! - `plan_contributor_batch`: selects open sectors, resolves real STScI S3 L2 `.asdf` exposure
//!   URLs, and writes a resumable `batch_plan.json`.
//! - `run_contributor_batch`: executes canonical `RCE3` ingestion with per-sector checkpoints
//!   (`--resume`) and automatic scratch cleanup.
//! - `export_contributor_batch`: sanitizes and exports completed sectors into
//!   `contributions/<sector>/<handle>/` and runs offline zero-trust batch policy verification.

use crate::archive::{ApertureChoice, RomanArchive, UNCAPPED_MAX_STARS};
use crate::claims::InFlightSectors;
use crate::share::{
    export_contribution_shard_with_options, is_valid_handle, verify_contribution_batch,
    BatchPolicy, CommunityInventory, ContributionBatchReport, DEFAULT_MIN_EPOCHS_PER_SECTOR,
    OFFICIAL_STSCI_PREFIX,
};
use crate::timeseries::{cleanup_archive_scratch, ingest_l2_series, IngestConfig, ReanalyzeConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Canonical target exposures per detector on NASA STScI S3 (Group 02 stared pointings):
/// - Bulge Fields 1–6 (`1054`): all 35 Group-02 exposures per detector/field (5 passes of 7).
/// - LMC (`1018`): 35 evenly spaced exposures for quick community passes; full scientific depth
///   has 216 Nov 17 exposures (`r0101801003001`, roll 153.4°) + 579 curated / 648 total Nov 29–30
///   exposures (`r0101802001001`, roll 166.2°), processed as separate visit archives and linked
///   by sky coordinates (never blindly merged across the 12.76° roll change!).
pub const GBTDS_F1_AVAILABLE_EPOCHS: usize = 35;
pub const LMC_1018_AVAILABLE_EPOCHS: usize = LMC_1018_NOV29_CURATED_EPOCHS;
pub const LMC_1018_NOV17_PREFIX: &str = "roman/public/1018/L2/r0101801003001";
pub const LMC_1018_NOV29_PREFIX: &str = "roman/public/1018/L2/r0101802001001";
pub const LMC_1018_NOV17_EPOCHS: usize = 216;
pub const LMC_1018_NOV29_CURATED_EPOCHS: usize = 579;
pub const LMC_1018_NOV29_EXTENDED_EPOCHS: usize = 648;
pub const DEFAULT_PASS_EPOCHS: usize = 7;

/// Definition of one canonical Roman public survey sector.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurveySectorSpec {
    pub sector_id: String,
    pub program_id: String,
    pub region_id: String,
    pub region_name: String,
    pub detector: String,
    pub filter: String,
    pub tile_gx: u32,
    pub tile_gy: u32,
    pub s3_prefix: String,
    #[serde(default)]
    pub available_epochs: usize,
}

/// Status of a survey sector cross-referenced against `inventory/community_inventory.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurveySectorStatus {
    pub sector_id: String,
    pub program_id: String,
    pub region_id: String,
    pub region_name: String,
    pub detector: String,
    pub filter: String,
    pub tile_gx: u32,
    pub tile_gy: u32,
    /// `"open"` (0 epochs), `"partial"` (0 < verified < available), or `"complete"` (all available epochs analyzed).
    pub status: String,
    pub verified_epochs: usize,
    pub available_epochs: usize,
    pub remaining_epochs: usize,
    pub remaining_passes_7ep: usize,
    /// Number of alignment-accepted epochs carrying verified `RCTD1` transient artifacts (`0` = missing asteroid/SN scan).
    #[serde(default)]
    pub transient_epochs: usize,
    /// True when all stellar epochs are scanned (`remaining_epochs == 0`) but `RCTD1` asteroid/supernova coverage is missing (`transient_epochs == 0`).
    #[serde(default)]
    pub needs_asteroid_refill: bool,
    /// Priority Level 1: active planet candidates still in the running (no evidence against them yet).
    #[serde(default)]
    pub planet_candidates: usize,
    /// Priority Level 2: unexplained dimming / variability signals not yet cataloged or understood.
    #[serde(default)]
    pub unexplained_signals: usize,
    /// Priority Level 3: dimming effects actively ruled out as a planet (kept for re-checking with more data).
    #[serde(default)]
    pub ruled_out_signals: usize,
    /// Numeric priority tier: `1` (active candidate), `2` (unexplained dimming), `3` (ruled-out review),
    /// `4` (open discovery), `5` (quiet infill), `9` (complete).
    #[serde(default)]
    pub priority_level: u8,
    /// `"p1_active_candidate"`, `"p2_unexplained_dimming"`, `"p3_ruled_out_review"`,
    /// `"open_discovery"`, `"infill"`, or `"complete"`.
    #[serde(default)]
    pub priority: String,
    pub contributors: Vec<String>,
    pub trust_tier: Option<String>,
}

/// Summary report returned by `sectors`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectorsListReport {
    pub inventory_path: String,
    pub total_sectors: usize,
    pub verified_sectors: usize,
    pub partial_sectors: usize,
    pub complete_sectors: usize,
    pub open_sectors: usize,
    /// Complete sectors lacking `RCTD1` asteroid/supernova transient coverage (queued for repeat refill).
    #[serde(default)]
    pub refill_sectors: usize,
    pub sectors_needing_work: usize,
    /// True when 0 open, 0 partial, and 0 missing-`RCTD1` refill sectors remain (network is à jour with Roman data!).
    #[serde(default)]
    pub network_up_to_date: bool,
    /// Number of incomplete Priority 1 sectors (active planet candidates still in the running).
    #[serde(default)]
    pub priority_followup_sectors: usize,
    /// Number of incomplete Priority 2 sectors (unexplained dimming / variability signals).
    #[serde(default)]
    pub priority_p2_unexplained_sectors: usize,
    /// Number of incomplete Priority 3 sectors (actively ruled-out dimming effects queued for verification).
    #[serde(default)]
    pub priority_p3_ruled_out_sectors: usize,
    pub verified_epochs_total: usize,
    pub available_epochs_total: usize,
    pub remaining_epochs_total: usize,
    pub remaining_passes_7ep_total: usize,
    pub epoch_coverage_pct: f64,
    pub recommended_min_batch: usize,
    pub sectors: Vec<SurveySectorStatus>,
}

/// One sector task inside a resumable `BatchPlan`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSectorTask {
    pub sector_id: String,
    pub program_id: String,
    pub region_id: String,
    pub detector: String,
    pub filter: String,
    pub tile_gx: u32,
    pub tile_gy: u32,
    pub urls: Vec<String>,
    pub status: String,
    #[serde(default)]
    pub epochs_ingested: usize,
    /// Optional existing verified/local archive to append new epochs onto during an infill pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_archive: Option<String>,
    /// Number of alignment-accepted epochs already in `seed_archive` prior to this pass.
    #[serde(default)]
    pub seed_epochs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Resumable contributor batch plan JSON (`batch_plan.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPlan {
    pub schema_version: u32,
    pub work_dir: String,
    pub epochs_per_sector: usize,
    pub open_sectors_at_plan_time: usize,
    /// Number of sectors requested by the user (`--count`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_count: Option<usize>,
    /// Recommended shorter `--count` when fewer open/partial/refill sectors remain than requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_count: Option<usize>,
    /// True when the community network is already up to date (à jour) with all released Roman datasets.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network_up_to_date: bool,
    /// True when the user explicitly overrode the à jour warning via `--allow-repeat`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_repeat: bool,
    /// Human-readable advisory (short-scan recommendation or à jour repeat-scan notice).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisory: Option<String>,
    pub tasks: Vec<BatchSectorTask>,
}

/// Summary returned by `batch run`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchRunReport {
    pub plan_path: String,
    pub completed: usize,
    pub skipped_already_done: usize,
    pub failed: usize,
    pub scratch_bytes_freed: u64,
}

/// Summary returned by `batch export`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchExportReport {
    pub contributor: String,
    pub out_root: String,
    pub exported_shards: Vec<String>,
    pub offline_policy_report: ContributionBatchReport,
}

/// Returns the deterministic catalog of canonical Roman Open Universe public survey sectors:
/// - Program 1054: Galactic Bulge Time Domain Survey Fields 1–6 (`gbtds_f1_wfi01`..`gbtds_f6_wfi18`, 108 sectors × 35 epochs)
/// - Program 1018: Large Magellanic Cloud (`lmc_1018_wfi01`..`wfi18`, 18 sectors × 35 target epochs across 21.2h)
pub fn canonical_survey_sectors(program_filter: Option<&str>) -> Vec<SurveySectorSpec> {
    let mut specs = Vec::with_capacity(126);
    // Keep Field 1 + LMC first in order, followed by Bulge Fields 2–6.
    for det_num in 1..=18u32 {
        let det = format!("wfi{det_num:02}");
        if program_filter.is_none() || program_filter == Some("1054") {
            specs.push(SurveySectorSpec {
                sector_id: format!("gbtds_f1_{det}"),
                program_id: "1054".to_string(),
                region_id: "milky-way-heart".to_string(),
                region_name: "The heart of the Milky Way".to_string(),
                detector: det.to_ascii_uppercase(),
                filter: "F146".to_string(),
                tile_gx: 10,
                tile_gy: 17,
                // Group 02 stared Galactic Bulge time-series field (NOT Group 01 wide mosaic slews!)
                s3_prefix: "roman/public/1054/L2/r0105402002001".to_string(),
                available_epochs: GBTDS_F1_AVAILABLE_EPOCHS,
            });
        }
        if program_filter.is_none() || program_filter == Some("1018") {
            specs.push(SurveySectorSpec {
                sector_id: format!("lmc_1018_{det}"),
                program_id: "1018".to_string(),
                region_id: "lmc".to_string(),
                region_name: "Large Magellanic Cloud".to_string(),
                detector: det.to_ascii_uppercase(),
                filter: "F146".to_string(),
                tile_gx: 15,
                tile_gy: 16,
                // Group 02 stared 21h LMC time-series field (NOT Group 01 mosaic slews!)
                s3_prefix: "roman/public/1018/L2/r0101802001001".to_string(),
                available_epochs: LMC_1018_AVAILABLE_EPOCHS,
            });
        }
    }
    if program_filter.is_none() || program_filter == Some("1054") {
        for field_num in 2..=6u32 {
            for det_num in 1..=18u32 {
                let det = format!("wfi{det_num:02}");
                specs.push(SurveySectorSpec {
                    sector_id: format!("gbtds_f{field_num}_{det}"),
                    program_id: "1054".to_string(),
                    region_id: "milky-way-heart".to_string(),
                    region_name: "The heart of the Milky Way".to_string(),
                    detector: det.to_ascii_uppercase(),
                    filter: "F146".to_string(),
                    tile_gx: 10,
                    tile_gy: 17,
                    s3_prefix: "roman/public/1054/L2/r0105402002001".to_string(),
                    available_epochs: GBTDS_F1_AVAILABLE_EPOCHS,
                });
            }
        }
    }
    specs
}

/// Opt-in extended public Roman survey sector catalogs outside the core 126 Milky Way + LMC
/// community survey:
/// - `"1018_nov17"`: Program 1018 LMC Nov 17 visit (`r0101801003001`, 216 epochs, 12.76° roll
///   offset from Nov 29–30; processed as separate visit archives and linked by `link-visits`).
/// - `"1055"`: Globular Cluster M13 (`roman/public/1055/L2/`).
/// - `"1043"`: Open Cluster NGC 6811 (`roman/public/1043/L2/`).
pub fn extended_program_sectors(program_id: &str) -> Vec<SurveySectorSpec> {
    let mut specs = Vec::new();
    match program_id {
        "1018_nov17" => {
            for det_num in 1..=18u32 {
                let det = format!("wfi{det_num:02}");
                specs.push(SurveySectorSpec {
                    sector_id: format!("lmc_1018_nov17_{det}"),
                    program_id: "1018".to_string(),
                    region_id: "lmc".to_string(),
                    region_name: "Large Magellanic Cloud (Nov 17)".to_string(),
                    detector: det.to_ascii_uppercase(),
                    filter: "F146".to_string(),
                    tile_gx: 15,
                    tile_gy: 16,
                    s3_prefix: LMC_1018_NOV17_PREFIX.to_string(),
                    available_epochs: LMC_1018_NOV17_EPOCHS,
                });
            }
        }
        "1055" => {
            for det_num in 1..=18u32 {
                let det = format!("wfi{det_num:02}");
                specs.push(SurveySectorSpec {
                    sector_id: format!("m13_1055_{det}"),
                    program_id: "1055".to_string(),
                    region_id: "m13-cluster".to_string(),
                    region_name: "Globular Cluster M13".to_string(),
                    detector: det.to_ascii_uppercase(),
                    filter: "F146".to_string(),
                    tile_gx: 6,
                    tile_gy: 8,
                    s3_prefix: "roman/public/1055/L2/".to_string(),
                    available_epochs: 12,
                });
            }
        }
        "1043" => {
            for det_num in 1..=18u32 {
                let det = format!("wfi{det_num:02}");
                specs.push(SurveySectorSpec {
                    sector_id: format!("ngc6811_1043_{det}"),
                    program_id: "1043".to_string(),
                    region_id: "ngc6811-cluster".to_string(),
                    region_name: "Open Cluster NGC 6811".to_string(),
                    detector: det.to_ascii_uppercase(),
                    filter: "F146".to_string(),
                    tile_gx: 12,
                    tile_gy: 6,
                    s3_prefix: "roman/public/1043/L2/".to_string(),
                    available_epochs: 12,
                });
            }
        }
        _ => {}
    }
    specs
}

/// Resolves the active community inventory path when the user did not specify `--inventory`
/// explicitly: automatically prefers the gitignored `out/community_inventory_cache.json`
/// written by `sync-inventory` whenever it is newer than the committed `inventory/community_inventory.json`.
pub fn resolve_default_inventory_path() -> PathBuf {
    let committed = PathBuf::from("inventory/community_inventory.json");
    let cached = PathBuf::from("out/community_inventory_cache.json");
    if !cached.exists() {
        return committed;
    }
    if !committed.exists() {
        return cached;
    }
    let read_ts = |p: &Path| -> String {
        fs::read(p)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("updatedAt")?.as_str().map(|s| s.to_string()))
            .unwrap_or_default()
    };
    let ts_cached = read_ts(&cached);
    let ts_committed = read_ts(&committed);
    if !ts_cached.is_empty() && !ts_committed.is_empty() {
        return if ts_cached >= ts_committed {
            cached
        } else {
            committed
        };
    }
    if !ts_cached.is_empty() {
        return cached;
    }
    if !ts_committed.is_empty() {
        return committed;
    }
    let m_cached = fs::metadata(&cached).and_then(|m| m.modified()).ok();
    let m_committed = fs::metadata(&committed).and_then(|m| m.modified()).ok();
    if m_cached >= m_committed {
        cached
    } else {
        committed
    }
}

/// Returns true ONLY if `s3_key` belongs to the exact stared multi-epoch pointing for `spec`
/// (filtering out Group 01 mosaic slews AND non-Field-1 sub-pointings in Program 1054!).
pub fn matches_sector_pointing(spec: &SurveySectorSpec, s3_key: &str) -> bool {
    if !s3_key.starts_with(&spec.s3_prefix) {
        return false;
    }
    let low = s3_key.to_ascii_lowercase();
    let det_pat = format!("_{}_", spec.detector.to_ascii_lowercase());
    let filt_pat = format!("_{}_", spec.filter.to_ascii_lowercase());
    if !(low.contains(&det_pat) && low.contains(&filt_pat) && low.ends_with("_cal.asdf")) {
        return false;
    }
    if spec.program_id == "1054" {
        // Program 1054 Group 02 interleaves 6 distinct Galactic Bulge fields in 6-visit cycles
        // across passes 002 & 003 (35 exposures per field, each within ~0.40" pointing accuracy):
        // Field k (1..=6) uses visits where `visit_num % 6 == (k % 6)` (e.g. Field 1: 001, 007, 013, 019, 025).
        let field_num: u32 = spec
            .sector_id
            .strip_prefix("gbtds_f")
            .and_then(|rest| rest.split('_').next())
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|&k| (1..=6).contains(&k))
            .unwrap_or(1);
        let fname = s3_key.rsplit('/').next().unwrap_or("");
        let stem = fname.split('_').next().unwrap_or("");
        if stem.len() != 20 || !stem.starts_with("r0105402002001") {
            return false;
        }
        let pass = &stem[14..17];
        let Ok(visit_num) = stem[17..20].parse::<u32>() else {
            return false;
        };
        let valid_pass = matches!(pass, "002" | "003");
        let valid_visit = visit_num >= 1 && (visit_num % 6) == (field_num % 6);
        return valid_pass && valid_visit;
    }
    true
}

/// Lists canonical survey sectors and cross-references against `inventory_path` to identify
/// which sectors are open (0 epochs), partial (more passes available), or complete.
pub fn list_survey_sectors(
    inventory_path: &Path,
    only_open: bool,
    program_filter: Option<&str>,
) -> io::Result<SectorsListReport> {
    list_survey_sectors_filtered(inventory_path, only_open, false, program_filter)
}

/// Extended sector listing supporting both `--open` (0 epochs) and `--incomplete` (open + partial).
pub fn list_survey_sectors_filtered(
    inventory_path: &Path,
    only_open: bool,
    only_incomplete: bool,
    program_filter: Option<&str>,
) -> io::Result<SectorsListReport> {
    let inv: Option<CommunityInventory> = if inventory_path.exists() {
        let bytes = fs::read(inventory_path)?;
        let parsed: CommunityInventory = serde_json::from_slice(&bytes).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Malformed community inventory '{}': {e}",
                    inventory_path.display()
                ),
            )
        })?;
        Some(parsed)
    } else {
        None
    };

    let mut verified_by_id = BTreeMap::new();
    let mut verified_by_region_det = BTreeMap::new();
    let mut candidates_by_sector_id: BTreeMap<String, usize> = BTreeMap::new();
    if let Some(i) = inv {
        for d in &i.discoveries {
            if d.tier == "planet_candidate" || d.tier == "confirmed_planet" {
                let canonical_id = d
                    .sector_id
                    .strip_suffix("_21h")
                    .unwrap_or(&d.sector_id)
                    .to_string();
                *candidates_by_sector_id.entry(canonical_id).or_insert(0) += 1;
            }
        }
        for s in i.sectors {
            if let Some(ref det) = s.detector {
                verified_by_region_det
                    .insert((s.region_id.clone(), det.to_ascii_uppercase()), s.clone());
            }
            verified_by_id.insert(s.sector_id.clone(), s);
        }
    }

    let all_specs = match program_filter {
        Some(p @ ("1018_nov17" | "1055" | "1043")) => extended_program_sectors(p),
        _ => canonical_survey_sectors(program_filter),
    };
    let mut rows = Vec::with_capacity(all_specs.len());
    let mut verified_count = 0usize;
    let mut partial_count = 0usize;
    let mut complete_count = 0usize;
    let mut open_count = 0usize;
    let mut refill_sectors = 0usize;
    let mut priority_followup_sectors = 0usize;
    let mut priority_p2_unexplained_sectors = 0usize;
    let mut priority_p3_ruled_out_sectors = 0usize;
    let mut verified_epochs_total = 0usize;
    let mut available_epochs_total = 0usize;
    let mut remaining_epochs_total = 0usize;
    let mut remaining_passes_7ep_total = 0usize;

    // Optional live P1/P2/P3 inspection from local `shard_path` proof packets when inventory lacks
    // explicit P2/P3 counts (backward-compatible with older community_inventory.json!).
    let read_local_p123 =
        |shard_path: &str, catalog_digest: &str| -> Option<(usize, usize, usize)> {
            let dir = Path::new(shard_path);
            let pp_bytes = fs::read(dir.join("analysis").join("proof_packets.json")).ok()?;
            let packets: Vec<crate::timeseries::ProofPacket> =
                serde_json::from_slice(&pp_bytes).ok()?;
            let reg = fs::read(dir.join("analysis").join("candidate_registry.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<crate::registry::CandidateRegistry>(&b).ok())
                .filter(|r| catalog_digest.is_empty() || r.catalog_digest == catalog_digest);
            Some(crate::share::classify_sector_priority_counts(
                &packets,
                reg.as_ref(),
            ))
        };

    for spec in all_specs {
        // Only fall back to `(region, detector)` for Program 1018 (LMC legacy `*_21h` names);
        // Program 1054 has 6 distinct Bulge fields sharing `(milky-way-heart, detector)`!
        let matched = verified_by_id.get(&spec.sector_id).or_else(|| {
            if spec.program_id == "1018" {
                verified_by_region_det.get(&(spec.region_id.clone(), spec.detector.clone()))
            } else {
                None
            }
        });
        let avail = spec.available_epochs;
        available_epochs_total += avail;
        let disc_p1 = candidates_by_sector_id
            .get(&spec.sector_id)
            .copied()
            .unwrap_or(0);
        if let Some(sec) = matched {
            let v_ep = sec.epochs_count;
            let rem = avail.saturating_sub(v_ep);
            let rem_passes = rem.div_ceil(DEFAULT_PASS_EPOCHS);
            verified_count += 1;
            verified_epochs_total += v_ep;
            remaining_epochs_total += rem;
            remaining_passes_7ep_total += rem_passes;
            let (p1, p2, p3) = if sec.p1_active_candidates > 0
                || sec.p2_unexplained_signals > 0
                || sec.p3_ruled_out_signals > 0
            {
                (
                    sec.p1_active_candidates.max(disc_p1),
                    sec.p2_unexplained_signals,
                    sec.p3_ruled_out_signals,
                )
            } else if let Some((lp1, lp2, lp3)) =
                read_local_p123(&sec.shard_path, &sec.catalog_digest)
            {
                (lp1.max(disc_p1), lp2, lp3)
            } else {
                (disc_p1, 0, 0)
            };
            let status = if rem == 0 {
                complete_count += 1;
                "complete"
            } else {
                partial_count += 1;
                "partial"
            };
            let t_ep = sec.transient_epochs_count;
            let needs_asteroid_refill = rem == 0 && t_ep == 0;
            if needs_asteroid_refill {
                refill_sectors += 1;
            }
            let (priority_level, priority) = if rem == 0 {
                if needs_asteroid_refill {
                    (6u8, "asteroid_refill")
                } else {
                    (9u8, "complete")
                }
            } else if p1 > 0 {
                priority_followup_sectors += 1;
                (1u8, "p1_active_candidate")
            } else if p2 > 0 {
                priority_p2_unexplained_sectors += 1;
                (2u8, "p2_unexplained_dimming")
            } else if p3 > 0 {
                priority_p3_ruled_out_sectors += 1;
                (3u8, "p3_ruled_out_review")
            } else {
                (5u8, "infill")
            };
            let include = !only_open && (!only_incomplete || rem > 0 || needs_asteroid_refill);
            if include {
                rows.push(SurveySectorStatus {
                    sector_id: spec.sector_id,
                    program_id: spec.program_id,
                    region_id: spec.region_id,
                    region_name: spec.region_name,
                    detector: spec.detector,
                    filter: spec.filter,
                    tile_gx: spec.tile_gx,
                    tile_gy: spec.tile_gy,
                    status: status.to_string(),
                    verified_epochs: v_ep,
                    available_epochs: avail,
                    remaining_epochs: rem,
                    remaining_passes_7ep: rem_passes,
                    transient_epochs: t_ep,
                    needs_asteroid_refill,
                    planet_candidates: p1,
                    unexplained_signals: p2,
                    ruled_out_signals: p3,
                    priority_level,
                    priority: priority.to_string(),
                    contributors: sec.contributors.clone(),
                    trust_tier: Some(sec.trust_tier.clone()),
                });
            }
        } else {
            open_count += 1;
            let rem_passes = avail.div_ceil(DEFAULT_PASS_EPOCHS);
            remaining_epochs_total += avail;
            remaining_passes_7ep_total += rem_passes;
            rows.push(SurveySectorStatus {
                sector_id: spec.sector_id,
                program_id: spec.program_id,
                region_id: spec.region_id,
                region_name: spec.region_name,
                detector: spec.detector,
                filter: spec.filter,
                tile_gx: spec.tile_gx,
                tile_gy: spec.tile_gy,
                status: "open".to_string(),
                verified_epochs: 0,
                available_epochs: avail,
                remaining_epochs: avail,
                remaining_passes_7ep: rem_passes,
                transient_epochs: 0,
                needs_asteroid_refill: false,
                planet_candidates: disc_p1,
                unexplained_signals: 0,
                ruled_out_signals: 0,
                priority_level: 4,
                priority: "open_discovery".to_string(),
                contributors: Vec::new(),
                trust_tier: None,
            });
        }
    }

    // Always compute `recommended_min_batch` from the GLOBAL unfiltered open sector count
    // so program-filtered views match CI's global PR batch policy!
    let global_open_count = if program_filter.is_some() {
        canonical_survey_sectors(None)
            .into_iter()
            .filter(|spec| {
                !verified_by_id.contains_key(&spec.sector_id)
                    && !(spec.program_id == "1018"
                        && verified_by_region_det
                            .contains_key(&(spec.region_id.clone(), spec.detector.clone())))
            })
            .count()
    } else {
        open_count
    };

    let policy = BatchPolicy {
        open_sectors: Some(global_open_count),
        ..Default::default()
    };
    let epoch_coverage_pct = if available_epochs_total > 0 {
        let covered = available_epochs_total.saturating_sub(remaining_epochs_total);
        ((covered as f64 / available_epochs_total as f64) * 10000.0).round() / 100.0
    } else {
        0.0
    };

    let sectors_needing_work = open_count + partial_count + refill_sectors;
    Ok(SectorsListReport {
        inventory_path: inventory_path.display().to_string(),
        total_sectors: verified_count + open_count,
        verified_sectors: verified_count,
        partial_sectors: partial_count,
        complete_sectors: complete_count,
        open_sectors: open_count,
        refill_sectors,
        sectors_needing_work,
        network_up_to_date: sectors_needing_work == 0,
        priority_followup_sectors,
        priority_p2_unexplained_sectors,
        priority_p3_ruled_out_sectors,
        verified_epochs_total,
        available_epochs_total,
        remaining_epochs_total,
        remaining_passes_7ep_total,
        epoch_coverage_pct,
        recommended_min_batch: policy.required_min_sectors(),
        sectors: rows,
    })
}

/// Lists `.asdf` object keys for a given Roman S3 prefix (`roman/public/<prog>/L2/`) via S3 XML API.
pub fn fetch_stsci_s3_keys(s3_prefix: &str, max_pages: usize) -> io::Result<Vec<String>> {
    let mut keys = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..max_pages.max(1) {
        let mut url = format!(
            "https://stpubdata.s3.amazonaws.com/?list-type=2&prefix={s3_prefix}&max-keys=1000"
        );
        if let Some(ref t) = token {
            let enc = t
                .replace('%', "%25")
                .replace('+', "%2B")
                .replace('/', "%2F")
                .replace('=', "%3D");
            url.push_str("&continuation-token=");
            url.push_str(&enc);
        }
        let out = Command::new("curl")
            .args(["-fsSL", "--max-time", "20", &url])
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "Failed to list STScI S3 prefix '{s3_prefix}': {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let xml = String::from_utf8_lossy(&out.stdout);
        let mut rest = xml.as_ref();
        while let Some(s) = rest.find("<Key>") {
            let after = &rest[s + 5..];
            if let Some(e) = after.find("</Key>") {
                let k = &after[..e];
                if k.ends_with(".asdf") {
                    keys.push(k.to_string());
                }
                rest = &after[e + 6..];
            } else {
                break;
            }
        }
        token = xml
            .find("<NextContinuationToken>")
            .and_then(|s| {
                let after = &xml[s + 23..];
                after.find("</NextContinuationToken>").map(|e| {
                    after[..e]
                        .replace("&amp;", "&")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">")
                })
            })
            .filter(|t| !t.is_empty());
        if token.is_none() {
            break;
        }
    }
    keys.sort();
    keys.dedup();
    Ok(keys)
}

/// Extracts the Roman visit stem (everything before `_<exp>_wfi...`) so back-to-back dithered
/// exposures taken ~1.2 min apart inside the same visit can be grouped cleanly.
fn visit_stem_of(key_or_obs: &str) -> &str {
    let fname = key_or_obs.rsplit('/').next().unwrap_or(key_or_obs);
    fname.split('_').next().unwrap_or(fname)
}

/// Gap-first exposure selector: prefers covering **unvisited visits (empty time gaps)** first
/// (1 exposure per distinct visit, evenly spaced), then adds extra dithered confirmations across
/// already-visited visits once all unique visits have been sampled.
pub fn select_gap_first_urls(
    keys: &[String],
    existing_obs_ids: &BTreeSet<String>,
    n: usize,
) -> Vec<String> {
    if keys.is_empty() || n == 0 {
        return Vec::new();
    }
    let existing_visits: BTreeSet<&str> = existing_obs_ids
        .iter()
        .map(|oid| visit_stem_of(oid))
        .collect();

    let mut unvisited_first: BTreeMap<&str, String> = BTreeMap::new();
    let mut extra_dithers: Vec<String> = Vec::new();
    let mut sorted = keys.to_vec();
    sorted.sort();
    sorted.dedup();

    for k in &sorted {
        let vst = visit_stem_of(k);
        if !existing_visits.contains(vst) && !unvisited_first.contains_key(vst) {
            unvisited_first.insert(vst, k.clone());
        } else {
            extra_dithers.push(k.clone());
        }
    }

    let unvisited_reps: Vec<String> = unvisited_first.into_values().collect();
    if unvisited_reps.len() >= n {
        return select_spaced_urls(&unvisited_reps, n);
    }

    // Take ALL unvisited visit representatives first, then evenly fill remaining slots with extra dithers!
    let mut chosen_keys = unvisited_reps;
    let rem = n.saturating_sub(chosen_keys.len());
    if rem > 0 && !extra_dithers.is_empty() {
        let extra_urls = select_spaced_urls(&extra_dithers, rem);
        for u in extra_urls {
            if let Some(k) = u.strip_prefix("https://stpubdata.s3.amazonaws.com/") {
                chosen_keys.push(k.to_string());
            }
        }
    }
    chosen_keys.sort();
    chosen_keys.dedup();
    chosen_keys
        .into_iter()
        .map(|k| format!("https://stpubdata.s3.amazonaws.com/{k}"))
        .collect()
}

/// Selects up to `limit` evenly spaced URLs from a sorted slice to maximize temporal baseline.
pub fn select_spaced_urls(keys: &[String], limit: usize) -> Vec<String> {
    if keys.is_empty() || limit == 0 {
        return Vec::new();
    }
    if keys.len() <= limit {
        return keys
            .iter()
            .map(|k| format!("https://stpubdata.s3.amazonaws.com/{k}"))
            .collect();
    }
    let mut selected = Vec::with_capacity(limit);
    let mut used = BTreeSet::new();
    for i in 0..limit {
        let idx = if limit == 1 {
            0
        } else {
            (i * (keys.len() - 1)) / (limit - 1)
        };
        if used.insert(idx) {
            selected.push(format!("https://stpubdata.s3.amazonaws.com/{}", keys[idx]));
        }
    }
    selected
}

/// Finds the deepest valid existing archive for `spec` (checking `work_dir/<sector_id>` and
/// `contributions/<sector_id>/*/`) whose master pointing matches `matches_sector_pointing(spec, ...)`.
/// Returns `(seed_path, accepted_epochs, existing_obs_ids)` so infill passes append ONLY unscanned
/// exposures without duplicating work or mixing incompatible pointing sequences.
fn find_compatible_seed_archive(
    spec: &SurveySectorSpec,
    work_dir: &Path,
    inventory_path: &Path,
) -> Option<(PathBuf, usize, BTreeSet<String>)> {
    let mut candidates = Vec::new();
    let local_work = work_dir.join(&spec.sector_id);
    if local_work.join("manifest.json").is_file() {
        candidates.push(local_work);
    }
    let contrib_root = match inventory_path.parent() {
        Some(p)
            if matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("inventory") | Some("out")
            ) =>
        {
            p.parent()
                .filter(|gp| !gp.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join("contributions")
        }
        Some(p) if !p.as_os_str().is_empty() => p.join("contributions"),
        _ => PathBuf::from("contributions"),
    };
    let mut contrib_dirs = vec![contrib_root.join(&spec.sector_id)];
    if spec.program_id == "1018" {
        contrib_dirs.push(contrib_root.join(format!("{}_21h", spec.sector_id)));
    }
    for contrib_sec_dir in contrib_dirs {
        if let Ok(rd) = fs::read_dir(&contrib_sec_dir) {
            let mut subdirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            subdirs.sort();
            for p in subdirs {
                if p.join("manifest.json").is_file() {
                    candidates.push(p);
                }
            }
        }
    }

    let mut best: Option<(PathBuf, usize, BTreeSet<String>)> = None;
    for dir in candidates {
        let m: crate::archive::ArchiveManifest = if crate::blob::is_thin_shard(&dir) {
            let Ok(m_bytes) = fs::read(dir.join("manifest.json")) else {
                continue;
            };
            let Ok(m) = serde_json::from_slice::<crate::archive::ArchiveManifest>(&m_bytes) else {
                continue;
            };
            let Ok(br) = crate::blob::load_blob_ref(&dir) else {
                continue;
            };
            if br.snapshot_digest != m.snapshot_digest || br.catalog_digest != m.catalog_digest {
                continue;
            }
            m
        } else {
            let Ok(arc) = RomanArchive::open_existing(&dir) else {
                continue;
            };
            let Ok(val) = arc.validate() else {
                continue;
            };
            if !val.valid {
                continue;
            }
            let Ok(m) = arc.load_manifest() else {
                continue;
            };
            m
        };
        let master_compatible = m
            .epochs
            .iter()
            .find(|e| e.obs_id == m.master_obs_id && e.alignment_accepted)
            .and_then(|e| {
                e.source_uri
                    .strip_prefix("https://stpubdata.s3.amazonaws.com/")
            })
            .is_some_and(|k| matches_sector_pointing(spec, k));
        if !master_compatible {
            continue;
        }
        let accepted_ids: BTreeSet<String> = m
            .epochs
            .iter()
            .filter(|e| e.alignment_accepted)
            .map(|e| e.obs_id.clone())
            .collect();
        let n_acc = accepted_ids.len();
        if n_acc == 0 {
            continue;
        }
        if best.as_ref().is_none_or(|b| n_acc > b.1) {
            best = Some((dir, n_acc, accepted_ids));
        }
    }
    best
}

/// Where a work archive that no longer matches its plan is kept until its replacement is complete.
fn replaced_archive_dir(arc_dir: &Path) -> PathBuf {
    let name = arc_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive");
    arc_dir.with_file_name(format!(".{name}.replaced"))
}

/// Puts an archive back that was set aside for a replacement that did not work out.
fn restore_replaced_archive(arc_dir: &Path, replaced_dir: &Path) {
    if replaced_dir.exists() {
        let _ = fs::remove_dir_all(arc_dir);
        let _ = fs::rename(replaced_dir, arc_dir);
    }
}

/// Moves `arc_dir` to `replaced_dir`. When an earlier run already left an archive there and was
/// interrupted, the one with more exposures is kept.
fn set_aside_archive(arc_dir: &Path, replaced_dir: &Path) -> io::Result<()> {
    let epochs = |dir: &Path| {
        RomanArchive::open_existing(dir)
            .and_then(|a| a.load_manifest())
            .map(|m| m.epochs.len())
            .unwrap_or(0)
    };
    if replaced_dir.exists() {
        if epochs(replaced_dir) > epochs(arc_dir) {
            return fs::remove_dir_all(arc_dir);
        }
        fs::remove_dir_all(replaced_dir)?;
    }
    fs::rename(arc_dir, replaced_dir)
}

/// Copies a verified/local seed archive cleanly into `dst_dir` for an infill pass, omitting
/// `verification.json`, `contribution.json`, and derived `analysis/` artifacts so the deepened
/// archive gets freshly reanalyzed and never carries over stale receipts.
fn copy_seed_archive_clean(seed_dir: &Path, dst_dir: &Path) -> io::Result<()> {
    let hydrated_seed = if crate::blob::is_thin_shard(seed_dir) {
        crate::blob::hydrate_shard_to_cache(seed_dir, Path::new("out/blob_cache"), true)?
    } else {
        seed_dir.to_path_buf()
    };
    let seed_dir = hydrated_seed.as_path();
    // A missing seed must be an error: comparing two failed lookups would count as "same path".
    let seed_real = fs::canonicalize(seed_dir)?;
    if fs::canonicalize(dst_dir).is_ok_and(|dst_real| dst_real == seed_real) {
        return Ok(());
    }
    if dst_dir.exists() {
        fs::remove_dir_all(dst_dir)?;
    }
    fs::create_dir_all(dst_dir.join("epochs"))?;
    fs::copy(seed_dir.join("catalog.rcc1"), dst_dir.join("catalog.rcc1"))?;
    fs::copy(
        seed_dir.join("manifest.json"),
        dst_dir.join("manifest.json"),
    )?;
    if let Ok(rd) = fs::read_dir(seed_dir.join("epochs")) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(name) = p.file_name() {
                    fs::copy(&p, dst_dir.join("epochs").join(name))?;
                }
            }
        }
    }
    let src_stamps = seed_dir.join("stamps");
    if src_stamps.is_dir() {
        fs::create_dir_all(dst_dir.join("stamps"))?;
        if let Ok(rd) = fs::read_dir(&src_stamps) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() {
                    if let Some(name) = p.file_name() {
                        fs::copy(&p, dst_dir.join("stamps").join(name))?;
                    }
                }
            }
        }
    }
    let src_transients = seed_dir.join("transients");
    if let Ok(tmd) = fs::symlink_metadata(&src_transients) {
        if !tmd.file_type().is_symlink() && tmd.is_dir() {
            fs::create_dir_all(dst_dir.join("transients"))?;
            if let Ok(rd) = fs::read_dir(&src_transients) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if let Ok(md) = fs::symlink_metadata(&p) {
                        if !md.file_type().is_symlink() && md.is_file() {
                            if let Some(name) = p.file_name() {
                                fs::copy(&p, dst_dir.join("transients").join(name))?;
                            }
                        }
                    }
                }
            }
        }
    }
    // Preserve local reference caches when seeding from an unstripped local archive so
    // split `--deepen` runs don't even have to re-download the master/bootstrap frames.
    for cache_name in ["_master_dia.rcm1.lz4", "_ref_diff.rcr1.lz4"] {
        let src_cache = seed_dir.join(cache_name);
        if let Ok(md) = fs::symlink_metadata(&src_cache) {
            if !md.file_type().is_symlink() && md.is_file() {
                let _ = fs::copy(&src_cache, dst_dir.join(cache_name));
            }
        }
    }
    let src_boot = seed_dir.join(".ref_bootstrap");
    if let Ok(md) = fs::symlink_metadata(&src_boot) {
        if !md.file_type().is_symlink() && md.is_dir() {
            let _ = fs::create_dir_all(dst_dir.join(".ref_bootstrap"));
            if let Ok(rd) = fs::read_dir(&src_boot) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if let Ok(fmd) = fs::symlink_metadata(&p) {
                        if !fmd.file_type().is_symlink() && fmd.is_file() {
                            if let Some(name) = p.file_name() {
                                let _ = fs::copy(&p, dst_dir.join(".ref_bootstrap").join(name));
                            }
                        }
                    }
                }
            }
        }
    }
    let src_cand_stamps = seed_dir.join("analysis").join("candidate_stamps.json");
    if src_cand_stamps.is_file() {
        fs::create_dir_all(dst_dir.join("analysis"))?;
        fs::copy(
            &src_cand_stamps,
            dst_dir.join("analysis").join("candidate_stamps.json"),
        )?;
    }
    let src_reg = seed_dir.join("analysis").join("candidate_registry.json");
    if src_reg.is_file() {
        fs::create_dir_all(dst_dir.join("analysis"))?;
        fs::copy(
            &src_reg,
            dst_dir.join("analysis").join("candidate_registry.json"),
        )?;
    }
    Ok(())
}

/// Plans a resumable multi-sector contributor batch from open survey sectors (and automatically
/// continues with partial-sector infill passes when fewer than `count` open sectors remain).
pub fn plan_contributor_batch(
    inventory_path: &Path,
    out_plan_path: &Path,
    work_dir: &Path,
    count: usize,
    epochs_per_sector: usize,
    program_filter: Option<&str>,
    preloaded_keys: Option<&BTreeMap<String, Vec<String>>>,
) -> io::Result<BatchPlan> {
    plan_contributor_batch_with_options(
        inventory_path,
        out_plan_path,
        work_dir,
        count,
        epochs_per_sector,
        program_filter,
        false,
        preloaded_keys,
    )
}

/// Extended batch planner supporting `--deepen` multi-pass infill on partial sectors.
/// Automatically prioritizes incomplete sectors hosting planet candidates (`candidate_followup`) first!
#[allow(clippy::too_many_arguments)]
pub fn plan_contributor_batch_with_options(
    inventory_path: &Path,
    out_plan_path: &Path,
    work_dir: &Path,
    count: usize,
    epochs_per_sector: usize,
    program_filter: Option<&str>,
    deepen: bool,
    preloaded_keys: Option<&BTreeMap<String, Vec<String>>>,
) -> io::Result<BatchPlan> {
    plan_contributor_batch_prioritized(
        inventory_path,
        out_plan_path,
        work_dir,
        count,
        epochs_per_sector,
        program_filter,
        deepen,
        false,
        preloaded_keys,
    )
}

/// Candidate-priority batch planner supporting both `--deepen` (candidate follow-up first, then
/// open discovery, then general infill) and `--candidates-only` (strictly follow-up on high-value
/// sectors that already host unconfirmed/confirmed planet candidates and have unprocessed exposures).
#[allow(clippy::too_many_arguments)]
pub fn plan_contributor_batch_prioritized(
    inventory_path: &Path,
    out_plan_path: &Path,
    work_dir: &Path,
    count: usize,
    epochs_per_sector: usize,
    program_filter: Option<&str>,
    deepen: bool,
    candidates_only: bool,
    preloaded_keys: Option<&BTreeMap<String, Vec<String>>>,
) -> io::Result<BatchPlan> {
    plan_contributor_batch_with_priority(
        inventory_path,
        out_plan_path,
        work_dir,
        count,
        epochs_per_sector,
        program_filter,
        deepen,
        if candidates_only { Some(1) } else { None },
        preloaded_keys,
    )
}

/// 3-Level Priority batch planner:
/// - `max_priority = Some(1)`: P1 only (active planet candidates still in the running)
/// - `max_priority = Some(2)`: P1 + P2 (+ unexplained dimming / variability signals)
/// - `max_priority = Some(3)`: P1 + P2 + P3 (+ actively ruled-out dimming effects for re-verification)
/// - `max_priority = None` with `deepen = true`: orders strictly `P1 -> P2 -> P3 -> open -> infill`.
#[allow(clippy::too_many_arguments)]
pub fn plan_contributor_batch_with_priority(
    inventory_path: &Path,
    out_plan_path: &Path,
    work_dir: &Path,
    count: usize,
    epochs_per_sector: usize,
    program_filter: Option<&str>,
    deepen: bool,
    max_priority: Option<u8>,
    preloaded_keys: Option<&BTreeMap<String, Vec<String>>>,
) -> io::Result<BatchPlan> {
    plan_contributor_batch_with_repeat_options(
        inventory_path,
        out_plan_path,
        work_dir,
        count,
        epochs_per_sector,
        program_filter,
        deepen,
        max_priority,
        false,
        preloaded_keys,
    )
}

/// Full batch planner supporting priority scheduling, automatic asteroid/transient (`RCTD1`)
/// refill of older pre-`RCTD1` complete sectors, short-batch recommendations when fewer sectors
/// remain, and explicit `--allow-repeat` overrides when the community network is à jour with
/// all currently released NASA Roman datasets.
#[allow(clippy::too_many_arguments)]
pub fn plan_contributor_batch_with_repeat_options(
    inventory_path: &Path,
    out_plan_path: &Path,
    work_dir: &Path,
    count: usize,
    epochs_per_sector: usize,
    program_filter: Option<&str>,
    deepen: bool,
    max_priority: Option<u8>,
    allow_repeat: bool,
    preloaded_keys: Option<&BTreeMap<String, Vec<String>>>,
) -> io::Result<BatchPlan> {
    plan_contributor_batch_excluding(
        inventory_path,
        out_plan_path,
        work_dir,
        count,
        epochs_per_sector,
        program_filter,
        deepen,
        max_priority,
        allow_repeat,
        &InFlightSectors::new(),
        preloaded_keys,
    )
}

/// Same as [`plan_contributor_batch_with_repeat_options`], but never schedules a sector listed in
/// `in_flight` (already covered by someone's open pull request, see [`crate::claims`]).
#[allow(clippy::too_many_arguments)]
pub fn plan_contributor_batch_excluding(
    inventory_path: &Path,
    out_plan_path: &Path,
    work_dir: &Path,
    count: usize,
    epochs_per_sector: usize,
    program_filter: Option<&str>,
    deepen: bool,
    max_priority: Option<u8>,
    allow_repeat: bool,
    in_flight: &InFlightSectors,
    preloaded_keys: Option<&BTreeMap<String, Vec<String>>>,
) -> io::Result<BatchPlan> {
    let report = list_survey_sectors_filtered(inventory_path, false, false, program_filter)?;
    let global_open_sectors = if program_filter.is_some() {
        list_survey_sectors(inventory_path, true, None)?.open_sectors
    } else {
        report.open_sectors
    };
    let target_epochs = epochs_per_sector.max(1);
    let target_count = count.max(1);

    let specs_by_id: BTreeMap<String, SurveySectorSpec> = canonical_survey_sectors(program_filter)
        .into_iter()
        .map(|s| (s.sector_id.clone(), s))
        .collect();

    // 3-Level Stochastic Priority Scheduling:
    //   1. Level 1 (`p1_active_candidate`): ALWAYS picked first (100% deterministic!)
    //   2. For remaining slots (when not strictly capped to P1):
    //      - 50% chance -> Level 2 (`p2_unexplained_dimming`) if any exist
    //      - 20% chance -> Level 3 (`p3_ruled_out_review`) if any exist
    //      - 30% chance -> Open discovery (`open_discovery`) / quiet `infill`
    //      (If the rolled bucket is empty, falls back cleanly: P2 -> P3 -> Open -> Infill.)
    //   3. Level 6 (`asteroid_refill`): Complete sectors missing `RCTD1` asteroid/supernova
    //      transients are scheduled automatically once open/partial sectors run short.
    //   4. Level 9 (`complete`): Only scheduled if the user explicitly passes `--allow-repeat`.
    let sort_bucket = |v: &mut Vec<SurveySectorStatus>| {
        v.sort_by(|a, b| {
            b.planet_candidates
                .cmp(&a.planet_candidates)
                .then(b.unexplained_signals.cmp(&a.unexplained_signals))
                .then(b.ruled_out_signals.cmp(&a.ruled_out_signals))
                .then(a.verified_epochs.cmp(&b.verified_epochs))
                .then(a.available_epochs.cmp(&b.available_epochs))
                .then(a.sector_id.cmp(&b.sector_id))
        });
    };

    let mut b_p1 = Vec::new();
    let mut b_p2 = Vec::new();
    let mut b_p3 = Vec::new();
    let mut b_open = Vec::new();
    let mut b_infill = Vec::new();
    let mut b_refill = Vec::new();
    let mut b_repeat = Vec::new();
    for s in report.sectors {
        if let Some(max_p) = max_priority {
            if s.priority_level >= 1 && s.priority_level <= max_p {
                match s.priority_level {
                    1 => b_p1.push(s),
                    2 => b_p2.push(s),
                    _ => b_p3.push(s),
                }
            }
            continue;
        }
        match s.priority_level {
            1 => {
                if deepen || report.open_sectors < target_count {
                    b_p1.push(s);
                }
            }
            2 => {
                if deepen || report.open_sectors < target_count {
                    b_p2.push(s);
                }
            }
            3 => {
                if deepen || report.open_sectors < target_count {
                    b_p3.push(s);
                }
            }
            4 => b_open.push(s),
            5 => {
                if deepen || report.open_sectors < target_count {
                    b_infill.push(s);
                }
            }
            6 => b_refill.push(s),
            _ => b_repeat.push(s),
        }
    }
    sort_bucket(&mut b_p1);
    sort_bucket(&mut b_p2);
    sort_bucket(&mut b_p3);
    sort_bucket(&mut b_open);
    sort_bucket(&mut b_infill);
    b_refill.sort_by(|a, b| {
        a.transient_epochs
            .cmp(&b.transient_epochs)
            .then(a.sector_id.cmp(&b.sector_id))
    });
    // Prefer sectors not yet `consensus_verified` / fewest contributors for repeat scans!
    b_repeat.sort_by(|a, b| {
        a.contributors
            .len()
            .cmp(&b.contributors.len())
            .then(a.sector_id.cmp(&b.sector_id))
    });

    // Deterministic-friendly xorshift64 PRNG seeded from wall-clock nanos (or `ROMAN_PLAN_SEED` env var for tests)
    let mut rng_state: u64 = std::env::var("ROMAN_PLAN_SEED")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&v| v != 0)
        .unwrap_or_else(|| {
            let ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x9E37_79B9_7F4A_7C15);
            ns ^ ((std::process::id() as u64) << 32) ^ 0xA5A5_5A5A_1234_5678
        });
    let mut next_pct = || -> u64 {
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        rng_state % 100
    };

    let mut ordered = Vec::new();
    // Rule 1: P1 active planet candidates ALWAYS go first (100%)!
    ordered.append(&mut b_p1);

    // Rule 2: Weighted stochastic draw across P2 (50%), P3 (20%), and Open/Infill (30%)
    let mut i2 = 0usize;
    let mut i3 = 0usize;
    let mut io = 0usize;
    let mut ii = 0usize;
    let take_p2 = |b: &[SurveySectorStatus], idx: &mut usize| -> Option<SurveySectorStatus> {
        if *idx < b.len() {
            let s = b[*idx].clone();
            *idx += 1;
            Some(s)
        } else {
            None
        }
    };
    while i2 < b_p2.len() || i3 < b_p3.len() || io < b_open.len() || ii < b_infill.len() {
        let r = next_pct();
        let chosen = if r < 50 {
            // 50% -> Priority 2 (unexplained dimming)
            take_p2(&b_p2, &mut i2)
                .or_else(|| take_p2(&b_open, &mut io))
                .or_else(|| take_p2(&b_p3, &mut i3))
                .or_else(|| take_p2(&b_infill, &mut ii))
        } else if r < 70 {
            // 20% -> Priority 3 (actively ruled-out dimming review)
            take_p2(&b_p3, &mut i3)
                .or_else(|| take_p2(&b_p2, &mut i2))
                .or_else(|| take_p2(&b_open, &mut io))
                .or_else(|| take_p2(&b_infill, &mut ii))
        } else {
            // 30% -> Open discovery / infill
            take_p2(&b_open, &mut io)
                .or_else(|| take_p2(&b_p2, &mut i2))
                .or_else(|| take_p2(&b_p3, &mut i3))
                .or_else(|| take_p2(&b_infill, &mut ii))
        };
        if let Some(s) = chosen {
            ordered.push(s);
        } else {
            break;
        }
    }
    // Stage 3: Sectors marked for `RCTD1` asteroid/supernova refill come after open & partial sectors
    ordered.append(&mut b_refill);
    // Stage 4: Explicit repeat/consensus scans ONLY when the user opts in via `--allow-repeat`
    if allow_repeat {
        ordered.append(&mut b_repeat);
    }

    let mut keys_cache: BTreeMap<String, Vec<String>> = preloaded_keys.cloned().unwrap_or_default();
    let mut tasks = Vec::new();
    let mut skipped_in_flight = 0usize;

    for cand in ordered {
        if tasks.len() >= target_count {
            break;
        }
        if let Some(pr) = in_flight.get(&cand.sector_id) {
            eprintln!(
                "[plan] Skipping {}: already in open pull request #{pr}",
                cand.sector_id
            );
            skipped_in_flight += 1;
            continue;
        }
        let Some(spec) = specs_by_id.get(&cand.sector_id) else {
            continue;
        };
        if !keys_cache.contains_key(&spec.s3_prefix) {
            // Paginate until S3 exhaustion (20 pages for 1054, 47 pages for 1018) so full
            // temporal baselines (e.g., all 648 LMC exposures across 21.2h) are never truncated!
            let fetched = fetch_stsci_s3_keys(&spec.s3_prefix, 100)?;
            keys_cache.insert(spec.s3_prefix.clone(), fetched);
        }
        // Complete sectors queued for `RCTD1` asteroid refill or explicit `--allow-repeat` run a
        // fresh clean extraction (no pre-`RCTD1` seed) so full transient frames are generated!
        let is_fresh_rescan =
            cand.needs_asteroid_refill || (allow_repeat && cand.remaining_epochs == 0);
        let (seed_archive, seed_epochs, existing_obs_ids) =
            if cand.verified_epochs > 0 && !is_fresh_rescan {
                match find_compatible_seed_archive(spec, work_dir, inventory_path) {
                    Some((p, n, ids)) => (Some(p.display().to_string()), n, ids),
                    None => (None, 0, BTreeSet::new()),
                }
            } else {
                (None, 0, BTreeSet::new())
            };
        let matching: Vec<String> = keys_cache
            .get(&spec.s3_prefix)
            .into_iter()
            .flatten()
            .filter(|k| matches_sector_pointing(spec, k))
            .filter(|k| {
                let oid = k.rsplit('/').next().unwrap_or(k).trim_end_matches(".asdf");
                !existing_obs_ids.contains(oid)
            })
            .cloned()
            .collect();
        if matching.is_empty() {
            continue;
        }
        let min_needed_new = if seed_epochs >= DEFAULT_MIN_EPOCHS_PER_SECTOR {
            1
        } else {
            DEFAULT_MIN_EPOCHS_PER_SECTOR.saturating_sub(seed_epochs)
        };
        if matching.len() < min_needed_new {
            continue;
        }
        let pick_n = if seed_epochs == 0 {
            target_epochs
                .max(DEFAULT_MIN_EPOCHS_PER_SECTOR)
                .min(matching.len())
        } else {
            target_epochs.min(matching.len())
        };
        let urls = select_gap_first_urls(&matching, &existing_obs_ids, pick_n);
        if urls.iter().all(|u| u.starts_with(OFFICIAL_STSCI_PREFIX)) {
            tasks.push(BatchSectorTask {
                sector_id: spec.sector_id.clone(),
                program_id: spec.program_id.clone(),
                region_id: spec.region_id.clone(),
                detector: spec.detector.clone(),
                filter: spec.filter.clone(),
                tile_gx: spec.tile_gx,
                tile_gy: spec.tile_gy,
                urls,
                status: "pending".to_string(),
                epochs_ingested: seed_epochs,
                seed_archive,
                seed_epochs,
                last_error: None,
            });
        }
    }

    if tasks.is_empty() {
        let msg = if skipped_in_flight > 0 {
            "Every sector that still needs work is already covered by an open pull request. \
             Wait for those to merge, or re-run with `--ignore-open-prs` to plan them anyway."
        } else if report.network_up_to_date {
            "Network is up to date (à jour) with all currently released NASA Roman datasets! \
             No unscanned, partial, or missing-asteroid (RCTD1) sectors remain. \
             Re-run with `--allow-repeat` to intentionally run a repeat/consensus scan."
        } else {
            "No open, incomplete, or missing-asteroid survey sectors with public STScI L2 exposures were found"
        };
        eprintln!("[plan] {msg}");
        return Err(io::Error::new(io::ErrorKind::NotFound, msg));
    }

    let mut recommended_count = None;
    let mut advisory = None;
    if report.network_up_to_date && allow_repeat {
        let msg = format!(
            "WARNING: Network is already up to date (à jour) with all currently released NASA Roman datasets. \
             Proceeding with `--allow-repeat` repeat/consensus scan ({} sector(s)); any new observations or independent replications will still be credited.",
            tasks.len()
        );
        eprintln!("[plan] {msg}");
        advisory = Some(msg);
    } else if tasks.len() < target_count {
        recommended_count = Some(tasks.len());
        let msg = format!(
            "Only {} sector(s) still need new epochs or asteroid/transient (RCTD1) refill (requested {}). \
             Recommended shorter scan: `--count {}` (or pass `--allow-repeat` to include consensus repeats).",
            tasks.len(),
            target_count,
            tasks.len()
        );
        eprintln!("[plan] {msg}");
        advisory = Some(msg);
    }

    let plan = BatchPlan {
        schema_version: 1,
        work_dir: work_dir.display().to_string(),
        epochs_per_sector: target_epochs,
        open_sectors_at_plan_time: global_open_sectors,
        requested_count: Some(target_count),
        recommended_count,
        network_up_to_date: report.network_up_to_date,
        allow_repeat,
        advisory,
        tasks,
    };

    if let Some(parent) = out_plan_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(
        out_plan_path,
        serde_json::to_vec_pretty(&plan).map_err(io::Error::other)?,
    )?;
    Ok(plan)
}

/// Executes a planned contributor batch with per-sector checkpointing (`--resume`),
/// clean seed-archive infill copying, and automatic scratch cleanup after every sector.
pub fn run_contributor_batch(plan_path: &Path, resume: bool) -> io::Result<BatchRunReport> {
    run_contributor_batch_with_options(plan_path, resume, false)
}

pub fn run_contributor_batch_with_options(
    plan_path: &Path,
    resume: bool,
    forced_new_sources: bool,
) -> io::Result<BatchRunReport> {
    run_contributor_batch_with_raw_cache(plan_path, resume, forced_new_sources, None)
}

/// Same as [`run_contributor_batch_with_options`], but keeps downloaded exposures in `raw_cache`
/// and reuses them in later runs (see [`crate::rawcache`]).
pub fn run_contributor_batch_with_raw_cache(
    plan_path: &Path,
    resume: bool,
    forced_new_sources: bool,
    raw_cache: Option<&Path>,
) -> io::Result<BatchRunReport> {
    let mut plan: BatchPlan = serde_json::from_slice(&fs::read(plan_path)?).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid batch plan: {e}"),
        )
    })?;

    let work_root = PathBuf::from(&plan.work_dir);
    fs::create_dir_all(&work_root)?;

    let mut completed = 0usize;
    let mut skipped_already_done = 0usize;
    let mut failed = 0usize;
    let mut scratch_bytes_freed = 0u64;

    let total_tasks = plan.tasks.len();
    for idx in 0..total_tasks {
        let sector_id = plan.tasks[idx].sector_id.clone();
        let urls = plan.tasks[idx].urls.clone();
        let seed_archive = plan.tasks[idx].seed_archive.clone();
        let seed_epochs = plan.tasks[idx].seed_epochs;
        let arc_dir = work_root.join(&sector_id);
        let planned_obs_ids: BTreeSet<String> = urls
            .iter()
            .map(|u| {
                u.rsplit('/')
                    .next()
                    .unwrap_or(u)
                    .trim_end_matches(".asdf")
                    .to_string()
            })
            .collect();
        let seed_obs_ids: BTreeSet<String> = seed_archive
            .as_deref()
            .and_then(|s| RomanArchive::open_existing(Path::new(s)).ok())
            .and_then(|a| a.load_manifest().ok())
            .map(|m| m.epochs.into_iter().map(|e| e.obs_id).collect())
            .unwrap_or_default();
        let allowed_obs_ids: BTreeSet<String> =
            seed_obs_ids.union(&planned_obs_ids).cloned().collect();
        let min_new_aligned = urls.len().min(DEFAULT_MIN_EPOCHS_PER_SECTOR);
        let min_total_aligned = (seed_epochs + min_new_aligned).max(DEFAULT_MIN_EPOCHS_PER_SECTOR);

        let existing_matches_plan = |dir: &Path| -> bool {
            RomanArchive::open_existing(dir)
                .and_then(|a| {
                    let m = a.load_manifest()?;
                    let master_ok =
                        !m.master_obs_id.is_empty() && allowed_obs_ids.contains(&m.master_obs_id);
                    let all_in_plan = !m.epochs.is_empty()
                        && m.epochs.iter().all(|e| allowed_obs_ids.contains(&e.obs_id));
                    Ok(master_ok && all_in_plan)
                })
                .unwrap_or(false)
        };
        if resume && plan.tasks[idx].status == "completed" {
            let valid_on_disk = existing_matches_plan(&arc_dir)
                && RomanArchive::open_existing(&arc_dir)
                    .and_then(|a| {
                        let v = a.validate()?;
                        let m = a.load_manifest()?;
                        let aligned_total =
                            m.epochs.iter().filter(|e| e.alignment_accepted).count();
                        let aligned_new = m
                            .epochs
                            .iter()
                            .filter(|e| e.alignment_accepted && planned_obs_ids.contains(&e.obs_id))
                            .count();
                        Ok(v.valid
                            && aligned_total >= min_total_aligned
                            && aligned_new >= min_new_aligned)
                    })
                    .unwrap_or(false);
            if valid_on_disk {
                skipped_already_done += 1;
                continue;
            }
            eprintln!(
                "[batch {}/{}] Sector {} was marked completed but archive '{}' is missing, mismatched, or has < {} aligned epochs; re-running",
                idx + 1,
                total_tasks,
                sector_id,
                arc_dir.display(),
                min_total_aligned
            );
            plan.tasks[idx].status = "pending".to_string();
        }
        // If a stale or mismatched local work archive already exists (e.g., from an earlier
        // wrong pointing or different plan), move it out of the way before ingesting the new plan!
        // It can hold hours of finished work, so it is only deleted once its replacement is complete.
        let replaced_dir = replaced_archive_dir(&arc_dir);
        if arc_dir.join("manifest.json").exists() && !existing_matches_plan(&arc_dir) {
            eprintln!(
                "[batch {}/{}] Existing work archive '{}' does not match current plan URLs; keeping it as '{}' until the new one is complete",
                idx + 1,
                total_tasks,
                arc_dir.display(),
                replaced_dir.display()
            );
            if let Err(e) = set_aside_archive(&arc_dir, &replaced_dir) {
                plan.tasks[idx].status = "failed".to_string();
                plan.tasks[idx].last_error =
                    Some(format!("Failed to set existing work archive aside: {e}"));
                failed += 1;
                fs::write(
                    plan_path,
                    serde_json::to_vec_pretty(&plan).map_err(io::Error::other)?,
                )?;
                continue;
            }
        }
        // For infill passes, copy the verified seed archive into `arc_dir` when needed so
        // new exposures append incrementally onto the existing master catalog!
        if let Some(ref seed_str) = seed_archive {
            if !arc_dir.join("manifest.json").exists() {
                eprintln!(
                    "[batch {}/{}] Seeding infill sector {} from {} ({} existing epochs)",
                    idx + 1,
                    total_tasks,
                    sector_id,
                    seed_str,
                    seed_epochs
                );
                // The seed can be the very archive that was just set aside.
                let seed_path = if Path::new(seed_str) == arc_dir {
                    replaced_dir.as_path()
                } else {
                    Path::new(seed_str)
                };
                if let Err(e) = copy_seed_archive_clean(seed_path, &arc_dir) {
                    // Put the previous archive back instead of leaving nothing behind.
                    restore_replaced_archive(&arc_dir, &replaced_dir);
                    plan.tasks[idx].status = "failed".to_string();
                    plan.tasks[idx].last_error = Some(format!("Failed to seed archive: {e}"));
                    failed += 1;
                    fs::write(
                        plan_path,
                        serde_json::to_vec_pretty(&plan).map_err(io::Error::other)?,
                    )?;
                    continue;
                }
            }
        }
        eprintln!(
            "[batch {}/{}] {} sector {} ({} new exposures{}) -> {}",
            idx + 1,
            total_tasks,
            if seed_epochs > 0 {
                "Infilling"
            } else {
                "Scanning"
            },
            sector_id,
            urls.len(),
            if seed_epochs > 0 {
                format!(", +{} seeded", seed_epochs)
            } else {
                String::new()
            },
            arc_dir.display()
        );
        // Inherit existing shard's `max_stars_cap` and `use_dumo` when infilling a seed archive;
        // default fresh shards to uncapped `UNCAPPED_MAX_STARS` (0) with `use_dumo = true`
        // (`DATA + DUMO`, ramp-jump-free flux matching Rubin & Szapudi 2026 / arXiv:2612.27341)
        // so new scans have zero arbitrary bright-star cutoff!
        let existing_profile = RomanArchive::open_existing(&arc_dir)
            .and_then(|a| a.load_manifest())
            .map(|m| m.extraction_profile)
            .ok();
        let effective_max_stars = existing_profile
            .as_ref()
            .map(|p| p.max_stars_cap)
            .unwrap_or(UNCAPPED_MAX_STARS);
        let effective_dumo = existing_profile
            .as_ref()
            .map(|p| p.use_dumo)
            .unwrap_or(true);
        let cfg = IngestConfig {
            canonical_catalog: None,
            max_stars: effective_max_stars,
            use_dumo: effective_dumo,
            forced_new_sources,
            store_stamps: false,
            keep_raw: false,
            raw_cache_dir: raw_cache.map(Path::to_path_buf),
            run_analysis: true,
            reanalyze: ReanalyzeConfig {
                aperture: ApertureChoice::R25,
                ..Default::default()
            },
        };
        match ingest_l2_series(&urls, &arc_dir, &cfg) {
            Ok((_sum, _pkts, newly, skipped)) => {
                let (accepted_epochs, accepted_new, total_epochs) =
                    RomanArchive::open_existing(&arc_dir)
                        .and_then(|a| a.load_manifest())
                        .map(|m| {
                            let acc = m.epochs.iter().filter(|e| e.alignment_accepted).count();
                            let acc_new = m
                                .epochs
                                .iter()
                                .filter(|e| {
                                    e.alignment_accepted && planned_obs_ids.contains(&e.obs_id)
                                })
                                .count();
                            (acc, acc_new, m.epochs.len())
                        })
                        .unwrap_or((0, 0, newly + skipped));
                plan.tasks[idx].epochs_ingested = accepted_epochs;
                if accepted_epochs < min_total_aligned || accepted_new < min_new_aligned {
                    let msg = format!(
                        "Only {accepted_new}/{} new exposure(s) ({accepted_epochs}/{total_epochs} total) passed astrometric alignment (required: >= {min_new_aligned} new, >= {min_total_aligned} total)",
                        urls.len()
                    );
                    eprintln!(
                        "[batch {}/{}] FAILED {}: {}",
                        idx + 1,
                        total_tasks,
                        sector_id,
                        msg
                    );
                    plan.tasks[idx].status = "failed".to_string();
                    plan.tasks[idx].last_error = Some(msg);
                    failed += 1;
                } else {
                    plan.tasks[idx].status = "completed".to_string();
                    plan.tasks[idx].last_error = None;
                    completed += 1;
                    let _ = fs::remove_dir_all(&replaced_dir);
                }
            }
            Err(e) => {
                plan.tasks[idx].status = "failed".to_string();
                plan.tasks[idx].last_error = Some(e.to_string());
                failed += 1;
                // Nothing was ingested yet, so there is nothing to resume: undo the replacement.
                if !arc_dir.join("manifest.json").exists() {
                    restore_replaced_archive(&arc_dir, &replaced_dir);
                }
            }
        }
        scratch_bytes_freed += cleanup_archive_scratch(&arc_dir).unwrap_or(0);
        // Save checkpoint immediately so interruption never loses completed sectors!
        fs::write(
            plan_path,
            serde_json::to_vec_pretty(&plan).map_err(io::Error::other)?,
        )?;
    }

    Ok(BatchRunReport {
        plan_path: plan_path.display().to_string(),
        completed,
        skipped_already_done,
        failed,
        scratch_bytes_freed,
    })
}

/// Exports all completed sectors from a `BatchPlan` into `<out_root>/<sector>/<contributor>/`
/// atomically: stages the full batch first, validates zero-trust batch policy on the staged
/// shards, and publishes into `out_root` ONLY if the entire batch passes policy (preventing
/// failed exports from leaving partial directories behind!).
pub fn export_contributor_batch(
    plan_path: &Path,
    contributor: &str,
    out_root: &Path,
    force: bool,
) -> io::Result<BatchExportReport> {
    if !is_valid_handle(contributor) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Invalid contributor handle '{contributor}'"),
        ));
    }
    let plan: BatchPlan = serde_json::from_slice(&fs::read(plan_path)?).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid batch plan: {e}"),
        )
    })?;

    let work_root = PathBuf::from(&plan.work_dir);
    let completed_tasks: Vec<&BatchSectorTask> = plan
        .tasks
        .iter()
        .filter(|t| t.status == "completed")
        .collect();
    if completed_tasks.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "No completed sectors in batch plan to export (run `batch run --plan ...` first)",
        ));
    }

    fs::create_dir_all(out_root)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let stage_root = out_root.join(format!(
        ".batch_export_stage_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&stage_root);
    fs::create_dir_all(&stage_root)?;
    struct BatchStageGuard(PathBuf);
    impl Drop for BatchStageGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _stage_guard = BatchStageGuard(stage_root.clone());

    let mut staged_paths = Vec::with_capacity(completed_tasks.len());
    for task in &completed_tasks {
        let src_dir = work_root.join(&task.sector_id);
        let stage_dst = stage_root.join(&task.sector_id).join(contributor);
        export_contribution_shard_with_options(
            &src_dir,
            &stage_dst,
            contributor,
            &task.sector_id,
            &task.region_id,
            Some(task.tile_gx),
            Some(task.tile_gy),
            true,
        )?;
        staged_paths.push(stage_dst);
    }

    let policy = BatchPolicy {
        open_sectors: Some(plan.open_sectors_at_plan_time),
        ..Default::default()
    };
    let offline_policy_report = verify_contribution_batch(&staged_paths, 0, &policy)?;

    if !offline_policy_report.passed {
        // Leave `out_root` completely untouched when batch policy fails!
        return Ok(BatchExportReport {
            contributor: contributor.to_string(),
            out_root: out_root.display().to_string(),
            exported_shards: Vec::new(),
            offline_policy_report,
        });
    }

    // Preflight EVERY destination BEFORE modifying a single directory in `out_root` so a
    // destination collision on sector #2 can NEVER leave sector #1 partially published!
    for task in &completed_tasks {
        let src_dir = work_root.join(&task.sector_id);
        let dst_dir = out_root.join(&task.sector_id).join(contributor);
        crate::share::preflight_export_destination(&src_dir, &dst_dir, force)?;
    }

    // Batch policy & destination preflight passed! Move staged shards into
    // `out_root/<sector>/<contributor>/` with transactional rollback on any mid-batch I/O error.
    let mut final_paths = Vec::with_capacity(completed_tasks.len());
    let mut published: Vec<(PathBuf, Option<PathBuf>, Option<PathBuf>)> =
        Vec::with_capacity(completed_tasks.len());
    for (idx, (task, stage_dst)) in completed_tasks.iter().zip(staged_paths.iter()).enumerate() {
        let sector_parent = out_root.join(&task.sector_id);
        let created_parent = if !sector_parent.exists() {
            Some(sector_parent.clone())
        } else {
            None
        };
        let dst_dir = sector_parent.join(contributor);
        let backup_dir = if dst_dir.exists() {
            Some(stage_root.join(format!(".backup_{idx}")))
        } else {
            None
        };

        let publish_res: io::Result<()> = (|| {
            fs::create_dir_all(&sector_parent)?;
            if let Some(ref bkp) = backup_dir {
                fs::rename(&dst_dir, bkp)?;
            }
            if let Err(e) = fs::rename(stage_dst, &dst_dir) {
                if let Some(ref bkp) = backup_dir {
                    let _ = fs::rename(bkp, &dst_dir);
                }
                return Err(e);
            }
            Ok(())
        })();

        if let Err(err) = publish_res {
            for (pub_dst, pub_bkp, pub_parent) in published.into_iter().rev() {
                let _ = fs::remove_dir_all(&pub_dst);
                if let Some(bkp) = pub_bkp {
                    let _ = fs::rename(&bkp, &pub_dst);
                } else if let Some(parent) = pub_parent {
                    let _ = fs::remove_dir(&parent);
                }
            }
            if let Some(parent) = created_parent {
                let _ = fs::remove_dir(&parent);
            }
            return Err(err);
        }

        published.push((dst_dir.clone(), backup_dir, created_parent));
        final_paths.push(dst_dir);
    }

    Ok(BatchExportReport {
        contributor: contributor.to_string(),
        out_root: out_root.display().to_string(),
        exported_shards: final_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        offline_policy_report,
    })
}
