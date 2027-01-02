use roman_star_analyzer::archive::{
    ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile, RawStarEpoch, RomanArchive,
    ARCHIVE_SCHEMA_VERSION,
};
use roman_star_analyzer::batch::{run_contributor_batch, BatchPlan, BatchSectorTask};
use roman_star_analyzer::timeseries::Affine2D;
use std::fs;
use std::path::{Path, PathBuf};

const SECTOR: &str = "gbtds_f1_wfi01";

fn obs_id(i: usize) -> String {
    format!("r0105402002001002001_{i:04}_wfi01_f146_cal")
}

/// Writes a small valid archive with `epochs` exposures, numbered from `first`.
fn write_archive(dir: &Path, first: usize, epochs: usize) {
    let arc = RomanArchive::open_or_create(dir).unwrap();
    let stars: Vec<ArchiveStar> = (0..8)
        .map(|id| ArchiveStar {
            id,
            x_ref: 100.0 + id as f64 * 25.0,
            y_ref: 100.0 + id as f64 * 15.0,
            ra_deg: Some(268.5 + id as f64 * 0.001),
            dec_deg: Some(-28.7 - id as f64 * 0.001),
            ref_flux_r15: 800.0,
            ref_flux_r25: 1000.0,
            ref_flux_r35: 1100.0,
            ref_snr: 90.0,
            fwhm_px: 1.9,
            sharpness: 0.7,
            roundness: 0.0,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_digest = arc.save_catalog(&stars).unwrap();
    let profile = ExtractionProfile::default();
    let mut m = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: env!("CARGO_PKG_VERSION").to_string(),
        profile_digest: profile.digest(),
        extraction_profile: profile,
        catalog_digest: cat_digest,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(268.5),
        dec_v1: Some(-28.7),
        pixel_scale_arcsec: 0.11,
        pixel_area_sr: 2.84e-13,
        stamp_size: 15,
        master_obs_id: obs_id(first),
        master_stars_count: stars.len(),
        total_detected_ref_stars: stars.len(),
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 6_000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };
    for ei in first..first + epochs {
        let recs: Vec<RawStarEpoch> = (0..stars.len())
            .map(|_| RawStarEpoch {
                flux_r15: 800.0,
                flux_r25: 1000.0,
                flux_r35: 1100.0,
                err_r15: 2.0,
                err_r25: 2.5,
                err_r35: 3.0,
                sky_bg: 10.0,
                sky_rms: 0.5,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_r15: 0,
                dq_r25: 0,
                dq_r35: 0,
                flags: RawStarEpoch::FLAG_IN_BOUNDS
                    | RawStarEpoch::FLAG_CLEAN_R15
                    | RawStarEpoch::FLAG_CLEAN_R25
                    | RawStarEpoch::FLAG_CLEAN_R35
                    | RawStarEpoch::FLAG_HAS_PSF_DIA
                    | RawStarEpoch::FLAG_HAS_DIA,
                flux_psf: 950.0,
                err_psf: 2.0,
                flux_dia: 950.0,
                err_dia: 2.0,
            })
            .collect();
        let obs_id = obs_id(ei);
        let (epoch_file, payload_sha256, artifact_sha256) =
            arc.save_epoch_records(&obs_id, &recs).unwrap();
        m.epochs.push(ArchiveEpochEntry {
            source_uri: format!("/nonexistent/{obs_id}.asdf"),
            obs_id,
            start_time: format!("2026-09-29T{ei:02}:00:00Z"),

            mid_time: None,

            exp_time_s: None,
            hours_since_start: ei as f64,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(0.215),
            raw_bytes: 1_000,
            input_sha256: format!("{:02x}", ei).repeat(32),
            input_etag: None,
            input_version_id: None,
            epoch_file,
            payload_sha256,
            artifact_sha256,
            stamp_file: None,
            stamp_sha256: None,
            transient_file: None,
            transient_sha256: None,
            transient_count: None,
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.0,
            matched_align_stars: stars.len(),
            alignment_accepted: true,
            global_sky_bg: 10.0,
            zeropoint_r25_est: 1.0,
            spacecraft_pos_km: None,
            spacecraft_vel_kms: None,
            ephemeris_reference_frame: None,
            ephemeris_time: None,
            ephemeris_type: None,
            median_fwhm_px: None,
            sky_rms: None,
            transient_total_detected: None,
            transient_min_retained_snr: None,
            transient_ref_frames: None,
        });
    }
    arc.save_manifest(&mut m).unwrap();
}

fn epochs_in(dir: &Path) -> Option<usize> {
    let m = RomanArchive::open_existing(dir)
        .ok()?
        .load_manifest()
        .ok()?;
    Some(m.epochs.len())
}

/// Runs a one-sector plan whose exposure does not exist, and returns the sector's work directory,
/// where its previous archive is set aside, and the error recorded in the plan.
fn run_failing_plan(root: &Path, seed: Option<&Path>) -> (PathBuf, PathBuf, String) {
    let work = root.join("work");
    let task = serde_json::json!({
        "sectorId": SECTOR, "regionId": "milky-way-heart", "tileGx": 10, "tileGy": 17,
        "programId": "1054", "detector": "WFI01", "filter": "F146",
        "urls": [root.join(format!("{}.asdf", obs_id(20))).display().to_string()],
        "status": "pending", "epochsIngested": 0,
        "seedArchive": seed.map(|p| p.display().to_string()),
        "seedEpochs": if seed.is_some() { 6 } else { 0 },
    });
    let plan = serde_json::json!({
        "schemaVersion": 1, "workDir": work.display().to_string(), "epochsPerSector": 1,
        "openSectorsAtPlanTime": 1, "tasks": [task],
    });
    let plan_path = root.join("plan.json");
    fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();

    let rep = run_contributor_batch(&plan_path, true).unwrap();
    assert_eq!((rep.completed, rep.failed), (0, 1));
    let after: BatchPlan = serde_json::from_slice(&fs::read(&plan_path).unwrap()).unwrap();
    let task: &BatchSectorTask = &after.tasks[0];
    assert_eq!(task.status, "failed");
    (
        work.join(SECTOR),
        work.join(format!(".{SECTOR}.replaced")),
        task.last_error.clone().unwrap(),
    )
}

fn fresh_root(name: &str) -> PathBuf {
    let root = PathBuf::from(format!("/tmp/roman_batch_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn work_archive_survives_a_seed_that_cannot_be_copied() {
    let root = fresh_root("seed");
    write_archive(&root.join("work").join(SECTOR), 0, 6);

    let (arc, replaced, err) = run_failing_plan(&root, Some(&root.join("missing_seed")));
    assert!(err.contains("Failed to seed archive"), "{err}");
    assert_eq!(epochs_in(&arc), Some(6));
    assert!(!replaced.exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn work_archive_survives_a_replacement_that_never_starts() {
    let root = fresh_root("download");
    write_archive(&root.join("work").join(SECTOR), 0, 6);

    let (arc, replaced, _) = run_failing_plan(&root, None);
    assert_eq!(epochs_in(&arc), Some(6));
    assert!(!replaced.exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn work_archive_is_kept_aside_while_its_replacement_is_incomplete() {
    let root = fresh_root("partial");
    let work = root.join("work");
    write_archive(&work.join(SECTOR), 0, 8);
    write_archive(&root.join("seed"), 10, 6);

    // The seed is copied, but the new exposure fails: the seeded archive can be resumed, and the
    // previous one is still there.
    let (arc, replaced, _) = run_failing_plan(&root, Some(&root.join("seed")));
    assert_eq!(epochs_in(&arc), Some(6));
    assert_eq!(epochs_in(&replaced), Some(8));

    // A second mismatch must not overwrite the larger archive that was set aside earlier.
    fs::remove_dir_all(&arc).unwrap();
    write_archive(&arc, 15, 3);
    let (arc, replaced, _) = run_failing_plan(&root, Some(&root.join("seed")));
    assert_eq!(epochs_in(&arc), Some(6));
    assert_eq!(epochs_in(&replaced), Some(8));
    let _ = fs::remove_dir_all(&root);
}
