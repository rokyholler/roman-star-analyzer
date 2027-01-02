//! Asteroids smear during long exposures (Program 1083: 294 s, where a main-belt object at
//! 11"/h trails across ~8 px). These tests draw real trails into difference images and run the
//! public extraction + linking path end to end.
use roman_star_analyzer::archive::{
    ArchiveEpochEntry, ArchiveManifest, ArchiveStar, ExtractionProfile, RawStarEpoch, RomanArchive,
    ARCHIVE_SCHEMA_VERSION,
};
use roman_star_analyzer::cutout::MovingObjectSearchReport;
use roman_star_analyzer::timeseries::Affine2D;
use roman_star_analyzer::transients::{
    extract_diff_transients, link_movers_from_archive, RefDiffFrame,
};
use std::fs;

const W: usize = 1024;
const H: usize = 1024;
const PX: f64 = 0.11;
const EXPOSURE_S: f64 = 294.0;

struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn normal(&mut self) -> f64 {
        (-2.0 * self.unit().max(1e-12).ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }
}

#[derive(Clone, Copy)]
struct Body {
    x0: f64,
    y0: f64,
    arcsec_hr: f64,
    angle_deg: f64,
    /// Summed flux in units of the per-pixel sky sigma.
    flux: f64,
}

impl Body {
    fn at(&self, hours: f64) -> (f64, f64) {
        let v = self.arcsec_hr / PX;
        let a = self.angle_deg.to_radians();
        (self.x0 + v * a.cos() * hours, self.y0 + v * a.sin() * hours)
    }
}

/// Spreads the body's light evenly along its motion during the exposure.
fn draw(img: &mut [f32], b: &Body, mid_hours: f64, exposure_s: f64) {
    const STEPS: usize = 60;
    const SIGMA: f64 = 0.75;
    for s in 0..STEPS {
        let dt = ((s as f64 + 0.5) / STEPS as f64 - 0.5) * exposure_s / 3600.0;
        let (cx, cy) = b.at(mid_hours + dt);
        let (ix, iy) = (cx.round() as isize, cy.round() as isize);
        for y in (iy - 5)..=(iy + 5) {
            for x in (ix - 5)..=(ix + 5) {
                if x < 0 || y < 0 || x >= W as isize || y >= H as isize {
                    continue;
                }
                let r2 = (x as f64 - cx).powi(2) + (y as f64 - cy).powi(2);
                let v =
                    (-r2 / (2.0 * SIGMA * SIGMA)).exp() / (std::f64::consts::TAU * SIGMA * SIGMA);
                img[y as usize * W + x as usize] += (b.flux * v / STEPS as f64) as f32;
            }
        }
    }
}

fn flat_ref() -> RefDiffFrame {
    RefDiffFrame {
        width: W,
        height: H,
        sky_sigma: 1.0,
        ref_med: vec![0.0; W * H],
        ref_mad: vec![0.0; W * H],
        valid: vec![1; W * H],
        frames_combined: 5,
        ref_local_bgs: Vec::new(),
        ref_flux_psf: Vec::new(),
    }
}

fn run(label: &str, frames: usize, exposure_s: f64, bodies: &[Body]) -> MovingObjectSearchReport {
    let dir = std::env::temp_dir().join(format!("roman_trail_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let arc = RomanArchive::open_or_create(&dir).unwrap();
    let stars: Vec<ArchiveStar> = Vec::new();
    let cat = arc.save_catalog(&stars).unwrap();
    let profile = ExtractionProfile::default();
    let mut man = ArchiveManifest {
        schema_version: ARCHIVE_SCHEMA_VERSION,
        extractor_version: "roman-l2-v5".into(),
        profile_digest: profile.digest(),
        extraction_profile: profile,
        catalog_digest: cat.clone(),
        snapshot_digest: String::new(),
        filter: Some("F146".into()),
        detector: Some("WFI01".into()),
        ra_v1: Some(303.12),
        dec_v1: Some(-19.93),
        pixel_area_sr: 2.84e-13,
        pixel_scale_arcsec: PX,
        stamp_size: 15,
        master_obs_id: "ep_000".into(),
        master_stars_count: 0,
        total_detected_ref_stars: 0,
        stamps_archived: false,
        transients_archived: true,
        ref_frame_digest: None,
        master_dia_digest: None,
        ref_diff_bootstrap_obs_ids: None,
        saturated_cores: None,
        raw_bytes_ingested_total: 0,
        archive_bytes_total: 0,
        compression_ratio: 0.0,
        epochs: Vec::new(),
    };
    let rf = flat_ref();
    let valid = vec![1u8; W * H];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for ei in 0..frames {
        let secs = ei as f64 * (exposure_s + 6.0);
        let mid = secs / 3600.0;
        let mut img: Vec<f32> = (0..W * H).map(|_| rng.normal() as f32).collect();
        for b in bodies {
            draw(&mut img, b, mid, exposure_s);
        }
        let mjd = 61313.5 + mid / 24.0;
        let ep = extract_diff_transients(
            &img,
            &valid,
            &rf,
            1.0,
            mjd,
            Affine2D::identity(),
            None,
            &stars,
            &cat,
        );
        let obs = format!("ep_{ei:03}");
        let recs: Vec<RawStarEpoch> = Vec::new();
        let (ef, p, a) = arc.save_epoch_records(&obs, &recs).unwrap();
        let (tf, tsha) = arc.save_epoch_transients(&obs, &ep).unwrap();
        let s = secs as u32;
        let iso = format!(
            "2026-09-30T{:02}:{:02}:{:02}Z",
            s / 3600,
            s / 60 % 60,
            s % 60
        );
        man.epochs.push(ArchiveEpochEntry {
            obs_id: obs,
            source_uri: format!("https://stpubdata.s3.amazonaws.com/roman/public/1083/L2/r0108301001001001001_{ei:04}_wfi01_f146_cal.asdf"),
            start_time: iso.clone(),
            mid_time: Some(iso),
            exp_time_s: Some(exposure_s),
            hours_since_start: mid,
            filter: Some("F146".into()),
            detector: Some("WFI01".into()),
            conversion_megajanskys: None,
            raw_bytes: 1,
            input_sha256: format!("{ei:064x}"),
            input_etag: None,
            input_version_id: None,
            epoch_file: ef,
            payload_sha256: p,
            artifact_sha256: a,
            stamp_file: None,
            stamp_sha256: None,
            transient_file: Some(tf),
            transient_sha256: Some(tsha),
            transient_count: Some(ep.detections.len()),
            affine: Affine2D::identity(),
            shift_x: 0.0,
            shift_y: 0.0,
            rotation_arcsec: 0.0,
            align_rms_px: 0.05,
            matched_align_stars: 40,
            global_sky_bg: 0.0,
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
            alignment_accepted: true,
        });
    }
    arc.save_manifest(&mut man).unwrap();
    let (rep, _) = link_movers_from_archive(&arc, 5, 0.5, 1600.0, false).unwrap();
    let _ = fs::remove_dir_all(&dir);
    rep
}

/// Eight bodies fanning out from the left edge, including near-horizontal ones.
fn fan(arcsec_hr: f64, flux: f64) -> Vec<Body> {
    (0..8)
        .map(|i| Body {
            x0: 200.0,
            y0: 100.0 + 110.0 * i as f64,
            arcsec_hr,
            angle_deg: -35.0 + 10.0 * i as f64,
            flux,
        })
        .collect()
}

#[test]
fn each_trailed_asteroid_gives_exactly_one_track() {
    // Before the trail merge these gave 16, 22 and 38 tracks for the same 8 objects.
    for speed in [11.0, 16.0, 27.0] {
        let rep = run(
            &format!("bright{speed}"),
            24,
            EXPOSURE_S,
            &fan(speed, 1500.0),
        );
        assert_eq!(rep.tracks.len(), 8, "{speed} arcsec/h");
        for t in &rep.tracks {
            let err = (t.speed_arcsec_per_hour - speed).abs() / speed;
            assert!(
                err < 0.02,
                "{speed} arcsec/h measured {}",
                t.speed_arcsec_per_hour
            );
        }
    }
}

#[test]
fn slow_and_short_exposure_asteroids_are_unaffected() {
    // 3"/h barely smears in 294 s, and neither does 16"/h in the 66 s survey exposures.
    for (speed, exposure) in [(3.0, EXPOSURE_S), (16.0, 66.0)] {
        let rep = run(&format!("short{speed}"), 24, exposure, &fan(speed, 150.0));
        assert_eq!(rep.tracks.len(), 8, "{speed} arcsec/h in {exposure} s");
    }
}

#[test]
fn trails_along_rows_and_columns_are_not_mistaken_for_spikes() {
    let bodies = [
        (0.0, 150.0, 300.0),
        (180.0, 850.0, 700.0),
        (90.0, 300.0, 400.0),
        (-90.0, 700.0, 600.0),
    ]
    .map(|(angle_deg, x0, y0)| Body {
        x0,
        y0,
        arcsec_hr: 12.0,
        angle_deg,
        flux: 1500.0,
    });
    assert_eq!(run("axes", 24, EXPOSURE_S, &bodies).tracks.len(), 4);
}

#[test]
fn neighbouring_point_sources_stay_separate() {
    let still = |x0, flux| Body {
        x0,
        y0: 500.0,
        arcsec_hr: 0.0,
        angle_deg: 0.0,
        flux,
    };
    for gap in [4.0, 5.0, 6.0, 8.0] {
        for companion in [300.0, 1000.0, 3000.0] {
            let mut img = vec![0.0f32; W * H];
            draw(&mut img, &still(500.0, 1000.0), 0.0, 66.0);
            draw(&mut img, &still(500.0 + gap, companion), 0.0, 66.0);
            let ep = extract_diff_transients(
                &img,
                &vec![1u8; W * H],
                &flat_ref(),
                1.0,
                61313.5,
                Affine2D::identity(),
                None,
                &[],
                "",
            );
            let mut xs: Vec<f32> = ep.detections.iter().map(|d| d.x_ref).collect();
            xs.sort_by(f32::total_cmp);
            assert_eq!(xs.len(), 2, "gap {gap}, companion {companion}");
            assert!((xs[0] - 500.0).abs() < 0.3 && (xs[1] as f64 - 500.0 - gap).abs() < 0.3);
        }
    }
}
