use roman_star_analyzer::archive::{
    ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile, RawStarEpoch, RomanArchive,
    ARCHIVE_SCHEMA_VERSION,
};
use roman_star_analyzer::confidence::{
    evaluate_mover_confidence, evaluate_new_source_confidence,
    evaluate_new_source_confidence_with_stamp, evaluate_stellar_confidence, Confidence,
    Disposition, ReasonCode, StellarConfidenceInput, CONFIDENCE_POLICY_VERSION,
};
use roman_star_analyzer::planet::{DiscoveryGroup, PlanetAnalysis, TransitFit};
use roman_star_analyzer::share::{build_community_inventory, VerificationReceipt};
use roman_star_analyzer::timeseries::{reanalyze_archive, Affine2D, ReanalyzeConfig};
use roman_star_analyzer::transients::{
    Rctd1Detection, Rctd1Epoch, TRANSIENT_FLAG_BLANK_SKY, TRANSIENT_FLAG_HAS_WCS,
};
use std::fs;

fn round_psf_stamp() -> Vec<f32> {
    let mut s = vec![0.0f32; 81];
    for r in 0..9 {
        for c in 0..9 {
            let d2 = ((r as f32 - 4.0).powi(2) + (c as f32 - 4.0).powi(2)) / (2.0 * 0.9 * 0.9);
            s[r * 9 + c] = 100.0 * (-d2).exp();
        }
    }
    s
}

#[test]
fn confidence_engine_three_tier_boundaries_and_hard_vetoes() {
    // 1. Hard-vetoed transit -> VETOED (never HIGH, MEDIUM, or LOW)
    let strong_tr = PlanetAnalysis {
        transit: Some(TransitFit {
            period_hr: Some(6.0),
            t_mid_hr: 2.0,
            duration_hr: 0.8,
            depth: 0.02,
            rp_over_rs: 0.141,
            est_radius_earth: 15.0,
            est_radius_jupiter: 1.34,
            est_mass_earth: 300.0,
            est_mass_jupiter: 0.94,
            assumed_host_r_sun: 1.0,
            bls_snr: 12.0,
            beta_red: 1.0,
            valid_in_transit: 5,
            odd_even_ratio: Some(1.02),
            sec_eclipse_snr: 0.5,
            regime: "jupiter".into(),
            model_rel_flux: vec![1.0; 20],
        }),
        valid_epochs_used: 20,
        ..Default::default()
    };
    let veto_dec = evaluate_stellar_confidence(&StellarConfidenceInput {
        discovery_group: DiscoveryGroup::PlanetOrLens,
        classification: "transit_candidate",
        vetting_status: "PSF_MISMATCH",
        clean_epochs: 20,
        amp_mag: 0.02,
        max_dip_sigma: 8.0,
        max_spike_sigma: 1.0,
        planet_analysis: &strong_tr,
        psf_confirmed: false,
        dia_confirmed: false,
        psf_available: true,
        hard_vetoes: vec![ReasonCode::PsfContradicted],
        ambiguity_reasons: Vec::new(),
    });
    assert_eq!(veto_dec.disposition, Disposition::Vetoed);
    assert_eq!(veto_dec.confidence_label(), "VETOED");
    assert_eq!(veto_dec.policy_version, CONFIDENCE_POLICY_VERSION);

    // 2. Clean 20-epoch transit with PSF confirmation -> HIGH
    let high_dec = evaluate_stellar_confidence(&StellarConfidenceInput {
        discovery_group: DiscoveryGroup::PlanetOrLens,
        classification: "transit_candidate",
        vetting_status: "PASS",
        clean_epochs: 20,
        amp_mag: 0.02,
        max_dip_sigma: 8.0,
        max_spike_sigma: 1.0,
        planet_analysis: &strong_tr,
        psf_confirmed: true,
        dia_confirmed: true,
        psf_available: true,
        hard_vetoes: Vec::new(),
        ambiguity_reasons: Vec::new(),
    });
    assert_eq!(
        high_dec.disposition,
        Disposition::Eligible(Confidence::High)
    );

    // 3. Odd/even ambiguous 20-epoch transit -> MEDIUM (ODD_EVEN_AMBIGUOUS)
    let mut oe_tr = strong_tr.clone();
    oe_tr.transit.as_mut().unwrap().odd_even_ratio = Some(1.65);
    let med_oe = evaluate_stellar_confidence(&StellarConfidenceInput {
        discovery_group: DiscoveryGroup::PlanetOrLens,
        classification: "transit_candidate",
        vetting_status: "PASS",
        clean_epochs: 20,
        amp_mag: 0.02,
        max_dip_sigma: 8.0,
        max_spike_sigma: 1.0,
        planet_analysis: &oe_tr,
        psf_confirmed: true,
        dia_confirmed: false,
        psf_available: true,
        hard_vetoes: Vec::new(),
        ambiguity_reasons: Vec::new(),
    });
    assert_eq!(
        med_oe.disposition,
        Disposition::Eligible(Confidence::Medium)
    );
    assert!(med_oe.reasons.contains(&ReasonCode::OddEvenAmbiguous));

    // 4. Sparse 10-epoch clean transit -> LOW (SPARSE_COVERAGE)
    let low_sparse = evaluate_stellar_confidence(&StellarConfidenceInput {
        discovery_group: DiscoveryGroup::PlanetOrLens,
        classification: "transit_candidate",
        vetting_status: "PASS",
        clean_epochs: 10,
        amp_mag: 0.02,
        max_dip_sigma: 8.0,
        max_spike_sigma: 1.0,
        planet_analysis: &strong_tr,
        psf_confirmed: true,
        dia_confirmed: false,
        psf_available: true,
        hard_vetoes: Vec::new(),
        ambiguity_reasons: Vec::new(),
    });
    assert_eq!(
        low_sparse.disposition,
        Disposition::Eligible(Confidence::Low)
    );
    assert!(low_sparse.reasons.contains(&ReasonCode::SparseCoverage));

    // 5. Unexplained signal never reaches HIGH (caps at MEDIUM >= 6σ, LOW < 6σ)
    let unexp_med = evaluate_stellar_confidence(&StellarConfidenceInput {
        discovery_group: DiscoveryGroup::UnexplainedSignal,
        classification: "variable_star",
        vetting_status: "PASS",
        clean_epochs: 24,
        amp_mag: 0.15,
        max_dip_sigma: 7.5,
        max_spike_sigma: 1.2,
        planet_analysis: &PlanetAnalysis {
            valid_epochs_used: 24,
            ..Default::default()
        },
        psf_confirmed: true,
        dia_confirmed: false,
        psf_available: true,
        hard_vetoes: Vec::new(),
        ambiguity_reasons: Vec::new(),
    });
    assert_eq!(
        unexp_med.disposition,
        Disposition::Eligible(Confidence::Medium)
    );

    // 6. Movers: 8-frame clean WCS fast asteroid -> HIGH; 5-frame -> MEDIUM; no WCS -> LOW
    assert_eq!(
        evaluate_mover_confidence(8, true, 0.55, 180.0, 22.0, 4).disposition,
        Disposition::Eligible(Confidence::High)
    );
    assert_eq!(
        evaluate_mover_confidence(5, true, 0.60, 40.0, 12.0, 2).disposition,
        Disposition::Eligible(Confidence::Medium)
    );
    assert_eq!(
        evaluate_mover_confidence(8, false, 0.50, 180.0, 22.0, 4).disposition,
        Disposition::Eligible(Confidence::Low)
    );

    // 7. New sources: 6-ep dithered blank-sky -> HIGH; 4-ep crowded -> MEDIUM; 3-ep -> LOW; 0 stamps -> INSUFFICIENT
    assert_eq!(
        evaluate_new_source_confidence(6, 3, true, 0.12, 15.0, 3, 0.2).disposition,
        Disposition::Eligible(Confidence::High)
    );
    let crowded_ns = evaluate_new_source_confidence(6, 3, true, 0.15, 12.0, 3, 4.5);
    assert_eq!(
        crowded_ns.disposition,
        Disposition::Eligible(Confidence::Medium)
    );
    assert!(crowded_ns.reasons.contains(&ReasonCode::CrowdedField));
    assert_eq!(
        evaluate_new_source_confidence(3, 2, true, 0.15, 9.0, 2, 0.1).disposition,
        Disposition::Eligible(Confidence::Low)
    );
    assert_eq!(
        evaluate_new_source_confidence(6, 3, true, 0.12, 15.0, 0, 0.1).disposition,
        Disposition::InsufficientEvidence
    );

    // 8. New-source stamp artifact vetting: trailed spikes & negative dipoles -> VETOED
    let trailed_morph = roman_star_analyzer::cutout::StampMorphology {
        axis_ratio: 2.79,
        trail_angle_deg: 46.1,
        fwhm_major_px: 4.70,
        fwhm_minor_px: 1.69,
        trailed: true,
    };
    let clean_morph = roman_star_analyzer::cutout::StampMorphology {
        axis_ratio: 1.25,
        trail_angle_deg: 12.0,
        fwhm_major_px: 1.85,
        fwhm_minor_px: 1.48,
        trailed: false,
    };
    let mut dipole_stamp = vec![0.0f32; 81];
    dipole_stamp[40] = 80.0;
    dipole_stamp[15] = -52.0;
    let mut clean_stamp = vec![0.0f32; 81];
    clean_stamp[40] = 80.0;
    clean_stamp[15] = -2.0;
    assert_eq!(
        evaluate_new_source_confidence_with_stamp(
            6,
            6,
            true,
            0.15,
            389.5,
            2,
            0.5,
            Some(&trailed_morph),
            &clean_stamp
        )
        .disposition,
        Disposition::Vetoed
    );
    assert_eq!(
        evaluate_new_source_confidence_with_stamp(
            6,
            6,
            true,
            0.15,
            389.5,
            2,
            0.5,
            Some(&clean_morph),
            &dipole_stamp
        )
        .disposition,
        Disposition::Vetoed
    );
    assert_eq!(
        evaluate_new_source_confidence_with_stamp(
            6,
            6,
            true,
            0.15,
            120.0,
            6,
            0.2,
            Some(&clean_morph),
            &clean_stamp
        )
        .disposition,
        Disposition::Eligible(Confidence::High)
    );
}

#[test]
fn det_v8_preserves_medium_followups_excludes_vetoed_and_fails_closed_on_corrupt_rctd1() {
    let dir = std::env::temp_dir().join(format!(
        "roman_det_v8_phase1_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    let shard_dir = dir.join("gbtds_f1_wfi01").join("alice");
    let arc = RomanArchive::open_or_create(&shard_dir).unwrap();

    let n_stars = 70usize;
    let n_epochs = 20usize;
    let catalog: Vec<ArchiveStar> = (0..n_stars)
        .map(|id| ArchiveStar {
            id,
            x_ref: 200.0 + (id % 10) as f64 * 120.0,
            y_ref: 200.0 + (id / 10) as f64 * 120.0,
            ra_deg: Some(266.4 + id as f64 * 0.001),
            dec_deg: Some(-29.0 + id as f64 * 0.001),
            ref_flux_r15: 900.0,
            ref_flux_r25: 1000.0,
            ref_flux_r35: 1050.0,
            ref_snr: 90.0,
            fwhm_px: 2.0,
            sharpness: 0.35,
            roundness: 0.02,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_dig = arc.save_catalog(&catalog).unwrap();
    let profile = ExtractionProfile::default();
    let mut manifest = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        extraction_profile: profile.clone(),
        profile_digest: profile.digest(),
        catalog_digest: cat_dig,
        snapshot_digest: String::new(),
        master_obs_id: "r0105402002001001001_0001_wfi01_f146_cal".into(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        pixel_scale_arcsec: 0.11,
        pixel_area_sr: 2.84e-13,
        ra_v1: Some(266.4),
        dec_v1: Some(-29.0),
        total_detected_ref_stars: n_stars,
        master_stars_count: n_stars,
        stamp_size: 15,
        stamps_archived: false,
        transients_archived: true,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 20_000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };

    let stamp = round_psf_stamp();
    for ei in 0..n_epochs {
        let obs_id = format!("r0105402002001001{:03}_0001_wfi01_f146_cal", ei + 1);
        let hrs = ei as f64 * 0.5;
        let recs: Vec<RawStarEpoch> = (0..n_stars)
            .map(|id| {
                // Star 0: clean 2-point PSF+DIA confirmed dip -> MEDIUM (CADENCE_LIMITED_2PT)
                // Star 1: PSF-contradicted 3-point dip -> VETOED (PSF_CONTRADICTED)
                // Star 2: clean 3-point PSF+DIA confirmed transit -> HIGH
                // Star 3: chip-wide positive spike artifact on epochs 10..12 -> VETOED (CHIP_SYSTEMATIC)
                let (mult_r25, mult_psf, mult_dia) = if id == 0 && (ei == 6 || ei == 7) {
                    (0.96, 0.96, 0.96)
                } else if id == 1 && (4..7).contains(&ei) {
                    (0.96, 1.0, 1.0)
                } else if id == 2 && (13..16).contains(&ei) {
                    (0.96, 0.96, 0.96)
                } else if id == 3 && (10..13).contains(&ei) {
                    (1.06, 1.06, 1.06)
                } else if (20..35).contains(&id) && (10..13).contains(&ei) {
                    // 15/70 (> 21%) of quiet stars spike +5% on epochs 10..12 -> chip-wide spike systematic!
                    (1.05, 1.05, 1.05)
                } else {
                    (1.0, 1.0, 1.0)
                };
                RawStarEpoch {
                    flux_r15: 900.0 * mult_r25,
                    flux_r25: 1000.0 * mult_r25,
                    flux_r35: 1050.0 * mult_r25,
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
                        | RawStarEpoch::FLAG_CLEAN_R35
                        | RawStarEpoch::FLAG_HAS_PSF_DIA
                        | RawStarEpoch::FLAG_HAS_DIA,
                    flux_psf: 980.0 * mult_psf,
                    err_psf: 1.0,
                    flux_dia: 980.0 * mult_dia,
                    err_dia: 1.0,
                }
            })
            .collect();
        let (ef, psha, asha) = arc.save_epoch_records(&obs_id, &recs).unwrap();

        // Inject a 6-epoch dithered clean blank-sky supernova (epochs 2..8 -> HIGH)
        // and a 4-epoch crowded-field stationary source (epochs 14..18, ref_flux=4.0 -> MEDIUM)
        let mut dets = Vec::new();
        if (2..8).contains(&ei) {
            dets.push(Rctd1Detection {
                x_ref: 1800.0,
                y_ref: 1800.0,
                ra_deg: 266.45,
                dec_deg: -28.95,
                flux: 420.0,
                snr: 18.0,
                ref_flux: 0.1,
                peak_conc: 0.30,
                roundness: 0.02,
                neg_dipole_ratio: 0.04,
                nearest_star_sep_px: 30.0,
                flags: TRANSIENT_FLAG_BLANK_SKY | TRANSIENT_FLAG_HAS_WCS,
                stamp_9x9: stamp.clone(),
            });
        }
        if (14..18).contains(&ei) {
            dets.push(Rctd1Detection {
                x_ref: 2400.0,
                y_ref: 2400.0,
                ra_deg: 266.47,
                dec_deg: -28.93,
                flux: 220.0,
                snr: 11.0,
                ref_flux: 4.0,
                peak_conc: 0.29,
                roundness: 0.03,
                neg_dipole_ratio: 0.05,
                nearest_star_sep_px: 20.0,
                flags: TRANSIENT_FLAG_BLANK_SKY | TRANSIENT_FLAG_HAS_WCS,
                stamp_9x9: stamp.clone(),
            });
        }
        let mut cat_pref = [0u8; 16];
        cat_pref.copy_from_slice(&manifest.catalog_digest.as_bytes()[..16]);
        let mid_iso = format!("2026-10-01T{:02}:{:02}:30Z", (ei / 2) % 24, (ei % 2) * 30);
        let mjd_mid =
            roman_star_analyzer::cutout::parse_iso_seconds(&mid_iso).unwrap() / 86400.0 + 40587.0;
        let rctd = Rctd1Epoch {
            mjd_mid,
            sky_sigma: 1.0,
            p_t: 1.0,
            catalog_digest_prefix: cat_pref,
            detections: dets,
        };
        let (tf, tsha) = arc.save_epoch_transients(&obs_id, &rctd).unwrap();
        let dither = (ei % 4) as f64 * 2.5;
        manifest.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!(
                "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/{obs_id}.asdf"
            ),
            start_time: format!("2026-10-01T{:02}:{:02}:00Z", (ei / 2) % 24, (ei % 2) * 30),
            mid_time: Some(mid_iso),
            exp_time_s: Some(60.0),
            hours_since_start: hrs,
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
            transient_file: Some(tf),
            transient_sha256: Some(tsha),
            transient_count: Some(rctd.detections.len()),
            affine: Affine2D {
                a0: dither,
                a1: 1.0,
                a2: 0.0,
                b0: -dither,
                b1: 0.0,
                b2: 1.0,
            },
            shift_x: dither,
            shift_y: -dither,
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
    arc.save_manifest(&mut manifest).unwrap();
    let receipt = VerificationReceipt {
        schema_version: 1,
        sector_id: "gbtds_f1_wfi01".into(),
        contributor: "alice".into(),
        profile_digest: manifest.profile_digest.clone(),
        catalog_digest: manifest.catalog_digest.clone(),
        snapshot_digest: manifest.snapshot_digest.clone(),
        trust_tier: "ci_replay_verified".into(),
        epochs_replayed: 1,
        all_exact_payload_match: true,
        replay_passed: true,
        first_verified_at: None,
        verified_at: "2026-12-31T00:00:00Z".into(),
    };
    fs::write(
        shard_dir.join("verification.json"),
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();

    // Bounded diagnostic mode (`top_candidates: 12`) preserves VETOED rows in `proof_packets.json`
    // so we can assert both their VETOED labels and that `build_community_inventory` excludes them;
    // uncapped default mode (`top_candidates: 0`) omits VETOED rows directly.
    let (_sum, pkts) = reanalyze_archive(
        &arc,
        &ReanalyzeConfig {
            top_candidates: 12,
            ..Default::default()
        },
    )
    .unwrap();
    let p0 = pkts
        .iter()
        .find(|p| p.star_id == 0)
        .expect("2-pt PSF dip #0");
    assert_eq!(p0.vetting_status, "PASS");
    assert_eq!(p0.confidence.as_deref(), Some("MEDIUM"));
    assert!(p0
        .confidence_reasons
        .contains(&"CADENCE_LIMITED_2PT".to_string()));

    let p1 = pkts
        .iter()
        .find(|p| p.star_id == 1)
        .expect("PSF mismatch #1");
    assert_eq!(p1.vetting_status, "PSF_MISMATCH");
    assert_eq!(p1.confidence.as_deref(), Some("VETOED"));

    let p2 = pkts
        .iter()
        .find(|p| p.star_id == 2)
        .expect("Clean 3-pt transit #2");
    assert_eq!(p2.vetting_status, "PASS");
    assert_eq!(p2.confidence.as_deref(), Some("HIGH"));

    let p3 = pkts.iter().find(|p| p.star_id == 3).expect("Chip spike #3");
    assert_eq!(p3.vetting_status, "EPOCH_SYSTEMATIC");
    assert_eq!(p3.confidence.as_deref(), Some("VETOED"));

    // Inventory MUST publish HIGH #2, MEDIUM #0, exclude VETOED #1 & #3, and separate
    // 6-ep dithered SN (HIGH) from 4-ep crowded SN (MEDIUM)!
    let inv = build_community_inventory(std::slice::from_ref(&dir), &dir.join("inv.json")).unwrap();
    assert!(
        inv.skipped_shards.is_empty(),
        "Unexpected skipped shards: {:?}",
        inv.skipped_shards
    );
    assert!(
        inv.discoveries
            .iter()
            .any(|d| d.star_id == 2 && d.confidence.as_deref() == Some("HIGH")),
        "Expected HIGH star #2, got discoveries={:?}",
        inv.discoveries
    );
    assert!(inv
        .discoveries
        .iter()
        .any(|d| d.star_id == 0 && d.confidence.as_deref() == Some("MEDIUM")));
    assert!(!inv
        .discoveries
        .iter()
        .any(|d| d.star_id == 1 || d.star_id == 3));
    assert_eq!(inv.total_planet_candidates, 1);
    assert_eq!(
        inv.group_counts_high.get("planet_or_lens").copied(),
        Some(1)
    );
    assert_eq!(
        inv.group_counts_medium.get("planet_or_lens").copied(),
        Some(1)
    );
    assert_eq!(
        inv.group_counts_high.get("explosion_transient").copied(),
        Some(1)
    );
    assert_eq!(
        inv.group_counts_medium.get("explosion_transient").copied(),
        Some(1)
    );

    // Fail-closed transient reanalysis:
    // 1) Swapping one valid RCTD1 file with another epoch's valid RCTD1 file MUST fail closed!
    let tf0 = manifest.epochs[0].transient_file.as_ref().unwrap().clone();
    let tf1 = manifest.epochs[1].transient_file.as_ref().unwrap().clone();
    let saved_tf0 = fs::read(shard_dir.join(&tf0)).unwrap();
    fs::copy(shard_dir.join(&tf1), shard_dir.join(&tf0)).unwrap();
    assert!(
        reanalyze_archive(&arc, &ReanalyzeConfig::default()).is_err(),
        "Swapped valid RCTD1 transient file must fail closed on digest/mjd verification"
    );
    // 2) Corrupting an RCTD1 file MUST fail closed even when < 3 transient epochs exist!
    fs::write(shard_dir.join(&tf0), &saved_tf0).unwrap();
    for ep in manifest.epochs.iter_mut().skip(2) {
        ep.transient_file = None;
        ep.transient_sha256 = None;
        ep.transient_count = None;
    }
    arc.save_manifest(&mut manifest).unwrap();
    fs::write(shard_dir.join(&tf0), b"CORRUPT_RCTD1").unwrap();
    assert!(
        reanalyze_archive(&arc, &ReanalyzeConfig::default()).is_err(),
        "Corrupted RCTD1 transient file with only 2 transient epochs must still fail closed"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn astra_gate1_regressions_large_chip_spike_psf_blended_bypass_and_2pt_eb() {
    let dir = std::env::temp_dir().join(format!(
        "roman_astra_g1_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    let shard_dir = dir.join("gbtds_f1_wfi01").join("alice");
    let arc = RomanArchive::open_or_create(&shard_dir).unwrap();

    let n_stars = 70usize;
    let n_epochs = 20usize;
    let catalog: Vec<ArchiveStar> = (0..n_stars)
        .map(|id| ArchiveStar {
            id,
            x_ref: 200.0 + (id % 10) as f64 * 120.0,
            y_ref: 200.0 + (id / 10) as f64 * 120.0,
            ra_deg: Some(266.4 + id as f64 * 0.001),
            dec_deg: Some(-29.0 + id as f64 * 0.001),
            ref_flux_r15: 900.0,
            ref_flux_r25: 1000.0,
            ref_flux_r35: 1050.0,
            ref_snr: 90.0,
            fwhm_px: 2.0,
            sharpness: 0.35,
            roundness: 0.02,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_dig = arc.save_catalog(&catalog).unwrap();
    let profile = ExtractionProfile::default();
    let mut manifest = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        extraction_profile: profile.clone(),
        profile_digest: profile.digest(),
        catalog_digest: cat_dig,
        snapshot_digest: String::new(),
        master_obs_id: "r0105402002001001001_0001_wfi01_f146_cal".into(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        pixel_scale_arcsec: 0.11,
        pixel_area_sr: 2.84e-13,
        ra_v1: Some(266.4),
        dec_v1: Some(-29.0),
        total_detected_ref_stars: n_stars,
        master_stars_count: n_stars,
        stamp_size: 15,
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 20_000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };

    for ei in 0..n_epochs {
        let obs_id = format!("r0105402002001001{:03}_0001_wfi01_f146_cal", ei + 1);
        let hrs = ei as f64 * 0.5;
        let recs: Vec<RawStarEpoch> = (0..n_stars)
            .map(|id| {
                // Star 1: Astra P0 #2 — 6% r15 dip + 4% r25 dip with FLAT PSF/DIA -> MUST be PSF_MISMATCH/VETOED (never BLENDED_BINARY HIGH)!
                // Star 3 + stars 20..35: Astra P0 #1 — synchronized +25% (1.25x) chip-wide jump on epochs 10..12 -> MUST be EPOCH_SYSTEMATIC/VETOED (never HIGH flares)!
                let (m15, m25, mpsf, mdia) = if id == 1 && (4..7).contains(&ei) {
                    (0.94, 0.96, 1.0, 1.0)
                } else if (id == 3 || (20..35).contains(&id)) && (10..13).contains(&ei) {
                    (1.25, 1.25, 1.25, 1.25)
                } else {
                    (1.0, 1.0, 1.0, 1.0)
                };
                RawStarEpoch {
                    flux_r15: 900.0 * m15,
                    flux_r25: 1000.0 * m25,
                    flux_r35: 1050.0 * m25,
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
                        | RawStarEpoch::FLAG_CLEAN_R35
                        | RawStarEpoch::FLAG_HAS_PSF_DIA
                        | RawStarEpoch::FLAG_HAS_DIA,
                    flux_psf: 980.0 * mpsf,
                    err_psf: 1.0,
                    flux_dia: 980.0 * mdia,
                    err_dia: 1.0,
                }
            })
            .collect();
        let (ef, psha, asha) = arc.save_epoch_records(&obs_id, &recs).unwrap();
        manifest.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!(
                "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/{obs_id}.asdf"
            ),
            start_time: format!("2026-10-01T{:02}:{:02}:00Z", (ei / 2) % 24, (ei % 2) * 30),
            mid_time: None,
            exp_time_s: Some(60.0),
            hours_since_start: hrs,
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
            affine: Affine2D::identity(),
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
    arc.save_manifest(&mut manifest).unwrap();
    let receipt = VerificationReceipt {
        schema_version: 1,
        sector_id: "gbtds_f1_wfi01".into(),
        contributor: "alice".into(),
        profile_digest: manifest.profile_digest.clone(),
        catalog_digest: manifest.catalog_digest.clone(),
        snapshot_digest: manifest.snapshot_digest.clone(),
        trust_tier: "ci_replay_verified".into(),
        epochs_replayed: 1,
        all_exact_payload_match: true,
        replay_passed: true,
        first_verified_at: None,
        verified_at: "2026-12-31T00:00:00Z".into(),
    };
    fs::write(
        shard_dir.join("verification.json"),
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();

    let (_sum, pkts) = reanalyze_archive(
        &arc,
        &ReanalyzeConfig {
            top_candidates: 30,
            ..Default::default()
        },
    )
    .unwrap();
    let p1 = pkts
        .iter()
        .find(|p| p.star_id == 1)
        .expect("Star #1 present");
    assert_eq!(
        p1.vetting_status, "PSF_MISMATCH",
        "Flat-PSF deep r15 dip must be PSF_MISMATCH, never BLENDED_BINARY"
    );
    assert_eq!(p1.confidence.as_deref(), Some("VETOED"));

    let p3 = pkts
        .iter()
        .find(|p| p.star_id == 3)
        .expect("Star #3 present");
    assert_eq!(
        p3.vetting_status, "EPOCH_SYSTEMATIC",
        "Synchronized +25% chip-wide jump must be EPOCH_SYSTEMATIC, never a HIGH flare"
    );
    assert_eq!(p3.confidence.as_deref(), Some("VETOED"));

    let inv = build_community_inventory(std::slice::from_ref(&dir), &dir.join("inv.json")).unwrap();
    assert!(
        inv.discoveries.is_empty(),
        "Zero synchronized +25% spike flares or flat-PSF dipoles may publish to inventory, got {:?}",
        inv.discoveries
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn det_v9_visit_weighted_baseline_and_partial_eclipse_morphology() {
    use roman_star_analyzer::timeseries::{
        assign_visit_groups, is_partial_edge_eclipse, visit_weighted_median_flux, LightCurvePoint,
    };

    // 1. Exact time-reversal symmetry on uneven Bulge cadence (5,5,5,5,5,2,2,2,2,2 = 35 epochs)
    let visit_t = [0.0, 0.78, 1.57, 2.35, 3.135, 3.78, 4.14, 4.49, 4.85, 5.20];
    let visit_n = [5usize, 5, 5, 5, 5, 2, 2, 2, 2, 2];
    let mut hours_fwd = Vec::new();
    for (vi, &t0) in visit_t.iter().enumerate() {
        for k in 0..visit_n[vi] {
            hours_fwd.push(t0 + k as f64 * 0.0228);
        }
    }
    let t_max = *hours_fwd.last().unwrap();
    let hours_rev: Vec<f64> = hours_fwd.iter().rev().map(|&t| t_max - t).collect();

    let v_profile = [
        1.12f32, 1.10, 1.11, 1.00, 0.85, 0.70, 0.59, 0.49, 0.39, 0.35,
    ];
    let mut flux_fwd = Vec::new();
    for (vi, &f) in v_profile.iter().enumerate() {
        for _ in 0..visit_n[vi] {
            flux_fwd.push(f * 1000.0);
        }
    }
    let flux_rev: Vec<f32> = flux_fwd.iter().rev().copied().collect();
    let clean = vec![true; flux_fwd.len()];

    let (vg_fwd, nv_fwd) = assign_visit_groups(&hours_fwd);
    let (vg_rev, nv_rev) = assign_visit_groups(&hours_rev);
    assert_eq!(nv_fwd, 10);
    assert_eq!(nv_rev, 10);

    let med_fwd =
        visit_weighted_median_flux(&flux_fwd, &clean, &hours_fwd, &vg_fwd, nv_fwd).unwrap();
    let med_rev =
        visit_weighted_median_flux(&flux_rev, &clean, &hours_rev, &vg_rev, nv_rev).unwrap();
    assert!(
        (med_fwd - med_rev).abs() < 1e-4,
        "Time-weighted visit baseline must be time-reversal symmetric: fwd={med_fwd}, rev={med_rev}"
    );
    // In true clock time (0..5.2h), V1-V4 span 2.745h (52.8% of time) and V5-V10 span 2.455h (47.2%),
    // so the continuous clock-time median lands cleanly on V4 (1000.0) without over-weighting densely
    // packed V6-V10 visits (which would pull it down to 775 and create false outbursts)!
    assert!(
        (med_fwd - 1000.0).abs() < 1.0,
        "Expected continuous clock-time weighted median ~1000, got {med_fwd}"
    );

    // 2. Unit tests for `is_partial_edge_eclipse` across all morphological cases
    let mk_lc = |vals: &[f32]| -> Vec<LightCurvePoint> {
        let mut out = Vec::new();
        let mut idx = 0;
        for (vi, &rf) in vals.iter().enumerate() {
            for k in 0..visit_n[vi] {
                out.push(LightCurvePoint {
                    epoch_idx: idx,
                    hours: visit_t[vi] + k as f64 * 0.0228,
                    flux: rf * 1000.0,
                    flux_err: 5.0,
                    rel_flux: rf,
                    ab_mag: 18.5,
                    dx_px: 0.0,
                    dy_px: 0.0,
                    dq_clean: true,
                });
                idx += 1;
            }
        }
        out
    };
    let pa_empty = PlanetAnalysis::default();
    // Binary #366-like late drop (no egress) -> partial edge
    assert!(is_partial_edge_eclipse(&mk_lc(&v_profile), &pa_empty));
    // Exact time-reversed early rising egress -> partial edge
    let v_rev: Vec<f32> = v_profile.iter().rev().copied().collect();
    assert!(is_partial_edge_eclipse(&mk_lc(&v_rev), &pa_empty));
    // Binary #376-like late drop flattening at V9-V10 (no egress) -> partial edge
    assert!(is_partial_edge_eclipse(
        &mk_lc(&[1.09, 1.08, 1.08, 1.00, 0.87, 0.72, 0.68, 0.62, 0.58, 0.58]),
        &pa_empty
    ));
    // Binary #397-like late eclipse WITH genuine recovery V9-V10 -> complete!
    assert!(!is_partial_edge_eclipse(
        &mk_lc(&[1.11, 1.10, 1.10, 1.00, 0.79, 0.58, 0.52, 0.53, 0.61, 0.73]),
        &pa_empty
    ));
    // Binary #371-like complete symmetric U-eclipse -> complete!
    assert!(!is_partial_edge_eclipse(
        &mk_lc(&[1.06, 1.01, 0.88, 0.67, 0.84, 0.97, 1.01, 1.06, 1.07, 1.04]),
        &pa_empty
    ));
    // Middle flat-bottomed total eclipse (V4-V6 tied at 0.50) -> complete!
    assert!(!is_partial_edge_eclipse(
        &mk_lc(&[1.0, 1.0, 1.0, 0.50, 0.50, 0.50, 1.0, 1.0, 1.0, 1.0]),
        &pa_empty
    ));

    // M2 regressions: `assign_visit_groups` must handle NaN midpoints without merging distinct
    // visits AND must handle unsorted timestamps chronologically!
    let hrs_with_nan = [
        0.0,
        0.02,
        f64::NAN,
        1.0,
        1.02,
        2.0,
        2.02,
        3.0,
        3.02,
        4.0,
        4.02,
    ];
    let (vg_nan, nv_nan) = assign_visit_groups(&hrs_with_nan);
    assert_eq!(
        nv_nan, 5,
        "NaN midpoint must never merge neighboring finite visits"
    );
    assert_eq!(vg_nan[2], usize::MAX);
    assert_ne!(vg_nan[1], vg_nan[3]);

    let hrs_unsorted = [5.0, 0.0, 2.0, 1.0, 4.0, 3.0];
    let (vg_unsorted, nv_unsorted) = assign_visit_groups(&hrs_unsorted);
    assert_eq!(
        nv_unsorted, 6,
        "Unsorted distinct visits must yield 6 visit groups"
    );
    assert_eq!(vg_unsorted, vec![5, 0, 2, 1, 4, 3]);

    // M3 regressions:
    // (a) Deep eclipse (rel_flux=0.20, baseline SNR 20 -> flux_err/med_f = 0.05) must NOT inflate
    //     error 5x by dividing by faint flux! Genuine 5-sigma recovery to 0.45 must pass as complete.
    let deep_recover_pts: Vec<LightCurvePoint> = [1.0f32, 1.0, 0.9, 0.6, 0.3, 0.20, 0.45]
        .iter()
        .enumerate()
        .map(|(i, &rf)| LightCurvePoint {
            epoch_idx: i,
            hours: i as f64 * 0.5,
            flux: rf * 1000.0,
            flux_err: 50.0, // 5% of baseline (SNR 20), NOT 25% of baseline!
            rel_flux: rf,
            ab_mag: 18.5,
            dx_px: 0.0,
            dy_px: 0.0,
            dq_clean: true,
        })
        .collect();
    assert!(
        !is_partial_edge_eclipse(&deep_recover_pts, &pa_empty),
        "Genuine 5-sigma egress from rel_flux=0.20 to 0.45 must not be falsely flagged partial"
    );
    // (b) Tied continuum maxima with different exposure counts (different v_err) must be
    //     strictly time-reversal symmetric!
    let mut tied_fwd = Vec::new();
    for k in 0..5 {
        tied_fwd.push(LightCurvePoint {
            epoch_idx: tied_fwd.len(),
            hours: k as f64 * 0.01,
            flux: 1000.0,
            flux_err: 75.0,
            rel_flux: 1.0,
            ab_mag: 18.5,
            dx_px: 0.0,
            dy_px: 0.0,
            dq_clean: true,
        });
    }
    for (h, rf) in [(1.0, 1.0f32), (2.0, 0.80), (3.0, 1.0)] {
        tied_fwd.push(LightCurvePoint {
            epoch_idx: tied_fwd.len(),
            hours: h,
            flux: rf * 1000.0,
            flux_err: 75.0,
            rel_flux: rf,
            ab_mag: 18.5,
            dx_px: 0.0,
            dy_px: 0.0,
            dq_clean: true,
        });
    }
    let tied_rev: Vec<LightCurvePoint> = tied_fwd
        .iter()
        .rev()
        .enumerate()
        .map(|(i, pt)| LightCurvePoint {
            epoch_idx: i,
            hours: 3.0 - pt.hours,
            ..pt.clone()
        })
        .collect();
    assert_eq!(
        is_partial_edge_eclipse(&tied_fwd, &pa_empty),
        is_partial_edge_eclipse(&tied_rev, &pa_empty),
        "Tied continuum maxima with different visit errors must be time-reversal symmetric"
    );
    // (c) Continuous cadence (< 4 visits): single noisy positive glitch at final exposure must NOT
    //     bypass partial-edge detection!
    let continuous_glitch: Vec<LightCurvePoint> =
        [1.0f32, 1.0, 1.0, 1.0, 0.95, 0.85, 0.72, 0.60, 0.55, 0.72]
            .iter()
            .enumerate()
            .map(|(i, &rf)| LightCurvePoint {
                epoch_idx: i,
                hours: i as f64 * 0.02, // < 0.15h gaps -> single continuous visit
                flux: rf * 1000.0,
                flux_err: 5.0,
                rel_flux: rf,
                ab_mag: 18.5,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_clean: true,
            })
            .collect();
    assert!(
        is_partial_edge_eclipse(&continuous_glitch, &pa_empty),
        "Single noisy glitch at final exposure on continuous cadence must still flag partial edge"
    );

    // 3. End-to-end `reanalyze_archive` on uneven Bulge 5,5,5,5,5,2,2,2,2,2 archive with REAL
    //    ISO timestamps matching `hrs` (so `normalize_epoch_chronology` preserves all 10 visits!):
    //    Star #1 = complete U-eclipse (V4 min 0.65x, full recovery) -> HIGH & ranked ahead of Star #2
    //    Star #2 = deeper one-sided late edge drop (V1-V6 flat 1.0, V7-V10 drop to 0.45) -> MEDIUM PARTIAL_ECLIPSE_EDGE
    //    Star #3 = wide deep eclipse with V4 DQ-masked (gbtds_f5_wfi08 #6711) -> HIGH EclipsingBinary
    //    Star #4 = exact time-reversal of Star #3 (eclipse early, bright plateau late, master in-eclipse!) -> HIGH EclipsingBinary
    //    Star #5 = genuine 2.3x sustained nova outburst (r15/r25 = 0.62) -> HIGH ExplosionTransient on BOTH r25 AND r15!
    let dir = std::env::temp_dir().join(format!(
        "roman_det_v9_eb_morph_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    let arc = RomanArchive::open_or_create(&dir).unwrap();

    let n_stars = 60usize;
    let catalog: Vec<ArchiveStar> = (0..n_stars)
        .map(|id| {
            // Star #4 is time-reversed Star #3 (in-eclipse at epoch 0 -> ref_flux = 0.65x);
            // Star #5 is a 2.3x sustained nova starting quiescent at epoch 0 (r15/r25 = 0.62 -> ref_flux = 0.43x).
            let (ref15, ref25, ref35) = if id == 4 {
                (720.0 * 0.65, 1000.0 * 0.65, 1040.0 * 0.65)
            } else if id == 5 {
                (620.0 * 0.43, 1000.0 * 0.43, 1040.0 * 0.43)
            } else {
                (720.0, 1000.0, 1040.0)
            };
            ArchiveStar {
                id,
                x_ref: 200.0 + (id % 10) as f64 * 250.0,
                y_ref: 200.0 + (id / 10) as f64 * 250.0,
                ra_deg: Some(266.4 + (id % 10) as f64 * 0.004),
                dec_deg: Some(-29.0 + (id / 10) as f64 * 0.004),
                ref_flux_r15: ref15,
                ref_flux_r25: ref25,
                ref_flux_r35: ref35,
                ref_snr: 200.0,
                fwhm_px: 2.1,
                sharpness: 0.72,
                roundness: 0.03,
                psf_chi2: 1.0,
                is_extended: false,
            }
        })
        .collect();
    let cat_digest = arc.save_catalog(&catalog).unwrap();
    let profile = ExtractionProfile::default();
    let mut manifest = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        extraction_profile: profile.clone(),
        profile_digest: profile.digest(),
        catalog_digest: cat_digest,
        snapshot_digest: String::new(),
        master_obs_id: "obs_000".into(),
        filter: Some("F146".into()),
        detector: Some("WFI03".into()),
        pixel_scale_arcsec: 0.11,
        pixel_area_sr: 2.84e-13,
        ra_v1: Some(266.4),
        dec_v1: Some(-29.0),
        total_detected_ref_stars: n_stars,
        master_stars_count: n_stars,
        stamp_size: 15,
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 35_000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };

    let star1_u = [
        1.00f32, 0.99, 0.86, 0.65, 0.84, 0.98, 1.00, 1.00, 1.00, 1.00,
    ];
    let star2_edge = [
        1.00f32, 1.00, 1.00, 1.00, 1.00, 0.99, 0.82, 0.68, 0.54, 0.45,
    ];
    // Star #3: wide deep eclipse with V4 DQ-masked (real gbtds_f5_wfi08 #6711 failure mode):
    // must anchor to bright continuum and stay HIGH EclipsingBinary, NEVER ExplosionTransient!
    let star3_wide = [
        1.00f32, 0.99, 0.94, 0.85, 0.68, 0.56, 0.50, 0.50, 0.58, 0.65,
    ];
    let star4_wide_rev = [
        0.65f32, 0.58, 0.50, 0.50, 0.56, 0.68, 0.85, 0.94, 0.99, 1.00,
    ];
    let star5_nova = [
        0.43f32, 0.44, 0.95, 1.00, 0.99, 0.98, 0.97, 0.96, 0.95, 0.94,
    ];

    let mut ei = 0usize;
    for (vi, &t0) in visit_t.iter().enumerate() {
        for k in 0..visit_n[vi] {
            let hrs = t0 + k as f64 * 0.0228;
            let total_s = (hrs * 3600.0).round() as u64;
            let hh = total_s / 3600;
            let mm = (total_s % 3600) / 60;
            let ss = total_s % 60;
            let mid_s = total_s + 30;
            let mhh = mid_s / 3600;
            let mmm = (mid_s % 3600) / 60;
            let mss = mid_s % 60;
            let obs_id = format!("obs_{ei:03}");
            let mut recs = Vec::with_capacity(n_stars);
            for sid in 0..n_stars {
                let mult = if sid == 1 {
                    star1_u[vi]
                } else if sid == 2 {
                    star2_edge[vi]
                } else if sid == 3 {
                    star3_wide[vi]
                } else if sid == 4 {
                    star4_wide_rev[vi]
                } else if sid == 5 {
                    star5_nova[vi]
                } else {
                    1.0
                };
                let is_dq_masked = (sid == 3 && vi == 3) || (sid == 4 && vi == 6);
                let f25 = 1000.0 * mult;
                let f15 = if sid == 5 { 620.0 } else { 720.0 } * mult;
                let f35 = 1040.0 * mult;
                let clean_flags = if is_dq_masked {
                    RawStarEpoch::FLAG_IN_BOUNDS
                        | RawStarEpoch::FLAG_HAS_PSF_DIA
                        | RawStarEpoch::FLAG_HAS_DIA
                } else {
                    RawStarEpoch::FLAG_IN_BOUNDS
                        | RawStarEpoch::FLAG_CLEAN_R15
                        | RawStarEpoch::FLAG_CLEAN_R25
                        | RawStarEpoch::FLAG_CLEAN_R35
                        | RawStarEpoch::FLAG_HAS_PSF_DIA
                        | RawStarEpoch::FLAG_HAS_DIA
                };
                recs.push(RawStarEpoch {
                    flux_r15: f15,
                    flux_r25: f25,
                    flux_r35: f35,
                    err_r15: 4.0,
                    err_r25: 5.0,
                    err_r35: 6.0,
                    sky_bg: 1.0,
                    sky_rms: 0.1,
                    dx_px: 0.01,
                    dy_px: -0.01,
                    dq_r15: if is_dq_masked { 1 } else { 0 },
                    dq_r25: if is_dq_masked { 1 } else { 0 },
                    dq_r35: if is_dq_masked { 1 } else { 0 },
                    flags: clean_flags,
                    flux_psf: 980.0 * mult,
                    err_psf: 5.0,
                    flux_dia: 980.0 * mult,
                    err_dia: 5.0,
                });
            }
            let (ef, psha, asha) = arc.save_epoch_records(&obs_id, &recs).unwrap();
            manifest.epochs.push(ArchiveEpochEntry {
                obs_id: obs_id.clone(),
                source_uri: format!(
                    "https://stpubdata.s3.amazonaws.com/roman/public/1054/L2/{obs_id}.asdf"
                ),
                start_time: format!("2026-10-01T{hh:02}:{mm:02}:{ss:02}Z"),
                mid_time: Some(format!("2026-10-01T{mhh:02}:{mmm:02}:{mss:02}Z")),
                exp_time_s: Some(60.0),
                hours_since_start: hrs,
                filter: Some("F146".into()),
                detector: Some("WFI03".into()),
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
                affine: Affine2D::identity(),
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
            ei += 1;
        }
    }
    arc.save_manifest(&mut manifest).unwrap();

    let (_sum, pkts) = reanalyze_archive(
        &arc,
        &ReanalyzeConfig {
            top_candidates: 12,
            ..Default::default()
        },
    )
    .unwrap();
    let idx1 = pkts
        .iter()
        .position(|p| p.star_id == 1)
        .expect("Star #1 (complete U-eclipse) must be in packets");
    let idx2 = pkts
        .iter()
        .position(|p| p.star_id == 2)
        .expect("Star #2 (partial edge drop) must be in packets");

    assert_eq!(
        pkts[idx1].discovery_group,
        Some(DiscoveryGroup::EclipsingBinary)
    );
    assert_eq!(pkts[idx1].confidence.as_deref(), Some("HIGH"));
    assert!(pkts[idx1].confidence_reasons.is_empty());

    assert_eq!(
        pkts[idx2].discovery_group,
        Some(DiscoveryGroup::EclipsingBinary)
    );
    assert_eq!(pkts[idx2].confidence.as_deref(), Some("MEDIUM"));
    assert!(
        pkts[idx2]
            .confidence_reasons
            .contains(&"PARTIAL_ECLIPSE_EDGE".to_string()),
        "Expected PARTIAL_ECLIPSE_EDGE on one-sided edge drop, got {:?}",
        pkts[idx2].confidence_reasons
    );
    assert!(
        idx1 < idx2,
        "Complete HIGH U-eclipse (idx={idx1}) must rank ahead of deeper MEDIUM partial edge drop (idx={idx2})"
    );
    let p3 = pkts
        .iter()
        .find(|p| p.star_id == 3)
        .expect("Star #3 (wide DQ-masked eclipse) must be in packets");
    // Blocker #4 assertion: real ISO timestamps preserved all 10 Bulge visits!
    let p1_hrs: Vec<f64> = pkts[idx1].light_curve.iter().map(|p| p.hours).collect();
    assert_eq!(
        assign_visit_groups(&p1_hrs).1,
        10,
        "End-to-end test must preserve all 10 Bulge visits after normalize_epoch_chronology"
    );
    assert_eq!(
        p3.discovery_group,
        Some(DiscoveryGroup::EclipsingBinary),
        "Wide deep eclipse with DQ-masked shoulder visit must stay EclipsingBinary, never ExplosionTransient"
    );
    assert_eq!(p3.confidence.as_deref(), Some("HIGH"));

    // Blocker #2 regression: time-reversed wide eclipse with in-eclipse master_obs_id MUST also
    // stay HIGH EclipsingBinary (exact time-reversal symmetry)!
    let p4 = pkts
        .iter()
        .find(|p| p.star_id == 4)
        .expect("Star #4 (time-reversed wide eclipse) must be in packets");
    assert_eq!(
        p4.discovery_group,
        Some(DiscoveryGroup::EclipsingBinary),
        "Time-reversed wide deep eclipse must stay EclipsingBinary even when master_obs_id is in-eclipse"
    );
    assert_eq!(p4.confidence.as_deref(), Some("HIGH"));

    // Blocker #3 regression: genuine 2.3x sustained nova MUST stay HIGH ExplosionTransient on
    // BOTH r25 AND r15 apertures!
    let p5_r25 = pkts
        .iter()
        .find(|p| p.star_id == 5)
        .expect("Star #5 (sustained nova) must be in packets on r25");
    assert_eq!(
        p5_r25.discovery_group,
        Some(DiscoveryGroup::ExplosionTransient)
    );
    assert_eq!(p5_r25.confidence.as_deref(), Some("HIGH"));

    let (_sum15, pkts15) = reanalyze_archive(
        &arc,
        &ReanalyzeConfig {
            top_candidates: 12,
            aperture: roman_star_analyzer::archive::ApertureChoice::R15,
            write_outputs: false,
            ..Default::default()
        },
    )
    .unwrap();
    let p5_r15 = pkts15
        .iter()
        .find(|p| p.star_id == 5)
        .expect("Star #5 (sustained nova) must be in packets on r15");
    assert_eq!(
        p5_r15.discovery_group,
        Some(DiscoveryGroup::ExplosionTransient),
        "Sustained nova must never invert into an EclipsingBinary on --aperture r15"
    );
    assert_eq!(p5_r15.confidence.as_deref(), Some("HIGH"));

    // Blocker #1 regression: `lookup_object` (both WITH proof_packets.json AND uncached WITHOUT it)
    // must match `reanalyze_archive` on both wide eclipse (Star #3) and sustained nova (Star #5)!
    let lookup_cfg = roman_star_analyzer::lookup::LookupConfig {
        allow_online_resolve: false,
        enrich_online: false,
        fetch_rgb_cutouts: false,
        ..Default::default()
    };
    let roots = std::slice::from_ref(&dir);
    let d3_cached = roman_star_analyzer::lookup::lookup_object(roots, "#3", &lookup_cfg).unwrap();
    let max_rf_3_cached = d3_cached
        .light_curve
        .iter()
        .filter(|pt| pt.dq_clean_primary)
        .map(|pt| pt.rel_flux_primary)
        .fold(0.0f32, f32::max);
    assert!(
        max_rf_3_cached <= 1.05,
        "Cached lookup_object on wide eclipse must match reanalyze baseline (got max rel_flux={max_rf_3_cached})"
    );
    let _ = fs::remove_file(dir.join("analysis").join("proof_packets.json"));
    let d3_uncached = roman_star_analyzer::lookup::lookup_object(roots, "#3", &lookup_cfg).unwrap();
    assert_eq!(d3_uncached.classification, "eclipsing_binary");
    assert!((d3_uncached.median_ab_mag - p3.median_ab_mag).abs() < 0.05);
    let d5_uncached = roman_star_analyzer::lookup::lookup_object(roots, "#5", &lookup_cfg).unwrap();
    assert_eq!(d5_uncached.classification, "brightening_or_lens");
    assert!((d5_uncached.median_ab_mag - p5_r25.median_ab_mag).abs() < 0.05);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn det_v10_positive_comparison_veto_channel_evidence_and_empirical_noise() {
    use roman_star_analyzer::archive::{
        ApertureChoice, ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile,
        RawStarEpoch, RomanArchive, ARCHIVE_SCHEMA_VERSION,
    };
    use roman_star_analyzer::confidence::ChannelEvidence;
    use roman_star_analyzer::timeseries::{reanalyze_archive, Affine2D, ReanalyzeConfig};

    let make_tmp = |tag: &str| {
        let p = std::env::temp_dir().join(format!(
            "roman_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    };
    let clean_ap_flags = RawStarEpoch::FLAG_IN_BOUNDS
        | RawStarEpoch::FLAG_CLEAN_R15
        | RawStarEpoch::FLAG_CLEAN_R25
        | RawStarEpoch::FLAG_CLEAN_R35;

    // Part 1: Positive-flare comparison-star correlation veto (both quiet comparison star AND
    // bright nearby local neighbor within 250 px, plus DQ-invalid immunity) AND all 4 explicit
    // `ChannelEvidence` states (`Confirmed`, `Contradicted`, `Unavailable`, `InsufficientSamples`).
    let dir1 = make_tmp("det_v10_flare_veto_and_evidence");
    let arc1 = RomanArchive::open_or_create(&dir1).unwrap();
    let n_ep = 24usize;
    let base_flux = 1000.0f32;
    let base_err = 5.0f32;

    // 12 stars spaced well apart on the chip except pairs (2,3) and (4,5) which are 40 px apart.
    let coords: [(f64, f64); 12] = [
        (300.0, 300.0),   // 0: quiet ref
        (600.0, 600.0),   // 1: genuine isolated FRED flare (PSF + DIA confirmed)
        (1200.0, 1200.0), // 2: local co-brightening artifact (+20%)
        (1240.0, 1200.0), // 3: nearby neighbor (+18% on same epochs -> vetoes 2 & 3!)
        (2000.0, 1200.0), // 4: genuine FRED flare with DQ-invalid corrupt neighbor #5
        (2040.0, 1200.0), // 5: neighbor with DQ-invalid huge spikes on flare epochs
        (2600.0, 1200.0), // 6: aperture flare with FLAT PSF (Contradicted) & no DIA (Unavailable)
        (3200.0, 1200.0), // 7: aperture flare with only 1 clean PSF epoch in-event (InsufficientSamples) & no DIA
        (640.0, 600.0),   // 8: quiet comparison star near #1
        (600.0, 640.0),   // 9: quiet comparison star near #1
        (2000.0, 1240.0), // 10: quiet comparison star near #4
        (3240.0, 1200.0), // 11: quiet comparison star near #7
    ];
    let catalog: Vec<ArchiveStar> = coords
        .iter()
        .enumerate()
        .map(|(id, &(x, y))| ArchiveStar {
            id,
            x_ref: x,
            y_ref: y,
            ra_deg: Some(266.0 + x * 0.11 / 3600.0),
            dec_deg: Some(-29.0 + y * 0.11 / 3600.0),
            ref_flux_r15: base_flux,
            ref_flux_r25: base_flux,
            ref_flux_r35: base_flux,
            ref_snr: 180.0,
            fwhm_px: 1.9,
            sharpness: 0.45,
            roundness: 0.01,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_d = arc1.save_catalog(&catalog).unwrap();
    let prof = ExtractionProfile::default();
    let mut manifest = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        profile_digest: prof.digest(),
        extraction_profile: prof,
        catalog_digest: cat_d,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(266.0),
        dec_v1: Some(-29.0),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: 0.11,
        stamp_size: 15,
        master_obs_id: "ep_000".into(),
        master_stars_count: catalog.len(),
        total_detected_ref_stars: catalog.len(),
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };

    // FRED flare profile peaking at ei=10 and decaying through ei=11,12,13
    let flare_mult = |ei: usize| -> f32 {
        match ei {
            10 => 1.24,
            11 => 1.15,
            12 => 1.08,
            13 => 1.04,
            _ => 1.0,
        }
    };

    for ei in 0..n_ep {
        let mut recs = Vec::with_capacity(catalog.len());
        let fm = flare_mult(ei);
        for si in 0..catalog.len() {
            let mut r = RawStarEpoch {
                flux_r15: base_flux,
                err_r15: base_err,
                flux_r25: base_flux,
                err_r25: base_err,
                flux_r35: base_flux,
                err_r35: base_err,
                flux_psf: base_flux,
                err_psf: base_err,
                flux_dia: base_flux,
                err_dia: base_err,
                sky_bg: 10.0,
                sky_rms: 1.0,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_r15: 0,
                dq_r25: 0,
                dq_r35: 0,
                flags: clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA | RawStarEpoch::FLAG_HAS_DIA,
            };
            match si {
                1 => {
                    // Genuine FRED flare confirmed in r15/r25/r35/PSF/DIA
                    r.flux_r15 = base_flux * fm;
                    r.flux_r25 = base_flux * fm;
                    r.flux_r35 = base_flux * fm;
                    r.flux_psf = base_flux * fm;
                    r.flux_dia = base_flux * fm;
                }
                2 => {
                    // Local co-brightening artifact (+24%)
                    r.flux_r15 = base_flux * fm;
                    r.flux_r25 = base_flux * fm;
                    r.flux_r35 = base_flux * fm;
                    r.flux_psf = base_flux * fm;
                    r.flux_dia = base_flux * fm;
                }
                3 => {
                    // Nearby neighbor jumps on the exact same epochs (+20%)
                    let nm = 1.0 + (fm - 1.0) * 0.85;
                    r.flux_r15 = base_flux * nm;
                    r.flux_r25 = base_flux * nm;
                    r.flux_r35 = base_flux * nm;
                    r.flux_psf = base_flux * nm;
                    r.flux_dia = base_flux * nm;
                }
                4 => {
                    // Genuine FRED flare whose neighbor #5 has DQ-invalid spikes only
                    r.flux_r15 = base_flux * fm;
                    r.flux_r25 = base_flux * fm;
                    r.flux_r35 = base_flux * fm;
                    r.flux_psf = base_flux * fm;
                    r.flux_dia = base_flux * fm;
                }
                5 => {
                    if (10..=13).contains(&ei) {
                        r.flux_r15 = base_flux * 1.40;
                        r.flux_r25 = base_flux * 1.40;
                        r.flux_r35 = base_flux * 1.40;
                        r.flux_psf = base_flux * 1.40;
                        r.dq_r15 = 1;
                        r.dq_r25 = 1;
                        r.dq_r35 = 1;
                        r.flags = RawStarEpoch::FLAG_IN_BOUNDS;
                    }
                }
                6 => {
                    // Flat PSF contradicts aperture flare; DIA unavailable (flag unset)
                    r.flux_r15 = base_flux * fm;
                    r.flux_r25 = base_flux * fm;
                    r.flux_r35 = base_flux * fm;
                    r.flux_psf = base_flux;
                    r.flux_dia = 0.0;
                    r.flags = clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA;
                }
                7 => {
                    // PSF only valid on 1 in-event epoch (ei == 10) -> InsufficientSamples; DIA unavailable
                    r.flux_r15 = base_flux * fm;
                    r.flux_r25 = base_flux * fm;
                    r.flux_r35 = base_flux * fm;
                    r.flux_psf = if ei == 10 || !(10..=13).contains(&ei) {
                        base_flux * fm
                    } else {
                        0.0
                    };
                    r.flux_dia = 0.0;
                    r.flags = if ei == 10 || !(10..=13).contains(&ei) {
                        clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA
                    } else {
                        clean_ap_flags
                    };
                }
                _ => {}
            }
            recs.push(r);
        }
        let obs_id = format!("ep_{ei:03}");
        let (ef, psha, asha) = arc1.save_epoch_records(&obs_id, &recs).unwrap();
        let hr = ei as f64 * 0.25;
        let total_min = ei * 15;
        let start_iso = format!("2026-10-05T{:02}:{:02}:00Z", total_min / 60, total_min % 60);
        manifest.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/{obs_id}.asdf"),
            start_time: start_iso.clone(),
            mid_time: Some(start_iso),
            exp_time_s: Some(60.0),
            hours_since_start: hr,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(1.0),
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
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: catalog.len(),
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
    arc1.save_manifest(&mut manifest).unwrap();

    let (_sum1, pkts1) = reanalyze_archive(
        &arc1,
        &ReanalyzeConfig {
            top_candidates: 12,
            aperture: ApertureChoice::R25,
            write_outputs: false,
            ..Default::default()
        },
    )
    .unwrap();

    let p1 = pkts1.iter().find(|p| p.star_id == 1).expect("Star #1");
    assert_eq!(p1.vetting_status, "PASS");
    assert_eq!(p1.confidence.as_deref(), Some("HIGH"));
    assert_eq!(p1.discovery_group, Some(DiscoveryGroup::StellarFlare));
    assert_eq!(p1.psf_evidence, Some(ChannelEvidence::Confirmed));
    assert_eq!(p1.dia_evidence, Some(ChannelEvidence::Confirmed));

    let p2 = pkts1.iter().find(|p| p.star_id == 2).expect("Star #2");
    assert_eq!(
        p2.vetting_status, "COMPARISON_CORRELATED",
        "Local co-brightening artifact must be vetoed as COMPARISON_CORRELATED"
    );
    assert_eq!(p2.confidence.as_deref(), Some("VETOED"));
    assert!(p2
        .confidence_reasons
        .iter()
        .any(|r| r == "COMPARISON_CORRELATED"));

    let p4 = pkts1.iter().find(|p| p.star_id == 4).expect("Star #4");
    assert_eq!(
        p4.vetting_status, "PASS",
        "DQ-invalid spikes on neighbor #5 must NOT falsely veto genuine flare #4"
    );
    assert_eq!(p4.confidence.as_deref(), Some("HIGH"));

    let p6 = pkts1.iter().find(|p| p.star_id == 6).expect("Star #6");
    assert_eq!(p6.vetting_status, "PSF_MISMATCH");
    assert_eq!(p6.confidence.as_deref(), Some("VETOED"));
    assert_eq!(p6.psf_evidence, Some(ChannelEvidence::Contradicted));
    assert_eq!(p6.dia_evidence, Some(ChannelEvidence::Unavailable));

    let p7 = pkts1.iter().find(|p| p.star_id == 7).expect("Star #7");
    assert_eq!(p7.vetting_status, "PASS");
    assert_eq!(p7.psf_evidence, Some(ChannelEvidence::InsufficientSamples));
    assert_eq!(p7.dia_evidence, Some(ChannelEvidence::Unavailable));

    let _ = fs::remove_dir_all(&dir1);

    // Part 2: Empirical quiet-star photometric uncertainty calibration + lookup_object parity!
    // 25 stars in the same 1-mag bin: 23 quiet stars with underestimated formal errors (0.2%)
    // but true 3.0% deterministic epoch scatter, 1 star (#23) with a 4.5% noisy bump (suppressed
    // by empirical floor), and 1 genuine 35% eclipsing binary (#24, cleanly preserved as HIGH).
    let dir2 = make_tmp("det_v10_empirical_noise");
    let arc2 = RomanArchive::open_or_create(&dir2).unwrap();
    let n_stars2 = 25usize;
    let cat2: Vec<ArchiveStar> = (0..n_stars2)
        .map(|id| ArchiveStar {
            id,
            x_ref: 200.0 + (id % 5) as f64 * 600.0,
            y_ref: 200.0 + (id / 5) as f64 * 600.0,
            ra_deg: Some(266.2 + (id % 5) as f64 * 0.02),
            dec_deg: Some(-29.1 + (id / 5) as f64 * 0.02),
            ref_flux_r15: base_flux,
            ref_flux_r25: base_flux,
            ref_flux_r35: base_flux,
            ref_snr: 180.0,
            fwhm_px: 1.9,
            sharpness: 0.45,
            roundness: 0.01,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_d2 = arc2.save_catalog(&cat2).unwrap();
    let prof2 = ExtractionProfile::default();
    let mut man2 = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        profile_digest: prof2.digest(),
        extraction_profile: prof2,
        catalog_digest: cat_d2,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(266.2),
        dec_v1: Some(-29.1),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: 0.11,
        stamp_size: 15,
        master_obs_id: "ep_000".into(),
        master_stars_count: n_stars2,
        total_detected_ref_stars: n_stars2,
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };

    for ei in 0..n_ep {
        let mut recs = Vec::with_capacity(n_stars2);
        for si in 0..n_stars2 {
            // Deterministic uncorrelated per-star per-epoch pseudo-noise (~3.5% MAD scatter)
            let h = (si
                .wrapping_mul(2_654_435_761)
                .wrapping_add(ei.wrapping_mul(2_246_822_519)))
                ^ (si.wrapping_mul(374_761_393).rotate_left((ei % 17) as u32));
            let phase = ((h % 11) as f32) - 5.0; // -5..+5
            let jitter = 1.0 + phase * 0.009; // MAD ~ 0.027, 1.4826*MAD ~ 0.040
            let mult = if si == 24 && (10..=13).contains(&ei) {
                // Genuine deep 35% eclipsing binary
                0.65
            } else if si == 23 && (10..=11).contains(&ei) {
                // Small 4.5% bump (would be > 7 sigma under 0.6% floor, but ~1.1 sigma under 4% floor!)
                1.045
            } else {
                jitter
            };
            let f = base_flux * mult;
            recs.push(RawStarEpoch {
                flux_r15: f,
                err_r15: 2.0, // severely underestimated 0.2% formal error!
                flux_r25: f,
                err_r25: 2.0,
                flux_r35: f,
                err_r35: 2.0,
                flux_psf: f,
                err_psf: 2.0,
                flux_dia: f,
                err_dia: 2.0,
                sky_bg: 10.0,
                sky_rms: 1.0,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_r15: 0,
                dq_r25: 0,
                dq_r35: 0,
                flags: clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA | RawStarEpoch::FLAG_HAS_DIA,
            });
        }
        let obs_id = format!("ep_{ei:03}");
        let (ef, psha, asha) = arc2.save_epoch_records(&obs_id, &recs).unwrap();
        let hr = ei as f64 * 0.25;
        let total_min = ei * 15;
        let start_iso = format!("2026-10-05T{:02}:{:02}:00Z", total_min / 60, total_min % 60);
        man2.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/{obs_id}.asdf"),
            start_time: start_iso.clone(),
            mid_time: Some(start_iso),
            exp_time_s: Some(60.0),
            hours_since_start: hr,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(1.0),
            raw_bytes: 1000,
            input_sha256: format!("{:064x}", ei + 100),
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
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: n_stars2,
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
    arc2.save_manifest(&mut man2).unwrap();

    let (sum2, pkts2) = reanalyze_archive(
        &arc2,
        &ReanalyzeConfig {
            top_candidates: 12,
            aperture: ApertureChoice::R25,
            write_outputs: true,
            ..Default::default()
        },
    )
    .unwrap();

    assert!(
        !sum2.empirical_noise_bins.is_empty(),
        "25 stars in one 1-mag bin must activate empirical quiet-star noise calibration"
    );
    let bin = &sum2.empirical_noise_bins[0];
    assert!(bin.quiet_stars >= 15);
    assert!(
        bin.calibrated_sys_floor_frac >= 0.025,
        "Empirical floor must reflect ~3-4% actual scatter, got {:?}",
        bin
    );
    // Star #23 (4.5% bump inside 4% noise floor) must NOT be promoted as a false discovery!
    assert!(
        !pkts2
            .iter()
            .any(|p| p.star_id == 23 && p.confidence.as_deref() == Some("HIGH")),
        "4.5% bump in 4%-scatter bin must NOT become a HIGH false discovery"
    );
    // Star #24 (35% genuine eclipse) MUST still be recovered cleanly as HIGH EclipsingBinary!
    let p24 = pkts2
        .iter()
        .find(|p| p.star_id == 24)
        .expect("Genuine 35% EB #24 must survive empirical noise calibration");
    assert_eq!(p24.discovery_group, Some(DiscoveryGroup::EclipsingBinary));
    assert_eq!(p24.confidence.as_deref(), Some("HIGH"));

    // Verify `lookup_object` parity both WITH and WITHOUT `run_summary.json` / `proof_packets.json`!
    let lookup_cfg = roman_star_analyzer::lookup::LookupConfig {
        allow_online_resolve: false,
        enrich_online: false,
        fetch_rgb_cutouts: false,
        ..Default::default()
    };
    let roots2 = std::slice::from_ref(&dir2);
    let _ = fs::remove_file(dir2.join("analysis").join("proof_packets.json"));
    let d24_with_sum =
        roman_star_analyzer::lookup::lookup_object(roots2, "#24", &lookup_cfg).unwrap();
    let _ = fs::remove_file(dir2.join("analysis").join("run_summary.json"));
    let d24_no_sum =
        roman_star_analyzer::lookup::lookup_object(roots2, "#24", &lookup_cfg).unwrap();
    assert!(
        (d24_with_sum.var_chi2_red - p24.var_chi2_red).abs() < 0.05,
        "Uncached lookup with run_summary.json must match reanalyze var_chi2_red: {} vs {}",
        d24_with_sum.var_chi2_red,
        p24.var_chi2_red
    );
    assert!(
        (d24_no_sum.var_chi2_red - p24.var_chi2_red).abs() < 0.05,
        "Uncached lookup WITHOUT run_summary.json must compute identical empirical bins: {} vs {}",
        d24_no_sum.var_chi2_red,
        p24.var_chi2_red
    );

    // P1 #2 regression: RCTS1 lookup (with summary, without summary, AND pure RCTS1-only without
    // raw epochs) must NOT double-count the systematic floor or drop empirical noise bins!
    let _ = roman_star_analyzer::tsdb::pack_archive_to_rcts1(&arc2).unwrap();
    // Re-generate run_summary.json first
    let (_sum2b, pkts2b) = reanalyze_archive(
        &arc2,
        &ReanalyzeConfig {
            top_candidates: 12,
            aperture: ApertureChoice::R25,
            write_outputs: true,
            ..Default::default()
        },
    )
    .unwrap();
    let p24_ref = pkts2b.iter().find(|p| p.star_id == 24).unwrap();
    let _ = fs::remove_file(dir2.join("analysis").join("proof_packets.json"));
    let d24_rcts_with_sum =
        roman_star_analyzer::lookup::lookup_object(roots2, "#24", &lookup_cfg).unwrap();
    assert!(
        (d24_rcts_with_sum.var_chi2_red - p24_ref.var_chi2_red).abs() < 0.5,
        "RCTS1 lookup with summary must match raw reanalysis chi2: {} vs {}",
        d24_rcts_with_sum.var_chi2_red,
        p24_ref.var_chi2_red
    );
    let _ = fs::remove_file(dir2.join("analysis").join("run_summary.json"));
    let d23_rcts_no_sum =
        roman_star_analyzer::lookup::lookup_object(roots2, "#23", &lookup_cfg).unwrap();
    let d24_rcts_no_sum =
        roman_star_analyzer::lookup::lookup_object(roots2, "#24", &lookup_cfg).unwrap();
    assert_ne!(
        d23_rcts_no_sum.classification, "eclipsing_binary",
        "Quiet-bin star #23 must NOT become an eclipsing_binary via RCTS1 without summary"
    );
    assert!(
        d23_rcts_no_sum.var_chi2_red < 3.0,
        "RCTS1 lookup without summary must preserve empirical floor (got chi2={})",
        d23_rcts_no_sum.var_chi2_red
    );
    assert!(
        (d24_rcts_no_sum.var_chi2_red - p24_ref.var_chi2_red).abs() < 0.5,
        "RCTS1 lookup without summary must match raw reanalysis chi2: {} vs {}",
        d24_rcts_no_sum.var_chi2_red,
        p24_ref.var_chi2_red
    );
    // Pure RCTS1-only archive (delete raw epochs dir too!): must still recompute empirical bins
    // directly from RCTS1 without double-counting the systematic floor or exploding to 275!
    let _ = fs::remove_dir_all(dir2.join("epochs"));
    let d23_rcts_only =
        roman_star_analyzer::lookup::lookup_object(roots2, "#23", &lookup_cfg).unwrap();
    let d24_rcts_only =
        roman_star_analyzer::lookup::lookup_object(roots2, "#24", &lookup_cfg).unwrap();
    assert!(
        d23_rcts_only.var_chi2_red < 3.0,
        "Pure RCTS1-only lookup must compute empirical bins without exploding chi2 (got {})",
        d23_rcts_only.var_chi2_red
    );
    assert!(
        (14.0..=28.0).contains(&d24_rcts_only.var_chi2_red),
        "Pure RCTS1-only lookup must neither double-count (~9.8) nor drop empirical floor (~275), got {} (ref {})",
        d24_rcts_only.var_chi2_red,
        p24_ref.var_chi2_red
    );

    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn det_v10_astra_gate2_regressions_uncached_veto_sustained_outburst_quota_and_flags() {
    use roman_star_analyzer::archive::{
        ApertureChoice, ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile,
        RawStarEpoch, RomanArchive, ARCHIVE_SCHEMA_VERSION,
    };
    use roman_star_analyzer::confidence::ChannelEvidence;
    use roman_star_analyzer::timeseries::{reanalyze_archive, Affine2D, ReanalyzeConfig};

    let make_tmp = |tag: &str| {
        let p = std::env::temp_dir().join(format!(
            "roman_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    };
    let clean_ap_flags = RawStarEpoch::FLAG_IN_BOUNDS
        | RawStarEpoch::FLAG_CLEAN_R15
        | RawStarEpoch::FLAG_CLEAN_R25
        | RawStarEpoch::FLAG_CLEAN_R35;
    let base_flux = 1000.0f32;
    let base_err = 5.0f32;
    let n_ep = 24usize;

    // 1. P1 #1 (Uncached lookup keeps COMPARISON_CORRELATED), P1 #3 (6/24 quiescent + 18/24
    //    sustained outburst with flat PSF/DIA -> PSF_MISMATCH/CONTRADICTED), and Additional #1
    //    (vetoed packet reports CONFIRMED PSF/DIA; unflagged positive PSF/DIA reports UNAVAILABLE).
    let dir = make_tmp("gate2_p1_1_3_flags");
    let arc = RomanArchive::open_or_create(&dir).unwrap();
    let coords: [(f64, f64); 8] = [
        (300.0, 300.0),   // 0: quiet ref
        (1200.0, 1200.0), // 1: local co-brightening artifact (+24% FRED)
        (1240.0, 1200.0), // 2: nearby co-brightening neighbor (+20% FRED)
        (2000.0, 1200.0), // 3: sustained outburst (6 quiescent at 1000, 18 at 2500) with FLAT PSF & DIA
        (2800.0, 1200.0), // 4: genuine FRED flare with positive flux_psf/flux_dia BUT flags cleared!
        (600.0, 600.0),   // 5: quiet ref
        (2040.0, 1200.0), // 6: quiet ref near #3
        (2840.0, 1200.0), // 7: quiet ref near #4
    ];
    let catalog: Vec<ArchiveStar> = coords
        .iter()
        .enumerate()
        .map(|(id, &(x, y))| ArchiveStar {
            id,
            x_ref: x,
            y_ref: y,
            ra_deg: Some(266.0 + x * 0.11 / 3600.0),
            dec_deg: Some(-29.0 + y * 0.11 / 3600.0),
            ref_flux_r15: base_flux,
            ref_flux_r25: base_flux,
            ref_flux_r35: base_flux,
            ref_snr: 180.0,
            fwhm_px: 1.9,
            sharpness: 0.45,
            roundness: 0.01,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_d = arc.save_catalog(&catalog).unwrap();
    let prof = ExtractionProfile::default();
    let mut man = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        profile_digest: prof.digest(),
        extraction_profile: prof,
        catalog_digest: cat_d,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(266.0),
        dec_v1: Some(-29.0),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: 0.11,
        stamp_size: 15,
        master_obs_id: "ep_000".into(),
        master_stars_count: catalog.len(),
        total_detected_ref_stars: catalog.len(),
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };

    let flare_mult = |ei: usize| -> f32 {
        match ei {
            10 => 1.24,
            11 => 1.15,
            12 => 1.08,
            13 => 1.04,
            _ => 1.0,
        }
    };
    for ei in 0..n_ep {
        let mut recs = Vec::with_capacity(catalog.len());
        let fm = flare_mult(ei);
        for si in 0..catalog.len() {
            let mut r = RawStarEpoch {
                flux_r15: base_flux,
                err_r15: base_err,
                flux_r25: base_flux,
                err_r25: base_err,
                flux_r35: base_flux,
                err_r35: base_err,
                flux_psf: base_flux,
                err_psf: base_err,
                flux_dia: base_flux,
                err_dia: base_err,
                sky_bg: 10.0,
                sky_rms: 1.0,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_r15: 0,
                dq_r25: 0,
                dq_r35: 0,
                flags: clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA | RawStarEpoch::FLAG_HAS_DIA,
            };
            match si {
                1 => {
                    r.flux_r15 = base_flux * fm;
                    r.flux_r25 = base_flux * fm;
                    r.flux_r35 = base_flux * fm;
                    r.flux_psf = base_flux * fm;
                    r.flux_dia = base_flux * fm;
                }
                2 => {
                    let nm = 1.0 + (fm - 1.0) * 0.85;
                    r.flux_r15 = base_flux * nm;
                    r.flux_r25 = base_flux * nm;
                    r.flux_r35 = base_flux * nm;
                    r.flux_psf = base_flux * nm;
                    r.flux_dia = base_flux * nm;
                }
                3 => {
                    // 6 quiescent epochs (0..6) at 1000, remaining 18 (6..24) at 2500; PSF & DIA FLAT!
                    let om = if ei < 6 { 1.0 } else { 2.5 };
                    r.flux_r15 = base_flux * om;
                    r.flux_r25 = base_flux * om;
                    r.flux_r35 = base_flux * om;
                    r.flux_psf = base_flux;
                    r.flux_dia = base_flux;
                }
                4 => {
                    // Positive flux_psf & flux_dia present, BUT FLAG_HAS_PSF_DIA & FLAG_HAS_DIA CLEARED!
                    r.flux_r15 = base_flux * fm;
                    r.flux_r25 = base_flux * fm;
                    r.flux_r35 = base_flux * fm;
                    r.flux_psf = base_flux * fm;
                    r.flux_dia = base_flux * fm;
                    r.flags = clean_ap_flags;
                }
                _ => {}
            }
            recs.push(r);
        }
        let obs_id = format!("ep_{ei:03}");
        let (ef, psha, asha) = arc.save_epoch_records(&obs_id, &recs).unwrap();
        let total_min = ei * 15;
        let start_iso = format!("2026-10-05T{:02}:{:02}:00Z", total_min / 60, total_min % 60);
        man.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/{obs_id}.asdf"),
            start_time: start_iso.clone(),
            mid_time: Some(start_iso),
            exp_time_s: Some(60.0),
            hours_since_start: ei as f64 * 0.25,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(1.0),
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
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: catalog.len(),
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
    arc.save_manifest(&mut man).unwrap();

    let (_sum, pkts) = reanalyze_archive(
        &arc,
        &ReanalyzeConfig {
            top_candidates: 12,
            aperture: ApertureChoice::R25,
            write_outputs: true,
            ..Default::default()
        },
    )
    .unwrap();

    // Additional #1: Vetoed local-pair star #1 has fully sampled PSF/DIA -> Confirmed (NOT InsufficientSamples!)
    let p1 = pkts.iter().find(|p| p.star_id == 1).expect("Star #1");
    assert_eq!(p1.vetting_status, "COMPARISON_CORRELATED");
    assert_eq!(p1.confidence.as_deref(), Some("VETOED"));
    assert_eq!(p1.psf_evidence, Some(ChannelEvidence::Confirmed));
    assert_eq!(p1.dia_evidence, Some(ChannelEvidence::Confirmed));

    // P1 #1: Uncached lookup_object on Star #1 (after deleting proof_packets.json) MUST stay COMPARISON_CORRELATED!
    let lookup_cfg = roman_star_analyzer::lookup::LookupConfig {
        allow_online_resolve: false,
        enrich_online: false,
        fetch_rgb_cutouts: false,
        ..Default::default()
    };
    let roots = std::slice::from_ref(&dir);
    let d1_cached = roman_star_analyzer::lookup::lookup_object(roots, "#1", &lookup_cfg).unwrap();
    assert_eq!(d1_cached.vetting_status, "COMPARISON_CORRELATED");
    let _ = fs::remove_file(dir.join("analysis").join("proof_packets.json"));
    let d1_uncached = roman_star_analyzer::lookup::lookup_object(roots, "#1", &lookup_cfg).unwrap();
    assert_eq!(
        d1_uncached.vetting_status, "COMPARISON_CORRELATED",
        "Uncached lookup must NOT resurrect a COMPARISON_CORRELATED artifact as PASS"
    );
    assert_eq!(d1_uncached.novelty_status, d1_cached.novelty_status);

    // P1 #3: Sustained outburst (6/24 quiescent, 18/24 plateau) with flat PSF/DIA MUST be PSF_MISMATCH / VETOED!
    let p3 = pkts.iter().find(|p| p.star_id == 3).expect("Star #3");
    assert_eq!(
        p3.vetting_status, "PSF_MISMATCH",
        "6/24 quiescent + 18/24 sustained outburst with flat PSF/DIA must be vetoed as PSF_MISMATCH"
    );
    assert_eq!(p3.confidence.as_deref(), Some("VETOED"));
    assert_eq!(p3.psf_evidence, Some(ChannelEvidence::Contradicted));
    assert_eq!(p3.dia_evidence, Some(ChannelEvidence::Contradicted));

    // Additional #1: Unflagged positive flux_psf/flux_dia on Star #4 MUST stay UNAVAILABLE!
    let p4 = pkts.iter().find(|p| p.star_id == 4).expect("Star #4");
    assert_eq!(p4.psf_evidence, Some(ChannelEvidence::Unavailable));
    assert_eq!(p4.dia_evidence, Some(ChannelEvidence::Unavailable));

    let _ = fs::remove_dir_all(&dir);

    // 2. P1 #4: Local correlation veto MUST be completely independent of `top_candidates` quota!
    //    200 stars: Star #1 = 24% FRED flare, Star #2 (40 px away) = 10.8% co-brightening neighbor,
    //    Stars #3..#82 = 80 stronger competing variables elsewhere on the chip.
    let dir_q = make_tmp("gate2_p1_4_quota");
    let arc_q = RomanArchive::open_or_create(&dir_q).unwrap();
    let n_stars_q = 200usize;
    let cat_q: Vec<ArchiveStar> = (0..n_stars_q)
        .map(|id| {
            let (x, y) = match id {
                1 => (1200.0, 1200.0),
                2 => (1240.0, 1200.0), // 40 px from Star #1
                _ => {
                    // Place all other stars >= 400 px away from (1200, 1200)
                    let row = id / 10;
                    let col = id % 10;
                    (200.0 + col as f64 * 350.0, 2000.0 + row as f64 * 90.0)
                }
            };
            ArchiveStar {
                id,
                x_ref: x,
                y_ref: y,
                ra_deg: Some(266.0 + x * 0.11 / 3600.0),
                dec_deg: Some(-29.0 + y * 0.11 / 3600.0),
                ref_flux_r15: base_flux,
                ref_flux_r25: base_flux,
                ref_flux_r35: base_flux,
                ref_snr: 180.0,
                fwhm_px: 1.9,
                sharpness: 0.45,
                roundness: 0.01,
                psf_chi2: 1.0,
                is_extended: false,
            }
        })
        .collect();
    let cat_dq = arc_q.save_catalog(&cat_q).unwrap();
    let prof_q = ExtractionProfile::default();
    let mut man_q = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        profile_digest: prof_q.digest(),
        extraction_profile: prof_q,
        catalog_digest: cat_dq,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(266.0),
        dec_v1: Some(-29.0),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: 0.11,
        stamp_size: 15,
        master_obs_id: "ep_000".into(),
        master_stars_count: n_stars_q,
        total_detected_ref_stars: n_stars_q,
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };
    for ei in 0..n_ep {
        let mut recs = Vec::with_capacity(n_stars_q);
        let fm = flare_mult(ei);
        for si in 0..n_stars_q {
            let mult = if si == 1 {
                fm
            } else if si == 2 {
                // 10.8% co-brightening neighbor (exceeds quiet chi2 >= 2.2 AND weaker than the 80 competitors!)
                1.0 + (fm - 1.0) * 0.45
            } else if (3..83).contains(&si) {
                // 80 stronger competing eclipsing binaries spread across different epochs
                let dip_start = 2 + (si % 16);
                if ei >= dip_start && ei < dip_start + 3 {
                    0.50
                } else {
                    1.0
                }
            } else {
                1.0
            };
            let f = base_flux * mult;
            recs.push(RawStarEpoch {
                flux_r15: f,
                err_r15: base_err,
                flux_r25: f,
                err_r25: base_err,
                flux_r35: f,
                err_r35: base_err,
                flux_psf: f,
                err_psf: base_err,
                flux_dia: f,
                err_dia: base_err,
                sky_bg: 10.0,
                sky_rms: 1.0,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_r15: 0,
                dq_r25: 0,
                dq_r35: 0,
                flags: clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA | RawStarEpoch::FLAG_HAS_DIA,
            });
        }
        let obs_id = format!("ep_{ei:03}");
        let (ef, psha, asha) = arc_q.save_epoch_records(&obs_id, &recs).unwrap();
        let total_min = ei * 15;
        let start_iso = format!("2026-10-05T{:02}:{:02}:00Z", total_min / 60, total_min % 60);
        man_q.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/{obs_id}.asdf"),
            start_time: start_iso.clone(),
            mid_time: Some(start_iso),
            exp_time_s: Some(60.0),
            hours_since_start: ei as f64 * 0.25,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(1.0),
            raw_bytes: 1000,
            input_sha256: format!("{:064x}", ei + 200),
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
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: n_stars_q,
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
    arc_q.save_manifest(&mut man_q).unwrap();

    for top_k in [1usize, 12, 100] {
        let (_sq, pkts_q) = reanalyze_archive(
            &arc_q,
            &ReanalyzeConfig {
                top_candidates: top_k,
                aperture: ApertureChoice::R25,
                write_outputs: false,
                force_include_star_id: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let p1q = pkts_q.iter().find(|p| p.star_id == 1).expect("Star #1");
        assert_eq!(
            p1q.vetting_status, "COMPARISON_CORRELATED",
            "Local correlation veto must be invariant to top_candidates={top_k}"
        );
        assert_eq!(p1q.confidence.as_deref(), Some("VETOED"));
    }

    let _ = fs::remove_dir_all(&dir_q);
}

#[test]
fn phase3_benchmark_archive_and_weighted_tangent_mover_refit() {
    use roman_star_analyzer::archive::{
        ApertureChoice, ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile,
        RawStarEpoch, RomanArchive, ARCHIVE_SCHEMA_VERSION,
    };
    use roman_star_analyzer::timeseries::{
        benchmark_archive_recovery, Affine2D, ArchiveBenchmarkConfig,
    };
    use roman_star_analyzer::transients::{
        link_movers_from_archive, Rctd1Detection, Rctd1Epoch, TRANSIENT_FLAG_BLANK_SKY,
        TRANSIENT_FLAG_HAS_WCS,
    };

    let make_tmp = |tag: &str| {
        let p = std::env::temp_dir().join(format!(
            "roman_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    };
    let clean_ap_flags = RawStarEpoch::FLAG_IN_BOUNDS
        | RawStarEpoch::FLAG_CLEAN_R15
        | RawStarEpoch::FLAG_CLEAN_R25
        | RawStarEpoch::FLAG_CLEAN_R35;

    // 1. Real-cadence `benchmark_archive_recovery` (read-only, zero digest mutation)
    let dir_b = make_tmp("phase3_benchmark_archive");
    let arc_b = RomanArchive::open_or_create(&dir_b).unwrap();
    let n_stars = 25usize;
    let n_ep = 24usize;
    let base_flux = 1000.0f32;
    let cat_b: Vec<ArchiveStar> = (0..n_stars)
        .map(|id| ArchiveStar {
            id,
            x_ref: 300.0 + (id % 5) as f64 * 500.0,
            y_ref: 300.0 + (id / 5) as f64 * 500.0,
            ra_deg: Some(266.0 + (id % 5) as f64 * 0.015),
            dec_deg: Some(-29.0 + (id / 5) as f64 * 0.015),
            ref_flux_r15: base_flux,
            ref_flux_r25: base_flux,
            ref_flux_r35: base_flux,
            ref_snr: 150.0,
            fwhm_px: 1.9,
            sharpness: 0.45,
            roundness: 0.01,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_db = arc_b.save_catalog(&cat_b).unwrap();
    let prof_b = ExtractionProfile::default();
    let mut man_b = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        profile_digest: prof_b.digest(),
        extraction_profile: prof_b,
        catalog_digest: cat_db,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(266.0),
        dec_v1: Some(-29.0),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: 0.11,
        stamp_size: 15,
        master_obs_id: "ep_000".into(),
        master_stars_count: n_stars,
        total_detected_ref_stars: n_stars,
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };
    for ei in 0..n_ep {
        let mut recs = Vec::with_capacity(n_stars);
        for si in 0..n_stars {
            // Mild realistic ~0.4% uncorrelated noise across quiet stars
            let h = (si
                .wrapping_mul(2_654_435_761)
                .wrapping_add(ei.wrapping_mul(2_246_822_519)))
                ^ (si.wrapping_mul(374_761_393).rotate_left((ei % 17) as u32));
            let phase = ((h % 9) as f32) - 4.0;
            let f = base_flux * (1.0 + phase * 0.001);
            // Include 1 DQ-masked epoch (ei == 3) to verify DQ masks are respected!
            let dq_bad = ei == 3 && si % 3 == 0;
            recs.push(RawStarEpoch {
                flux_r15: f,
                err_r15: 3.0,
                flux_r25: f,
                err_r25: 3.0,
                flux_r35: f,
                err_r35: 3.0,
                flux_psf: f,
                err_psf: 3.0,
                flux_dia: f,
                err_dia: 3.0,
                sky_bg: 10.0,
                sky_rms: 1.0,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_r15: u32::from(dq_bad),
                dq_r25: u32::from(dq_bad),
                dq_r35: u32::from(dq_bad),
                flags: if dq_bad {
                    RawStarEpoch::FLAG_IN_BOUNDS
                } else {
                    clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA | RawStarEpoch::FLAG_HAS_DIA
                },
            });
        }
        let obs_id = format!("ep_{ei:03}");
        let (ef, psha, asha) = arc_b.save_epoch_records(&obs_id, &recs).unwrap();
        let total_min = ei * 15;
        let start_iso = format!("2026-10-05T{:02}:{:02}:00Z", total_min / 60, total_min % 60);
        man_b.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/{obs_id}.asdf"),
            start_time: start_iso.clone(),
            mid_time: Some(start_iso),
            exp_time_s: Some(60.0),
            hours_since_start: ei as f64 * 0.25,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(1.0),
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
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: n_stars,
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
    arc_b.save_manifest(&mut man_b).unwrap();
    let snap_before = man_b.snapshot_digest.clone();

    let brep = benchmark_archive_recovery(
        &arc_b,
        &ArchiveBenchmarkConfig {
            aperture: ApertureChoice::R25,
            trials: 8,
            seed: 2026,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(brep.classes.len(), 6);
    assert_eq!(brep.quiet_pool_size, 25);
    assert!(
        brep.benchmark_scope.contains("psf_dia_aperture_centroid")
            && brep
                .benchmark_scope
                .contains("excluding_chip_and_neighbor_correlation"),
        "benchmark_scope must accurately qualify single-star vetting scope: {}",
        brep.benchmark_scope
    );
    assert_eq!(
        fs::read_dir(dir_b.join("analysis")).unwrap().count(),
        0,
        "benchmark-archive must be strictly read-only and write zero files into analysis/"
    );
    assert_eq!(arc_b.load_manifest().unwrap().snapshot_digest, snap_before);
    for cls in &brep.classes {
        if cls.is_null_control {
            assert_eq!(
                cls.recovered_total, 0,
                "Null control '{}' must have 0 false alarms, got {:?}",
                cls.class_name, cls
            );
        } else {
            assert!(
                cls.recovery_pct >= 75.0,
                "Positive class '{}' must recover >= 75%, got {:?}",
                cls.class_name,
                cls
            );
        }
    }

    // 1b. Astra Gate 3 P1 #4: CLI `benchmark-archive --out-json <archive>/manifest.json` MUST
    //     fail closed (exit 2) without mutating `manifest.json`!
    let manifest_bytes_before = fs::read(dir_b.join("manifest.json")).unwrap();
    let bin = env!("CARGO_BIN_EXE_roman-star-analyzer");
    let out_self = std::process::Command::new(bin)
        .args([
            "benchmark-archive",
            "--archive",
            dir_b.to_str().unwrap(),
            "--trials",
            "2",
            "--out-json",
            dir_b.join("manifest.json").to_str().unwrap(),
        ])
        .output()
        .expect("run benchmark-archive CLI");
    assert_eq!(
        out_self.status.code(),
        Some(2),
        "Writing --out-json inside input archive must fail closed with exit 2, stderr={}",
        String::from_utf8_lossy(&out_self.stderr)
    );
    assert_eq!(
        fs::read(dir_b.join("manifest.json")).unwrap(),
        manifest_bytes_before,
        "Input archive manifest.json must remain byte-identical after rejected --out-json"
    );

    // 1b-ii. GPT-6.3-Astra P1 #3: External hard link to `<archive>/manifest.json` MUST ALSO fail
    //        closed (exit 2) without mutating `manifest.json`!
    #[cfg(unix)]
    {
        let ext_hl = std::env::temp_dir().join(format!(
            "roman_bench_hardlink_test_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&ext_hl);
        fs::hard_link(dir_b.join("manifest.json"), &ext_hl).expect("create external hard link");
        let out_hl = std::process::Command::new(bin)
            .args([
                "benchmark-archive",
                "--archive",
                dir_b.to_str().unwrap(),
                "--trials",
                "2",
                "--out-json",
                ext_hl.to_str().unwrap(),
            ])
            .output()
            .expect("run benchmark-archive CLI with hardlink --out-json");
        let _ = fs::remove_file(&ext_hl);
        assert_eq!(
            out_hl.status.code(),
            Some(2),
            "Writing --out-json through an external hard link to archive manifest must exit 2, stderr={}",
            String::from_utf8_lossy(&out_hl.stderr)
        );
        assert_eq!(
            fs::read(dir_b.join("manifest.json")).unwrap(),
            manifest_bytes_before,
            "Input archive manifest.json must remain byte-identical after hard-link --out-json"
        );
    }

    let _ = fs::remove_dir_all(&dir_b);

    // 1c. Uncapped science defaults (`top_candidates == 0`, `max_stars == 0`, `use_dumo == true`,
    //     `LMC_1018_AVAILABLE_EPOCHS == 579`): build an archive with 85 genuine eclipsing binaries
    //     (exceeding both the legacy 12-packet and 72-shortlist caps!) plus 10 PSF-contradicted
    //     vetoed stars and 15 quiet stars; confirm `ReanalyzeConfig::default()` fits & retains ALL
    //     85 genuine discoveries while excluding the 10 vetoed artifacts!
    let def_ing = roman_star_analyzer::timeseries::IngestConfig::default();
    assert_eq!(
        def_ing.max_stars,
        roman_star_analyzer::archive::UNCAPPED_MAX_STARS
    );
    assert!(def_ing.use_dumo);
    assert_eq!(
        ReanalyzeConfig::default().top_candidates,
        roman_star_analyzer::timeseries::UNCAPPED_TOP_CANDIDATES
    );
    assert_eq!(
        roman_star_analyzer::batch::LMC_1018_AVAILABLE_EPOCHS,
        roman_star_analyzer::batch::LMC_1018_NOV29_CURATED_EPOCHS
    );

    let dir_u =
        std::env::temp_dir().join(format!("roman_uncapped_zero_limits_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir_u);
    let arc_u = RomanArchive::open_or_create(&dir_u).unwrap();
    let n_u_eb = 85usize;
    let n_u_veto = 10usize;
    let n_u_cr_spike = 3usize;
    let n_u_cr_drop = 3usize;
    let n_u_quiet = 600usize;
    let n_u_stars = n_u_eb + n_u_veto + n_u_cr_spike + n_u_cr_drop + n_u_quiet;
    let cat_u: Vec<ArchiveStar> = (0..n_u_stars)
        .map(|i| ArchiveStar {
            id: i,
            x_ref: 80.0 + (i % 15) as f64 * 120.0,
            y_ref: 80.0 + (i / 15) as f64 * 120.0,
            ra_deg: Some(80.0 + (i % 15) as f64 * 0.004),
            dec_deg: Some(-69.3 + (i / 15) as f64 * 0.004),
            ref_flux_r15: 2000.0,
            ref_flux_r25: 2000.0,
            ref_flux_r35: 2000.0,
            ref_snr: 150.0,
            fwhm_px: 2.0,
            sharpness: 0.7,
            roundness: 0.05,
            psf_chi2: 1.0,
            is_extended: false,
        })
        .collect();
    let cat_u_sha = arc_u.save_catalog(&cat_u).unwrap();
    let prof_u = ExtractionProfile::for_options_v5(0, true);
    let mut man_u = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        profile_digest: prof_u.digest(),
        extraction_profile: prof_u,
        catalog_digest: cat_u_sha,
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI04".into()),
        ra_v1: Some(80.3),
        dec_v1: Some(-69.3),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: 0.11,
        stamp_size: 15,
        master_obs_id: "u_ep_000".into(),
        master_stars_count: n_u_stars,
        total_detected_ref_stars: n_u_stars,
        stamps_archived: false,
        transients_archived: false,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };
    let n_u_ep = 24usize;
    for ei in 0..n_u_ep {
        let mut recs = Vec::with_capacity(n_u_stars);
        for si in 0..n_u_stars {
            // Spread each EB's eclipse across different interior epochs so chip-wide systematic veto never trips
            let dip_center = 4 + (si % 16);
            let is_dip = ei == dip_center || ei == dip_center + 1 || ei == dip_center + 2;
            let (f_ap, f_psf) = if si < n_u_eb {
                let mult = if is_dip { 0.65f32 } else { 1.0f32 };
                (2000.0 * mult, 2000.0 * mult)
            } else if si < n_u_eb + n_u_veto {
                // PSF-contradicted artifact: deep r25 dip, flat PSF!
                let mult = if is_dip { 0.70f32 } else { 1.0f32 };
                (2000.0 * mult, 2000.0)
            } else if si < n_u_eb + n_u_veto + n_u_cr_spike {
                // Single-epoch 10x cosmic-ray spike (must be vetoed as SINGLE_EPOCH_OUTLIER, NOT ExplosionTransient HIGH!)
                let mult = if ei == 10 + (si % 3) { 10.0f32 } else { 1.0f32 };
                (2000.0 * mult, 2000.0 * mult)
            } else if si < n_u_eb + n_u_veto + n_u_cr_spike + n_u_cr_drop {
                // Single-epoch 60% dropout (must be vetoed as SINGLE_EPOCH_OUTLIER, NOT EclipsingBinary HIGH!)
                let mult = if ei == 14 + (si % 3) { 0.40f32 } else { 1.0f32 };
                (2000.0 * mult, 2000.0 * mult)
            } else {
                (2000.0, 2000.0)
            };
            recs.push(RawStarEpoch {
                flux_r15: f_ap,
                err_r15: 6.0,
                flux_r25: f_ap,
                err_r25: 6.0,
                flux_r35: f_ap,
                err_r35: 6.0,
                flux_psf: f_psf,
                err_psf: 6.0,
                flux_dia: f_psf,
                err_dia: 6.0,
                sky_bg: 10.0,
                sky_rms: 1.0,
                dx_px: 0.0,
                dy_px: 0.0,
                dq_r15: 0,
                dq_r25: 0,
                dq_r35: 0,
                flags: clean_ap_flags | RawStarEpoch::FLAG_HAS_PSF_DIA | RawStarEpoch::FLAG_HAS_DIA,
            });
        }
        let obs_id = format!("u_ep_{ei:03}");
        let (ef, psha, asha) = arc_u.save_epoch_records(&obs_id, &recs).unwrap();
        let total_min = ei * 20;
        let iso = format!("2026-11-30T{:02}:{:02}:00Z", total_min / 60, total_min % 60);
        man_u.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/{obs_id}.asdf"),
            start_time: iso.clone(),
            mid_time: Some(iso),
            exp_time_s: Some(60.0),
            hours_since_start: ei as f64 / 3.0,
            filter: Some("F146".into()),
            detector: Some("WFI04".into()),
            conversion_megajanskys: Some(1.0),
            raw_bytes: 1000,
            input_sha256: format!("{:064x}", ei + 900),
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
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: n_u_stars,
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
    arc_u.save_manifest(&mut man_u).unwrap();
    let (_sum_u, pkts_u) = reanalyze_archive(&arc_u, &ReanalyzeConfig::default()).unwrap();
    assert_eq!(
        pkts_u.len(),
        n_u_eb,
        "Uncapped default mode must fit & retain ALL {n_u_eb} genuine EBs (>72 shortlist & >12 packet caps) and exclude all {n_u_veto} vetoed stars, got {}",
        pkts_u.len()
    );
    assert!(
        pkts_u
            .iter()
            .all(|p| p.star_id < n_u_eb && p.confidence.as_deref() == Some("HIGH")),
        "Every retained uncapped packet must be a genuine HIGH EB, zero vetoed leaks"
    );
    let _ = fs::remove_dir_all(&dir_u);

    // 2. Inverse-variance SNR^2-weighted gnomonic TAN tangent-plane mover refit across RA 359.99->0.01
    //    seam at Dec = -60 deg (cos(dec) = 0.5) with one noisy low-SNR outlier!
    let dir_m = make_tmp("phase3_tangent_mover");
    let arc_m = RomanArchive::open_or_create(&dir_m).unwrap();
    let cat_m = vec![ArchiveStar {
        id: 0,
        x_ref: 100.0,
        y_ref: 100.0,
        ra_deg: Some(0.0),
        dec_deg: Some(-60.0),
        ref_flux_r15: 1000.0,
        ref_flux_r25: 1000.0,
        ref_flux_r35: 1000.0,
        ref_snr: 100.0,
        fwhm_px: 1.9,
        sharpness: 0.45,
        roundness: 0.01,
        psf_chi2: 1.0,
        is_extended: false,
    }];
    let cat_dm = arc_m.save_catalog(&cat_m).unwrap();
    let prof_m = ExtractionProfile::default();
    let mut man_m = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "test".into(),
        profile_digest: prof_m.digest(),
        extraction_profile: prof_m,
        catalog_digest: cat_dm.clone(),
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(0.0),
        dec_v1: Some(-60.0),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: 0.11,
        stamp_size: 15,
        master_obs_id: "mov_000".into(),
        master_stars_count: 1,
        total_detected_ref_stars: 1,
        stamps_archived: false,
        transients_archived: true,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 1000,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };
    let mut pref = [0u8; 16];
    pref.copy_from_slice(&cat_dm.as_bytes()[..16]);
    let mut stamp = vec![0.0f32; 81];
    for r in 0..9 {
        for c in 0..9 {
            let d2 = ((r as f64 - 4.0).powi(2) + (c as f64 - 4.0).powi(2)) / (2.0 * 0.9 * 0.9);
            stamp[r * 9 + c] = (180.0 * (-d2).exp()) as f32;
        }
    }
    // True eastward sky-plane rate = 44.0 "/hr at Dec = -60 deg -> dRA/dt = 88.0 "/hr = 0.024444 deg/hr.
    // 6 clean high-SNR (SNR=60) points + 1 low-SNR (SNR=4) point perturbed by +0.6 px in y!
    let true_sky_speed = 44.0f64;
    let dec_deg = -60.0f64;
    let cos_dec = dec_deg.to_radians().cos(); // 0.5
    let base_sec = roman_star_analyzer::cutout::parse_iso_seconds("2026-10-05T00:00:00Z").unwrap();
    for ei in 0..7usize {
        let hr = ei as f64 * 0.5;
        let obs_id = format!("mov_{ei:03}");
        let recs = vec![RawStarEpoch::default()];
        let (ef, psha, asha) = arc_m.save_epoch_records(&obs_id, &recs).unwrap();
        let mid_sec = base_sec + hr * 3600.0;
        let mid_iso = roman_star_analyzer::cutout::format_iso_utc_from_seconds(mid_sec);
        let mjd_mid = mid_sec / 86400.0 + 40587.0;
        let noisy = ei == 3;
        let dy_pert_px = if noisy { 0.65 } else { 0.0 };
        let x_pos = 500.0 + (true_sky_speed / 0.11) * hr;
        let y_pos = 700.0 + dy_pert_px;
        let dra_deg = ((true_sky_speed * (hr - 1.5)) / 3600.0) / cos_dec;
        let ra_deg = (360.0 + dra_deg).rem_euclid(360.0); // crosses 359.96 -> 0.04!
        let d_dec = dec_deg + (dy_pert_px * 0.11) / 3600.0;
        let rctd = Rctd1Epoch {
            mjd_mid,
            sky_sigma: 1.0,
            p_t: 1.0,
            catalog_digest_prefix: pref,
            detections: vec![Rctd1Detection {
                x_ref: x_pos as f32,
                y_ref: y_pos as f32,
                ra_deg,
                dec_deg: d_dec,
                flux: if noisy { 40.0 } else { 600.0 },
                snr: if noisy { 4.0 } else { 60.0 },
                ref_flux: 0.0,
                peak_conc: 0.3,
                roundness: 0.0,
                neg_dipole_ratio: 0.02,
                nearest_star_sep_px: 30.0,
                flags: TRANSIENT_FLAG_BLANK_SKY | TRANSIENT_FLAG_HAS_WCS,
                stamp_9x9: stamp.clone(),
            }],
        };
        let (tf, tsha) = arc_m.save_epoch_transients(&obs_id, &rctd).unwrap();
        man_m.epochs.push(ArchiveEpochEntry {
            obs_id: obs_id.clone(),
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/{obs_id}.asdf"),
            start_time: mid_iso.clone(),
            mid_time: Some(mid_iso),
            exp_time_s: Some(60.0),
            hours_since_start: hr,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: Some(1.0),
            raw_bytes: 1000,
            input_sha256: format!("{:064x}", ei + 400),
            input_etag: None,
            input_version_id: None,
            epoch_file: ef,
            payload_sha256: psha,
            artifact_sha256: asha,
            stamp_file: None,
            stamp_sha256: None,
            transient_file: Some(tf),
            transient_sha256: Some(tsha),
            transient_count: Some(1),
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.01,
            matched_align_stars: 1,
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
            transient_total_detected: Some(1),
            transient_min_retained_snr: Some(4.0),
            transient_ref_frames: Some(5),
        });
    }
    arc_m.save_manifest(&mut man_m).unwrap();
    let (mrep, _) = link_movers_from_archive(&arc_m, 5, 2.0, 500.0, false).unwrap();
    assert_eq!(mrep.tracks.len(), 1);
    let tr = &mrep.tracks[0];
    let t_spd = tr
        .tangent_speed_arcsec_hr
        .expect("WCS mover must populate tangent_speed_arcsec_hr");
    let t_rms = tr
        .tangent_rms_arcsec
        .expect("WCS mover must populate tangent_rms_arcsec");
    assert!(
        (t_spd - true_sky_speed).abs() < 0.2,
        "Tangent-plane speed across RA 359.96->0.04 at Dec=-60 must equal ~44.0 \"/hr, got {t_spd}"
    );
    assert!(
        (tr.speed_arcsec_per_hour - t_spd).abs() < 0.05,
        "WCS track speed_arcsec_per_hour must use tangent-plane velocity"
    );
    // SNR^2 weighting gives weight 3600 to each of the 6 clean points vs 16 to the 1 noisy point,
    // so weighted tangent RMS is tiny (< 0.015") vs unweighted (~0.027")!
    assert!(
        t_rms < 0.015,
        "Inverse-variance SNR^2 weighting must suppress single low-SNR outlier, got tangent RMS={t_rms}\""
    );
    let _ = fs::remove_dir_all(&dir_m);
}
