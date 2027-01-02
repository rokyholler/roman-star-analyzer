#!/usr/bin/env node
/**
 * Build script for the read-only GitHub Pages Roman Discovery Viewer.
 *
 * SINGLE-CODEBASE ARCHITECTURE:
 * Uses the exact same frontend source files from `web/public/` (`index.html`,
 * `styles.css`, `app.js`, `theater.js`, `sgra.js`, `assets/milkyway_core.jpg`),
 * injecting `window.__ROMAN_STATIC_PAGES__ = true` so every UI adjustment in
 * `web/public/` automatically appears in both the local app and GitHub Pages
 * with zero duplicated frontend code.
 */

import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import zlib from 'node:zlib';
import { fileURLToPath } from 'node:url';
import { createDiscoveryCatalogResolver } from './catalog-ids.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..');

function parseArgs(argv) {
  let outDir = path.join(REPO_ROOT, 'dist-pages');
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--out' && argv[i + 1]) {
      outDir = path.resolve(process.cwd(), argv[i + 1]);
      i++;
    }
  }
  return { outDir };
}

function safeReadJson(p) {
  try {
    if (fs.existsSync(p)) return JSON.parse(fs.readFileSync(p, 'utf8'));
    if (fs.existsSync(`${p}.gz`)) {
      return JSON.parse(zlib.gunzipSync(fs.readFileSync(`${p}.gz`)).toString('utf8'));
    }
    return null;
  } catch {
    return null;
  }
}

function deriveMoverRegime(speedArcsecHr, existingRegime = null, existingThreat = null, orbitProven = false) {
  if (orbitProven && existingRegime && existingThreat) {
    return { orbitalRegime: String(existingRegime), threatClass: String(existingThreat) };
  }
  const s = Number(speedArcsecHr);
  if (!Number.isFinite(s) || s <= 0) {
    return { orbitalRegime: 'Unknown Rate', threatClass: 'Unassessed · Needs Orbit' };
  }
  let orbitalRegime;
  if (s < 8.0) {
    orbitalRegime = 'Slow / Outer-Belt Rate';
  } else if (s <= 55.0) {
    orbitalRegime = 'Main-Belt-Like Rate';
  } else if (s <= 110.0) {
    orbitalRegime = 'Elevated Rate';
  } else {
    orbitalRegime = 'Fast Rate · Possible NEO';
  }
  return { orbitalRegime, threatClass: 'Unassessed · Needs Orbit' };
}

function circularMidRaDeg(raA, raB) {
  const aOk = Number.isFinite(raA);
  const bOk = Number.isFinite(raB);
  if (aOk && bOk) {
    const r1 = (raA * Math.PI) / 180;
    const r2 = (raB * Math.PI) / 180;
    const sx = Math.cos(r1) + Math.cos(r2);
    const sy = Math.sin(r1) + Math.sin(r2);
    if (Math.hypot(sx, sy) > 1e-12) {
      let deg = (Math.atan2(sy, sx) * 180) / Math.PI;
      if (deg < 0) deg += 360;
      return deg;
    }
    return ((raA % 360) + 360) % 360;
  }
  return aOk ? ((raA % 360) + 360) % 360 : (bOk ? ((raB % 360) + 360) % 360 : 0);
}

function normalizeConfidence(raw, epochCount, isTransientChannel) {
  const c = typeof raw === 'string' ? raw.trim().toUpperCase() : '';
  if (c === 'VETOED' || c === 'INSUFFICIENT') return c;
  if (isTransientChannel) {
    return (c === 'HIGH' || c === 'MEDIUM' || c === 'LOW') ? c : 'MEDIUM';
  }
  const ep = Number(epochCount);
  if (Number.isFinite(ep) && ep < 16) return 'LOW';
  if (c === 'HIGH' || c === 'MEDIUM' || c === 'LOW') return c;
  return Number.isFinite(ep) && ep >= 16 ? 'HIGH' : 'LOW';
}

function buildGroupCounts(list, targetConf = null) {
  const counts = {
    planet_or_lens: 0,
    solar_system_mover: 0,
    explosion_transient: 0,
    stellar_flare: 0,
    eclipsing_binary: 0,
    pulsating_rotating_variable: 0,
    unexplained_signal: 0,
  };
  for (const d of list) {
    if (targetConf && d.confidence !== targetConf) continue;
    const g = d.discoveryGroup || 'unexplained_signal';
    if (g in counts) counts[g] += 1;
    else counts.unexplained_signal += 1;
  }
  return counts;
}

function resolveShardDir(sector, { isTransientChannel = false } = {}) {
  const candidates = [];
  const secDir = path.join(REPO_ROOT, 'contributions', String(sector.sectorId || ''));
  if (isTransientChannel && sector.transientContributor) {
    candidates.push(path.join(secDir, String(sector.transientContributor)));
  }
  if (sector.shardPath) candidates.push(path.join(REPO_ROOT, sector.shardPath));
  if (sector.activeContributor) {
    candidates.push(path.join(secDir, String(sector.activeContributor)));
  }
  if (fs.existsSync(secDir)) {
    for (const c of Array.isArray(sector.contributors) ? sector.contributors : []) {
      candidates.push(path.join(secDir, String(c)));
    }
    try {
      for (const e of fs.readdirSync(secDir, { withFileTypes: true })) {
        if (e.isDirectory()) candidates.push(path.join(secDir, e.name));
      }
    } catch {}
  }
  for (const dir of candidates) {
    if (fs.existsSync(path.join(dir, 'analysis'))) return dir;
  }
  return null;
}

function extractEpochStamps(csObj, manifest, pkt) {
  const starMap = csObj?.stars?.[String(pkt.starId)];
  if (!starMap || typeof starMap !== 'object') return { stampSize: 15, epochStamps: [] };
  const stampSize = Number(csObj.stampSize || 15);
  const nPix = stampSize * stampSize;
  const allEpochs = Array.isArray(manifest?.epochs) ? manifest.epochs : [];
  const accEpochs = allEpochs.filter((e) => e && e.alignmentAccepted !== false);
  const lc = Array.isArray(pkt.lightCurve) ? pkt.lightCurve : [];
  let anyReal = false;
  const epochStamps = lc.map((pt, i) => {
    const idx = Number.isInteger(pt.epochIdx) ? pt.epochIdx : i;
    const ep = accEpochs[idx] || allEpochs[idx] || accEpochs[i];
    const fr = ep?.obsId ? starMap[ep.obsId] : null;
    if (Array.isArray(fr) && fr.length === nPix && fr.some((v) => Math.abs(Number(v || 0)) > 1e-6)) {
      anyReal = true;
      return fr.map((v) => Math.round(Number(v || 0) * 10) / 10);
    }
    return null;
  });
  return { stampSize, epochStamps: anyReal ? epochStamps : [] };
}

function compactPacketDetail(pkt, regEntry, entry, csObj = null, manifest = null) {
  const rawCurve = Array.isArray(pkt.lightCurve) ? pkt.lightCurve : [];
  const lightCurve = rawCurve.map((pt, idx) => {
    const relFlux = Number.isFinite(Number(pt.relFlux)) ? Number(pt.relFlux) : 1;
    let relFluxErr = null;
    if (Number.isFinite(pt.relFluxErr)) relFluxErr = Number(pt.relFluxErr);
    else if (Number.isFinite(pt.relErr)) relFluxErr = Number(pt.relErr);
    else if (Number.isFinite(pt.fluxErr) && Number.isFinite(pt.flux) && Math.abs(pt.flux) > 1e-9) {
      relFluxErr = Math.min(0.25, Math.abs(Number(pt.fluxErr) / Number(pt.flux)) * Math.abs(relFlux));
    } else {
      relFluxErr = 0.01;
    }
    return {
      epoch: idx + 1,
      hours: Math.round(Number(pt.hoursSinceStart ?? pt.hours ?? 0) * 1000) / 1000,
      relFlux: Math.round(relFlux * 10000) / 10000,
      relFluxErr: Math.round(relFluxErr * 10000) / 10000,
      modelFlux: Number.isFinite(pt.modelFlux) ? Math.round(Number(pt.modelFlux) * 10000) / 10000 : null,
      dxPx: Math.round(Number(pt.dxPx ?? 0) * 1000) / 1000,
      dyPx: Math.round(Number(pt.dyPx ?? 0) * 1000) / 1000,
      clean: pt.dqClean !== false && pt.clean !== false,
    };
  });

  const rawComps = Array.isArray(pkt.comparisonStars) ? pkt.comparisonStars : [];
  const maxComps = (entry.discoveryGroup === 'planet_or_lens' || entry.discoveryGroup === 'stellar_flare' || entry.discoveryGroup === 'explosion_transient') ? 6 : 2;
  const comparisonCurves = rawComps.slice(0, maxComps).map((c) => ({
    starId: c.starId,
    relFluxes: Array.isArray(c.relFluxes)
      ? c.relFluxes.map((v) => Math.round(Number(v ?? 1) * 10000) / 10000)
      : [],
  }));

  const pa = pkt.planetAnalysis || {};
  const bls = pa.transit || pa.bls || {};
  const lens = pa.microlensing || {};
  const flare = pa.flare || {};
  const vsx = regEntry?.vsx || null;
  const gaia = regEntry?.gaiaDr3 || regEntry?.gaia || null;
  const nasa = regEntry?.confirmedExoplanet || regEntry?.nasaExoplanet || null;
  let catalogLabel = entry.catalogLabel || 'No catalog match yet';
  const exoName = nasa?.planetName || nasa?.name || null;
  if (exoName) catalogLabel = `NASA Exoplanet Archive: ${exoName}`;
  else if (vsx?.name) catalogLabel = `AAVSO VSX: ${vsx.name}${vsx.varType ? ` (${vsx.varType})` : ''}`;
  else if (gaia?.sourceId) {
    const varFlag = gaia.photVariableFlag || gaia.variableFlag;
    const isVar = String(varFlag || '').toUpperCase() === 'VARIABLE';
    catalogLabel = `Gaia DR3 ${gaia.sourceId}${isVar ? ' (Variable)' : ''}`;
  }

  const cleanPts = lightCurve.filter((p) => p.clean);
  const usePts = cleanPts.length >= 2 ? cleanPts : lightCurve;
  const fluxes = usePts.map((p) => p.relFlux);
  const minF = fluxes.length ? Math.min(...fluxes) : 1;
  const maxF = fluxes.length ? Math.max(...fluxes) : 1;
  const dipPct = Math.round(Math.max(0, 1 - minF) * 1000) / 10;
  const risePct = Math.round(Math.max(0, maxF - 1) * 1000) / 10;
  const isDip = typeof entry.isDip === 'boolean' ? entry.isDip : (dipPct >= risePct);
  const peakPctChange = entry.fluxChangePct || (isDip ? dipPct : risePct);
  const centroidShift = pkt.eventCentroidShiftPx ?? pkt.centroidRmsPx ?? pkt.centroidShiftPx;
  const { stampSize: csSize, epochStamps } = extractEpochStamps(csObj, manifest, pkt);
  const hasRealStamp = (arr) => Array.isArray(arr) && arr.length === 225 && arr.some((v) => Math.abs(Number(v || 0)) > 1e-6);
  const refStamp = hasRealStamp(pkt.stampRef) ? pkt.stampRef.map((v) => Math.round(Number(v || 0) * 10) / 10) : [];
  const diffStamp = hasRealStamp(pkt.stampDiff) ? pkt.stampDiff.map((v) => Math.round(Number(v || 0) * 10) / 10) : [];

  return {
    id: entry.id,
    starId: entry.starId,
    archiveName: entry.archiveName,
    hasNativeCutout: false,
    friendlyName: entry.name,
    globalId: entry.globalId || null,
    officialId: entry.officialId || null,
    officialSource: entry.officialSource || null,
    candidateId: entry.candidateId || entry.name,
    detectionTier: entry.tier,
    isPlanetCandidate: entry.tier === 'planet_candidate' && entry.confidence === 'HIGH',
    discoveryGroup: entry.discoveryGroup,
    evidenceBadge: entry.evidenceBadge,
    noveltyStatus: entry.noveltyStatus,
    confidence: entry.confidence,
    confidenceReasons: entry.confidenceReasons || [],
    reportedBy: entry.reportedBy,
    sectorPioneer: entry.sectorPioneer || null,
    deepenedBy: entry.deepenedBy || null,
    trustTier: entry.trustTier,
    kind: entry.discoveryGroup === 'planet_or_lens' && !isDip ? 'microlensing' : (isDip ? 'transit' : 'brightening'),
    isDip,
    peakPctChange,
    amplitudePct: peakPctChange,
    epochCount: entry.epochCount,
    spanHours: entry.spanHours,
    raDeg: entry.raDeg,
    decDeg: entry.decDeg,
    medianAbMag: entry.medianAbMag,
    vsxName: vsx?.name || null,
    catalogLabel,
    headline: isDip
      ? `Measured ${peakPctChange}% dimming across ${entry.epochCount} Roman F146 exposures`
      : `Measured ${peakPctChange}% brightening across ${entry.epochCount} Roman F146 exposures`,
    summary: pa.summaryNote || pkt.vettingNotes || `Verified Roman Space Telescope F146 light curve from ${entry.archiveName} (${entry.epochCount} clean epochs, ${entry.spanHours}h baseline).`,
    algoMetrics: {
      medianSnr: Number.isFinite(pkt.medianSnr) ? Math.round(pkt.medianSnr * 10) / 10 : null,
      varChi2Red: Number.isFinite(pkt.varChi2Red) ? Math.round(pkt.varChi2Red * 10) / 10 : null,
      vonNeumannEta: Number.isFinite(pkt.vonNeumannEta) ? Math.round(pkt.vonNeumannEta * 1000) / 1000 : null,
      centroidShiftPx: Number.isFinite(centroidShift) ? Math.round(centroidShift * 1000) / 1000 : null,
      vettingStatus: pkt.vettingStatus || 'PASS',
      psfEvidence: pkt.psfEvidence || null,
      diaEvidence: pkt.diaEvidence || null,
      blsSnr: Number.isFinite(bls.blsSnr) ? Math.round(bls.blsSnr * 10) / 10 : null,
      blsDepthPct: Number.isFinite(bls.depth)
        ? Math.round(bls.depth * 1000) / 10
        : (Number.isFinite(bls.depthFrac) ? Math.round(bls.depthFrac * 1000) / 10 : null),
      lensAMax: Number.isFinite(lens.aMax) ? Math.round(lens.aMax * 100) / 100 : null,
      lensDeltaChi2: Number.isFinite(lens.deltaChi2) ? Math.round(lens.deltaChi2 * 10) / 10 : null,
      flareDeltaChi2: Number.isFinite(flare.deltaChi2) ? Math.round(flare.deltaChi2 * 10) / 10 : null,
      periodicPeriodHr: Number.isFinite(pa.periodic?.periodHr)
        ? Math.round(pa.periodic.periodHr * 1000) / 1000
        : null,
      periodicPeriodUncertaintyHr: Number.isFinite(pa.periodic?.periodUncertaintyHr)
        ? Math.round(pa.periodic.periodUncertaintyHr * 10000) / 10000
        : null,
      periodicWindowAliasPower: Number.isFinite(pa.periodic?.windowAliasPower)
        ? Math.round(pa.periodic.windowAliasPower * 10000) / 10000
        : null,
      ebPrimaryDepthPct: Number.isFinite(pa.eclipsingBinary?.primaryDepth)
        ? Math.round(pa.eclipsingBinary.primaryDepth * 1000) / 10
        : null,
      ebMorphology: pa.eclipsingBinary?.morphology || null,
      ebDeltaChi2: Number.isFinite(pa.eclipsingBinary?.deltaChi2)
        ? Math.round(pa.eclipsingBinary.deltaChi2 * 10) / 10
        : null,
    },
    lightCurve,
    comparisonCurves,
    stampSize: csSize || 15,
    stamp: refStamp,
    stampRef: refStamp,
    stampMin: [],
    stampMax: [],
    stampDiff: diffStamp,
    epochStamps,
  };
}

function loadMoverTrackPoints(entry, sectorById) {
  const sectorsToCheck = [];
  if (Array.isArray(entry.linkedSectors) && entry.linkedSectors.length > 0) {
    for (const s of entry.linkedSectors) {
      if (s && !sectorsToCheck.includes(String(s))) sectorsToCheck.push(String(s));
    }
  }
  const primarySec = String(entry.sectorId || entry.archiveName || '');
  if (primarySec && !sectorsToCheck.includes(primarySec)) sectorsToCheck.unshift(primarySec);

  const rawPoints = [];
  let primaryTrack = null;
  let primaryReport = null;

  for (let si = 0; si < sectorsToCheck.length; si++) {
    const sid = sectorsToCheck[si];
    const sec = sectorById.get(sid) || { sectorId: sid };
    const shardDir = resolveShardDir(sec, { isTransientChannel: true });
    if (!shardDir) continue;
    const movReport = safeReadJson(path.join(shardDir, 'analysis', 'movers.json'));
    const tracks = Array.isArray(movReport?.tracks) ? movReport.tracks : [];
    const track = si === 0
      ? tracks.find((t) => Number(t.trackId) === Number(entry.starId))
      : tracks.find((t) => Number(t.trackId) === 1) || tracks[0];
    if (!track) continue;
    if (si === 0) {
      primaryTrack = track;
      primaryReport = movReport;
    }
    const det = movReport?.detector || sec.detector || sid.split('_').pop()?.toUpperCase() || 'WFI';
    for (const p of Array.isArray(track.points) ? track.points : []) {
      const ra = Number(p.raDeg);
      const dec = Number(p.decDeg);
      if (!Number.isFinite(ra) || !Number.isFinite(dec)) continue;
      rawPoints.push({
        startTime: p.startTime ? String(p.startTime) : null,
        rawHours: Number(p.hours || 0),
        raDeg: Math.round(ra * 1e6) / 1e6,
        decDeg: Math.round(dec * 1e6) / 1e6,
        peakSnr: Math.round(Number(p.peakSnr || 0) * 10) / 10,
        detector: det,
      });
    }
  }

  rawPoints.sort((a, b) => {
    const ta = a.startTime ? Date.parse(a.startTime) : NaN;
    const tb = b.startTime ? Date.parse(b.startTime) : NaN;
    if (Number.isFinite(ta) && Number.isFinite(tb) && ta !== tb) return ta - tb;
    return a.rawHours - b.rawHours;
  });

  const t0Ms = rawPoints.length && rawPoints[0].startTime ? Date.parse(rawPoints[0].startTime) : NaN;
  const h0 = rawPoints.length ? rawPoints[0].rawHours : 0;
  const trackPoints = rawPoints.map((p, idx) => {
    const tMs = p.startTime ? Date.parse(p.startTime) : NaN;
    const hours = Number.isFinite(t0Ms) && Number.isFinite(tMs)
      ? Math.round(((tMs - t0Ms) / 3600000) * 1000) / 1000
      : Math.round((p.rawHours - h0) * 1000) / 1000;
    return {
      epoch: idx + 1,
      hours,
      startTime: p.startTime,
      raDeg: p.raDeg,
      decDeg: p.decDeg,
      peakSnr: p.peakSnr,
      detector: p.detector,
    };
  });

  return { trackPoints, primaryTrack, primaryReport };
}

function compactMoverDetail(track, movReport, entry, stitchedPoints = null, moverMovie = null) {
  const pts = Array.isArray(stitchedPoints) && stitchedPoints.length >= 2
    ? stitchedPoints
    : (Array.isArray(track.points) ? track.points : []).map((p, idx) => ({
        epoch: idx + 1,
        hours: Math.round(Number(p.hours || 0) * 1000) / 1000,
        startTime: p.startTime ? String(p.startTime) : null,
        raDeg: Number(p.raDeg || 0),
        decDeg: Number(p.decDeg || 0),
        peakSnr: Math.round(Number(p.peakSnr || 0) * 10) / 10,
        detector: movReport?.detector || 'WFI',
      }));
  const trackPoints = pts;
  const detCount = trackPoints.length || Number(track.matchedFrames || entry.epochCount || 0);
  const speed = Number(entry.speedArcsecHr || track.speedArcsecPerHour || 0);
  const dispArcsec = Number(entry.totalDispArcsec || track.totalDisplacementArcsec || 0);

  return {
    id: entry.id,
    starId: entry.starId,
    archiveName: entry.archiveName,
    hasNativeCutout: false,
    friendlyName: entry.name,
    globalId: entry.globalId || null,
    officialId: entry.officialId || null,
    officialSource: entry.officialSource || null,
    candidateId: entry.candidateId || entry.name,
    detectionTier: 'solar_system_mover',
    isPlanetCandidate: false,
    discoveryGroup: 'solar_system_mover',
    evidenceBadge: entry.evidenceBadge || 'MOVING_TRACK_ADES',
    noveltyStatus: entry.noveltyStatus || 'UNVERIFIED_CATALOG_SKIPPED',
    confidence: entry.confidence,
    confidenceReasons: entry.confidenceReasons || [],
    reportedBy: entry.reportedBy,
    sectorPioneer: entry.sectorPioneer || null,
    deepenedBy: entry.deepenedBy || null,
    trustTier: entry.trustTier,
    orbitalRegime: entry.orbitalRegime,
    threatClass: 'Unassessed · Needs Orbit',
    signalBadge: `${speed.toFixed(1)}"/hr · ${detCount} pts`,
    speedArcsecHr: speed,
    orbitReadiness: track.orbitReadiness || null,
    morphology: track.morphology || null,
    kind: 'mover',
    isDip: false,
    peakPctChange: 0,
    amplitudePct: 0,
    epochCount: detCount,
    spanHours: Math.round(Number(movReport?.baselineHours || entry.spanHours || 0) * 100) / 100,
    raDeg: Number(entry.raDeg || track.midRaDeg || 0),
    decDeg: Number(entry.decDeg || track.midDecDeg || 0),
    medianAbMag: null,
    catalogLabel: 'MPC Code 289 (Roman L2) · Orbit unassessed',
    headline: `Moving Solar System object · ${speed.toFixed(1)}"/hr across ${detCount} exposures`,
    summary: `Linked linear trajectory spanning ${dispArcsec.toFixed(1)}" with ${Number(track.linearRmsPx || 0).toFixed(3)} px RMS.`,
    algoMetrics: {
      medianSnr: Math.round(Number(track.medianSnr || 0) * 10) / 10,
      centroidShiftPx: Math.round(Number(track.linearRmsPx || 0) * 1000) / 1000,
      vettingStatus: 'PASS',
      moverSpeedArcsecHr: Math.round(speed * 100) / 100,
      moverDispArcsec: Math.round(dispArcsec * 10) / 10,
    },
    trackPoints,
    moverMovie: moverMovie || null,
    lightCurve: [],
    comparisonCurves: [],
    stampSize: 9,
    stamp: [],
    stampRef: [],
    stampMin: [],
    stampMax: [],
    stampDiff: [],
    epochStamps: [],
  };
}

function compactTransientDetail(tr, entry) {
  const flc = Array.isArray(tr.forcedLightCurve) ? tr.forcedLightCurve : [];
  const peakFlux = Math.max(1, Number(tr.medianFlux || 100));
  const lightCurve = flc.map((p, idx) => ({
    epoch: idx + 1,
    hours: Math.round(Number(p.hoursSinceStart || 0) * 1000) / 1000,
    relFlux: Math.round((1 + Number(p.fluxR25 || 0) / peakFlux) * 10000) / 10000,
    relFluxErr: Math.round((Number(p.errR25 || 0) / peakFlux) * 10000) / 10000,
    dxPx: 0,
    dyPx: 0,
    clean: p.valid !== false,
  }));
  const stamp = Array.isArray(tr.stamp9x9) && tr.stamp9x9.length === 81
    ? tr.stamp9x9.map((v) => Math.round(Number(v || 0) * 10) / 10)
    : [];

  return {
    id: entry.id,
    starId: entry.starId,
    archiveName: entry.archiveName,
    hasNativeCutout: false,
    friendlyName: entry.name,
    globalId: entry.globalId || null,
    officialId: entry.officialId || null,
    officialSource: entry.officialSource || null,
    candidateId: entry.candidateId || entry.name,
    detectionTier: 'explosion_transient',
    isPlanetCandidate: false,
    discoveryGroup: 'explosion_transient',
    evidenceBadge: entry.evidenceBadge || 'NEW_SOURCE_TRANSIENT',
    noveltyStatus: entry.noveltyStatus || 'NOVEL_CANDIDATE',
    confidence: entry.confidence,
    confidenceReasons: entry.confidenceReasons || [],
    reportedBy: entry.reportedBy,
    sectorPioneer: entry.sectorPioneer || null,
    deepenedBy: entry.deepenedBy || null,
    trustTier: entry.trustTier,
    morphology: tr.morphology || null,
    kind: 'brightening',
    isDip: false,
    peakPctChange: 100,
    amplitudePct: 100,
    epochCount: Number(tr.matchedEpochs || entry.epochCount || 0),
    spanHours: entry.spanHours,
    raDeg: Number(tr.raDeg || entry.raDeg || 0),
    decDeg: Number(tr.decDeg || entry.decDeg || 0),
    medianAbMag: null,
    catalogLabel: tr.nearExtendedHost ? 'Near extended host galaxy' : 'Blank-sky new source',
    headline: `Stationary new-source transient · Peak SNR ${Number(tr.peakSnr || 0).toFixed(1)} across ${tr.matchedEpochs} epochs`,
    summary: `Detected across ${tr.matchedEpochs}/${tr.totalEpochs} exposures with position scatter ${Number(tr.posStdPx || 0).toFixed(3)} px.`,
    algoMetrics: {
      medianSnr: Math.round(Number(tr.peakSnr || 0) * 10) / 10,
      centroidShiftPx: Math.round(Number(tr.posStdPx || 0) * 1000) / 1000,
      vettingStatus: 'PASS',
    },
    lightCurve,
    comparisonCurves: [],
    stampSize: 9,
    stamp,
    stampRef: stamp,
    stampMin: [],
    stampMax: [],
    stampDiff: stamp,
    epochStamps: [],
  };
}

function buildMetadataFallbackDetail(entry) {
  return {
    id: entry.id,
    starId: entry.starId,
    archiveName: entry.archiveName,
    hasNativeCutout: false,
    friendlyName: entry.name,
    globalId: entry.globalId || null,
    officialId: entry.officialId || null,
    officialSource: entry.officialSource || null,
    candidateId: entry.candidateId || entry.name,
    detectionTier: entry.tier,
    isPlanetCandidate: entry.tier === 'planet_candidate' && entry.confidence === 'HIGH',
    discoveryGroup: entry.discoveryGroup,
    evidenceBadge: entry.evidenceBadge,
    noveltyStatus: entry.noveltyStatus,
    confidence: entry.confidence,
    confidenceReasons: entry.confidenceReasons || [],
    reportedBy: entry.reportedBy,
    sectorPioneer: entry.sectorPioneer || null,
    deepenedBy: entry.deepenedBy || null,
    trustTier: entry.trustTier,
    orbitalRegime: entry.orbitalRegime || null,
    threatClass: entry.threatClass || null,
    speedArcsecHr: entry.speedArcsecHr || null,
    kind: entry.isDip ? 'transit' : 'brightening',
    isDip: Boolean(entry.isDip),
    peakPctChange: entry.fluxChangePct || 0,
    amplitudePct: entry.fluxChangePct || 0,
    epochCount: entry.epochCount || 0,
    spanHours: entry.spanHours || 0,
    raDeg: entry.raDeg || 0,
    decDeg: entry.decDeg || 0,
    medianAbMag: entry.medianAbMag || null,
    catalogLabel: 'Verified community Roman inventory',
    headline: entry.signalBadge || `${entry.epochCount || 0} Roman F146 exposures`,
    summary: `Verified discovery from ${entry.archiveName} (${entry.regionName}).`,
    algoMetrics: { vettingStatus: 'PASS' },
    lightCurve: [],
    comparisonCurves: [],
    stampSize: 15,
    stamp: [],
    stampRef: [],
    stampMin: [],
    stampMax: [],
    stampDiff: [],
    epochStamps: [],
  };
}

function main() {
  const { outDir } = parseArgs(process.argv.slice(2));
  const dataDir = path.join(outDir, 'data');
  const detailsDir = path.join(dataDir, 'details');
  const assetsDir = path.join(outDir, 'assets');

  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(detailsDir, { recursive: true });
  fs.mkdirSync(assetsDir, { recursive: true });

  // 1. Copy SINGLE-SOURCE unified frontend from web/public/ (zero double coding!)
  const pubDir = path.join(REPO_ROOT, 'web', 'public');
  const assetHash = crypto
    .createHash('sha1')
    .update(fs.readFileSync(path.join(pubDir, 'app.js')))
    .update(fs.readFileSync(path.join(pubDir, 'algorithm-docs.js')))
    .update(fs.readFileSync(path.join(pubDir, 'styles.css')))
    .update(fs.readFileSync(path.join(pubDir, 'theater.js')))
    .digest('hex')
    .slice(0, 8);
  let html = fs.readFileSync(path.join(pubDir, 'index.html'), 'utf8');
  html = html
    .replace('href="/styles.css"', `href="./styles.css?v=${assetHash}"`)
    .replace('src="/app.js"', `src="./app.js?v=${assetHash}"`)
    .replace(
      '</head>',
      '  <script>window.__ROMAN_STATIC_PAGES__ = true;</script>\n</head>'
    );
  fs.writeFileSync(path.join(outDir, 'index.html'), html);

  for (const fname of ['styles.css', 'app.js', 'algorithm-docs.js', 'theater.js', 'sgra.js']) {
    fs.copyFileSync(path.join(pubDir, fname), path.join(outDir, fname));
  }
  fs.copyFileSync(
    path.join(pubDir, 'assets', 'milkyway_core.jpg'),
    path.join(assetsDir, 'milkyway_core.jpg')
  );
  fs.writeFileSync(path.join(outDir, '.nojekyll'), '');

  // 2. Copy famous stars & pre-saved 69.1M Milky Way grid
  fs.copyFileSync(
    path.join(REPO_ROOT, 'web', 'data', 'famous_stars_100.json'),
    path.join(dataDir, 'famous_stars.json')
  );
  const presaved = safeReadJson(path.join(REPO_ROOT, 'web', 'data', 'presaved_milkyway_scan.json'));
  if (presaved) {
    fs.writeFileSync(path.join(dataDir, 'sky_grid.json'), JSON.stringify(presaved));
  }

  // 3. Parse canonical community inventory
  const inv = safeReadJson(path.join(REPO_ROOT, 'inventory', 'community_inventory.json'));
  if (!inv) throw new Error('Missing inventory/community_inventory.json');

  const sectors = Array.isArray(inv.sectors) ? inv.sectors : [];
  const sectorById = new Map(sectors.map((s) => [String(s.sectorId), s]));
  const catalogResolver = createDiscoveryCatalogResolver();
  const discoveries = [];

  for (const d of inv.discoveries || []) {
    const sec = sectorById.get(String(d.sectorId || '')) || {};
    const conf = normalizeConfidence(d.confidence, d.epochCount, false);
    if (conf === 'VETOED' || conf === 'INSUFFICIENT') continue;
    const regionId = d.regionId || sec.regionId || (String(d.sectorId || '').startsWith('lmc') ? 'lmc' : 'milky-way-heart');
    const tileGx = Number.isFinite(sec.tileGx) ? sec.tileGx : (regionId === 'lmc' ? 15 : 10);
    const tileGy = Number.isFinite(sec.tileGy) ? sec.tileGy : (regionId === 'lmc' ? 16 : 17);
    const reporter = d.contributor || (Array.isArray(sec.contributors) ? sec.contributors[0] : 'community');
    const grp = d.discoveryGroup || 'unexplained_signal';
    const cat = catalogResolver.resolve({
      id: String(d.id),
      group: grp,
      sectorId: String(d.sectorId || ''),
      discoveredAt: inv.updatedAt || new Date().toISOString(),
    });
    discoveries.push({
      id: String(d.id),
      archiveName: String(d.sectorId || ''),
      sectorId: String(d.sectorId || ''),
      regionId,
      regionName: sec.regionName || (regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way'),
      tile: { gx: tileGx, gy: tileGy },
      starId: d.starId,
      globalId: cat.globalId,
      globalNumber: cat.globalNumber,
      officialId: cat.officialId,
      officialSource: cat.officialSource,
      officialSepArcsec: cat.officialSepArcsec,
      catalogLabel: cat.catalogLabel,
      shortSkyName: cat.shortSkyName,
      name: cat.displayName,
      candidateId: d.candidateId || null,
      tier: d.tier || 'variable_star',
      classification: d.classification || 'variable',
      discoveryGroup: grp,
      evidenceBadge: d.evidenceBadge || 'PERIODIC_WAVE',
      noveltyStatus: d.noveltyStatus || 'NOVEL_CANDIDATE',
      confidence: conf,
      confidenceReasons: Array.isArray(d.confidenceReasons) ? d.confidenceReasons : [],
      raDeg: Number(d.raDeg || 0),
      decDeg: Number(d.decDeg || 0),
      medianAbMag: Number.isFinite(d.medianAbMag) ? Math.round(d.medianAbMag * 100) / 100 : null,
      fluxChangePct: Number.isFinite(d.fluxChangePct) ? Math.round(d.fluxChangePct * 10) / 10 : null,
      isDip: typeof d.isDip === 'boolean' ? d.isDip : null,
      epochCount: Number(d.epochCount || sec.epochsCount || 0),
      spanHours: Math.round(Number(sec.timeSpanHours || 0) * 100) / 100,
      reportedBy: reporter,
      sectorPioneer: d.sectorPioneer || sec.pioneer || null,
      deepenedBy: d.deepenedBy || null,
      discoveredBy: { host: reporter, isLocalSystem: false },
      discoveredAt: cat.discoveredAt || inv.updatedAt || new Date().toISOString(),
      trustTier: d.trustTier || sec.trustTier || 'ci_replay_verified',
    });
  }

  for (const m of inv.movers || []) {
    const sec = sectorById.get(String(m.sectorId || '')) || {};
    const conf = normalizeConfidence(m.confidence, m.detections, true);
    if (conf === 'VETOED' || conf === 'INSUFFICIENT') continue;
    const regionId = m.regionId || sec.regionId || (String(m.sectorId || '').startsWith('lmc') ? 'lmc' : 'milky-way-heart');
    const tileGx = Number.isFinite(sec.tileGx) ? sec.tileGx : (regionId === 'lmc' ? 15 : 10);
    const tileGy = Number.isFinite(sec.tileGy) ? sec.tileGy : (regionId === 'lmc' ? 16 : 17);
    const { orbitalRegime, threatClass } = deriveMoverRegime(m.speedArcsecHr, m.orbitalRegime, m.threatClass, false);
    const raMid = circularMidRaDeg(
      Number.isFinite(m.startRaDeg) ? Number(m.startRaDeg) : NaN,
      Number.isFinite(m.endRaDeg) ? Number(m.endRaDeg) : NaN
    );
    const decMid = Number.isFinite(m.startDecDeg) && Number.isFinite(m.endDecDeg)
      ? (Number(m.startDecDeg) + Number(m.endDecDeg)) * 0.5
      : Number(m.startDecDeg || 0);
    const reporter = m.contributor || (Array.isArray(sec.contributors) ? sec.contributors[0] : 'community');
    const linkedSectors = Array.isArray(m.linkedSectors) ? m.linkedSectors : [];
    const linkedDetectors = Array.isArray(m.linkedDetectors) ? m.linkedDetectors : [];
    const detLabel = linkedDetectors.length > 1
      ? linkedDetectors.join('+')
      : (m.detector || sec.detector || 'WFI');
    const cat = catalogResolver.resolve({
      id: String(m.id),
      group: 'solar_system_mover',
      sectorId: String(m.sectorId || ''),
      detLabel,
      officialId: typeof m.knownObject === 'string' && m.knownObject.trim() ? m.knownObject.trim() : null,
      officialSource: typeof m.knownObject === 'string' && m.knownObject.trim() ? 'MPC' : null,
      discoveredAt: inv.updatedAt || new Date().toISOString(),
    });
    const moverEntry = {
      id: String(m.id),
      archiveName: String(m.sectorId || ''),
      sectorId: String(m.sectorId || ''),
      regionId,
      regionName: sec.regionName || (regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way'),
      tile: { gx: tileGx, gy: tileGy },
      starId: m.trackId,
      globalId: cat.globalId,
      globalNumber: cat.globalNumber,
      officialId: cat.officialId,
      officialSource: cat.officialSource,
      officialSepArcsec: cat.officialSepArcsec,
      catalogLabel: cat.catalogLabel,
      shortSkyName: cat.shortSkyName,
      name: cat.displayName,
      candidateId: `MOVER-${m.sectorId}-${m.trackId}`,
      tier: 'solar_system_mover',
      classification: 'solar_system_mover',
      discoveryGroup: 'solar_system_mover',
      evidenceBadge: m.evidenceBadge || 'MOVING_TRACK_ADES',
      noveltyStatus: m.noveltyStatus || 'UNVERIFIED_CATALOG_SKIPPED',
      confidence: conf,
      confidenceReasons: Array.isArray(m.confidenceReasons) ? m.confidenceReasons : [],
      orbitalRegime,
      threatClass,
      speedArcsecHr: Math.round(Number(m.speedArcsecHr || 0) * 100) / 100,
      totalDispArcsec: Math.round(Number(m.totalDispArcsec || 0) * 10) / 10,
      linkedSectors,
      linkedDetectors,
      signalBadge: `${Number(m.speedArcsecHr || 0).toFixed(1)}"/hr · ${m.detections || 0} pts`,
      raDeg: Math.round(raMid * 1e6) / 1e6,
      decDeg: Math.round(decMid * 1e6) / 1e6,
      medianAbMag: null,
      fluxChangePct: null,
      isDip: false,
      epochCount: Number(m.detections || 0),
      spanHours: Math.round(Number(sec.timeSpanHours || 0) * 100) / 100,
      reportedBy: reporter,
      sectorPioneer: m.sectorPioneer || sec.pioneer || null,
      deepenedBy: m.deepenedBy || null,
      discoveredBy: { host: reporter, isLocalSystem: false },
      discoveredAt: cat.discoveredAt || inv.updatedAt || new Date().toISOString(),
      trustTier: sec.trustTier || 'ci_replay_verified',
    };
    const loadedTrack = loadMoverTrackPoints(moverEntry, sectorById);
    if (loadedTrack.trackPoints.length >= 2) {
      moverEntry.trackPoints = loadedTrack.trackPoints;
      moverEntry.epochCount = loadedTrack.trackPoints.length;
      moverEntry.signalBadge = `${Number(m.speedArcsecHr || 0).toFixed(1)}"/hr · ${loadedTrack.trackPoints.length} pts`;
    }
    discoveries.push(moverEntry);
  }

  for (const tr of inv.transients || []) {
    const sec = sectorById.get(String(tr.sectorId || '')) || {};
    const conf = normalizeConfidence(tr.confidence, tr.nDetections, true);
    if (conf === 'VETOED' || conf === 'INSUFFICIENT') continue;
    const regionId = tr.regionId || sec.regionId || (String(tr.sectorId || '').startsWith('lmc') ? 'lmc' : 'milky-way-heart');
    const tileGx = Number.isFinite(sec.tileGx) ? sec.tileGx : (regionId === 'lmc' ? 15 : 10);
    const tileGy = Number.isFinite(sec.tileGy) ? sec.tileGy : (regionId === 'lmc' ? 16 : 17);
    const reporter = tr.contributor || (Array.isArray(sec.contributors) ? sec.contributors[0] : 'community');
    const cat = catalogResolver.resolve({
      id: String(tr.id),
      group: 'explosion_transient',
      sectorId: String(tr.sectorId || ''),
      detLabel: tr.detector || sec.detector || 'WFI',
      discoveredAt: inv.updatedAt || new Date().toISOString(),
    });
    discoveries.push({
      id: String(tr.id),
      archiveName: String(tr.sectorId || ''),
      sectorId: String(tr.sectorId || ''),
      regionId,
      regionName: sec.regionName || (regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way'),
      tile: { gx: tileGx, gy: tileGy },
      starId: tr.transientId,
      globalId: cat.globalId,
      globalNumber: cat.globalNumber,
      officialId: cat.officialId,
      officialSource: cat.officialSource,
      officialSepArcsec: cat.officialSepArcsec,
      catalogLabel: cat.catalogLabel,
      shortSkyName: cat.shortSkyName,
      name: cat.displayName,
      candidateId: `TRANS-${tr.sectorId}-${tr.transientId}`,
      tier: 'explosion_transient',
      classification: 'new_source_transient',
      discoveryGroup: 'explosion_transient',
      evidenceBadge: tr.evidenceBadge || 'NEW_SOURCE_TRANSIENT',
      noveltyStatus: tr.noveltyStatus || 'NOVEL_CANDIDATE',
      confidence: conf,
      confidenceReasons: Array.isArray(tr.confidenceReasons) ? tr.confidenceReasons : [],
      signalBadge: `Peak SNR ${Number(tr.peakSnr || 0).toFixed(1)} · ${tr.nDetections || 0} ep`,
      raDeg: Number(tr.raDeg || 0),
      decDeg: Number(tr.decDeg || 0),
      medianAbMag: null,
      fluxChangePct: 100,
      isDip: false,
      epochCount: Number(tr.nDetections || 0),
      spanHours: Math.round(Number(sec.timeSpanHours || 0) * 100) / 100,
      reportedBy: reporter,
      sectorPioneer: tr.sectorPioneer || sec.pioneer || null,
      deepenedBy: tr.deepenedBy || null,
      discoveredBy: { host: reporter, isLocalSystem: false },
      discoveredAt: cat.discoveredAt || inv.updatedAt || new Date().toISOString(),
      trustTier: sec.trustTier || 'ci_replay_verified',
    });
  }

  // Sort discoveries cleanly by chronological global discovery number within each group
  discoveries.sort((a, b) => (a.globalNumber || 0) - (b.globalNumber || 0) || String(a.id).localeCompare(String(b.id)));

  // 4. Lazy-loaded per-sector detail shards
  const entriesBySector = new Map();
  for (const d of discoveries) {
    if (!entriesBySector.has(d.sectorId)) entriesBySector.set(d.sectorId, []);
    entriesBySector.get(d.sectorId).push(d);
  }

  let detailsGenerated = 0;
  let detailsWithLightCurve = 0;
  for (const [sectorId, secEntries] of entriesBySector.entries()) {
    const sec = sectorById.get(sectorId) || { sectorId };
    const shardDir = resolveShardDir(sec);
    const transientShardDir = resolveShardDir(sec, { isTransientChannel: true }) || shardDir;
    const packetsRaw = shardDir ? safeReadJson(path.join(shardDir, 'analysis', 'proof_packets.json')) : null;
    const packetsList = Array.isArray(packetsRaw) ? packetsRaw : (Array.isArray(packetsRaw?.packets) ? packetsRaw.packets : []);
    const packetByStar = new Map(packetsList.map((p) => [Number(p.starId), p]));
    const manifestObj = shardDir ? safeReadJson(path.join(shardDir, 'manifest.json')) : null;
    const csObj = shardDir ? safeReadJson(path.join(shardDir, 'analysis', 'candidate_stamps.json')) : null;
    const regRaw = shardDir ? safeReadJson(path.join(shardDir, 'analysis', 'candidate_registry.json')) : null;
    const regByStar = new Map((Array.isArray(regRaw?.entries) ? regRaw.entries : []).map((r) => [Number(r.starId), r]));
    const movReport = transientShardDir ? safeReadJson(path.join(transientShardDir, 'analysis', 'movers.json')) : null;
    const trackById = new Map((Array.isArray(movReport?.tracks) ? movReport.tracks : []).map((t) => [Number(t.trackId), t]));
    const movMovies = transientShardDir ? safeReadJson(path.join(transientShardDir, 'analysis', 'mover_movies.json')) : null;
    const movieByTrackId = new Map((Array.isArray(movMovies?.movies) ? movMovies.movies : []).map((m) => [Number(m.trackId), m]));
    const nsReport = transientShardDir ? safeReadJson(path.join(transientShardDir, 'analysis', 'new_sources.json')) : null;
    const transById = new Map((Array.isArray(nsReport?.transients) ? nsReport.transients : []).map((t) => [Number(t.transientId), t]));

    const sectorDetails = {};
    for (const entry of secEntries) {
      let detail = null;
      if (entry.discoveryGroup === 'solar_system_mover') {
        const track = trackById.get(Number(entry.starId));
        const movie = movieByTrackId.get(Number(entry.starId)) || (movieByTrackId.size === 1 ? [...movieByTrackId.values()][0] : null);
        if (track) detail = compactMoverDetail(track, movReport, entry, entry.trackPoints || null, movie);
      } else if (
        entry.discoveryGroup === 'explosion_transient' &&
        (entry.classification === 'new_source_transient' || entry.evidenceBadge === 'NEW_SOURCE_TRANSIENT')
      ) {
        const tr = transById.get(Number(entry.starId));
        if (tr) detail = compactTransientDetail(tr, entry);
      } else {
        const pkt = packetByStar.get(Number(entry.starId));
        if (pkt) {
          detail = compactPacketDetail(pkt, regByStar.get(Number(entry.starId)) || null, entry, csObj, manifestObj);
          if (entry.fluxChangePct === null && Number.isFinite(detail.peakPctChange)) {
            entry.fluxChangePct = detail.peakPctChange;
            entry.isDip = detail.isDip;
          }
        } else if (entry.discoveryGroup === 'explosion_transient') {
          const tr = transById.get(Number(entry.starId));
          if (tr) detail = compactTransientDetail(tr, entry);
        }
      }
      if (!detail) detail = buildMetadataFallbackDetail(entry);
      if (Array.isArray(detail.lightCurve) && detail.lightCurve.length >= 2) detailsWithLightCurve += 1;
      sectorDetails[entry.id] = detail;
      detailsGenerated += 1;
    }
    fs.writeFileSync(path.join(detailsDir, `${sectorId}.json`), JSON.stringify(sectorDetails));
  }

  // 5. Build unified config.json & discoveries.json matching /api/config and /api/discoveries
  const totalSurveySectors = 243;
  const targetForSector = (sectorId) => {
    const sid = String(sectorId || '');
    if (sid.startsWith('lmc_1018_nov17_')) return 216;
    if (sid.startsWith('lmc_')) return 648;
    if (sid.startsWith('m13_1055_v01_')) return 728;
    if (sid.startsWith('m13_1055_v02_')) return 740;
    if (sid.startsWith('ngc6811_')) return 18;
    return 35;
  };
  const totalAvailableEpochs = 47232; // All 4 Roman commissioning programs (Bulge 3,780 + LMC 15,552 + M13 26,424 + NGC 6811 1,476)
  const completeSectors = sectors.filter((s) => Number(s.epochsCount || 0) >= targetForSector(s.sectorId)).length;
  const incompleteSectors = sectors
    .filter((s) => Number(s.epochsCount || 0) < targetForSector(s.sectorId))
    .map((s) => ({
      sectorId: s.sectorId,
      epochsCount: Number(s.epochsCount || 0),
      targetEpochs: targetForSector(s.sectorId),
    }));
  const bulgeSectors = sectors.filter((s) => String(s.sectorId).startsWith('gbtds_'));
  const lmcSectors = sectors.filter((s) => String(s.sectorId).startsWith('lmc_'));
  const m13Sectors = sectors.filter((s) => String(s.sectorId).startsWith('m13_'));
  const ngcSectors = sectors.filter((s) => String(s.sectorId).startsWith('ngc6811_'));

  const highCount = discoveries.filter((d) => d.confidence === 'HIGH').length;
  const medCount = discoveries.filter((d) => d.confidence === 'MEDIUM').length;
  const lowCount = discoveries.filter((d) => d.confidence === 'LOW').length;

  let contributorStats = [];
  if (Array.isArray(inv.contributorStats) && inv.contributorStats.length > 0) {
    contributorStats = inv.contributorStats
      .map((c) => {
        const verifiedSectors = Number(c.verifiedSectors ?? c.sectorsCount ?? 0);
        return {
          handle: String(c.handle || '').trim(),
          sectorsCount: verifiedSectors,
          verifiedSectors,
          pioneerSectors: Number(c.pioneerSectors ?? 0),
          activeSectors: Number(c.activeSectors ?? 0),
          verifiedEpochs: Number(c.verifiedEpochs ?? 0),
          highCount: Number(c.highCount ?? 0),
          mediumCount: Number(c.mediumCount ?? 0),
          lowCount: Number(c.lowCount ?? 0),
          totalDiscoveries: Number(c.totalDiscoveries ?? 0),
        };
      })
      .filter((c) => c.handle)
      .sort(
        (a, b) =>
          b.verifiedSectors - a.verifiedSectors ||
          b.pioneerSectors - a.pioneerSectors ||
          b.highCount - a.highCount ||
          a.handle.localeCompare(b.handle)
      );
  } else {
    const contribMap = new Map();
    const ensureContrib = (handle) => {
      const h = String(handle || '').trim();
      if (!h) return null;
      if (!contribMap.has(h)) {
        contribMap.set(h, {
          handle: h,
          sectorsCount: 0,
          verifiedSectors: 0,
          pioneerSectors: 0,
          activeSectors: 0,
          verifiedEpochs: 0,
          highCount: 0,
          mediumCount: 0,
          lowCount: 0,
          totalDiscoveries: 0,
        });
      }
      return contribMap.get(h);
    };
    for (const h of Array.isArray(inv.contributors) ? inv.contributors : []) ensureContrib(h);
    for (const s of sectors) {
      if (Array.isArray(s.contributions) && s.contributions.length > 0) {
        for (const rec of s.contributions) {
          const st = ensureContrib(rec.contributor);
          if (!st) continue;
          st.sectorsCount += 1;
          st.verifiedSectors += 1;
          if (rec.isPioneer) st.pioneerSectors += 1;
          if (rec.isActiveStellar || rec.isActiveTransient) st.activeSectors += 1;
          st.verifiedEpochs += Number(rec.epochsCount || 0);
        }
      } else {
        const list = Array.isArray(s.contributors) ? s.contributors : [];
        const pioneerHandle = s.pioneer || list[0] || null;
        for (const h of list) {
          const rec = ensureContrib(h);
          if (!rec) continue;
          rec.sectorsCount += 1;
          rec.verifiedSectors += 1;
          if (h === pioneerHandle) rec.pioneerSectors += 1;
          if (!s.activeContributor || h === s.activeContributor) rec.activeSectors += 1;
        }
      }
    }
    for (const d of discoveries) {
      const rec = ensureContrib(d.reportedBy);
      if (!rec) continue;
      rec.totalDiscoveries += 1;
      if (d.confidence === 'HIGH') rec.highCount += 1;
      else if (d.confidence === 'MEDIUM') rec.mediumCount += 1;
      else if (d.confidence === 'LOW') rec.lowCount += 1;
    }
    contributorStats = [...contribMap.values()].sort(
      (a, b) =>
        b.verifiedSectors - a.verifiedSectors ||
        b.pioneerSectors - a.pioneerSectors ||
        b.highCount - a.highCount ||
        a.handle.localeCompare(b.handle)
    );
  }

  const summary = {
    totalDiscoveries: discoveries.length,
    highConfidenceDiscoveries: highCount,
    mediumConfidenceCount: medCount,
    lowConfidenceCount: lowCount,
    planetCandidates: discoveries.filter((d) => d.confidence === 'HIGH' && d.tier === 'planet_candidate').length,
    confirmedPlanets: discoveries.filter((d) => d.confidence === 'HIGH' && d.tier === 'confirmed_planet').length,
    localDiscoveries: 0,
    tilesScannedTotal: 2,
    romanTilesScanned: 2,
    singleEpochChecked: 0,
    groupCounts: buildGroupCounts(discoveries, 'HIGH'),
    groupCountsHigh: buildGroupCounts(discoveries, 'HIGH'),
    groupCountsMedium: buildGroupCounts(discoveries, 'MEDIUM'),
    groupCountsLow: buildGroupCounts(discoveries, 'LOW'),
  };

  const config = {
    startPresaved: true,
    hasPresaved: true,
    hasLiveScan: false,
    regions: [
      {
        id: 'milky-way-heart',
        name: 'The heart of the Milky Way',
        description: 'Roman Galactic Bulge Time-Domain Survey (Program 1054)',
        available: true,
        totalStars: bulgeSectors.reduce((a, s) => a + Number(s.masterStarsCount || 0), 0),
        skyFocus: { u: 10.5 / 20, v: 17.5 / 22 },
      },
      {
        id: 'lmc',
        name: 'Large Magellanic Cloud',
        description: 'Roman LMC F146 Survey (Program 1018 · Nov 17 & Nov 29–30)',
        available: true,
        totalStars: lmcSectors.reduce((a, s) => a + Number(s.masterStarsCount || 0), 0),
        skyFocus: { u: 15.5 / 20, v: 16.5 / 22 },
      },
      {
        id: 'm13',
        name: 'M13 Globular Cluster',
        description: 'Roman M13 Deep Time-Series Survey (Program 1055)',
        available: m13Sectors.length > 0,
        totalStars: m13Sectors.reduce((a, s) => a + Number(s.masterStarsCount || 0), 0),
        skyFocus: { u: 5.5 / 20, v: 4.5 / 22 },
      },
      {
        id: 'ngc6811',
        name: 'NGC 6811 Open Cluster',
        description: 'Roman NGC 6811 Multi-Visit Survey (Program 1043)',
        available: ngcSectors.length > 0,
        totalStars: ngcSectors.reduce((a, s) => a + Number(s.masterStarsCount || 0), 0),
        skyFocus: { u: 13.5 / 20, v: 5.5 / 22 },
      },
    ],
    planetSurveyedBox: { gxMin: 10, gxMax: 10, gyMin: 17, gyMax: 17 },
    planetSurveyedTiles: [
      {
        gx: 10,
        gy: 17,
        regionId: 'milky-way-heart',
        regionName: 'Roman Galactic Bulge',
        epochsCount: bulgeSectors.reduce((a, s) => a + Number(s.epochsCount || 0), 0),
        availableEpochs: 108 * 35,
      },
      {
        gx: 15,
        gy: 16,
        regionId: 'lmc',
        regionName: 'Large Magellanic Cloud',
        epochsCount: lmcSectors.reduce((a, s) => a + Number(s.epochsCount || 0), 0),
        availableEpochs: 18 * 648 + 18 * 216,
      },
    ],
    timings: { romanTileAvgSec: 0.72, singleEpochCheckAvgSec: 0.14, stsciExposureIngestAvgSec: 12.4 },
    localSystem: { host: 'github-pages-viewer', platform: 'web', arch: 'static' },
    discoverySummary: summary,
    scannedTiles: {},
    communityInventory: {
      available: true,
      updatedAt: inv.updatedAt || null,
      detectionVersion: inv.detectionVersion || 'det-v11-sysrem-early-veto',
      totalSectors: sectors.length,
      startedSectors: sectors.length,
      totalSurveySectors,
      completeSectors,
      incompleteSectors,
      totalEpochs: Number(inv.totalEpochs || 0),
      bulgeEpochs: bulgeSectors.reduce((a, s) => a + Number(s.epochsCount || 0), 0),
      lmcEpochs: lmcSectors.reduce((a, s) => a + Number(s.epochsCount || 0), 0),
      totalAvailableEpochs,
      remainingEpochs: Math.max(0, totalAvailableEpochs - Number(inv.totalEpochs || 0)),
      totalStarsTracked: Number(inv.totalStarsTracked || 0),
      contributors: Array.isArray(inv.contributors) ? inv.contributors : [],
      contributorStats,
    },
  };

  fs.writeFileSync(path.join(dataDir, 'config.json'), JSON.stringify(config));
  fs.writeFileSync(
    path.join(dataDir, 'discoveries.json'),
    JSON.stringify({
      summary,
      localSystem: config.localSystem,
      timings: config.timings,
      scannedTiles: {},
      discoveries,
    })
  );

  console.log(
    `Built unified GitHub Pages static viewer -> ${outDir}\n` +
    `  Sectors: ${sectors.length}/${totalSurveySectors} (${completeSectors} complete, ${config.communityInventory.totalEpochs}/${totalAvailableEpochs} epochs)\n` +
    `  Discoveries: ${highCount} HIGH / ${medCount} MEDIUM / ${lowCount} LOW (${discoveries.length} total)\n` +
    `  Detail shards: ${entriesBySector.size} sectors, ${detailsGenerated} entries (${detailsWithLightCurve} with full light curves)`
  );
}

export { deriveMoverRegime, circularMidRaDeg, compactPacketDetail, normalizeConfidence };

if (process.argv[1] && path.resolve(process.argv[1]) === __filename) {
  main();
}
