use roman_star_analyzer::archive::{
    ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile, RawStarEpoch, RomanArchive,
    ARCHIVE_SCHEMA_VERSION,
};
use roman_star_analyzer::share::{
    build_community_inventory, is_official_stsci_uri, is_valid_handle,
};
use roman_star_analyzer::timeseries::Affine2D;
use std::fs;
use std::path::PathBuf;

#[test]
fn share_security_validators_reject_spoofed_urls_and_unsafe_handles() {
    assert!(is_valid_handle("citizen_sci-42"));
    assert!(is_valid_handle("a"));
    assert!(!is_valid_handle(""));
    assert!(!is_valid_handle("a".repeat(25).as_str()));
    assert!(!is_valid_handle("../evil"));
    assert!(!is_valid_handle("<script>alert(1)</script>"));
    assert!(!is_valid_handle("name with space"));

    assert!(is_official_stsci_uri(
        "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/r0105402002001002001_0001_wfi01_f146_cal.asdf"
    ));
    assert!(!is_official_stsci_uri(
        "http://stpubdata.s3.amazonaws.com/roman/public/1054/L2/test.asdf"
    ));
    assert!(!is_official_stsci_uri("file:///etc/passwd.asdf"));
    assert!(!is_official_stsci_uri(
        "https://evil.example.com/roman/public/1054/L2/test.asdf"
    ));
    assert!(!is_official_stsci_uri(
        "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/../secret.asdf"
    ));
    assert!(!is_official_stsci_uri(
        "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/test.asdf?foo=bar"
    ));
}

#[test]
fn build_inventory_never_publishes_unverified_shards() {
    let dir = PathBuf::from(format!("/tmp/roman_unverified_inv_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let shard = dir.join("fake_sector");
    let arc = RomanArchive::open_or_create(&shard).unwrap();
    let stars = vec![ArchiveStar {
        id: 0,
        x_ref: 100.0,
        y_ref: 100.0,
        ra_deg: Some(268.5),
        dec_deg: Some(-28.7),
        ref_flux_r15: 800.0,
        ref_flux_r25: 1000.0,
        ref_flux_r35: 1100.0,
        ref_snr: 80.0,
        fwhm_px: 1.9,
        sharpness: 0.7,
        roundness: 0.0,
        psf_chi2: 1.0,
        is_extended: false,
    }];
    let cat_digest = arc.save_catalog(&stars).unwrap();
    let recs = vec![RawStarEpoch {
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
        flux_psf: 900.0,
        err_psf: 2.0,
        flux_dia: 900.0,
        err_dia: 2.0,
    }];
    let (epoch_file, payload_sha256, artifact_sha256) =
        arc.save_epoch_records("ep0", &recs).unwrap();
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
        master_obs_id: "ep0".into(),
        master_stars_count: 1,
        total_detected_ref_stars: 1,
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: vec![ArchiveEpochEntry {
            obs_id: "ep0".into(),
            source_uri:
                "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/r0105402002001002001_0001_wfi01_f146_cal.asdf"
                    .into(),
            start_time: "2026-09-29T19:58:33Z".into(),

            mid_time: None,

            exp_time_s: None,
            hours_since_start: 0.0,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(0.215),
            raw_bytes: 1000,
            input_sha256: "aa".repeat(32),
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
            matched_align_stars: 1,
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
        }],
    };
    arc.save_manifest(&mut m).unwrap();

    // Without a valid snapshot-bound `verification.json` receipt, inventory MUST skip it!
    let out_inv = dir.join("inv.json");
    let inv = build_community_inventory(std::slice::from_ref(&dir), &out_inv).unwrap();
    assert_eq!(
        inv.total_sectors, 0,
        "Unverified shard without snapshot-bound verification.json must NEVER be published!"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_policy_enforces_min_sectors_open_fraction_receipts_and_offline_reanalyze() {
    use roman_star_analyzer::archive::DETECTION_ALGORITHM_VERSION;
    use roman_star_analyzer::share::{
        export_contribution_shard, reanalyze_inventory_shards, verify_contribution_batch,
        BatchPolicy, VerificationReceipt,
    };

    // 1. Dynamic open-sector scaling: never deadlocks end-of-survey tiles!
    let p_large = BatchPolicy {
        min_sectors: 5,
        min_open_fraction: 0.10,
        open_sectors: Some(440),
        ..Default::default()
    };
    assert_eq!(p_large.required_min_sectors(), 5);

    let p_mid = BatchPolicy {
        min_sectors: 5,
        min_open_fraction: 0.10,
        open_sectors: Some(20),
        ..Default::default()
    };
    assert_eq!(p_mid.required_min_sectors(), 2);

    let p_tail = BatchPolicy {
        min_sectors: 5,
        min_open_fraction: 0.10,
        open_sectors: Some(3),
        ..Default::default()
    };
    assert_eq!(p_tail.required_min_sectors(), 1);

    // 2. Build 2 valid synthetic 6-epoch shards with official STScI URIs (replay=0 offline check)
    let root = PathBuf::from(format!("/tmp/roman_batch_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut shard_dirs = Vec::new();
    for s_idx in 0..2usize {
        let src_dir = root.join(format!("src_{s_idx}"));
        let arc = RomanArchive::open_or_create(&src_dir).unwrap();
        let stars: Vec<ArchiveStar> = (0..12)
            .map(|id| ArchiveStar {
                id,
                x_ref: 80.0 + id as f64 * 40.0,
                y_ref: 100.0 + id as f64 * 20.0,
                ra_deg: Some(268.5 + s_idx as f64 * 0.1 + id as f64 * 0.001),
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
            detector: Some(format!("WFI{:02}", s_idx + 1)),
            ra_v1: Some(268.5 + s_idx as f64 * 0.1),
            dec_v1: Some(-28.7),
            pixel_scale_arcsec: 0.11,
            pixel_area_sr: 2.84e-13,
            stamp_size: 15,
            master_obs_id: format!("ep_{s_idx}_000"),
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
        for ei in 0..6usize {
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
                    ..Default::default()
                })
                .collect();
            let obs_id = format!("ep_{s_idx}_{ei:03}");
            let (epoch_file, payload_sha256, artifact_sha256) =
                arc.save_epoch_records(&obs_id, &recs).unwrap();
            let det_lower = format!("wfi{:02}", s_idx + 1);
            let det_upper = format!("WFI{:02}", s_idx + 1);
            m.epochs.push(ArchiveEpochEntry {
                obs_id,
                source_uri: format!(
                    "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/r010540200200100200{ei}_0001_{det_lower}_f146_cal.asdf"
                ),
                start_time: format!("2026-09-29T{:02}:00:00Z", ei),

                mid_time: None,

                exp_time_s: None,
                hours_since_start: ei as f64,
                filter: Some("F146".into()),
                detector: Some(det_upper),
                conversion_megajanskys: Some(0.215),
                raw_bytes: 1000,
                input_sha256: format!("{:064x}", s_idx * 100 + ei),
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

        let shard_out = root
            .join("contributions")
            .join(format!("sec_{s_idx}"))
            .join("alice");
        export_contribution_shard(
            &src_dir,
            &shard_out,
            "alice",
            &format!("sec_{s_idx}"),
            "milky-way-heart",
            Some(10),
            Some(17),
        )
        .unwrap();
        shard_dirs.push(shard_out);
    }

    // 2a. Batch of 2 fails when open_sectors = 440 (requires 5)
    let rep_small = verify_contribution_batch(&shard_dirs, 0, &p_large).unwrap();
    assert!(!rep_small.passed);
    assert!(rep_small
        .batch_errors
        .iter()
        .any(|e| e.contains("Batch too small")));

    // 2b. Batch of 2 passes when open_sectors = 20 (10% = 2 required!)
    let rep_ok = verify_contribution_batch(&shard_dirs, 0, &p_mid).unwrap();
    assert!(
        rep_ok.passed,
        "Expected 2-sector batch to pass for open=20: {:?}",
        rep_ok
    );

    // 2c. Untrusted PR containing a self-signed verification.json MUST be rejected!
    let arc0 = RomanArchive::open_existing(&shard_dirs[0]).unwrap();
    let m0 = arc0.load_manifest().unwrap();
    let forged = VerificationReceipt {
        schema_version: 1,
        sector_id: "sec_0".into(),
        contributor: "alice".into(),
        profile_digest: m0.profile_digest.clone(),
        catalog_digest: m0.catalog_digest.clone(),
        snapshot_digest: m0.snapshot_digest.clone(),
        trust_tier: "ci_replay_verified".into(),
        epochs_replayed: 1,
        all_exact_payload_match: true,
        replay_passed: true,
        first_verified_at: None,
        verified_at: "2026-12-29T00:00:00Z".into(),
    };
    fs::write(
        shard_dirs[0].join("verification.json"),
        serde_json::to_vec_pretty(&forged).unwrap(),
    )
    .unwrap();
    let rep_forged = verify_contribution_batch(&shard_dirs, 0, &p_mid).unwrap();
    assert!(
        !rep_forged.passed,
        "Untrusted PR carrying verification.json must be rejected!"
    );

    // 3. Offline fleet reanalysis (`reanalyze-inventory`) upgrades verified shards with 0 NASA downloads
    //    and sweeps any scratch files while stamping `DETECTION_ALGORITHM_VERSION`!
    let inv_out = root.join("community_inventory.json");
    // Must fail closed when an unverified shard (`shard_dirs[1]`) is present in the scanned root!
    assert!(
        reanalyze_inventory_shards(&[root.join("contributions")], &inv_out).is_err(),
        "reanalyze_inventory_shards must refuse to publish a partial inventory when any shard is skipped"
    );
    // Succeeds cleanly when all target shards carry valid snapshot-bound receipts and sweeps scratch!
    fs::create_dir_all(shard_dirs[0].join("_stream_tmp_1234")).unwrap();
    fs::write(
        shard_dirs[0].join("_stream_tmp_1234").join("junk.asdf"),
        vec![1u8; 2048],
    )
    .unwrap();
    let re_rep = reanalyze_inventory_shards(&[shard_dirs[0].clone()], &inv_out).unwrap();
    assert_eq!(re_rep.detection_version, DETECTION_ALGORITHM_VERSION);
    assert_eq!(re_rep.shards_reanalyzed, 1);
    assert!(re_rep.scratch_bytes_freed >= 2048);
    assert_eq!(re_rep.inventory.total_sectors, 1);
    assert_eq!(
        re_rep.inventory.detection_version,
        DETECTION_ALGORITHM_VERSION
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn export_shard_protects_overlapping_and_nonempty_dirs_and_batch_fails_fast() {
    use roman_star_analyzer::batch::{
        list_survey_sectors, plan_contributor_batch, select_spaced_urls,
    };
    use roman_star_analyzer::share::{
        export_contribution_shard, export_contribution_shard_with_options,
        verify_contribution_batch, BatchPolicy,
    };
    use std::collections::BTreeMap;

    let root = PathBuf::from(format!("/tmp/roman_share_guards_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let src_dir = root.join("src_sector");
    let arc = RomanArchive::open_or_create(&src_dir).unwrap();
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
        master_obs_id: "ep_000".into(),
        master_stars_count: stars.len(),
        total_detected_ref_stars: stars.len(),
        stamps_archived: true,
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
    for ei in 0..6usize {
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
        let obs_id = format!("ep_{ei:03}");
        let (epoch_file, payload_sha256, artifact_sha256) =
            arc.save_epoch_records(&obs_id, &recs).unwrap();
        let stamps = vec![vec![1.0f32; 15 * 15]; stars.len()];
        let (stamp_file, stamp_sha256) = arc.save_epoch_stamps(&obs_id, 15, &stamps).unwrap();
        m.epochs.push(ArchiveEpochEntry {
            obs_id,
            source_uri: format!(
                "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/r0105402002001002001_{ei:04}_wfi01_f146_cal.asdf"
            ),
            start_time: format!("2026-09-29T{:02}:00:00Z", 10 + ei),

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
            stamp_file: Some(stamp_file),
            stamp_sha256: Some(stamp_sha256),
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

    // 1. Overlapping / same / parent directories MUST be rejected without harming source!
    assert!(export_contribution_shard(
        &src_dir,
        &src_dir,
        "alice",
        "sec_0",
        "milky-way-heart",
        None,
        None
    )
    .is_err());
    assert!(export_contribution_shard(
        &src_dir,
        &root,
        "alice",
        "sec_0",
        "milky-way-heart",
        None,
        None
    )
    .is_err());
    assert!(src_dir.join("manifest.json").exists());

    // 2. Populated non-shard directory MUST be protected even with force=true!
    let unrelated = root.join("unrelated_work");
    fs::create_dir_all(&unrelated).unwrap();
    fs::write(unrelated.join("important.txt"), b"keep me").unwrap();
    assert!(export_contribution_shard_with_options(
        &src_dir,
        &unrelated,
        "alice",
        "sec_0",
        "milky-way-heart",
        None,
        None,
        true
    )
    .is_err());
    assert!(unrelated.join("important.txt").exists());

    // 3. Valid export copies stamps too so exported shard passes `validate()`; second export requires --force!
    let shard_out = root.join("contributions").join("sec_0").join("alice");
    export_contribution_shard(
        &src_dir,
        &shard_out,
        "alice",
        "sec_0",
        "milky-way-heart",
        Some(10),
        Some(17),
    )
    .unwrap();
    assert!(
        RomanArchive::open_existing(&shard_out)
            .unwrap()
            .validate()
            .unwrap()
            .valid
    );
    assert!(export_contribution_shard(
        &src_dir,
        &shard_out,
        "alice",
        "sec_0",
        "milky-way-heart",
        Some(10),
        Some(17),
    )
    .is_err());
    export_contribution_shard_with_options(
        &src_dir,
        &shard_out,
        "alice",
        "sec_0",
        "milky-way-heart",
        Some(10),
        Some(17),
        true,
    )
    .unwrap();

    // 4. Fail-fast batch policy check: even with replay_sample=1, a 1-shard batch when min_sectors=5
    //    must reject BEFORE attempting any STScI S3 network replay (`epochs_replayed == 0`)!
    let policy_5 = BatchPolicy {
        min_sectors: 5,
        ..Default::default()
    };
    let fast_rep =
        verify_contribution_batch(std::slice::from_ref(&shard_out), 1, &policy_5).unwrap();
    assert!(!fast_rep.passed);
    assert_eq!(fast_rep.shard_reports[0].epochs_replayed, 0);

    // 5. Offline batch sector discovery & planning with realistic multi-pointing 1054 S3 keys!
    //    Program 1054 Group 02 interleaves 6 distinct Bulge fields; Field 1 MUST select ONLY
    //    visits 001, 007, 013, 019, 025 in passes 002 & 003 (rejecting 002, 008, 014, 021, 028)!
    let list_rep = list_survey_sectors(&root.join("missing_inv.json"), true, Some("1054")).unwrap();
    assert_eq!(list_rep.open_sectors, 108);
    assert_eq!(list_rep.recommended_min_batch, 5);

    let mut keys: Vec<String> = Vec::new();
    for pass in ["002", "003"] {
        for visit in 1..=30u32 {
            for exp in 1..=2u32 {
                keys.push(format!(
                    "roman/public/1054/L2/r0105402002001{pass}{visit:03}_{exp:04}_wfi01_f146_cal.asdf"
                ));
            }
        }
    }
    keys.sort();
    let spaced = select_spaced_urls(&keys, 7);
    assert_eq!(spaced.len(), 7);

    let mut preloaded = BTreeMap::new();
    preloaded.insert("roman/public/1054/L2/r0105402002001".to_string(), keys);
    let plan = plan_contributor_batch(
        &root.join("missing_inv.json"),
        &root.join("plan.json"),
        &root.join("work"),
        1,
        7,
        Some("1054"),
        Some(&preloaded),
    )
    .unwrap();
    assert_eq!(plan.tasks.len(), 1);
    assert_eq!(plan.tasks[0].sector_id, "gbtds_f1_wfi01");
    assert_eq!(plan.tasks[0].urls.len(), 7);
    for u in &plan.tasks[0].urls {
        let fname = u.rsplit('/').next().unwrap();
        let stem = fname.split('_').next().unwrap();
        let visit = &stem[17..20];
        assert!(
            matches!(visit, "001" | "007" | "013" | "019" | "025"),
            "Planned 1054 Field 1 URL '{u}' leaked non-Field-1 visit '{visit}'!"
        );
    }
    assert_eq!(plan.open_sectors_at_plan_time, 126);

    // Verify Bulge Fields 2 and 6 pointing isolation (`visit % 6 == 2` and `visit % 6 == 0`)!
    let specs_1054 = roman_star_analyzer::batch::canonical_survey_sectors(Some("1054"));
    let f2 = specs_1054
        .iter()
        .find(|s| s.sector_id == "gbtds_f2_wfi01")
        .unwrap();
    let f6 = specs_1054
        .iter()
        .find(|s| s.sector_id == "gbtds_f6_wfi01")
        .unwrap();
    assert!(roman_star_analyzer::batch::matches_sector_pointing(
        f2,
        "roman/public/1054/L2/r0105402002001002008_0001_wfi01_f146_cal.asdf"
    ));
    assert!(!roman_star_analyzer::batch::matches_sector_pointing(
        f2,
        "roman/public/1054/L2/r0105402002001002007_0001_wfi01_f146_cal.asdf"
    ));
    assert!(roman_star_analyzer::batch::matches_sector_pointing(
        f6,
        "roman/public/1054/L2/r0105402002001003012_0001_wfi01_f146_cal.asdf"
    ));
    assert!(!roman_star_analyzer::batch::matches_sector_pointing(
        f6,
        "roman/public/1054/L2/r0105402002001003007_0001_wfi01_f146_cal.asdf"
    ));

    // 5b. Verify `verify_contribution_shard` is strictly read-only (does NOT leak local path in run_summary.json!)
    let rs_path = shard_out.join("analysis").join("run_summary.json");
    let _ = fs::remove_file(&rs_path);
    let _ = roman_star_analyzer::share::verify_contribution_shard(&shard_out, 0).unwrap();
    assert!(
        !rs_path.exists(),
        "verify_contribution_shard must be read-only and never write run_summary.json with local paths!"
    );

    // 6. Forced export MUST refuse a directory containing only manifest.json + unrelated file,
    //    AND refuse an existing shard containing a foreign file!
    let fake_manifest_dir = root.join("not_a_shard");
    fs::create_dir_all(&fake_manifest_dir).unwrap();
    fs::write(fake_manifest_dir.join("manifest.json"), b"{}").unwrap();
    fs::write(fake_manifest_dir.join("sentinel.txt"), b"must survive").unwrap();
    assert!(export_contribution_shard_with_options(
        &src_dir,
        &fake_manifest_dir,
        "alice",
        "sec_0",
        "milky-way-heart",
        None,
        None,
        true
    )
    .is_err());
    assert!(fake_manifest_dir.join("sentinel.txt").exists());

    fs::write(shard_out.join("foreign.txt"), b"keep").unwrap();
    assert!(export_contribution_shard_with_options(
        &src_dir,
        &shard_out,
        "alice",
        "sec_0",
        "milky-way-heart",
        None,
        None,
        true
    )
    .is_err());
    assert!(shard_out.join("foreign.txt").exists());
    fs::remove_file(shard_out.join("foreign.txt")).unwrap();

    // Nested foreign files (including unlisted files sharing shard extensions!) MUST be protected under --force!
    for nested_rel in [
        "analysis/sentinel.txt",
        "epochs/sentinel.txt",
        "epochs/sentinel.rce3.lz4",
        "stamps/sentinel.stamps.lz4",
    ] {
        let nested_p = shard_out.join(nested_rel);
        fs::write(&nested_p, b"nested sentinel").unwrap();
        assert!(export_contribution_shard_with_options(
            &src_dir,
            &shard_out,
            "alice",
            "sec_0",
            "milky-way-heart",
            None,
            None,
            true
        )
        .is_err());
        assert!(nested_p.exists(), "{nested_rel} must survive forced export");
        fs::remove_file(&nested_p).unwrap();
    }

    // 7. Duplicate snapshot_digest relabeled under a different sector_id MUST be rejected!
    let dup_shard = root.join("contributions").join("sec_dup").join("alice");
    export_contribution_shard(
        &src_dir,
        &dup_shard,
        "alice",
        "sec_dup",
        "milky-way-heart",
        Some(10),
        Some(17),
    )
    .unwrap();
    let policy_2 = BatchPolicy {
        min_sectors: 2,
        ..Default::default()
    };
    let dup_rep =
        verify_contribution_batch(&[shard_out.clone(), dup_shard.clone()], 0, &policy_2).unwrap();
    assert!(!dup_rep.passed);
    assert!(dup_rep
        .batch_errors
        .iter()
        .any(|e| e.contains("Duplicate science snapshot")));

    // 8. Sector ID detector mismatch (wfi03 vs manifest WFI01) MUST be rejected!
    let mismatch_shard = root
        .join("contributions")
        .join("gbtds_f1_wfi03")
        .join("alice");
    export_contribution_shard(
        &src_dir,
        &mismatch_shard,
        "alice",
        "gbtds_f1_wfi03",
        "milky-way-heart",
        Some(10),
        Some(17),
    )
    .unwrap();
    let mis_rep =
        roman_star_analyzer::share::verify_contribution_shard(&mismatch_shard, 0).unwrap();
    assert!(!mis_rep.passed);
    assert!(mis_rep
        .errors
        .iter()
        .any(|e| e.contains("names detector WFI03 but manifest detector is WFI01")));

    // 9. Planet-claiming shard on undersized batch MUST NOT trigger S3 replay during Phase 1!
    let mut cmeta: roman_star_analyzer::share::ContributionMetadata =
        serde_json::from_slice(&fs::read(shard_out.join("contribution.json")).unwrap()).unwrap();
    cmeta.claims_planet_candidate = true;
    fs::write(
        shard_out.join("contribution.json"),
        serde_json::to_vec_pretty(&cmeta).unwrap(),
    )
    .unwrap();
    let planet_fast =
        verify_contribution_batch(std::slice::from_ref(&shard_out), 1, &policy_5).unwrap();
    assert!(!planet_fast.passed);
    assert_eq!(planet_fast.shard_reports[0].epochs_replayed, 0);

    // 10. Malformed inventory JSON MUST error instead of silently treating all sectors as open!
    let bad_inv = root.join("bad_inventory.json");
    fs::write(&bad_inv, b"{ not valid json").unwrap();
    assert!(list_survey_sectors(&bad_inv, true, None).is_err());

    // 11. Cleanup MUST NOT follow direct symlinks OR symlinked ancestor paths!
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = root.join("outside_victim");
        let outside_sub = outside.join("sub");
        fs::create_dir_all(&outside_sub).unwrap();
        let victim_hdr = outside.join("precious.hdr");
        let victim_sub_hdr = outside_sub.join("nested_precious.hdr");
        fs::write(&victim_hdr, b"do not delete").unwrap();
        fs::write(&victim_sub_hdr, b"do not delete nested").unwrap();
        let sweep_root = root.join("sweep_root");
        fs::create_dir_all(&sweep_root).unwrap();
        let link_dir = sweep_root.join("_stream_tmp_link");
        symlink(&outside, &link_dir).unwrap();
        let _ = roman_star_analyzer::timeseries::cleanup_archive_scratch(&sweep_root).unwrap();
        let _ = roman_star_analyzer::timeseries::cleanup_archive_scratch(&link_dir.join("sub"))
            .unwrap();
        assert!(
            victim_hdr.exists(),
            "cleanup_archive_scratch must NEVER delete files through direct symlinks!"
        );
        assert!(
            victim_sub_hdr.exists(),
            "cleanup_archive_scratch must NEVER delete files through symlinked ancestors!"
        );
    }

    // 12. Missing required detector metadata in manifest.json MUST fail preflight!
    let mut bad_man = RomanArchive::open_existing(&mismatch_shard)
        .unwrap()
        .load_manifest()
        .unwrap();
    bad_man.detector = None;
    RomanArchive::open_existing(&mismatch_shard)
        .unwrap()
        .save_manifest(&mut bad_man)
        .unwrap();
    let missing_det_rep =
        roman_star_analyzer::share::verify_contribution_shard(&mismatch_shard, 0).unwrap();
    assert!(!missing_det_rep.passed);
    assert!(missing_det_rep
        .errors
        .iter()
        .any(|e| e.contains("Missing required detector metadata")));

    // 13. Failed `export_contributor_batch` (below minimum policy) MUST leave zero directories behind!
    let staged_out_root = root.join("atomic_batch_out");
    let fail_plan_path = root.join("fail_batch_plan.json");
    let mut one_task_plan = plan.clone();
    let src_sector_name = src_dir.file_name().unwrap().to_string_lossy().to_string();
    one_task_plan.work_dir = src_dir.parent().unwrap().display().to_string();
    one_task_plan.tasks[0].sector_id = src_sector_name.clone();
    one_task_plan.tasks[0].status = "completed".to_string();
    one_task_plan.open_sectors_at_plan_time = 36; // requires min_batch = 5
    fs::write(
        &fail_plan_path,
        serde_json::to_vec_pretty(&one_task_plan).unwrap(),
    )
    .unwrap();
    let failed_export = roman_star_analyzer::batch::export_contributor_batch(
        &fail_plan_path,
        "alice",
        &staged_out_root,
        false,
    )
    .unwrap();
    assert!(
        !failed_export.offline_policy_report.passed,
        "Undersized 1-sector batch export must fail policy"
    );
    assert!(
        failed_export.exported_shards.is_empty(),
        "Failed batch export must report zero exported shards"
    );
    assert!(
        !staged_out_root.join(&src_sector_name).exists(),
        "Failed batch export must NEVER leave behind a populated sector directory!"
    );
    assert_eq!(
        fs::read_dir(&staged_out_root).unwrap().count(),
        0,
        "Failed batch export must clean up its staging directory completely!"
    );

    // 14. Valid 2-sector (6-epoch) batch export where the 2nd destination is already occupied MUST
    //     pass policy, fail destination preflight, and leave the 1st destination completely untouched!
    let atomic_work = root.join("atomic_work");
    for (sec_name, det, ra0, dec0, prog) in [
        ("sec_atomic_a", "WFI01", 268.50f64, -28.70f64, "1054"),
        ("sec_atomic_b", "WFI02", 80.90f64, -69.75f64, "1018"),
    ] {
        let sdir = atomic_work.join(sec_name);
        let _ = fs::remove_dir_all(&sdir);
        let a = RomanArchive::open_or_create(&sdir).unwrap();
        let st: Vec<ArchiveStar> = (0..10)
            .map(|id| ArchiveStar {
                id,
                x_ref: 20.0 + id as f64 * 12.0,
                y_ref: 25.0 + id as f64 * 8.0,
                ra_deg: Some(ra0 + id as f64 * 0.001),
                dec_deg: Some(dec0 + id as f64 * 0.001),
                ref_flux_r15: 900.0,
                ref_flux_r25: 1100.0,
                ref_flux_r35: 1200.0,
                ref_snr: 180.0,
                fwhm_px: 2.0,
                sharpness: 0.72,
                roundness: 0.01,
                psf_chi2: 1.0,
                is_extended: false,
            })
            .collect();
        let cd = a.save_catalog(&st).unwrap();
        let pr = ExtractionProfile::default();
        let det_low = det.to_ascii_lowercase();
        let mut man = ArchiveManifest {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            extractor_version: env!("CARGO_PKG_VERSION").to_string(),
            profile_digest: pr.digest(),
            extraction_profile: pr,
            catalog_digest: cd,
            snapshot_digest: String::new(),
            filter: Some("F146".into()),
            detector: Some(det.into()),
            ra_v1: Some(ra0),
            dec_v1: Some(dec0),
            pixel_scale_arcsec: 0.11,
            pixel_area_sr: 2.84e-13,
            stamp_size: 15,
            master_obs_id: format!("r0{prog}02001001001001_0001_{det_low}_f146_cal"),
            master_stars_count: st.len(),
            total_detected_ref_stars: st.len(),
            stamps_archived: false,
            transients_archived: false,
            ref_frame_digest: None,
            master_dia_digest: None,
            ref_diff_bootstrap_obs_ids: None,
            saturated_cores: None,
            raw_bytes_ingested_total: 6000,
            archive_bytes_total: 0,
            compression_ratio: 0.0,
            epochs: Vec::new(),
        };
        for ei in 0..6usize {
            let obs_id = format!("r0{prog}0200100100100{}_0001_{det_low}_f146_cal", ei + 1);
            let recs: Vec<RawStarEpoch> = (0..st.len())
                .map(|_| RawStarEpoch {
                    flux_r15: 900.0,
                    flux_r25: 1100.0,
                    flux_r35: 1200.0,
                    err_r15: 1.0,
                    err_r25: 1.2,
                    err_r35: 1.4,
                    sky_bg: 10.0,
                    sky_rms: 0.2,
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
                    flux_psf: 1050.0,
                    err_psf: 1.1,
                    flux_dia: 1050.0,
                    err_dia: 1.1,
                })
                .collect();
            let (ef, psha, asha) = a.save_epoch_records(&obs_id, &recs).unwrap();
            man.epochs.push(ArchiveEpochEntry {
                obs_id: obs_id.clone(),
                source_uri: format!(
                    "https://stpubdata.s3.amazonaws.com/roman/public/{prog}/L2/{obs_id}.asdf"
                ),
                start_time: format!("2026-10-01T0{ei}:00:00Z"),

                mid_time: None,

                exp_time_s: None,
                hours_since_start: ei as f64,
                filter: Some("F146".into()),
                detector: Some(det.into()),
                conversion_megajanskys: Some(0.215),
                raw_bytes: 1000,
                input_sha256: format!("{:064x}", ei + if prog == "1054" { 10 } else { 100 }),
                input_etag: None,
                input_version_id: None,
                epoch_file: ef,
                payload_sha256: psha,
                artifact_sha256: asha,
                stamp_file: None,
                stamp_sha256: None,
                transient_file: None,
                transient_sha256: None,
                transient_count: None,
                affine: roman_star_analyzer::timeseries::Affine2D::identity(),
                shift_x: 0.0,
                shift_y: 0.0,
                rotation_arcsec: 0.0,
                align_rms_px: 0.01,
                matched_align_stars: st.len(),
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
        a.save_manifest(&mut man).unwrap();
    }

    let collide_out = root.join("atomic_collide_out");
    let occupied_second = collide_out.join("sec_atomic_b").join("alice");
    fs::create_dir_all(&occupied_second).unwrap();
    fs::write(occupied_second.join("existing.txt"), b"occupied").unwrap();

    let mut two_task_plan = one_task_plan.clone();
    two_task_plan.work_dir = atomic_work.display().to_string();
    two_task_plan.open_sectors_at_plan_time = 11; // min_batch = 2
    two_task_plan.tasks[0].sector_id = "sec_atomic_a".to_string();
    two_task_plan.tasks[0].detector = "WFI01".to_string();
    two_task_plan.tasks[0].region_id = "milky-way-heart".to_string();
    two_task_plan.tasks[0].status = "completed".to_string();
    let mut second_task = two_task_plan.tasks[0].clone();
    second_task.sector_id = "sec_atomic_b".to_string();
    second_task.detector = "WFI02".to_string();
    second_task.region_id = "lmc".to_string();
    second_task.status = "completed".to_string();
    two_task_plan.tasks.push(second_task);
    let two_plan_path = root.join("two_task_collide_plan.json");
    fs::write(
        &two_plan_path,
        serde_json::to_vec_pretty(&two_task_plan).unwrap(),
    )
    .unwrap();
    let collide_res = roman_star_analyzer::batch::export_contributor_batch(
        &two_plan_path,
        "alice",
        &collide_out,
        false,
    );
    assert!(
        collide_res.is_err(),
        "Batch export with occupied 2nd destination must fail preflight!"
    );
    assert!(
        !collide_out.join("sec_atomic_a").exists(),
        "Failed 2nd destination must NEVER leave 1st sector partially published!"
    );
    assert!(occupied_second.join("existing.txt").exists());

    // Removing the colliding 2nd destination allows the exact same 2-sector batch to publish cleanly!
    fs::remove_dir_all(collide_out.join("sec_atomic_b")).unwrap();
    let ok_batch = roman_star_analyzer::batch::export_contributor_batch(
        &two_plan_path,
        "alice",
        &collide_out,
        false,
    )
    .unwrap();
    assert!(ok_batch.offline_policy_report.passed);
    assert_eq!(ok_batch.exported_shards.len(), 2);
    assert!(collide_out
        .join("sec_atomic_a/alice/manifest.json")
        .is_file());
    assert!(collide_out
        .join("sec_atomic_b/alice/manifest.json")
        .is_file());

    // 15. Honest 3-state sector tracking (`open` / `partial` / `complete`) & multi-pass infill
    //     planning must exclude already-ingested epochs and seed from compatible archives!
    let depth_inv_path = root.join("depth_inventory.json");
    let make_sec_json = |sid: &str, det: &str, ep: usize, snap: &str| {
        serde_json::json!({
            "sectorId": sid,
            "regionId": "milky-way-heart",
            "regionName": "The heart of the Milky Way",
            "tileGx": 10,
            "tileGy": 17,
            "filter": "F146",
            "detector": det,
            "raV1": 268.5,
            "decV1": -28.7,
            "epochsCount": ep,
            "masterStarsCount": 10000,
            "timeSpanHours": 5.5,
            "profileDigest": "test",
            "catalogDigest": "cat",
            "snapshotDigest": snap,
            "detectionVersion": "det-v4-ofir128-veto",
            "trustTier": "verified_community",
            "contributors": ["alice"],
            "shardPath": format!("contributions/{sid}/alice")
        })
    };
    let depth_inv = serde_json::json!({
        "schemaVersion": 1,
        "repo": "kkollsga/roman-star-analyzer",
        "profileVersion": "roman-l2-v4-mjy-rce3",
        "profileDigest": "test",
        "detectionVersion": "det-v4-ofir128-veto",
        "updatedAt": "2026-12-30T07:00:00Z",
        "totalSectors": 2,
        "totalEpochs": 42,
        "totalStarsTracked": 20000,
        "totalPlanetCandidates": 0,
        "totalKnownSystems": 0,
        "contributors": ["alice"],
        "sectors": [
            make_sec_json("gbtds_f1_wfi01", "WFI01", 7, "snap_a"),
            make_sec_json("gbtds_f1_wfi02", "WFI02", 35, "snap_b"),
        ],
        "discoveries": []
    });
    fs::write(
        &depth_inv_path,
        serde_json::to_vec_pretty(&depth_inv).unwrap(),
    )
    .unwrap();
    let depth_rep = roman_star_analyzer::batch::list_survey_sectors_filtered(
        &depth_inv_path,
        false,
        false,
        Some("1054"),
    )
    .unwrap();
    assert_eq!(depth_rep.partial_sectors, 1);
    assert_eq!(depth_rep.complete_sectors, 1);
    assert_eq!(depth_rep.open_sectors, 106);
    assert_eq!(depth_rep.available_epochs_total, 108 * 35);
    assert_eq!(depth_rep.verified_epochs_total, 42);
    let wfi01_row = depth_rep
        .sectors
        .iter()
        .find(|s| s.sector_id == "gbtds_f1_wfi01")
        .unwrap();
    assert_eq!(wfi01_row.status, "partial");
    assert_eq!(wfi01_row.remaining_epochs, 28);
    assert_eq!(wfi01_row.remaining_passes_7ep, 4);
    let wfi02_row = depth_rep
        .sectors
        .iter()
        .find(|s| s.sector_id == "gbtds_f1_wfi02")
        .unwrap();
    assert_eq!(wfi02_row.status, "complete");
    assert_eq!(wfi02_row.remaining_epochs, 0);
    assert_eq!(wfi02_row.remaining_passes_7ep, 0);

    // Build a 108-sector-started Bulge inventory where ONLY f1_wfi01 is partial (7/35) and all
    // other 107 Bulge sectors are complete (35/35), seed wfi01 in work_dir with 7 Field-1 exposures,
    // and verify infill planning skips those 7 already-ingested obs_ids and picks 7 brand-new ones!
    let mut infill_sectors = vec![make_sec_json("gbtds_f1_wfi01", "WFI01", 7, "snap_a")];
    for f in 1..=6u32 {
        for d in 1..=18u32 {
            if f == 1 && d == 1 {
                continue;
            }
            infill_sectors.push(make_sec_json(
                &format!("gbtds_f{f}_wfi{d:02}"),
                &format!("WFI{d:02}"),
                35,
                &format!("snap_{f}_{d}"),
            ));
        }
    }
    let mut infill_inv = depth_inv.clone();
    infill_inv["sectors"] = serde_json::Value::Array(infill_sectors);
    let infill_inv_path = root.join("infill_inv.json");
    fs::write(
        &infill_inv_path,
        serde_json::to_vec_pretty(&infill_inv).unwrap(),
    )
    .unwrap();

    let infill_work = root.join("infill_work");
    let seed_wfi01 = infill_work.join("gbtds_f1_wfi01");
    let sa = RomanArchive::open_or_create(&seed_wfi01).unwrap();
    let s_stars: Vec<ArchiveStar> = (0..5)
        .map(|id| ArchiveStar {
            id,
            x_ref: 20.0 + id as f64 * 10.0,
            y_ref: 20.0 + id as f64 * 10.0,
            ra_deg: Some(268.5 + id as f64 * 0.001),
            dec_deg: Some(-28.7 - id as f64 * 0.001),
            ref_flux_r15: 900.0,
            ref_flux_r25: 1000.0,
            ref_flux_r35: 1100.0,
            ref_snr: 150.0,
            fwhm_px: 2.0,
            sharpness: 0.7,
            roundness: 0.01,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let scd = sa.save_catalog(&s_stars).unwrap();
    let spr = ExtractionProfile::default();
    let mut all_f1_keys = Vec::new();
    for pass in ["002", "003"] {
        for visit in ["001", "007", "013", "019", "025"] {
            for exp in 1..=3u32 {
                all_f1_keys.push(format!(
                    "roman/public/1054/L2/r0105402002001{pass}{visit}_{exp:04}_wfi01_f146_cal.asdf"
                ));
            }
        }
    }
    all_f1_keys.sort();
    let already_keys = &all_f1_keys[..7];
    let already_obs: std::collections::BTreeSet<String> = already_keys
        .iter()
        .map(|k| {
            k.rsplit('/')
                .next()
                .unwrap()
                .trim_end_matches(".asdf")
                .to_string()
        })
        .collect();
    let mut sm = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: env!("CARGO_PKG_VERSION").to_string(),
        profile_digest: spr.digest(),
        extraction_profile: spr,
        catalog_digest: scd,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(268.5),
        dec_v1: Some(-28.7),
        pixel_scale_arcsec: 0.11,
        pixel_area_sr: 2.84e-13,
        stamp_size: 15,
        master_obs_id: already_keys[0]
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".asdf")
            .to_string(),
        master_stars_count: s_stars.len(),
        total_detected_ref_stars: s_stars.len(),
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 7000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };
    for (ei, k) in already_keys.iter().enumerate() {
        let oid = k
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".asdf")
            .to_string();
        let recs: Vec<RawStarEpoch> = (0..s_stars.len())
            .map(|_| RawStarEpoch {
                flux_r15: 900.0,
                flux_r25: 1000.0,
                flux_r35: 1100.0,
                err_r15: 1.0,
                err_r25: 1.0,
                err_r35: 1.0,
                sky_bg: 10.0,
                sky_rms: 0.2,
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
                flux_psf: 980.0,
                err_psf: 1.0,
                flux_dia: 980.0,
                err_dia: 1.0,
            })
            .collect();
        let (ef, psha, asha) = sa.save_epoch_records(&oid, &recs).unwrap();
        sm.epochs.push(ArchiveEpochEntry {
            obs_id: oid,
            source_uri: format!("https://stpubdata.s3.amazonaws.com/{k}"),
            start_time: format!("2026-10-01T0{ei}:00:00Z"),

            mid_time: None,

            exp_time_s: None,
            hours_since_start: ei as f64,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(0.215),
            raw_bytes: 1000,
            input_sha256: format!("{:064x}", ei + 300),
            input_etag: None,
            input_version_id: None,
            epoch_file: ef,
            payload_sha256: psha,
            artifact_sha256: asha,
            stamp_file: None,
            stamp_sha256: None,
            transient_file: None,
            transient_sha256: None,
            transient_count: None,
            affine: roman_star_analyzer::timeseries::Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: s_stars.len(),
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
    sa.save_manifest(&mut sm).unwrap();

    let mut infill_pre = BTreeMap::new();
    infill_pre.insert(
        "roman/public/1054/L2/r0105402002001".to_string(),
        all_f1_keys,
    );
    let infill_plan = roman_star_analyzer::batch::plan_contributor_batch_with_options(
        &infill_inv_path,
        &root.join("infill_plan.json"),
        &infill_work,
        2,
        7,
        Some("1054"),
        true,
        Some(&infill_pre),
    )
    .unwrap();
    assert_eq!(infill_plan.tasks.len(), 1);
    let t0 = &infill_plan.tasks[0];
    assert_eq!(t0.sector_id, "gbtds_f1_wfi01");
    assert_eq!(t0.seed_epochs, 7);
    assert!(t0.seed_archive.is_some());
    assert_eq!(t0.urls.len(), 7);
    for u in &t0.urls {
        let oid = u.rsplit('/').next().unwrap().trim_end_matches(".asdf");
        assert!(
            !already_obs.contains(oid),
            "Infill plan must NEVER duplicate already-ingested exposure '{oid}'!"
        );
    }

    // 16. GitHub Releases `RCAB1` binary blob pack -> strip -> tamper rejection -> unpack -> offline guard!
    let blob_shard = root.join("blob_roundtrip_shard");
    export_contribution_shard(
        &src_dir,
        &blob_shard,
        "alice",
        "gbtds_f1_wfi01",
        "milky-way-heart",
        Some(10),
        Some(17),
    )
    .unwrap();
    let orig_snap = RomanArchive::open_existing(&blob_shard)
        .unwrap()
        .load_manifest()
        .unwrap()
        .snapshot_digest;
    let blob_out_dir = root.join("release_blobs");
    let (blob_path, blob_ref) = roman_star_analyzer::blob::pack_shard_blob(
        &blob_shard,
        &blob_out_dir,
        "gbtds_f1_wfi01",
        "alice",
        roman_star_analyzer::blob::DEFAULT_RELEASE_TAG,
    )
    .unwrap();
    assert!(blob_path.is_file());
    assert!(roman_star_analyzer::blob::is_official_release_blob_url(
        &blob_ref.download_url
    ));
    assert!(!roman_star_analyzer::blob::is_official_release_blob_url(
        "https://evil.example.com/releases/download/v1/fake.rcab.gz"
    ));

    let freed =
        roman_star_analyzer::blob::write_blob_ref_and_strip_binaries(&blob_shard, &blob_ref)
            .unwrap();
    assert!(freed > 0);
    assert!(roman_star_analyzer::blob::is_thin_shard(&blob_shard));
    assert!(!blob_shard.join("catalog.rcc1").exists());
    assert!(!blob_shard.join("epochs").exists());
    assert!(blob_shard.join("blob_ref.json").is_file());

    // Offline hydration of an uncached thin shard MUST return PermissionDenied (zero network)!
    let offline_err = roman_star_analyzer::blob::hydrate_shard_to_cache(
        &blob_shard,
        &root.join("blob_cache"),
        false,
    )
    .unwrap_err();
    assert_eq!(offline_err.kind(), std::io::ErrorKind::PermissionDenied);

    // Tampered SHA-256 MUST fail unpack BEFORE writing files!
    let bad_unpack = root.join("bad_unpack");
    assert!(roman_star_analyzer::blob::unpack_blob_verified(
        &blob_path,
        &"0".repeat(64),
        &bad_unpack
    )
    .is_err());
    assert!(!bad_unpack.exists());

    // Verified unpack restores bit-identical catalog & epochs passing `RomanArchive::validate()`!
    let restored = root.join("restored_shard");
    roman_star_analyzer::blob::unpack_blob_verified(&blob_path, &blob_ref.sha256, &restored)
        .unwrap();
    fs::copy(
        blob_shard.join("manifest.json"),
        restored.join("manifest.json"),
    )
    .unwrap();
    let restored_arc = RomanArchive::open_existing(&restored).unwrap();
    assert!(restored_arc.validate().unwrap().valid);
    assert_eq!(
        restored_arc.load_manifest().unwrap().snapshot_digest,
        orig_snap
    );

    // 17. P0 security: load_blob_ref MUST reject mismatched/traversal asset_name!
    let evil_shard = root.join("evil_blob_ref_shard");
    fs::create_dir_all(&evil_shard).unwrap();
    let mut bad_ref = blob_ref.clone();
    bad_ref.asset_name = "../escape.rcab.gz".to_string();
    fs::write(
        evil_shard.join("blob_ref.json"),
        serde_json::to_vec_pretty(&bad_ref).unwrap(),
    )
    .unwrap();
    assert!(
        roman_star_analyzer::blob::load_blob_ref(&evil_shard).is_err(),
        "Traversal asset_name in blob_ref.json must be rejected"
    );
    bad_ref.asset_name = "different_name.rcab.gz".to_string();
    fs::write(
        evil_shard.join("blob_ref.json"),
        serde_json::to_vec_pretty(&bad_ref).unwrap(),
    )
    .unwrap();
    assert!(
        roman_star_analyzer::blob::load_blob_ref(&evil_shard).is_err(),
        "Mismatched asset_name vs download_url must be rejected"
    );

    // 18. P1 #3: reanalyze_inventory_shards MUST fail closed when any shard fails hydration!
    let fail_inv_root = root.join("fail_closed_inv");
    let broken_thin = fail_inv_root.join("gbtds_f1_wfi01").join("alice");
    fs::create_dir_all(&broken_thin).unwrap();
    fs::copy(
        blob_shard.join("manifest.json"),
        broken_thin.join("manifest.json"),
    )
    .unwrap();
    let mut unreach_ref = blob_ref.clone();
    unreach_ref.download_url =
        "https://github.com/kkollsga/roman-star-analyzer/releases/download/roman-archive-data-v1/nonexistent_404_blob.rcab.gz"
            .to_string();
    unreach_ref.asset_name = "nonexistent_404_blob.rcab.gz".to_string();
    fs::write(
        broken_thin.join("blob_ref.json"),
        serde_json::to_vec_pretty(&unreach_ref).unwrap(),
    )
    .unwrap();
    let inv_guard_out = root.join("guarded_inventory.json");
    fs::write(&inv_guard_out, r#"{"sentinel":"preserved"}"#).unwrap();
    assert!(
        roman_star_analyzer::share::reanalyze_inventory_shards(&[fail_inv_root], &inv_guard_out)
            .is_err(),
        "reanalyze_inventory_shards must fail closed on unhydratable shard"
    );
    assert_eq!(
        fs::read_to_string(&inv_guard_out).unwrap(),
        r#"{"sentinel":"preserved"}"#,
        "Existing inventory file must remain untouched on failure"
    );

    // 19. P1 #5: Bulge Field 1 exposure exported under Field 2 MUST be rejected by verify_contribution_shard!
    let f1_as_f2_src = root.join("f1_as_f2_src");
    fs::create_dir_all(&f1_as_f2_src).unwrap();
    // Clone our valid Field-1 seeded archive (`seed_wfi01`) which has real Field-1 S3 keys
    fn copy_tree_test(src: &std::path::Path, dst: &std::path::Path) {
        fs::create_dir_all(dst).unwrap();
        for e in fs::read_dir(src).unwrap().flatten() {
            let sp = e.path();
            let dp = dst.join(e.file_name());
            if sp.is_dir() {
                copy_tree_test(&sp, &dp);
            } else {
                fs::copy(&sp, &dp).unwrap();
            }
        }
    }
    copy_tree_test(&seed_wfi01, &f1_as_f2_src);
    let f1_as_f2_shard = root.join("f1_as_f2_shard");
    export_contribution_shard(
        &f1_as_f2_src,
        &f1_as_f2_shard,
        "alice",
        "gbtds_f2_wfi01",
        "milky-way-heart",
        Some(10),
        Some(17),
    )
    .unwrap();
    let f2_ver = roman_star_analyzer::share::verify_contribution_shard(&f1_as_f2_shard, 0).unwrap();
    assert!(
        !f2_ver.passed,
        "Bulge Field 1 archive exported under gbtds_f2_wfi01 MUST fail verification!"
    );
    assert!(
        f2_ver
            .errors
            .iter()
            .any(|e| e.contains("does not match canonical field/pointing")),
        "Expected field/pointing mismatch error, got: {:?}",
        f2_ver.errors
    );

    // 20. P0 warm-cache symlink escape protection:
    //     (a) real warm cache with production cache key succeeds offline,
    //     (b) symlinked `analysis` inside warm cache returns PermissionDenied ("symlink") & writes nothing outside,
    //     (c) symlinked `cache_dir` pointing to another valid shard inside `cache_root` returns PermissionDenied
    //         AND preserves the target shard intact (both offline and online)!
    #[cfg(unix)]
    {
        let warm_cache_root = root.join("warm_symlink_cache");
        fs::create_dir_all(&warm_cache_root).unwrap();
        let warm_dir =
            roman_star_analyzer::blob::cache_dir_for_blob_ref(&warm_cache_root, &blob_ref);
        roman_star_analyzer::blob::unpack_blob_verified(&blob_path, &blob_ref.sha256, &warm_dir)
            .unwrap();
        fs::copy(
            blob_shard.join("manifest.json"),
            warm_dir.join("manifest.json"),
        )
        .unwrap();
        fs::create_dir_all(blob_shard.join("analysis")).unwrap();
        fs::write(blob_shard.join("analysis").join("proof_packets.json"), "[]").unwrap();

        // (a) Clean warm hit succeeds offline!
        let ok_dir =
            roman_star_analyzer::blob::hydrate_shard_to_cache(&blob_shard, &warm_cache_root, false)
                .unwrap();
        assert_eq!(ok_dir, warm_dir);

        // (b) Symlinked `analysis` directory inside warm cache rejected with symlink error (not offline miss)!
        let outside_dir = root.join("outside_symlink_target");
        fs::create_dir_all(&outside_dir).unwrap();
        if warm_dir.join("analysis").exists() {
            fs::remove_dir_all(warm_dir.join("analysis")).unwrap();
        }
        std::os::unix::fs::symlink(&outside_dir, warm_dir.join("analysis")).unwrap();
        let err =
            roman_star_analyzer::blob::hydrate_shard_to_cache(&blob_shard, &warm_cache_root, false)
                .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            err.to_string().to_ascii_lowercase().contains("symlink"),
            "Expected symlink rejection error, got: {err}"
        );
        assert!(
            !outside_dir.join("proof_packets.json").exists(),
            "Metadata write must NEVER follow symlink outside cache_root!"
        );

        // (c) Symlinked `cache_dir` pointing to another valid shard inside `cache_root` MUST be
        //     rejected BEFORE cleanup so the target shard is preserved completely intact!
        let sibling_shard = warm_cache_root.join("other_valid_cached_shard");
        fs::create_dir_all(&sibling_shard).unwrap();
        fs::write(sibling_shard.join("sentinel.txt"), "keep-me").unwrap();
        fs::remove_dir_all(&warm_dir).unwrap();
        std::os::unix::fs::symlink(&sibling_shard, &warm_dir).unwrap();

        for allow_online in [false, true] {
            let err2 = roman_star_analyzer::blob::hydrate_shard_to_cache(
                &blob_shard,
                &warm_cache_root,
                allow_online,
            )
            .unwrap_err();
            assert_eq!(err2.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(
                err2.to_string().to_ascii_lowercase().contains("symlink"),
                "Expected symlink rejection for allow_online={allow_online}, got: {err2}"
            );
            assert!(
                sibling_shard.join("sentinel.txt").is_file(),
                "Symlinked cache_dir target inside cache_root must NEVER be deleted!"
            );
        }
    }

    // 21. Candidate-priority follow-up queue: partial sectors hosting planet candidates MUST sort
    //     strictly ahead of open discovery and 0-candidate infill sectors when `--deepen` or `--candidates-only` is set!
    let prio_inv_path = root.join("priority_inv.json");
    let prio_inv = serde_json::json!({
        "schemaVersion": 1,
        "repo": "kkollsga/roman-star-analyzer",
        "profileVersion": "3",
        "profileDigest": "test_prof",
        "detectionVersion": "v3",
        "updatedAt": "2026-12-30T00:00:00Z",
        "totalSectors": 2,
        "totalEpochs": 14,
        "totalStarsTracked": 20000,
        "totalPlanetCandidates": 1,
        "totalKnownSystems": 0,
        "contributors": ["alice"],
        "sectors": [
            make_sec_json("gbtds_f1_wfi01", "WFI01", 7, "snap_f1_1"),
            make_sec_json("gbtds_f1_wfi02", "WFI02", 7, "snap_f1_2")
        ],
        "discoveries": [
            {
                "id": "milky-way-heart:gbtds_f1_wfi02:42",
                "sectorId": "gbtds_f1_wfi02",
                "regionId": "milky-way-heart",
                "starId": 42,
                "name": "RSA J1754-2830",
                "candidateId": "RSA J1754-2830",
                "classification": "transit_candidate",
                "tier": "planet_candidate",
                "raDeg": 268.5,
                "decDeg": -28.5,
                "medianAbMag": 18.5,
                "epochCount": 7,
                "trustTier": "ci_replay_verified",
                "contributor": "alice"
            }
        ],
        "skippedShards": []
    });
    fs::write(
        &prio_inv_path,
        serde_json::to_vec_pretty(&prio_inv).unwrap(),
    )
    .unwrap();
    let prio_rep = roman_star_analyzer::batch::list_survey_sectors_filtered(
        &prio_inv_path,
        false,
        true,
        Some("1054"),
    )
    .unwrap();
    assert_eq!(prio_rep.priority_followup_sectors, 1);
    let f1_wfi02_row = prio_rep
        .sectors
        .iter()
        .find(|s| s.sector_id == "gbtds_f1_wfi02")
        .unwrap();
    assert_eq!(f1_wfi02_row.priority, "p1_active_candidate");
    assert_eq!(f1_wfi02_row.priority_level, 1);
    assert_eq!(f1_wfi02_row.planet_candidates, 1);
    let f1_wfi01_row = prio_rep
        .sectors
        .iter()
        .find(|s| s.sector_id == "gbtds_f1_wfi01")
        .unwrap();
    assert_eq!(f1_wfi01_row.priority, "infill");
    assert_eq!(f1_wfi01_row.priority_level, 5);

    // Also test P2 (unexplained dimming) and P3 (ruled-out review) ordering strictly P1 -> P2 -> P3!
    let mut prio3_inv = prio_inv.clone();
    prio3_inv["sectors"].as_array_mut().unwrap().push(serde_json::json!({
        "sectorId": "gbtds_f1_wfi03", "regionId": "milky-way-heart", "regionName": "The heart of the Milky Way",
        "detector": "WFI03", "filter": "F146", "epochsCount": 7, "masterStarsCount": 10000,
        "timeSpanHours": 5.3, "profileDigest": "test_prof", "catalogDigest": "cat3", "snapshotDigest": "snap3",
        "detectionVersion": "v3", "trustTier": "ci_replay_verified", "contributors": ["alice"], "shardPath": "none",
        "p1ActiveCandidates": 0, "p2UnexplainedSignals": 2, "p3RuledOutSignals": 1
    }));
    prio3_inv["sectors"].as_array_mut().unwrap().push(serde_json::json!({
        "sectorId": "gbtds_f1_wfi04", "regionId": "milky-way-heart", "regionName": "The heart of the Milky Way",
        "detector": "WFI04", "filter": "F146", "epochsCount": 7, "masterStarsCount": 10000,
        "timeSpanHours": 5.3, "profileDigest": "test_prof", "catalogDigest": "cat4", "snapshotDigest": "snap4",
        "detectionVersion": "v3", "trustTier": "ci_replay_verified", "contributors": ["alice"], "shardPath": "none",
        "p1ActiveCandidates": 0, "p2UnexplainedSignals": 0, "p3RuledOutSignals": 3
    }));
    let prio3_inv_path = root.join("priority3_inv.json");
    fs::write(
        &prio3_inv_path,
        serde_json::to_vec_pretty(&prio3_inv).unwrap(),
    )
    .unwrap();
    let prio3_rep = roman_star_analyzer::batch::list_survey_sectors_filtered(
        &prio3_inv_path,
        false,
        true,
        Some("1054"),
    )
    .unwrap();
    assert_eq!(prio3_rep.priority_followup_sectors, 1);
    assert_eq!(prio3_rep.priority_p2_unexplained_sectors, 1);
    assert_eq!(prio3_rep.priority_p3_ruled_out_sectors, 1);
    let r_p2 = prio3_rep
        .sectors
        .iter()
        .find(|s| s.sector_id == "gbtds_f1_wfi03")
        .unwrap();
    assert_eq!(r_p2.priority_level, 2);
    assert_eq!(r_p2.priority, "p2_unexplained_dimming");
    let r_p3 = prio3_rep
        .sectors
        .iter()
        .find(|s| s.sector_id == "gbtds_f1_wfi04")
        .unwrap();
    assert_eq!(r_p3.priority_level, 3);
    assert_eq!(r_p3.priority, "p3_ruled_out_review");

    let mut prio_keys = BTreeMap::new();
    let wfi02_f1_keys: Vec<String> = (1..=14)
        .map(|k| {
            format!(
                "roman/public/1054/L2/r0105402002001002001_{:04}_wfi02_f146_cal.asdf",
                k
            )
        })
        .collect();
    prio_keys.insert(
        "roman/public/1054/L2/r0105402002001".to_string(),
        wfi02_f1_keys,
    );
    let prio_plan = roman_star_analyzer::batch::plan_contributor_batch_prioritized(
        &prio_inv_path,
        &root.join("prio_plan.json"),
        &root.join("prio_work"),
        5,
        7,
        Some("1054"),
        true,
        true,
        Some(&prio_keys),
    )
    .unwrap();
    assert_eq!(prio_plan.tasks.len(), 1);
    assert_eq!(
        prio_plan.tasks[0].sector_id, "gbtds_f1_wfi02",
        "--candidates-only must plan ONLY the candidate-hosting sector first!"
    );

    // 22. Gap-first infill selector: MUST prefer unvisited visits (empty time gaps) over extra
    //     dithers of already-visited visits!
    let gap_keys: Vec<String> = vec![
        "roman/public/1054/L2/r0105402002001002001_0001_wfi01_f146_cal.asdf".into(),
        "roman/public/1054/L2/r0105402002001002001_0002_wfi01_f146_cal.asdf".into(),
        "roman/public/1054/L2/r0105402002001002007_0001_wfi01_f146_cal.asdf".into(),
        "roman/public/1054/L2/r0105402002001002007_0002_wfi01_f146_cal.asdf".into(),
        "roman/public/1054/L2/r0105402002001002013_0001_wfi01_f146_cal.asdf".into(),
        "roman/public/1054/L2/r0105402002001002019_0001_wfi01_f146_cal.asdf".into(),
    ];
    let mut already_seen = std::collections::BTreeSet::new();
    already_seen.insert("r0105402002001002001_0001_wfi01_f146_cal".to_string());
    already_seen.insert("r0105402002001002007_0001_wfi01_f146_cal".to_string());
    let remaining_keys: Vec<String> = gap_keys
        .into_iter()
        .filter(|k| !already_seen.contains(k.rsplit('/').next().unwrap().trim_end_matches(".asdf")))
        .collect();
    let picked =
        roman_star_analyzer::batch::select_gap_first_urls(&remaining_keys, &already_seen, 2);
    assert_eq!(picked.len(), 2);
    assert!(
        picked.iter().any(|u| u.contains("002013_0001")) && picked.iter().any(|u| u.contains("002019_0001")),
        "Gap-first infill must pick the 2 unvisited visits (002013 & 002019) before extra dithers, got: {picked:?}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_inventory_atomic_winner_prunes_losing_discoveries_in_both_orders() {
    let root = std::env::temp_dir().join(format!("roman_inv_atomic_winner_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    let write_verified_shard = |contrib_root: &std::path::Path,
                                contributor: &str,
                                n_ep: usize,
                                with_transit: bool,
                                dirty_tail: usize| {
        let dir = contrib_root.join("gbtds_f1_wfi01").join(contributor);
        let arc = RomanArchive::open_or_create(&dir).unwrap();
        let stars: Vec<ArchiveStar> = (0..12)
            .map(|id| ArchiveStar {
                id,
                x_ref: 100.0 + id as f64 * 25.0,
                y_ref: 100.0,
                ra_deg: Some(268.45 + id as f64 * 0.001),
                dec_deg: Some(-29.02),
                ref_flux_r15: 900.0,
                ref_flux_r25: 1000.0,
                ref_flux_r35: 1050.0,
                ref_snr: 200.0,
                fwhm_px: 1.9,
                sharpness: 0.72,
                roundness: 0.01,
                psf_chi2: 1.0,
                is_extended: false,
            })
            .collect();
        let cat_dig = arc.save_catalog(&stars).unwrap();
        let prof = ExtractionProfile::default();
        let mut m = ArchiveManifest {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            extractor_version: env!("CARGO_PKG_VERSION").to_string(),
            profile_digest: prof.digest(),
            extraction_profile: prof,
            catalog_digest: cat_dig,
            snapshot_digest: String::new(),
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            ra_v1: Some(268.45),
            dec_v1: Some(-29.02),
            pixel_scale_arcsec: 0.11,
            pixel_area_sr: 2.84e-13,
            stamp_size: 15,
            master_obs_id: "r0105402002001001001_0001_wfi01_f146_cal".into(),
            master_stars_count: stars.len(),
            total_detected_ref_stars: stars.len(),
            stamps_archived: false,
            transients_archived: false,
            ref_frame_digest: None,
            master_dia_digest: None,
            ref_diff_bootstrap_obs_ids: None,
            saturated_cores: None,
            raw_bytes_ingested_total: 1000 * n_ep as u64,
            archive_bytes_total: 0,
            compression_ratio: 0.0,
            epochs: Vec::new(),
        };
        for ei in 0..n_ep {
            let obs_id = format!("r0105402002001001{:03}_0001_wfi01_f146_cal", ei + 1);
            let recs: Vec<RawStarEpoch> = (0..12)
                .map(|id| {
                    let sc = if with_transit && id == 5 && (4..7).contains(&ei) {
                        0.965
                    } else {
                        1.0
                    };
                    let is_dirty = id == 5 && ei + dirty_tail >= n_ep;
                    RawStarEpoch {
                        flux_r15: 900.0 * sc,
                        flux_r25: 1000.0 * sc,
                        flux_r35: 1050.0 * sc,
                        err_r15: 1.0,
                        err_r25: 1.0,
                        err_r35: 1.0,
                        sky_bg: 1.0,
                        sky_rms: 0.1,
                        dx_px: 0.0,
                        dy_px: 0.0,
                        dq_r15: if is_dirty { 1 } else { 0 },
                        dq_r25: if is_dirty { 1 } else { 0 },
                        dq_r35: if is_dirty { 1 } else { 0 },
                        flags: if is_dirty {
                            RawStarEpoch::FLAG_IN_BOUNDS
                        } else {
                            RawStarEpoch::FLAG_IN_BOUNDS
                                | RawStarEpoch::FLAG_CLEAN_R15
                                | RawStarEpoch::FLAG_CLEAN_R25
                                | RawStarEpoch::FLAG_CLEAN_R35
                        },
                        ..Default::default()
                    }
                })
                .collect();
            let (ef, psha, asha) = arc.save_epoch_records(&obs_id, &recs).unwrap();
            m.epochs.push(ArchiveEpochEntry {
                obs_id: obs_id.clone(),
                source_uri: format!(
                    "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/{obs_id}.asdf"
                ),
                start_time: format!("2026-10-01T{:02}:00:00Z", ei % 24),

                mid_time: None,

                exp_time_s: None,
                hours_since_start: ei as f64 * 0.5,
                filter: Some("F146".into()),
                detector: Some("WFI01".into()),
                conversion_megajanskys: Some(0.215),
                raw_bytes: 1000,
                input_sha256: format!("{:064x}", ei + 1),
                input_etag: None,
                input_version_id: None,
                epoch_file: ef,
                payload_sha256: psha,
                artifact_sha256: asha,
                stamp_file: None,
                stamp_sha256: None,
                transient_file: None,
                transient_sha256: None,
                transient_count: None,
                affine: Default::default(),
                shift_x: 0.0,
                shift_y: 0.0,
                rotation_arcsec: 0.0,
                align_rms_px: 0.01,
                matched_align_stars: 12,
                alignment_accepted: true,
                global_sky_bg: 1.0,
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
        let meta = roman_star_analyzer::share::ContributionMetadata {
            schema_version: 1,
            contributor: contributor.into(),
            sector_id: "gbtds_f1_wfi01".into(),
            region_id: "milky-way-heart".into(),
            tile_gx: Some(10),
            tile_gy: Some(17),
            detector: Some("WFI01".into()),
            filter: Some("F146".into()),
            epochs_count: n_ep,
            master_stars_count: 12,
            time_span_hours: m.time_span_hours(),
            profile_version: m.extraction_profile.algorithm_version.clone(),
            profile_digest: m.profile_digest.clone(),
            catalog_digest: m.catalog_digest.clone(),
            snapshot_digest: m.snapshot_digest.clone(),
            exported_date_utc: "2026-12-30".into(),
            claims_planet_candidate: with_transit,
            total_bytes: 1000,
        };
        fs::write(
            dir.join("contribution.json"),
            serde_json::to_vec_pretty(&meta).unwrap(),
        )
        .unwrap();
        let receipt = roman_star_analyzer::share::VerificationReceipt {
            schema_version: 1,
            sector_id: "gbtds_f1_wfi01".into(),
            contributor: contributor.into(),
            profile_digest: m.profile_digest.clone(),
            catalog_digest: m.catalog_digest.clone(),
            snapshot_digest: m.snapshot_digest.clone(),
            trust_tier: "ci_replay_verified".into(),
            epochs_replayed: 1,
            all_exact_payload_match: true,
            replay_passed: true,
            first_verified_at: None,
            verified_at: "2026-12-30T00:00:00Z".into(),
        };
        fs::write(
            dir.join("verification.json"),
            serde_json::to_vec_pretty(&receipt).unwrap(),
        )
        .unwrap();
        let (_, _) = roman_star_analyzer::timeseries::reanalyze_archive(
            &arc,
            &roman_star_analyzer::timeseries::ReanalyzeConfig {
                sys_floor_frac: 0.002,
                ..Default::default()
            },
        )
        .unwrap();
    };

    // Order A: deep quiet `alice` (20 ep) sorted before shallow transit `zoe` (12 ep)
    let order_a = root.join("order_a");
    write_verified_shard(&order_a, "alice", 20, false, 0);
    write_verified_shard(&order_a, "zoe", 12, true, 0);
    let inv_a =
        roman_star_analyzer::share::build_community_inventory(&[order_a], &root.join("inv_a.json"))
            .unwrap();
    assert_eq!(inv_a.sectors.len(), 1);
    assert_eq!(inv_a.sectors[0].epochs_count, 20);
    assert_eq!(inv_a.sectors[0].pioneer.as_deref(), Some("alice"));
    assert_eq!(
        inv_a.sectors[0].active_contributor.as_deref(),
        Some("alice")
    );
    assert_eq!(inv_a.sectors[0].contributors, vec!["alice", "zoe"]);
    assert_eq!(inv_a.sectors[0].p1_active_candidates, 0);
    assert!(
        inv_a.discoveries.is_empty(),
        "Losing shallower shard `zoe` must NEVER leak discoveries into `alice`'s winning sector!"
    );
    assert_eq!(inv_a.contributor_stats.len(), 2);
    assert!(inv_a
        .contributor_stats
        .iter()
        .all(|c| c.verified_sectors == 1));

    // Order B: shallow transit `alice` (12 ep) sorted before deep quiet `zoe` (20 ep)
    let order_b = root.join("order_b");
    write_verified_shard(&order_b, "alice", 12, true, 0);
    write_verified_shard(&order_b, "zoe", 20, false, 0);
    let inv_b =
        roman_star_analyzer::share::build_community_inventory(&[order_b], &root.join("inv_b.json"))
            .unwrap();
    assert_eq!(inv_b.sectors.len(), 1);
    assert_eq!(inv_b.sectors[0].epochs_count, 20);
    assert_eq!(inv_b.sectors[0].pioneer.as_deref(), Some("alice"));
    assert_eq!(inv_b.sectors[0].active_contributor.as_deref(), Some("zoe"));
    assert_eq!(inv_b.sectors[0].contributors, vec!["alice", "zoe"]);
    assert_eq!(inv_b.sectors[0].p1_active_candidates, 0);
    assert!(
        inv_b.discoveries.is_empty(),
        "Superseded shallower shard `alice`'s discoveries must be pruned when `zoe` wins!"
    );
    assert_eq!(inv_b.contributor_stats.len(), 2);
    assert!(inv_b
        .contributor_stats
        .iter()
        .all(|c| c.verified_sectors == 1));

    // Confidence boundary check:
    // - 12-epoch (<16) vetted transit is RETAINED at `LOW` confidence (not dropped!),
    //   excluded from `total_planet_candidates`, and counted in `total_low_confidence`.
    let solo_low = root.join("solo_low");
    write_verified_shard(&solo_low, "alice", 12, true, 0);
    let inv_low = roman_star_analyzer::share::build_community_inventory(
        &[solo_low],
        &root.join("inv_low.json"),
    )
    .unwrap();
    assert_eq!(inv_low.discoveries.len(), 1);
    assert_eq!(inv_low.discoveries[0].confidence.as_deref(), Some("LOW"));
    assert_eq!(inv_low.total_planet_candidates, 0);
    assert_eq!(inv_low.total_low_confidence, 1);

    // - 20-epoch (>=16) vetted transit crosses the discovery boundary to `HIGH` confidence!
    let solo_high = root.join("solo_high");
    write_verified_shard(&solo_high, "alice", 20, true, 0);
    let inv_high = roman_star_analyzer::share::build_community_inventory(
        &[solo_high],
        &root.join("inv_high.json"),
    )
    .unwrap();
    assert_eq!(inv_high.discoveries.len(), 1);
    assert_eq!(inv_high.discoveries[0].confidence.as_deref(), Some("HIGH"));
    assert_eq!(inv_high.total_planet_candidates, 1);
    assert_eq!(inv_high.total_low_confidence, 0);

    // - 18-epoch archive where 4 epochs on the candidate star are DQ-flagged (`14/18 = 77.8%`
    //   clean epochs < 16) MUST store `epoch_count == 14` (clean epochs, not raw 18!) and
    //   `confidence == "LOW"`, even if `proof_packets.json` was tampered to `"confidence": "HIGH"`!
    let solo_dirty = root.join("solo_dirty");
    write_verified_shard(&solo_dirty, "alice", 18, true, 4);
    let dirty_pkts_path = solo_dirty
        .join("gbtds_f1_wfi01")
        .join("alice")
        .join("analysis")
        .join("proof_packets.json");
    let mut dirty_pkts: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(&dirty_pkts_path).unwrap()).unwrap();
    dirty_pkts[0]["confidence"] = serde_json::json!("HIGH");
    fs::write(
        &dirty_pkts_path,
        serde_json::to_vec_pretty(&dirty_pkts).unwrap(),
    )
    .unwrap();
    let inv_dirty = roman_star_analyzer::share::build_community_inventory(
        &[solo_dirty],
        &root.join("inv_dirty.json"),
    )
    .unwrap();
    assert_eq!(inv_dirty.discoveries.len(), 1);
    assert_eq!(inv_dirty.discoveries[0].epoch_count, 14);
    assert_eq!(inv_dirty.discoveries[0].confidence.as_deref(), Some("LOW"));
    assert_eq!(inv_dirty.total_planet_candidates, 0);
    assert_eq!(inv_dirty.total_low_confidence, 1);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn per_channel_rctd1_winners_and_ajour_refill_planning() {
    use roman_star_analyzer::archive::{
        ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile, RawStarEpoch,
        RomanArchive, ARCHIVE_SCHEMA_VERSION,
    };
    use roman_star_analyzer::batch::{
        canonical_survey_sectors, list_survey_sectors_filtered,
        plan_contributor_batch_with_repeat_options,
    };
    use roman_star_analyzer::share::{
        build_community_inventory, CommunityInventory, ContributionMetadata, InventorySector,
        VerificationReceipt,
    };
    use roman_star_analyzer::timeseries::Affine2D;
    use roman_star_analyzer::transients::{
        Rctd1Detection, Rctd1Epoch, TRANSIENT_FLAG_BLANK_SKY, TRANSIENT_FLAG_HAS_WCS,
    };
    use std::collections::BTreeMap;
    use std::path::Path;

    let root =
        std::env::temp_dir().join(format!("roman_per_channel_refill_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    // Helper: creates a verified shard, optionally carrying 6 verified RCTD1 frames with a real mover!
    let make_shard = |base: &Path, contributor: &str, n_ep: usize, with_mover: bool| {
        let dir = base.join("gbtds_f1_wfi01").join(contributor);
        let arc = RomanArchive::open_or_create(&dir).unwrap();
        let stars: Vec<ArchiveStar> = (0..12)
            .map(|i| ArchiveStar {
                id: i,
                x_ref: 200.0 + i as f64 * 120.0,
                y_ref: 200.0 + (i % 4) as f64 * 120.0,
                ra_deg: Some(268.5 + i as f64 * 0.002),
                dec_deg: Some(-28.6 + (i % 4) as f64 * 0.002),
                ref_flux_r15: 25_000.0,
                ref_flux_r25: 30_000.0,
                ref_flux_r35: 31_000.0,
                ref_snr: 450.0,
                fwhm_px: 1.9,
                sharpness: 0.72,
                roundness: 0.01,
                psf_chi2: 1.0,
                is_extended: false,
            })
            .collect();
        let cat_dig = arc.save_catalog(&stars).unwrap();
        let mut cat_pref = [0u8; 16];
        let cb = cat_dig.as_bytes();
        cat_pref[..cb.len().min(16)].copy_from_slice(&cb[..cb.len().min(16)]);
        let prof = ExtractionProfile::default();
        let mut m = ArchiveManifest {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            extractor_version: env!("CARGO_PKG_VERSION").into(),
            profile_digest: prof.digest(),
            extraction_profile: prof,
            catalog_digest: cat_dig,
            snapshot_digest: String::new(),
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            ra_v1: Some(268.5),
            dec_v1: Some(-28.6),
            pixel_scale_arcsec: 0.11,
            pixel_area_sr: 2.84e-13,
            stamp_size: 15,
            master_obs_id: "r0105402002001002001_0001_wfi01_f146_cal".into(),
            master_stars_count: stars.len(),
            total_detected_ref_stars: stars.len(),
            stamps_archived: false,
            transients_archived: with_mover,
            ref_frame_digest: None,
            master_dia_digest: None,
            ref_diff_bootstrap_obs_ids: None,
            saturated_cores: None,
            raw_bytes_ingested_total: 1000 * n_ep as u64,
            archive_bytes_total: 0,
            compression_ratio: 0.0,
            epochs: Vec::new(),
        };
        for ei in 0..n_ep {
            let obs_id = format!("r0105402002001002001_{:04}_wfi01_f146_cal", ei + 1);
            let recs: Vec<RawStarEpoch> = stars
                .iter()
                .map(|s| RawStarEpoch {
                    flux_r15: s.ref_flux_r15,
                    flux_r25: s.ref_flux_r25,
                    flux_r35: s.ref_flux_r35,
                    err_r15: 60.0,
                    err_r25: 60.0,
                    err_r35: 60.0,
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
                        | RawStarEpoch::FLAG_CLEAN_R35,
                    ..Default::default()
                })
                .collect();
            let (ef, psha, asha) = arc.save_epoch_records(&obs_id, &recs).unwrap();
            let mid_str = format!(
                "2026-09-29T{:02}:{:02}:28Z",
                10 + (ei * 30) / 60,
                (ei * 30) % 60
            );
            let mjd_mid = roman_star_analyzer::cutout::parse_iso_seconds(&mid_str).unwrap()
                / 86400.0
                + 40587.0;
            let (tf, tsha, tcnt) = if with_mover && ei >= 1 {
                let rctd = Rctd1Epoch {
                    mjd_mid,
                    sky_sigma: 1.0,
                    p_t: 6.0,
                    catalog_digest_prefix: cat_pref,
                    detections: vec![Rctd1Detection {
                        x_ref: 600.0 + ei as f32 * 40.0,
                        y_ref: 700.0 + ei as f32 * 10.0,
                        ra_deg: 268.52 + ei as f64 * 0.0012,
                        dec_deg: -28.60 + ei as f64 * 0.0003,
                        flux: 350.0,
                        snr: 18.0,
                        ref_flux: 0.0,
                        peak_conc: 0.35,
                        roundness: 0.0,
                        neg_dipole_ratio: 0.02,
                        nearest_star_sep_px: 20.0,
                        flags: TRANSIENT_FLAG_BLANK_SKY | TRANSIENT_FLAG_HAS_WCS,
                        stamp_9x9: Vec::new(),
                    }],
                };
                let (f, s) = arc.save_epoch_transients(&obs_id, &rctd).unwrap();
                (Some(f), Some(s), Some(1))
            } else {
                (None, None, None)
            };
            m.epochs.push(ArchiveEpochEntry {
                obs_id: obs_id.clone(),
                source_uri: format!(
                    "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/{obs_id}.asdf"
                ),
                start_time: format!(
                    "2026-09-29T{:02}:{:02}:00Z",
                    10 + (ei * 30) / 60,
                    (ei * 30) % 60
                ),
                mid_time: Some(mid_str),
                exp_time_s: Some(56.0),
                hours_since_start: ei as f64 * 0.5,
                filter: Some("F146".into()),
                detector: Some("WFI01".into()),
                conversion_megajanskys: Some(0.215),
                raw_bytes: 1000,
                input_sha256: format!("{ei:064x}"),
                input_etag: None,
                input_version_id: None,
                epoch_file: ef,
                payload_sha256: psha,
                artifact_sha256: asha,
                stamp_file: None,
                stamp_sha256: None,
                transient_file: tf,
                transient_sha256: tsha,
                transient_count: tcnt,
                affine: Affine2D::identity(),
                shift_x: 0.0,
                shift_y: 0.0,
                rotation_arcsec: 0.0,
                align_rms_px: 0.05,
                matched_align_stars: 12,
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
        let meta = ContributionMetadata {
            schema_version: 1,
            sector_id: "gbtds_f1_wfi01".into(),
            region_id: "milky-way-heart".into(),
            tile_gx: Some(10),
            tile_gy: Some(17),
            contributor: contributor.into(),
            exported_date_utc: "2026-12-31".into(),
            profile_version: m.extraction_profile.algorithm_version.clone(),
            profile_digest: m.profile_digest.clone(),
            catalog_digest: m.catalog_digest.clone(),
            snapshot_digest: m.snapshot_digest.clone(),
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            epochs_count: n_ep,
            master_stars_count: stars.len(),
            time_span_hours: m.time_span_hours(),
            claims_planet_candidate: false,
            total_bytes: 5000,
        };
        fs::write(
            dir.join("contribution.json"),
            serde_json::to_vec_pretty(&meta).unwrap(),
        )
        .unwrap();
        let receipt = VerificationReceipt {
            schema_version: 1,
            sector_id: "gbtds_f1_wfi01".into(),
            contributor: contributor.into(),
            profile_digest: m.profile_digest.clone(),
            catalog_digest: m.catalog_digest.clone(),
            snapshot_digest: m.snapshot_digest.clone(),
            trust_tier: "ci_replay_verified".into(),
            epochs_replayed: 1,
            all_exact_payload_match: true,
            replay_passed: true,
            first_verified_at: None,
            verified_at: "2026-12-31T00:00:00Z".into(),
        };
        fs::write(
            dir.join("verification.json"),
            serde_json::to_vec_pretty(&receipt).unwrap(),
        )
        .unwrap();
    };

    // Order A: deep 18-ep non-RCTD1 `alice` + shallow 7-ep RCTD1 mover `bob`
    let dir_a = root.join("per_chan_a");
    make_shard(&dir_a, "alice", 18, false);
    make_shard(&dir_a, "bob", 7, true);
    let inv_a = build_community_inventory(&[dir_a], &root.join("inv_pa.json")).unwrap();
    assert_eq!(inv_a.sectors[0].epochs_count, 18);
    assert_eq!(inv_a.sectors[0].transient_epochs_count, 6);
    assert_eq!(
        inv_a.sectors[0].trust_tier, "ci_replay_verified",
        "Different snapshots must NOT become consensus_verified"
    );
    assert_eq!(inv_a.movers.len(), 1, "bob's verified RCTD1 mover MUST be published even though alice owns deeper 18-ep stellar light curves!");
    assert_eq!(inv_a.movers[0].contributor, "bob");
    assert!(inv_a.sectors[0].contributors.contains(&"alice".to_string()));
    assert!(inv_a.sectors[0].contributors.contains(&"bob".to_string()));

    // Order B: reversed (`bob` first as `a_bob`, `alice` second as `z_alice`) -> identical result!
    let dir_b = root.join("per_chan_b");
    make_shard(&dir_b, "a_bob", 7, true);
    make_shard(&dir_b, "z_alice", 18, false);
    let inv_b = build_community_inventory(&[dir_b], &root.join("inv_pb.json")).unwrap();
    assert_eq!(inv_b.sectors[0].epochs_count, 18);
    assert_eq!(inv_b.sectors[0].transient_epochs_count, 6);
    assert_eq!(inv_b.movers.len(), 1, "Order B must preserve a_bob's verified RCTD1 mover when z_alice wins deeper stellar epochs!");
    assert_eq!(inv_b.movers[0].contributor, "a_bob");
    assert!(inv_b.sectors[0]
        .contributors
        .contains(&"z_alice".to_string()));
    assert!(inv_b.sectors[0].contributors.contains(&"a_bob".to_string()));

    // Regression (Issue #32 + per-channel winners): When a deeper RCTD1 shard (`2_dave` 13/12)
    // wins the transient channel under `0_alice` (18/0), `2_dave` becomes `transient_contributor`
    // while ALL verified contributors (`0_alice`, `1_bob`, `2_dave`) remain preserved with pioneer first!
    let dir_c1 = root.join("per_chan_c1");
    make_shard(&dir_c1, "0_alice", 18, false);
    make_shard(&dir_c1, "1_bob", 7, true);
    make_shard(&dir_c1, "2_dave", 13, true);
    let inv_c1 = build_community_inventory(&[dir_c1], &root.join("inv_pc1.json")).unwrap();
    assert_eq!(inv_c1.sectors[0].epochs_count, 18);
    assert_eq!(inv_c1.sectors[0].transient_epochs_count, 12);
    assert_eq!(inv_c1.movers.len(), 1);
    assert_eq!(inv_c1.movers[0].contributor, "2_dave");
    assert_eq!(inv_c1.sectors[0].pioneer.as_deref(), Some("0_alice"));
    assert_eq!(
        inv_c1.sectors[0].active_contributor.as_deref(),
        Some("0_alice")
    );
    assert_eq!(
        inv_c1.sectors[0].transient_contributor.as_deref(),
        Some("2_dave")
    );
    assert_eq!(
        inv_c1.sectors[0].contributors,
        vec![
            "0_alice".to_string(),
            "1_bob".to_string(),
            "2_dave".to_string()
        ],
        "All verified contributors must be preserved chronologically with pioneer first!"
    );
    let c1_stats: BTreeMap<&str, _> = inv_c1
        .contributor_stats
        .iter()
        .map(|s| (s.handle.as_str(), s))
        .collect();
    assert_eq!(c1_stats["0_alice"].verified_sectors, 1);
    assert_eq!(c1_stats["0_alice"].pioneer_sectors, 1);
    assert_eq!(c1_stats["0_alice"].active_sectors, 1);
    assert_eq!(c1_stats["1_bob"].verified_sectors, 1);
    assert_eq!(c1_stats["1_bob"].active_sectors, 0);
    assert_eq!(c1_stats["2_dave"].verified_sectors, 1);
    assert_eq!(c1_stats["2_dave"].active_sectors, 1);

    // Regression (Astra #2): Equal-depth stellar tie-break (`0_alice` 18/0 vs `2_eve` 18/5) MUST
    // compare against the stellar winner's transient count (0), NOT transient winner `1_bob`'s (6)!
    let make_partial_tr_shard = |base: &Path, contributor: &str, n_ep: usize, n_tr: usize| {
        make_shard(base, contributor, n_ep, n_tr > 0);
        if n_tr > 0 && n_tr < n_ep - 1 {
            let dir = base.join("gbtds_f1_wfi01").join(contributor);
            let arc = RomanArchive::open_existing(&dir).unwrap();
            let mut m = arc.load_manifest().unwrap();
            let mut kept = 0usize;
            for ep in &mut m.epochs {
                if ep.transient_file.is_some() {
                    kept += 1;
                    if kept > n_tr {
                        if let Some(tf) = ep.transient_file.take() {
                            let _ = fs::remove_file(dir.join(tf));
                        }
                        ep.transient_sha256 = None;
                        ep.transient_count = None;
                    }
                }
            }
            arc.save_manifest(&mut m).unwrap();
            let mut rcpt: VerificationReceipt =
                serde_json::from_slice(&fs::read(dir.join("verification.json")).unwrap()).unwrap();
            rcpt.snapshot_digest = m.snapshot_digest.clone();
            fs::write(
                dir.join("verification.json"),
                serde_json::to_vec_pretty(&rcpt).unwrap(),
            )
            .unwrap();
        }
    };
    let dir_d1 = root.join("per_chan_d1");
    make_shard(&dir_d1, "0_alice", 18, false);
    make_partial_tr_shard(&dir_d1, "1_bob", 7, 6);
    make_partial_tr_shard(&dir_d1, "2_eve", 18, 5);
    let inv_d1 = build_community_inventory(&[dir_d1], &root.join("inv_pd1.json")).unwrap();
    assert_eq!(inv_d1.sectors[0].epochs_count, 18);
    assert_eq!(inv_d1.sectors[0].transient_epochs_count, 6);
    assert!(
        inv_d1.sectors[0].shard_path.ends_with("2_eve"),
        "2_eve (18/5) must beat 0_alice (18/0) on stellar tie-break even after 1_bob (7/6) raised sector transient count!"
    );
    assert_eq!(inv_d1.movers[0].contributor, "1_bob");
    assert_eq!(inv_d1.sectors[0].pioneer.as_deref(), Some("0_alice"));
    assert_eq!(
        inv_d1.sectors[0].active_contributor.as_deref(),
        Some("2_eve")
    );
    assert_eq!(
        inv_d1.sectors[0].transient_contributor.as_deref(),
        Some("1_bob")
    );
    assert_eq!(
        inv_d1.sectors[0].contributors,
        vec![
            "0_alice".to_string(),
            "1_bob".to_string(),
            "2_eve".to_string()
        ]
    );

    // Batch planner refill, short-batch recommendation, à jour warning & `--allow-repeat` override!
    // Build a synthetic inventory where ALL 18 LMC sectors are complete (35/35 ep),
    // with 2 sectors missing RCTD1 transients (`transient_epochs_count == 0`).
    let lmc_specs = canonical_survey_sectors(Some("1018"));
    let make_lmc_inv = |missing_rctd1_count: usize| {
        let sectors: Vec<InventorySector> = lmc_specs
            .iter()
            .enumerate()
            .map(|(i, s)| InventorySector {
                sector_id: s.sector_id.clone(),
                region_id: s.region_id.clone(),
                region_name: s.region_name.clone(),
                tile_gx: Some(s.tile_gx),
                tile_gy: Some(s.tile_gy),
                filter: Some(s.filter.clone()),
                detector: Some(s.detector.clone()),
                ra_v1: Some(81.8),
                dec_v1: Some(-69.7),
                epochs_count: s.available_epochs,
                transient_epochs_count: if i < missing_rctd1_count { 0 } else { 34 },
                master_stars_count: 10_000,
                time_span_hours: 21.0,
                profile_digest: "p".into(),
                catalog_digest: "c".into(),
                snapshot_digest: format!("s{i}"),
                detection_version: "det-v5".into(),
                trust_tier: "ci_replay_verified".into(),
                contributors: vec!["rokyholler".into()],
                pioneer: Some("rokyholler".into()),
                pioneer_verified_at: Some("2026-12-31T08:00:00Z".into()),
                active_contributor: Some("rokyholler".into()),
                transient_contributor: if i < missing_rctd1_count {
                    None
                } else {
                    Some("rokyholler".into())
                },
                contributions: Vec::new(),
                shard_path: format!("contributions/{}/rokyholler", s.sector_id),
                p1_active_candidates: 0,
                p2_unexplained_signals: 0,
                p3_ruled_out_signals: 0,
            })
            .collect();
        CommunityInventory {
            schema_version: 2,
            repo: "kkollsga/roman-star-analyzer".into(),
            profile_version: "roman-l2-v4-mjy-rce3".into(),
            profile_digest: "p".into(),
            detection_version: "det-v5".into(),
            updated_at: "2026-12-31T08:00:00Z".into(),
            total_sectors: sectors.len(),
            total_epochs: sectors.iter().map(|s| s.epochs_count).sum(),
            total_stars_tracked: sectors.len() * 10_000,
            total_planet_candidates: 0,
            total_known_systems: 0,
            total_medium_confidence: 0,
            total_low_confidence: 0,
            group_counts: BTreeMap::new(),
            group_counts_high: BTreeMap::new(),
            group_counts_medium: BTreeMap::new(),
            group_counts_low: BTreeMap::new(),
            contributors: vec!["rokyholler".into()],
            contributor_stats: Vec::new(),
            sectors,
            discoveries: Vec::new(),
            movers: Vec::new(),
            transients: Vec::new(),
            skipped_shards: Vec::new(),
        }
    };

    let mut preloaded = BTreeMap::new();
    let mut lmc_keys = Vec::new();
    for det_i in 1..=18usize {
        for ep_i in 1..=10usize {
            lmc_keys.push(format!(
                "roman/public/1018/L2/r0101802001001001{:03}_0001_wfi{:02}_f146_cal.asdf",
                ep_i, det_i
            ));
        }
    }
    preloaded.insert("roman/public/1018/L2/r0101802001001".to_string(), lmc_keys);

    // Case 1: 2 sectors missing RCTD1, user asks for `--count 5` -> plans 2 refill sectors + recommends `--count 2`!
    let inv_refill_path = root.join("inv_refill.json");
    fs::write(
        &inv_refill_path,
        serde_json::to_vec_pretty(&make_lmc_inv(2)).unwrap(),
    )
    .unwrap();
    let rep_refill =
        list_survey_sectors_filtered(&inv_refill_path, false, true, Some("1018")).unwrap();
    assert_eq!(rep_refill.refill_sectors, 2);
    assert!(!rep_refill.network_up_to_date);
    let plan_refill = plan_contributor_batch_with_repeat_options(
        &inv_refill_path,
        &root.join("plan_refill.json"),
        &root.join("work_refill"),
        5,
        7,
        Some("1018"),
        false,
        None,
        false,
        Some(&preloaded),
    )
    .unwrap();
    assert_eq!(plan_refill.tasks.len(), 2);
    assert_eq!(plan_refill.recommended_count, Some(2));
    assert!(plan_refill
        .advisory
        .as_deref()
        .unwrap_or("")
        .contains("--count 2"));
    assert!(
        plan_refill.tasks[0].seed_archive.is_none(),
        "Refill scan must run clean fresh RCTD1 extraction"
    );

    // Case 2: 0 sectors missing RCTD1 (network à jour!) -> fails with clear warning unless `--allow-repeat`!
    let inv_ajour_path = root.join("inv_ajour.json");
    fs::write(
        &inv_ajour_path,
        serde_json::to_vec_pretty(&make_lmc_inv(0)).unwrap(),
    )
    .unwrap();
    let rep_ajour =
        list_survey_sectors_filtered(&inv_ajour_path, false, false, Some("1018")).unwrap();
    assert!(rep_ajour.network_up_to_date);
    let err_ajour = plan_contributor_batch_with_repeat_options(
        &inv_ajour_path,
        &root.join("plan_ajour_err.json"),
        &root.join("work_ajour"),
        5,
        7,
        Some("1018"),
        false,
        None,
        false,
        Some(&preloaded),
    )
    .unwrap_err();
    assert!(err_ajour.to_string().contains("à jour"));

    // Case 3: User overrides with `--allow-repeat` -> succeeds with warning advisory + `allow_repeat: true`!
    let plan_repeat = plan_contributor_batch_with_repeat_options(
        &inv_ajour_path,
        &root.join("plan_repeat.json"),
        &root.join("work_repeat"),
        3,
        7,
        Some("1018"),
        false,
        None,
        true,
        Some(&preloaded),
    )
    .unwrap();
    assert_eq!(plan_repeat.tasks.len(), 3);
    assert!(plan_repeat.network_up_to_date);
    assert!(plan_repeat.allow_repeat);
    assert!(plan_repeat
        .advisory
        .as_deref()
        .unwrap_or("")
        .contains("WARNING"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn issue32_pioneer_all_contributors_self_deepening_and_uncapped_upgrade_attribution() {
    use roman_star_analyzer::archive::{
        ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile, RawStarEpoch,
        RomanArchive, ARCHIVE_SCHEMA_VERSION,
    };
    use roman_star_analyzer::share::{
        build_community_inventory, preserve_first_verified_at, resolve_shard_first_verified_at,
        ContributionMetadata, VerificationReceipt,
    };
    use std::collections::BTreeMap;
    use std::path::Path;

    let root = std::env::temp_dir().join(format!("roman_issue32_pioneer_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    // Helper: creates a verified shard with configurable star count, epoch count, transit star IDs,
    // `first_verified_at`, and `verified_at`.
    #[allow(clippy::too_many_arguments)]
    let write_shard = |base: &Path,
                       sector: &str,
                       contributor: &str,
                       n_stars: usize,
                       n_ep: usize,
                       transit_stars: &[(usize, std::ops::Range<usize>)],
                       first_verified_at: Option<&str>,
                       verified_at: &str| {
        let dir = base.join(sector).join(contributor);
        let arc = RomanArchive::open_or_create(&dir).unwrap();
        let stars: Vec<ArchiveStar> = (0..n_stars)
            .map(|id| ArchiveStar {
                id,
                x_ref: 100.0 + (id % 10) as f64 * 25.0,
                y_ref: 100.0 + (id / 10) as f64 * 25.0,
                ra_deg: Some(268.45 + (id % 10) as f64 * 0.002),
                dec_deg: Some(-29.02 + (id / 10) as f64 * 0.002),
                ref_flux_r15: 900.0,
                ref_flux_r25: 1000.0,
                ref_flux_r35: 1050.0,
                ref_snr: 200.0,
                fwhm_px: 1.9,
                sharpness: 0.72,
                roundness: 0.01,
                psf_chi2: 1.0,
                is_extended: false,
            })
            .collect();
        let cat_dig = arc.save_catalog(&stars).unwrap();
        let prof = ExtractionProfile::default();
        let mut m = ArchiveManifest {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            extractor_version: env!("CARGO_PKG_VERSION").to_string(),
            profile_digest: prof.digest(),
            extraction_profile: prof,
            catalog_digest: cat_dig,
            snapshot_digest: String::new(),
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            ra_v1: Some(268.45),
            dec_v1: Some(-29.02),
            pixel_scale_arcsec: 0.11,
            pixel_area_sr: 2.84e-13,
            stamp_size: 15,
            master_obs_id: "r0105402002001001001_0001_wfi01_f146_cal".into(),
            master_stars_count: stars.len(),
            total_detected_ref_stars: stars.len(),
            stamps_archived: false,
            transients_archived: false,
            ref_frame_digest: None,
            master_dia_digest: None,
            ref_diff_bootstrap_obs_ids: None,
            saturated_cores: None,
            raw_bytes_ingested_total: 1000 * n_ep as u64,
            archive_bytes_total: 0,
            compression_ratio: 0.0,
            epochs: Vec::new(),
        };
        for ei in 0..n_ep {
            let obs_id = format!("r0105402002001001{:03}_0001_wfi01_f146_cal", ei + 1);
            let recs: Vec<RawStarEpoch> = (0..n_stars)
                .map(|id| {
                    let in_dip = transit_stars
                        .iter()
                        .any(|(sid, rng)| *sid == id && rng.contains(&ei));
                    let sc = if in_dip { 0.965 } else { 1.0 };
                    RawStarEpoch {
                        flux_r15: 900.0 * sc,
                        flux_r25: 1000.0 * sc,
                        flux_r35: 1050.0 * sc,
                        err_r15: 1.0,
                        err_r25: 1.0,
                        err_r35: 1.0,
                        sky_bg: 1.0,
                        sky_rms: 0.1,
                        dx_px: 0.0,
                        dy_px: 0.0,
                        dq_r15: 0,
                        dq_r25: 0,
                        dq_r35: 0,
                        flags: RawStarEpoch::FLAG_IN_BOUNDS
                            | RawStarEpoch::FLAG_CLEAN_R15
                            | RawStarEpoch::FLAG_CLEAN_R25
                            | RawStarEpoch::FLAG_CLEAN_R35,
                        ..Default::default()
                    }
                })
                .collect();
            let (ef, psha, asha) = arc.save_epoch_records(&obs_id, &recs).unwrap();
            m.epochs.push(ArchiveEpochEntry {
                obs_id: obs_id.clone(),
                source_uri: format!(
                    "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/{obs_id}.asdf"
                ),
                start_time: format!("2026-10-01T{:02}:00:00Z", ei % 24),
                mid_time: None,
                exp_time_s: None,
                hours_since_start: ei as f64 * 0.5,
                filter: Some("F146".into()),
                detector: Some("WFI01".into()),
                conversion_megajanskys: Some(0.215),
                raw_bytes: 1000,
                input_sha256: format!("{:064x}", ei + 1),
                input_etag: None,
                input_version_id: None,
                epoch_file: ef,
                payload_sha256: psha,
                artifact_sha256: asha,
                stamp_file: None,
                stamp_sha256: None,
                transient_file: None,
                transient_sha256: None,
                transient_count: None,
                affine: Default::default(),
                shift_x: 0.0,
                shift_y: 0.0,
                rotation_arcsec: 0.0,
                align_rms_px: 0.01,
                matched_align_stars: n_stars,
                alignment_accepted: true,
                global_sky_bg: 1.0,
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
        let meta = ContributionMetadata {
            schema_version: 1,
            contributor: contributor.into(),
            sector_id: sector.into(),
            region_id: "milky-way-heart".into(),
            tile_gx: Some(10),
            tile_gy: Some(17),
            detector: Some("WFI01".into()),
            filter: Some("F146".into()),
            epochs_count: n_ep,
            master_stars_count: n_stars,
            time_span_hours: m.time_span_hours(),
            profile_version: m.extraction_profile.algorithm_version.clone(),
            profile_digest: m.profile_digest.clone(),
            catalog_digest: m.catalog_digest.clone(),
            snapshot_digest: m.snapshot_digest.clone(),
            exported_date_utc: "2026-12-30".into(),
            claims_planet_candidate: !transit_stars.is_empty(),
            total_bytes: 1000,
        };
        fs::write(
            dir.join("contribution.json"),
            serde_json::to_vec_pretty(&meta).unwrap(),
        )
        .unwrap();
        let receipt = VerificationReceipt {
            schema_version: 1,
            sector_id: sector.into(),
            contributor: contributor.into(),
            profile_digest: m.profile_digest.clone(),
            catalog_digest: m.catalog_digest.clone(),
            snapshot_digest: m.snapshot_digest.clone(),
            trust_tier: "ci_replay_verified".into(),
            epochs_replayed: 1,
            all_exact_payload_match: true,
            replay_passed: true,
            first_verified_at: first_verified_at.map(str::to_string),
            verified_at: verified_at.into(),
        };
        fs::write(
            dir.join("verification.json"),
            serde_json::to_vec_pretty(&receipt).unwrap(),
        )
        .unwrap();
        (dir, meta, receipt)
    };

    // 1. First-come-first-served Pioneer preservation in BOTH lexicographical orders when
    //    deepened by a later contributor (zoe pioneers first -> alice deepens; and vice versa).
    let case1 = root.join("lex_order_1");
    write_shard(
        &case1,
        "gbtds_f6_wfi12",
        "zoe_pioneer",
        12,
        12,
        &[(5, 4..7)],
        None,
        "2026-12-30T06:00:00Z",
    );
    write_shard(
        &case1,
        "gbtds_f6_wfi12",
        "alice_deepener",
        12,
        20,
        &[(5, 4..7), (8, 12..15)],
        None,
        "2026-12-31T12:00:00Z",
    );
    let inv1 = build_community_inventory(&[case1], &root.join("inv_lex1.json")).unwrap();
    let s1 = &inv1.sectors[0];
    assert_eq!(s1.pioneer.as_deref(), Some("zoe_pioneer"));
    assert_eq!(
        s1.pioneer_verified_at.as_deref(),
        Some("2026-12-30T06:00:00Z")
    );
    assert_eq!(s1.active_contributor.as_deref(), Some("alice_deepener"));
    assert_eq!(s1.contributors, vec!["zoe_pioneer", "alice_deepener"]);
    assert_eq!(s1.epochs_count, 20);
    // Star #5 was already detected by zoe_pioneer -> retains first-detector credit + deepened_by!
    let d5 = inv1.discoveries.iter().find(|d| d.star_id == 5).unwrap();
    assert_eq!(d5.contributor, "zoe_pioneer");
    assert_eq!(d5.deepened_by.as_deref(), Some("alice_deepener"));
    assert_eq!(d5.sector_pioneer.as_deref(), Some("zoe_pioneer"));
    // Star #8 was newly detected in alice_deepener's deeper scan -> credited to alice_deepener!
    let d8 = inv1.discoveries.iter().find(|d| d.star_id == 8).unwrap();
    assert_eq!(d8.contributor, "alice_deepener");
    assert_eq!(d8.deepened_by, None);
    assert_eq!(d8.sector_pioneer.as_deref(), Some("zoe_pioneer"));
    // Never drop any verified contributor to 0 sectors!
    let st1: BTreeMap<&str, _> = inv1
        .contributor_stats
        .iter()
        .map(|c| (c.handle.as_str(), c))
        .collect();
    assert_eq!(st1["zoe_pioneer"].verified_sectors, 1);
    assert_eq!(st1["zoe_pioneer"].pioneer_sectors, 1);
    assert_eq!(st1["zoe_pioneer"].verified_epochs, 12);
    assert_eq!(st1["zoe_pioneer"].high_count, 1);
    assert_eq!(st1["alice_deepener"].verified_sectors, 1);
    assert_eq!(st1["alice_deepener"].pioneer_sectors, 0);
    assert_eq!(st1["alice_deepener"].active_sectors, 1);
    assert_eq!(st1["alice_deepener"].verified_epochs, 20);
    assert_eq!(st1["alice_deepener"].high_count, 1);

    // Reversed lexicographical handles (`alpha_pioneer` earlier, `zulu_deepener` later)
    let case2 = root.join("lex_order_2");
    write_shard(
        &case2,
        "gbtds_f6_wfi12",
        "alpha_pioneer",
        12,
        12,
        &[(5, 4..7)],
        None,
        "2026-12-30T06:00:00Z",
    );
    write_shard(
        &case2,
        "gbtds_f6_wfi12",
        "zulu_deepener",
        12,
        20,
        &[(5, 4..7)],
        None,
        "2026-12-31T12:00:00Z",
    );
    let inv2 = build_community_inventory(&[case2], &root.join("inv_lex2.json")).unwrap();
    assert_eq!(inv2.sectors[0].pioneer.as_deref(), Some("alpha_pioneer"));
    assert_eq!(
        inv2.sectors[0].active_contributor.as_deref(),
        Some("zulu_deepener")
    );
    assert_eq!(
        inv2.sectors[0].contributors,
        vec!["alpha_pioneer", "zulu_deepener"]
    );
    assert_eq!(inv2.discoveries[0].contributor, "alpha_pioneer");
    assert_eq!(
        inv2.discoveries[0].deepened_by.as_deref(),
        Some("zulu_deepener")
    );

    // 2. Self-deepening by Pioneer preserves original `first_verified_at` even when a second
    //    contributor scanned in between (preventing self-deepening from losing Pioneer status!).
    let case3 = root.join("self_deepen");
    let (pioneer_dir, pioneer_meta, _) = write_shard(
        &case3,
        "gbtds_f3_wfi07",
        "rokyholler",
        12,
        12,
        &[(5, 4..7)],
        Some("2026-12-31T00:05:09Z"),
        "2026-12-31T00:05:09Z",
    );
    let preserved = preserve_first_verified_at(
        &pioneer_dir,
        "gbtds_f3_wfi07",
        "rokyholler",
        "2027-01-01T02:16:24Z",
    );
    assert_eq!(preserved, "2026-12-31T00:05:09Z");
    // Simulate self-deepening to 20 epochs with later `verified_at` but preserved `first_verified_at`:
    let (_, _, deepened_rcpt) = write_shard(
        &case3,
        "gbtds_f3_wfi07",
        "rokyholler",
        12,
        20,
        &[(5, 4..7)],
        Some(&preserved),
        "2027-01-01T02:16:24Z",
    );
    assert_eq!(
        resolve_shard_first_verified_at(&pioneer_dir, &deepened_rcpt, &pioneer_meta),
        "2026-12-31T00:05:09Z"
    );
    write_shard(
        &case3,
        "gbtds_f3_wfi07",
        "justinjhendrick",
        12,
        12,
        &[(5, 4..7)],
        None,
        "2026-12-31T07:24:09Z",
    );
    let inv3 = build_community_inventory(&[case3], &root.join("inv_self.json")).unwrap();
    assert_eq!(inv3.sectors[0].pioneer.as_deref(), Some("rokyholler"));
    assert_eq!(
        inv3.sectors[0].contributors,
        vec!["rokyholler", "justinjhendrick"]
    );
    let st3: BTreeMap<&str, _> = inv3
        .contributor_stats
        .iter()
        .map(|c| (c.handle.as_str(), c))
        .collect();
    assert_eq!(st3["rokyholler"].verified_sectors, 1);
    assert_eq!(st3["rokyholler"].pioneer_sectors, 1);
    assert_eq!(st3["justinjhendrick"].verified_sectors, 1);
    assert_eq!(st3["justinjhendrick"].pioneer_sectors, 0);

    // 3. Equal-epoch uncapped `master_stars_count` upgrade:
    //    20-epoch 25-star cloud shard beats 20-epoch 12-star Pioneer shard on `master_stars_count`,
    //    preserving Pioneer + all contributors + first-detector sky-coord match (<= 0.5") +
    //    `deepened_by`, while newly discovered star #20 (only in 25-star catalog!) credits cloud!
    let case4 = root.join("uncapped_upgrade");
    write_shard(
        &case4,
        "gbtds_f1_wfi03",
        "kkollsga",
        12,
        20,
        &[(5, 4..7)],
        None,
        "2026-12-30T00:00:00Z",
    );
    write_shard(
        &case4,
        "gbtds_f1_wfi03",
        "cloud_uncapped",
        25,
        20,
        &[(5, 4..7), (20, 12..15)],
        None,
        "2027-01-02T00:00:00Z",
    );
    let inv4 = build_community_inventory(&[case4], &root.join("inv_uncapped.json")).unwrap();
    let s4 = &inv4.sectors[0];
    assert_eq!(s4.master_stars_count, 25);
    assert_eq!(s4.pioneer.as_deref(), Some("kkollsga"));
    assert_eq!(s4.active_contributor.as_deref(), Some("cloud_uncapped"));
    assert_eq!(s4.contributors, vec!["kkollsga", "cloud_uncapped"]);
    assert!(s4.shard_path.ends_with("cloud_uncapped"));
    // Star #5 matched across DIFFERENT catalog_digests via <= 0.5" sky coordinates!
    let u5 = inv4.discoveries.iter().find(|d| d.star_id == 5).unwrap();
    assert_eq!(u5.contributor, "kkollsga");
    assert_eq!(u5.deepened_by.as_deref(), Some("cloud_uncapped"));
    assert_eq!(u5.sector_pioneer.as_deref(), Some("kkollsga"));
    // Star #20 exists only in the uncapped 25-star shard -> credited to cloud_uncapped!
    let u20 = inv4.discoveries.iter().find(|d| d.star_id == 20).unwrap();
    assert_eq!(u20.contributor, "cloud_uncapped");
    assert_eq!(u20.deepened_by, None);
    assert_eq!(u20.sector_pioneer.as_deref(), Some("kkollsga"));
    let st4: BTreeMap<&str, _> = inv4
        .contributor_stats
        .iter()
        .map(|c| (c.handle.as_str(), c))
        .collect();
    assert_eq!(st4["kkollsga"].verified_sectors, 1);
    assert_eq!(st4["kkollsga"].pioneer_sectors, 1);
    assert_eq!(st4["kkollsga"].high_count, 1);
    assert_eq!(st4["cloud_uncapped"].verified_sectors, 1);
    assert_eq!(st4["cloud_uncapped"].active_sectors, 1);
    assert_eq!(st4["cloud_uncapped"].high_count, 1);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn preserved_acknowledgments_and_release_backed_gz_shards_keep_pioneer_credits_and_fail_closed() {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use roman_star_analyzer::archive::ExtractionProfile;
    use std::collections::BTreeMap;
    use std::io::Write;

    let root = PathBuf::from(format!("/tmp/roman_ack_rel_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let contrib_root = root.join("contributions");
    let shard = contrib_root.join("gbtds_f1_wfi05").join("kkollsga");
    let ana = shard.join("analysis");
    fs::create_dir_all(&ana).unwrap();

    let prof = ExtractionProfile::default();
    let prof_digest = prof.digest();
    let cat_digest = "a".repeat(64);
    let snap_digest = "b".repeat(64);

    let manifest = serde_json::json!({
        "schemaVersion": 3,
        "extractorVersion": "roman-star-analyzer 0.3.0",
        "detector": "WFI05",
        "filter": "F146",
        "raV1": 268.75,
        "decV1": -28.65,
        "pixelScaleArcsec": 0.11,
        "pixelAreaSr": 2.84e-13,
        "stampSize": 15,
        "masterObsId": "ep_00",
        "masterStarsCount": 200000,
        "stampsArchived": false,
        "extractionProfile": prof,
        "profileDigest": prof_digest,
        "catalogDigest": cat_digest,
        "snapshotDigest": snap_digest,
        "transientsArchived": true,
        "rawBytesIngestedTotal": 35000,
        "archiveBytesTotal": 1000,
        "compressionRatio": 35.0,
        "epochs": (0..35).map(|i| serde_json::json!({
            "sourceUri": format!("https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/ep_{i:02}.asdf"),
            "obsId": format!("ep_{i:02}"),
            "startTime": format!("2026-10-01T00:{:02}:00Z", i),
            "hoursSinceStart": i as f64 * 0.15,
            "rawBytes": 1000,
            "inputSha256": format!("{:064x}", i + 1),
            "epochFile": format!("epochs/ep_{i:02}.rce3"),
            "payloadSha256": format!("{:064x}", i + 101),
            "artifactSha256": format!("{:064x}", i + 201),
            "transientFile": format!("epochs/ep_{i:02}.rctd1"),
            "affine": roman_star_analyzer::timeseries::Affine2D::identity(),
            "shiftX": 0.0, "shiftY": 0.0, "rotationArcsec": 0.0,
            "alignRmsPx": 0.02, "matchedAlignStars": 100, "alignmentAccepted": true,
            "globalSkyBg": 10.0, "zeropointR25Est": 1.0
        })).collect::<Vec<_>>()
    });
    let _parsed: roman_star_analyzer::archive::ArchiveManifest =
        serde_json::from_value(manifest.clone()).unwrap();
    fs::write(
        shard.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        shard.join("contribution.json"),
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "sectorId": "gbtds_f1_wfi05",
            "regionId": "milky-way-heart",
            "tileGx": 10,
            "tileGy": 17,
            "contributor": "kkollsga",
            "exportedDateUtc": "2027-01-02",
            "profileVersion": prof.algorithm_version,
            "profileDigest": prof_digest,
            "catalogDigest": cat_digest,
            "snapshotDigest": snap_digest,
            "epochsCount": 35,
            "masterStarsCount": 200000,
            "timeSpanHours": 5.1,
            "claimsPlanetCandidate": false,
            "totalBytes": 1024
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        shard.join("release_ref.json"),
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "releaseTag": "roman-det-v11-data",
            "assetName": "roman-v11-bulge-108chips.tar.gz"
        }))
        .unwrap(),
    )
    .unwrap();

    // Minimal valid ProofPacket compressed as proof_packets.json.gz
    let pkts = vec![roman_star_analyzer::timeseries::ProofPacket {
        star_id: 42,
        classification: "eclipsing_binary".to_string(),
        discovery_group: Some(roman_star_analyzer::planet::DiscoveryGroup::EclipsingBinary),
        evidence_badge: None,
        confidence: Some("HIGH".to_string()),
        confidence_reasons: Vec::new(),
        confidence_policy_version: Some(1),
        psf_evidence: Some(roman_star_analyzer::confidence::ChannelEvidence::Confirmed),
        dia_evidence: Some(roman_star_analyzer::confidence::ChannelEvidence::Confirmed),
        vetting_status: "PASS".to_string(),
        aperture_used: "R25".to_string(),
        catalog_digest: cat_digest.clone(),
        snapshot_digest: snap_digest.clone(),
        x_ref: 100.0,
        y_ref: 200.0,
        ra_deg: Some(268.75100),
        dec_deg: Some(-28.65100),
        ra_v1: Some(268.75),
        dec_v1: Some(-28.65),
        median_ab_mag: 18.5,
        median_snr: 90.0,
        amplitude_mag: 0.12,
        var_chi2_red: 12.0,
        von_neumann_eta: 0.45,
        max_dip_sigma: 10.5,
        max_spike_sigma: 1.0,
        aperture_blend_ratio: 1.0,
        fwhm_px: 1.8,
        sharpness: 0.9,
        roundness: 0.05,
        is_extended: false,
        centroid_rms_px: 0.03,
        event_centroid_shift_px: 0.04,
        ref_epoch: Some(0),
        min_epoch: 5,
        max_epoch: 10,
        planet_analysis: roman_star_analyzer::planet::PlanetAnalysis::default(),
        light_curve: (0..20)
            .map(|i| roman_star_analyzer::timeseries::LightCurvePoint {
                epoch_idx: i,
                hours: i as f64 * 0.2,
                flux: 1000.0,
                flux_err: 5.0,
                rel_flux: 1.0,
                ab_mag: 18.5,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_clean: true,
            })
            .collect(),
        comparison_stars: Vec::new(),
        stamp_size: 15,
        stamp_ref: Vec::new(),
        stamp_min: Vec::new(),
        stamp_max: Vec::new(),
        stamp_diff: Vec::new(),
        epoch_stamps: Vec::new(),
    }];
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&serde_json::to_vec(&pkts).unwrap()).unwrap();
    fs::write(ana.join("proof_packets.json.gz"), gz.finish().unwrap()).unwrap();

    // Write acknowledgments.json crediting rokyholler as permanent Pioneer & first-detector!
    let inv_dir = root.join("inventory");
    fs::create_dir_all(&inv_dir).unwrap();
    fs::write(
        inv_dir.join("acknowledgments.json"),
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "sectors": {
                "gbtds_f1_wfi05": {
                    "sectorId": "gbtds_f1_wfi05",
                    "pioneer": "rokyholler",
                    "pioneerVerifiedAt": "2026-12-30T10:00:00Z",
                    "contributions": [{
                        "contributor": "rokyholler",
                        "epochsCount": 35,
                        "transientEpochsCount": 35,
                        "masterStarsCount": 10000,
                        "firstVerifiedAt": "2026-12-30T10:00:00Z",
                        "verifiedAt": "2026-12-30T10:00:00Z",
                        "trustTier": "ci_replay_verified",
                        "isPioneer": true,
                        "isActiveStellar": true,
                        "isActiveTransient": true
                    }]
                }
            },
            "firstDetectors": {
                "gbtds_f1_wfi05": [{
                    "raDeg": 268.75105,
                    "decDeg": -28.65102,
                    "contributor": "rokyholler",
                    "kind": "discovery"
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. Without verification.json -> MUST fail closed (0 sectors published)!
    let inv_unverified = build_community_inventory(
        std::slice::from_ref(&contrib_root),
        &inv_dir.join("community_inventory.json"),
    )
    .unwrap();
    assert_eq!(
        inv_unverified.sectors.len(),
        0,
        "release-backed shard without verification.json must be rejected"
    );

    // 2. With valid snapshot-bound verification.json -> loads .json.gz AND preserves Pioneer!
    fs::write(
        shard.join("verification.json"),
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "verifiedAt": "2027-01-02T17:30:00Z",
            "verifierVersion": "test",
            "trustTier": "cloud_v11_verified",
            "contributor": "kkollsga",
            "sectorId": "gbtds_f1_wfi05",
            "profileDigest": prof_digest,
            "catalogDigest": cat_digest,
            "snapshotDigest": snap_digest,
            "epochsReplayed": 35,
            "allExactPayloadMatch": true,
            "replayPassed": true,
        }))
        .unwrap(),
    )
    .unwrap();

    let inv = build_community_inventory(
        std::slice::from_ref(&contrib_root),
        &inv_dir.join("community_inventory.json"),
    )
    .unwrap();
    assert_eq!(inv.sectors.len(), 1);
    let sec = &inv.sectors[0];
    assert_eq!(sec.pioneer.as_deref(), Some("rokyholler"));
    assert_eq!(sec.active_contributor.as_deref(), Some("kkollsga"));
    assert_eq!(sec.contributors, vec!["rokyholler", "kkollsga"]);
    assert_eq!(inv.discoveries.len(), 1);
    assert_eq!(inv.discoveries[0].contributor, "rokyholler");
    assert_eq!(inv.discoveries[0].deepened_by.as_deref(), Some("kkollsga"));
    assert_eq!(
        inv.discoveries[0].sector_pioneer.as_deref(),
        Some("rokyholler")
    );
    let stats: BTreeMap<&str, _> = inv
        .contributor_stats
        .iter()
        .map(|c| (c.handle.as_str(), c))
        .collect();
    assert_eq!(stats["rokyholler"].pioneer_sectors, 1);
    assert_eq!(stats["rokyholler"].verified_sectors, 1);
    assert_eq!(stats["rokyholler"].verified_epochs, 35);
    assert_eq!(stats["kkollsga"].active_sectors, 1);

    let _ = fs::remove_dir_all(&root);
}
