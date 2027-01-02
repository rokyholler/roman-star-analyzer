//! Single authoritative observational confidence & vetting disposition engine (`det-v8`).
//!
//! Keeps four scientific concepts strictly orthogonal:
//! 1. **Classification** — proposed astrophysical mechanism (`transit_candidate`, `stellar_flare`, …)
//! 2. **Confidence** (`High`, `Medium`, `Low`) — strength & cleanliness of observational evidence
//! 3. **Novelty** — external catalog status (Gaia / VSX / NASA Exoplanet Archive / TNS)
//! 4. **Verification provenance** — STScI S3 replay coverage
//!
//! Hard instrumental vetoes map to `Disposition::Vetoed` and are excluded from `HIGH`, `MEDIUM`,
//! and `LOW` discovery publication so proven artifacts never leak into any watchlist tier.

use crate::planet::{DiscoveryGroup, PlanetAnalysis};
use serde::{Deserialize, Serialize};

/// Monotonic confidence policy version stamped onto proof packets and inventory records.
pub const CONFIDENCE_POLICY_VERSION: u32 = 1;

/// Minimum clean stellar exposures required for `HIGH` or `MEDIUM` observational confidence.
pub const STELLAR_HIGH_MEDIUM_MIN_EPOCHS: usize = 16;

/// Minimum clean stellar exposures required for `LOW` sparse-coverage watchlist eligibility.
pub const STELLAR_LOW_MIN_EPOCHS: usize = 6;

/// Three-tier observational confidence level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Confidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            Confidence::High => "HIGH",
            Confidence::Medium => "MEDIUM",
            Confidence::Low => "LOW",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "HIGH" => Some(Confidence::High),
            "MEDIUM" => Some(Confidence::Medium),
            "LOW" => Some(Confidence::Low),
            _ => None,
        }
    }
}

/// Explicit per-channel photometric confirmation state for independent cross-checks (PSF, DIA).
///
/// Separates genuine channel confirmation from missing channel data or insufficient clean epochs
/// inside the event window so neither JSON exports nor callers conflate `UNAVAILABLE` with
/// `CONFIRMED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChannelEvidence {
    Confirmed,
    Contradicted,
    Unavailable,
    InsufficientSamples,
}

impl ChannelEvidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChannelEvidence::Confirmed => "CONFIRMED",
            ChannelEvidence::Contradicted => "CONTRADICTED",
            ChannelEvidence::Unavailable => "UNAVAILABLE",
            ChannelEvidence::InsufficientSamples => "INSUFFICIENT_SAMPLES",
        }
    }

    pub fn is_confirmed(&self) -> bool {
        matches!(self, ChannelEvidence::Confirmed)
    }

    pub fn is_contradicted(&self) -> bool {
        matches!(self, ChannelEvidence::Contradicted)
    }

    pub fn is_evaluated(&self) -> bool {
        matches!(
            self,
            ChannelEvidence::Confirmed | ChannelEvidence::Contradicted
        )
    }
}

/// Top-level publication disposition separating eligible candidates from hard instrumental vetoes
/// and uncorroborated/insufficient evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Eligible(Confidence),
    Vetoed,
    InsufficientEvidence,
}

impl Disposition {
    pub fn confidence(&self) -> Option<Confidence> {
        match *self {
            Disposition::Eligible(c) => Some(c),
            Disposition::Vetoed | Disposition::InsufficientEvidence => None,
        }
    }

    pub fn is_vetoed(&self) -> bool {
        matches!(self, Disposition::Vetoed)
    }
}

/// Machine-readable reason codes explaining why a candidate was promoted, capped at `MEDIUM`/`LOW`,
/// or hard-vetoed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReasonCode {
    // Hard instrumental vetoes (Disposition::Vetoed)
    CentroidShift,
    PsfContradicted,
    ApertureBlend,
    ComparisonCorrelated,
    ChipSystematic,
    CorrelatedEvents,
    SolarSystemCrossing,
    DetectorFixedDefect,
    StaircaseDefect,
    HaloCloud,
    StampArtifact,
    NegativeRefDefect,
    MissingMorphology,
    SingleEpochOutlier,

    // Ambiguity / follow-up caps (MEDIUM)
    CadenceLimited2Pt,
    OddEvenAmbiguous,
    LensVsHarmonic,
    IncompleteBaseline,
    CrowdedField,
    SingleEclipseOnly,
    PartialEclipseEdge,
    IncompletePeriod,
    ModerateSignalSnr,
    ModerateMoverQuality,
    ModerateTransientSupport,
    UnresolvedModel,

    // Sparse coverage caps (LOW)
    SparseCoverage,
    MinimalDetections3,

    // Exclusion without proving an artifact (InsufficientEvidence)
    InsufficientCleanEpochs,
    MissingWcs,
}

impl ReasonCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReasonCode::CentroidShift => "CENTROID_SHIFT",
            ReasonCode::PsfContradicted => "PSF_CONTRADICTED",
            ReasonCode::ApertureBlend => "APERTURE_BLEND",
            ReasonCode::ComparisonCorrelated => "COMPARISON_CORRELATED",
            ReasonCode::ChipSystematic => "CHIP_SYSTEMATIC",
            ReasonCode::CorrelatedEvents => "CORRELATED_EVENTS",
            ReasonCode::SolarSystemCrossing => "SOLAR_SYSTEM_CROSSING",
            ReasonCode::DetectorFixedDefect => "DETECTOR_FIXED_DEFECT",
            ReasonCode::StaircaseDefect => "STAIRCASE_DEFECT",
            ReasonCode::HaloCloud => "HALO_CLOUD",
            ReasonCode::StampArtifact => "STAMP_ARTIFACT",
            ReasonCode::NegativeRefDefect => "NEGATIVE_REF_DEFECT",
            ReasonCode::MissingMorphology => "MISSING_MORPHOLOGY",
            ReasonCode::SingleEpochOutlier => "SINGLE_EPOCH_OUTLIER",
            ReasonCode::CadenceLimited2Pt => "CADENCE_LIMITED_2PT",
            ReasonCode::OddEvenAmbiguous => "ODD_EVEN_AMBIGUOUS",
            ReasonCode::LensVsHarmonic => "LENS_VS_HARMONIC",
            ReasonCode::IncompleteBaseline => "INCOMPLETE_BASELINE",
            ReasonCode::CrowdedField => "CROWDED_FIELD",
            ReasonCode::SingleEclipseOnly => "SINGLE_ECLIPSE_ONLY",
            ReasonCode::PartialEclipseEdge => "PARTIAL_ECLIPSE_EDGE",
            ReasonCode::IncompletePeriod => "INCOMPLETE_PERIOD",
            ReasonCode::ModerateSignalSnr => "MODERATE_SIGNAL_SNR",
            ReasonCode::ModerateMoverQuality => "MODERATE_MOVER_QUALITY",
            ReasonCode::ModerateTransientSupport => "MODERATE_TRANSIENT_SUPPORT",
            ReasonCode::UnresolvedModel => "UNRESOLVED_MODEL",
            ReasonCode::SparseCoverage => "SPARSE_COVERAGE",
            ReasonCode::MinimalDetections3 => "MINIMAL_DETECTIONS_3",
            ReasonCode::InsufficientCleanEpochs => "INSUFFICIENT_CLEAN_EPOCHS",
            ReasonCode::MissingWcs => "MISSING_WCS",
        }
    }
}

/// Complete authoritative decision returned by `src/confidence.rs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfidenceDecision {
    pub disposition: Disposition,
    pub reasons: Vec<ReasonCode>,
    pub clean_epochs: usize,
    pub evidence_epochs: usize,
    pub policy_version: u32,
}

impl ConfidenceDecision {
    pub fn reason_strings(&self) -> Vec<String> {
        self.reasons
            .iter()
            .map(|r| r.as_str().to_string())
            .collect()
    }

    pub fn confidence_label(&self) -> &'static str {
        match self.disposition {
            Disposition::Eligible(c) => c.as_str(),
            Disposition::Vetoed => "VETOED",
            Disposition::InsufficientEvidence => "INSUFFICIENT",
        }
    }
}

/// Inputs for authoritative stellar discovery confidence evaluation.
pub struct StellarConfidenceInput<'a> {
    pub discovery_group: DiscoveryGroup,
    pub classification: &'a str,
    pub vetting_status: &'a str,
    pub clean_epochs: usize,
    pub amp_mag: f32,
    pub max_dip_sigma: f32,
    pub max_spike_sigma: f32,
    pub planet_analysis: &'a PlanetAnalysis,
    /// True when independent PSF photometry confirmed the event sign & amplitude ratio.
    pub psf_confirmed: bool,
    /// True when genuine non-master DIA photometry (`FLAG_HAS_DIA`) confirmed the event.
    pub dia_confirmed: bool,
    /// True when an independent PSF channel was available and measured.
    pub psf_available: bool,
    /// Explicit hard veto reasons accumulated during shared pre-classification vetting.
    pub hard_vetoes: Vec<ReasonCode>,
    /// Model/cadence ambiguity reasons accumulated during fitting.
    pub ambiguity_reasons: Vec<ReasonCode>,
}

/// Maps a legacy/string `vetting_status` to a hard `ReasonCode` when it represents an
/// instrumental rejection (excluding `BLENDED_BINARY` when localized to an eclipsing binary).
pub fn hard_veto_from_status(vetting_status: &str) -> Option<ReasonCode> {
    match vetting_status {
        "PASS" | "BLENDED_BINARY" => None,
        "EPOCH_SYSTEMATIC" => Some(ReasonCode::ChipSystematic),
        "PSF_MISMATCH" => Some(ReasonCode::PsfContradicted),
        "APERTURE_BLEND" => Some(ReasonCode::ApertureBlend),
        "COMPARISON_CORRELATED" => Some(ReasonCode::ComparisonCorrelated),
        "SOLAR_SYSTEM_CROSSING" => Some(ReasonCode::SolarSystemCrossing),
        "CHECK_CENTROID" | "BLEND_WARNING" => Some(ReasonCode::CentroidShift),
        "SINGLE_EPOCH_OUTLIER" => Some(ReasonCode::SingleEpochOutlier),
        _ => Some(ReasonCode::UnresolvedModel),
    }
}

/// Authoritative 3-tier confidence evaluator for all cataloged stellar discovery groups
/// (Groups 1, 3-outburst, 4, 5, 6, 7).
pub fn evaluate_stellar_confidence(inp: &StellarConfidenceInput<'_>) -> ConfidenceDecision {
    let mut reasons = inp.hard_vetoes.clone();
    if let Some(rc) = hard_veto_from_status(inp.vetting_status) {
        if !reasons.contains(&rc) {
            reasons.push(rc);
        }
    }
    if !reasons.is_empty() {
        return ConfidenceDecision {
            disposition: Disposition::Vetoed,
            reasons,
            clean_epochs: inp.clean_epochs,
            evidence_epochs: 0,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }

    if inp.clean_epochs < STELLAR_LOW_MIN_EPOCHS {
        return ConfidenceDecision {
            disposition: Disposition::InsufficientEvidence,
            reasons: vec![ReasonCode::InsufficientCleanEpochs],
            clean_epochs: inp.clean_epochs,
            evidence_epochs: 0,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }

    let pa = inp.planet_analysis;
    let evidence_epochs = if let Some(ref tr) = pa.transit {
        tr.valid_in_transit
    } else if pa.microlensing.is_some() || pa.flare.is_some() {
        pa.valid_epochs_used.min(inp.clean_epochs)
    } else {
        inp.clean_epochs
    };

    // Sparse coverage (6..16 clean epochs): never HIGH or MEDIUM, retained as LOW watchlist
    // provided zero hard vetoes fired.
    if inp.clean_epochs < STELLAR_HIGH_MEDIUM_MIN_EPOCHS {
        let mut r = vec![ReasonCode::SparseCoverage];
        for &ar in &inp.ambiguity_reasons {
            if !r.contains(&ar) {
                r.push(ar);
            }
        }
        return ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::Low),
            reasons: r,
            clean_epochs: inp.clean_epochs,
            evidence_epochs,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }

    let mut amb = inp.ambiguity_reasons.clone();
    let multi_channel_ok = !inp.psf_available || inp.psf_confirmed || inp.dia_confirmed;

    match inp.discovery_group {
        DiscoveryGroup::PlanetOrLens => {
            if let Some(ref ml) = pa.microlensing {
                let beats_flare = ml.delta_chi2_vs_flare.is_none_or(|d| d >= 10.0);
                let beats_drift = ml.delta_chi2_vs_drift.is_none_or(|d| d >= 10.0);
                let beats_harm = ml.delta_chi2_vs_harmonic.is_none_or(|d| d >= 10.0);
                let strong_high = ml.delta_chi2 >= 50.0
                    && ml.outside_chi2_red <= 3.0
                    && ml.l2o_snr >= 4.5
                    && beats_flare
                    && beats_drift
                    && beats_harm
                    && multi_channel_ok;
                if strong_high && amb.is_empty() {
                    return ConfidenceDecision {
                        disposition: Disposition::Eligible(Confidence::High),
                        reasons: Vec::new(),
                        clean_epochs: inp.clean_epochs,
                        evidence_epochs,
                        policy_version: CONFIDENCE_POLICY_VERSION,
                    };
                }
                if !beats_harm && !amb.contains(&ReasonCode::LensVsHarmonic) {
                    amb.push(ReasonCode::LensVsHarmonic);
                }
                if ml.delta_chi2 < 50.0 && !amb.contains(&ReasonCode::ModerateSignalSnr) {
                    amb.push(ReasonCode::ModerateSignalSnr);
                }
                if amb.is_empty() {
                    amb.push(ReasonCode::UnresolvedModel);
                }
                return ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Medium),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                };
            }

            if let Some(ref tr) = pa.transit {
                if tr.valid_in_transit < 3 {
                    if !amb.contains(&ReasonCode::CadenceLimited2Pt) {
                        amb.push(ReasonCode::CadenceLimited2Pt);
                    }
                    return ConfidenceDecision {
                        disposition: Disposition::Eligible(Confidence::Medium),
                        reasons: amb,
                        clean_epochs: inp.clean_epochs,
                        evidence_epochs: tr.valid_in_transit,
                        policy_version: CONFIDENCE_POLICY_VERSION,
                    };
                }
                let odd_even_clean = tr
                    .odd_even_ratio
                    .is_none_or(|oe| (0.80..=1.25).contains(&oe));
                let sec_clean = tr.sec_eclipse_snr < 4.0;
                let snr_high = tr.bls_snr >= 8.0;
                if snr_high && odd_even_clean && sec_clean && multi_channel_ok && amb.is_empty() {
                    return ConfidenceDecision {
                        disposition: Disposition::Eligible(Confidence::High),
                        reasons: Vec::new(),
                        clean_epochs: inp.clean_epochs,
                        evidence_epochs: tr.valid_in_transit,
                        policy_version: CONFIDENCE_POLICY_VERSION,
                    };
                }
                if !odd_even_clean && !amb.contains(&ReasonCode::OddEvenAmbiguous) {
                    amb.push(ReasonCode::OddEvenAmbiguous);
                }
                if !snr_high && !amb.contains(&ReasonCode::ModerateSignalSnr) {
                    amb.push(ReasonCode::ModerateSignalSnr);
                }
                if amb.is_empty() {
                    amb.push(ReasonCode::UnresolvedModel);
                }
                return ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Medium),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs: tr.valid_in_transit,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                };
            }

            // Ambiguous planet/lens follow-up (e.g. lens vs harmonic retained via FitAmbiguity)
            if amb.is_empty() {
                amb.push(ReasonCode::UnresolvedModel);
            }
            ConfidenceDecision {
                disposition: Disposition::Eligible(Confidence::Medium),
                reasons: amb,
                clean_epochs: inp.clean_epochs,
                evidence_epochs,
                policy_version: CONFIDENCE_POLICY_VERSION,
            }
        }

        DiscoveryGroup::StellarFlare => {
            if let Some(ref fl) = pa.flare {
                let strong_high = fl.delta_chi2 >= 50.0
                    && fl.l1o_snr >= 4.0
                    && multi_channel_ok
                    && amb.is_empty();
                if strong_high {
                    return ConfidenceDecision {
                        disposition: Disposition::Eligible(Confidence::High),
                        reasons: Vec::new(),
                        clean_epochs: inp.clean_epochs,
                        evidence_epochs,
                        policy_version: CONFIDENCE_POLICY_VERSION,
                    };
                }
                if fl.delta_chi2 < 50.0 && !amb.contains(&ReasonCode::ModerateSignalSnr) {
                    amb.push(ReasonCode::ModerateSignalSnr);
                }
                if amb.is_empty() {
                    amb.push(ReasonCode::IncompleteBaseline);
                }
                return ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Medium),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                };
            }
            if amb.is_empty() {
                amb.push(ReasonCode::IncompleteBaseline);
            }
            ConfidenceDecision {
                disposition: Disposition::Eligible(Confidence::Medium),
                reasons: amb,
                clean_epochs: inp.clean_epochs,
                evidence_epochs,
                policy_version: CONFIDENCE_POLICY_VERSION,
            }
        }

        DiscoveryGroup::ExplosionTransient => {
            let high_ok = inp.amp_mag >= 0.8
                && pa.periodic.is_none()
                && pa.flare.is_none()
                && multi_channel_ok
                && amb.is_empty();
            if high_ok {
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::High),
                    reasons: Vec::new(),
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            } else {
                if amb.is_empty() {
                    amb.push(ReasonCode::IncompleteBaseline);
                }
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Medium),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            }
        }

        DiscoveryGroup::EclipsingBinary => {
            let multi_eclipse = pa
                .transit
                .as_ref()
                .is_some_and(|t| t.period_hr.is_some() && t.bls_snr >= 8.0)
                || inp.amp_mag >= 0.12
                || inp.vetting_status == "BLENDED_BINARY";
            if multi_eclipse && multi_channel_ok && amb.is_empty() {
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::High),
                    reasons: Vec::new(),
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            } else {
                if amb.is_empty() {
                    amb.push(ReasonCode::SingleEclipseOnly);
                }
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Medium),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            }
        }

        DiscoveryGroup::PulsatingRotatingVariable => {
            let high_per = pa
                .periodic
                .as_ref()
                .is_some_and(|p| p.cycles_covered >= 1.5 && p.delta_chi2 >= 50.0);
            if high_per && multi_channel_ok && amb.is_empty() {
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::High),
                    reasons: Vec::new(),
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            } else {
                if amb.is_empty() {
                    amb.push(ReasonCode::IncompletePeriod);
                }
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Medium),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            }
        }

        DiscoveryGroup::UnexplainedSignal => {
            // Per Astra Phase 1.3: disable HIGH for unexplained signals until repeated cross-visit
            // confirmation exists; genuinely corroborated >= 6σ events land in MEDIUM.
            let max_sig = inp.max_dip_sigma.max(inp.max_spike_sigma);
            if max_sig >= 6.0 && multi_channel_ok {
                if amb.is_empty() {
                    amb.push(ReasonCode::UnresolvedModel);
                }
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Medium),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            } else {
                if amb.is_empty() {
                    amb.push(ReasonCode::ModerateSignalSnr);
                }
                ConfidenceDecision {
                    disposition: Disposition::Eligible(Confidence::Low),
                    reasons: amb,
                    clean_epochs: inp.clean_epochs,
                    evidence_epochs,
                    policy_version: CONFIDENCE_POLICY_VERSION,
                }
            }
        }

        DiscoveryGroup::SolarSystemMover => ConfidenceDecision {
            disposition: Disposition::Vetoed,
            reasons: vec![ReasonCode::SolarSystemCrossing],
            clean_epochs: inp.clean_epochs,
            evidence_epochs: 0,
            policy_version: CONFIDENCE_POLICY_VERSION,
        },
    }
}

/// Authoritative 3-tier confidence evaluator for moving Solar System tracks (Group 2).
/// Uses moving-object detection metrics (NOT the 16-epoch stellar threshold!).
pub fn evaluate_mover_confidence(
    matched_frames: usize,
    has_wcs: bool,
    linear_rms_px: f64,
    disp_px: f64,
    median_snr: f64,
    clean_stamps: usize,
) -> ConfidenceDecision {
    if matched_frames < 5 {
        return ConfidenceDecision {
            disposition: Disposition::InsufficientEvidence,
            reasons: vec![ReasonCode::InsufficientCleanEpochs],
            clean_epochs: matched_frames,
            evidence_epochs: matched_frames,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }
    let disp_to_rms = disp_px / linear_rms_px.max(0.05);
    if !has_wcs {
        return ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::Low),
            reasons: vec![ReasonCode::MissingWcs],
            clean_epochs: matched_frames,
            evidence_epochs: matched_frames,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }
    // Fast trailed Roman asteroids (44-70"/hr) have 0.43-0.95 px linear centroid RMS across
    // 100-1800 px arcs (`disp/rms >= 25`, `>= 7` matched frames, `SNR >= 8`).
    let is_high = matched_frames >= 7
        && linear_rms_px <= 1.00
        && disp_px >= 12.0
        && disp_to_rms >= 25.0
        && median_snr >= 8.0
        && (clean_stamps == 0 || clean_stamps >= 2);
    if is_high {
        ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::High),
            reasons: Vec::new(),
            clean_epochs: matched_frames,
            evidence_epochs: matched_frames,
            policy_version: CONFIDENCE_POLICY_VERSION,
        }
    } else if linear_rms_px <= 1.25 && disp_px >= 6.0 && disp_to_rms >= 12.0 && median_snr >= 6.0 {
        ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::Medium),
            reasons: vec![ReasonCode::ModerateMoverQuality],
            clean_epochs: matched_frames,
            evidence_epochs: matched_frames,
            policy_version: CONFIDENCE_POLICY_VERSION,
        }
    } else {
        ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::Low),
            reasons: vec![ReasonCode::ModerateMoverQuality],
            clean_epochs: matched_frames,
            evidence_epochs: matched_frames,
            policy_version: CONFIDENCE_POLICY_VERSION,
        }
    }
}

/// Returns `true` when a stationary new-source transient stamp shows diffraction-spike /
/// persistence-trail elongation (`trailed`, `axis_ratio > 2.0`, `fwhm_major_px > 3.5`) or a
/// bright-star subtraction dipole (`-min / max > 0.35` in its `9×9` difference cutout).
pub fn is_new_source_stamp_artifact(
    morphology: Option<&crate::cutout::StampMorphology>,
    stamp_9x9: &[f32],
) -> bool {
    if let Some(m) = morphology {
        if m.trailed || m.axis_ratio > 2.0 || m.fwhm_major_px > 3.5 {
            return true;
        }
    }
    if !stamp_9x9.is_empty() {
        let peak = stamp_9x9.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let trough = stamp_9x9.iter().copied().fold(f32::INFINITY, f32::min);
        if !peak.is_finite() || !trough.is_finite() || peak <= 0.0 || (-trough / peak) > 0.35 {
            return true;
        }
    }
    false
}

/// Authoritative 3-tier confidence evaluator for stationary new-source transients (Group 3)
/// including stamp PSF morphology and subtraction-dipole artifact vetting.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_new_source_confidence_with_stamp(
    matched_epochs: usize,
    distinct_det_placements: usize,
    has_wcs: bool,
    pos_std_px: f64,
    peak_snr: f64,
    clean_stamps: usize,
    ref_flux: f64,
    morphology: Option<&crate::cutout::StampMorphology>,
    stamp_9x9: &[f32],
) -> ConfidenceDecision {
    if is_new_source_stamp_artifact(morphology, stamp_9x9) {
        return ConfidenceDecision {
            disposition: Disposition::Vetoed,
            reasons: vec![ReasonCode::StampArtifact],
            clean_epochs: matched_epochs,
            evidence_epochs: matched_epochs,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }
    evaluate_new_source_confidence(
        matched_epochs,
        distinct_det_placements,
        has_wcs,
        pos_std_px,
        peak_snr,
        clean_stamps,
        ref_flux,
    )
}

/// Authoritative 3-tier confidence evaluator for stationary new-source transients (Group 3).
pub fn evaluate_new_source_confidence(
    matched_epochs: usize,
    distinct_det_placements: usize,
    has_wcs: bool,
    pos_std_px: f64,
    peak_snr: f64,
    clean_stamps: usize,
    ref_flux: f64,
) -> ConfidenceDecision {
    if matched_epochs < 3 || clean_stamps == 0 {
        return ConfidenceDecision {
            disposition: Disposition::InsufficientEvidence,
            reasons: vec![if clean_stamps == 0 {
                ReasonCode::MissingMorphology
            } else {
                ReasonCode::InsufficientCleanEpochs
            }],
            clean_epochs: matched_epochs,
            evidence_epochs: matched_epochs,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }

    if !has_wcs {
        return ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::Low),
            reasons: vec![ReasonCode::MissingWcs],
            clean_epochs: matched_epochs,
            evidence_epochs: matched_epochs,
            policy_version: CONFIDENCE_POLICY_VERSION,
        };
    }

    let crowded = ref_flux > 1.5;
    if matched_epochs >= 6
        && distinct_det_placements >= 3
        && pos_std_px <= 0.20
        && peak_snr >= 10.0
        && clean_stamps >= 2
        && !crowded
    {
        ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::High),
            reasons: Vec::new(),
            clean_epochs: matched_epochs,
            evidence_epochs: matched_epochs,
            policy_version: CONFIDENCE_POLICY_VERSION,
        }
    } else if matched_epochs >= 4 && pos_std_px < 0.35 && peak_snr >= 6.0 {
        let mut reasons = Vec::new();
        if crowded {
            reasons.push(ReasonCode::CrowdedField);
        }
        if matched_epochs < 6 || distinct_det_placements < 3 || peak_snr < 10.0 || clean_stamps < 2
        {
            reasons.push(ReasonCode::ModerateTransientSupport);
        }
        ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::Medium),
            reasons,
            clean_epochs: matched_epochs,
            evidence_epochs: matched_epochs,
            policy_version: CONFIDENCE_POLICY_VERSION,
        }
    } else {
        ConfidenceDecision {
            disposition: Disposition::Eligible(Confidence::Low),
            reasons: vec![ReasonCode::MinimalDetections3],
            clean_epochs: matched_epochs,
            evidence_epochs: matched_epochs,
            policy_version: CONFIDENCE_POLICY_VERSION,
        }
    }
}
