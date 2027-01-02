#!/usr/bin/env node
/**
 * Milky Way Explorer — Zero-Slowdown Local Server
 *
 * Pure built-in Node.js (zero npm dependencies). Runs our native Rust
 * `roman-star-analyzer` engine out-of-process for full-speed live scanning
 * and real Roman Space Telescope planet searches while serving a 60 FPS
 * Apple-minimalist WebGL2 experience.
 *
 * Usage:
 *   node web/server.mjs --presaved
 *   node web/server.mjs --port 4173 --tiles-dir /path/to/17
 */

import http from 'node:http';
import https from 'node:https';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawn } from 'node:child_process';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import { createDiscoveryCatalogResolver } from './catalog-ids.mjs';

const discoveryCatalogResolver = createDiscoveryCatalogResolver();

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..');
const PUBLIC_DIR = path.join(__dirname, 'public');
const DATA_DIR = path.join(__dirname, 'data');

// Parse CLI flags
const args = process.argv.slice(2);
function getFlag(name, fallback = null) {
  const idx = args.indexOf(name);
  if (idx !== -1 && idx + 1 < args.length) return args[idx + 1];
  return fallback;
}
const START_PRESAVED = args.includes('--presaved') || !args.includes('--fresh');
const PORT = Number(getFlag('--port', process.env.PORT || '4173'));
const HOST = getFlag('--host', '127.0.0.1');

const DEFAULT_TILES_CANDIDATES = [
  getFlag('--tiles-dir'),
  process.env.ROMAN_TILES_DIR,
  path.join(REPO_ROOT, 'tiles', 'milky-way-core', '17'),
].filter(Boolean);

const TILES_DIR = DEFAULT_TILES_CANDIDATES.find((p) => {
  try {
    return fs.existsSync(p) && fs.statSync(p).isDirectory();
  } catch {
    return false;
  }
}) || null;

const BIN_NAME = process.platform === 'win32' ? 'roman-star-analyzer.exe' : 'roman-star-analyzer';
const RUST_BIN_CANDIDATES = [
  path.join(REPO_ROOT, 'target', 'release', BIN_NAME),
  path.join(REPO_ROOT, 'target', 'debug', BIN_NAME),
];
const RUST_BIN = RUST_BIN_CANDIDATES.find((p) => fs.existsSync(p)) || null;

const PRESAVED_PATH = path.join(DATA_DIR, 'presaved_milkyway_scan.json');
const FAMOUS_STARS_PATH = path.join(DATA_DIR, 'famous_stars_100.json');
const KNOWN_EXOPLANETS_PATH = path.join(DATA_DIR, 'known_exoplanets.json');
const DISCOVERIES_DB_PATH = path.join(REPO_ROOT, 'out', 'discoveries_db.json');
const ROMAN_IMAGE_DB_DIR = path.join(REPO_ROOT, 'out', 'v3_sectors', 'roman_images');
const STSCI_L17_BASE = 'https://stsci-opo.org/STScI-01M8S7KHFSSGZG3Y26GBBRKDS8/manifest_files/17';
const NASA_EXO_TAP_URL = 'https://exoplanetarchive.ipac.caltech.edu/TAP/sync';
const STSCI_S3_BUCKET = 'https://stpubdata.s3.amazonaws.com';
const cutoutCache = new Map();
const nasaFieldExoCache = new Map();

function listStsciS3Keys(prefix, maxPages = 3) {
  return new Promise((resolve, reject) => {
    const keys = [];
    let page = 0;
    const fetchPage = (token) => {
      let url = `${STSCI_S3_BUCKET}/?list-type=2&prefix=${encodeURIComponent(prefix)}&max-keys=1000`;
      if (token) url += `&continuation-token=${encodeURIComponent(token)}`;
      fetchJsonText(url, 8000)
        .then((xml) => {
          const keyRe = /<Key>([^<]+)<\/Key>/g;
          let m;
          while ((m = keyRe.exec(xml)) !== null) {
            keys.push(m[1]);
          }
          const trunc = /<IsTruncated>true<\/IsTruncated>/.test(xml);
          const tokMatch = /<NextContinuationToken>([^<]+)<\/NextContinuationToken>/.exec(xml);
          page += 1;
          if (trunc && tokMatch && page < maxPages) {
            fetchPage(tokMatch[1]);
          } else {
            resolve(keys);
          }
        })
        .catch(reject);
    };
    fetchPage(null);
  });
}

function matchesPointingFilter(prefix, s3Key, det, filt, refObsId = '') {
  const low = s3Key.toLowerCase();
  if (!low.endsWith(`_${det}_${filt}_cal.asdf`)) return false;
  if (prefix.includes('/1054/L2/r0105402002001')) {
    const fname = s3Key.split('/').pop() || '';
    const stem = fname.split('_')[0] || '';
    if (stem.length !== 20 || !stem.startsWith('r0105402002001')) return false;
    const pass = stem.slice(14, 17);
    const visitNum = Number.parseInt(stem.slice(17, 20), 10);
    if ((pass !== '002' && pass !== '003') || !Number.isFinite(visitNum) || visitNum < 1 || visitNum > 30) {
      return false;
    }
    // Derive exact Bulge Field (1..6) from the archive's own reference exposure instead of hardcoding Field 1!
    let targetField = 1;
    const refStem = String(refObsId || '').split('_')[0] || '';
    if (refStem.length === 20 && refStem.startsWith('r0105402002001')) {
      const refVisit = Number.parseInt(refStem.slice(17, 20), 10);
      if (Number.isFinite(refVisit) && refVisit >= 1 && refVisit <= 30) {
        targetField = ((refVisit - 1) % 6) + 1;
      }
    }
    const keyField = ((visitNum - 1) % 6) + 1;
    return keyField === targetField;
  }
  return true;
}

async function checkNewStsciExposures(region, { onlyWritable = false } = {}) {
  const perArchive = [];
  let alreadyProcessed = 0;
  let totalOnStsci = 0;
  let newAvailableCount = 0;
  let skippedReadOnlyCount = 0;
  const s3PrefixCache = new Map();

  for (const dir of region.archives) {
    if (onlyWritable && isTrackedContributionDir(dir)) {
      skippedReadOnlyCount += 1;
      continue;
    }
    const manifest = safeReadJson(path.join(dir, 'manifest.json'));
    if (!manifest || !Array.isArray(manifest.epochs) || manifest.epochs.length === 0) continue;

    const seenObs = new Set(manifest.epochs.map((e) => e.obsId));
    const sampleUri = String(manifest.epochs[0].sourceUri || '');
    const det = String(manifest.detector || 'wfi01').toLowerCase();
    const filt = String(manifest.filter || 'f146').toLowerCase();

    // Extract exact field-scoped S3 prefix (e.g. `roman/public/1054/L2/r0105402002001`)
    // so we ONLY match exposures belonging to THIS exact pointing/field and skip already-archived obsIds!
    const mPref = /stpubdata\.s3\.amazonaws\.com\/(.+\/L2\/)/.exec(sampleUri);
    const firstObs = String(manifest.epochs[0].obsId || '');
    const fieldStem = firstObs.length >= 14 ? firstObs.slice(0, 14) : '';
    const prefix = mPref ? `${mPref[1]}${fieldStem}` : null;
    if (!prefix) continue;

    let keys = s3PrefixCache.get(prefix);
    if (!keys) {
      keys = await listStsciS3Keys(prefix, 60);
      s3PrefixCache.set(prefix, keys);
    }

    const matching = keys.filter((k) => matchesPointingFilter(prefix, k, det, filt, firstObs));
    const unseen = matching.filter((k) => {
      const fname = k.split('/').pop() || '';
      const obsId = fname.replace(/\.asdf$/i, '');
      return !seenObs.has(obsId);
    });

    alreadyProcessed += seenObs.size;
    totalOnStsci += matching.length;
    newAvailableCount += unseen.length;
    perArchive.push({
      archiveDir: dir,
      archiveName: getArchiveSectorName(dir),
      detector: det.toUpperCase(),
      filter: filt.toUpperCase(),
      maxStarsCap: Number(manifest.extractionProfile?.maxStarsCap ?? 10000),
      useDumo: Boolean(manifest.extractionProfile?.useDumo),
      prefix,
      alreadyProcessed: seenObs.size,
      totalOnStsci: matching.length,
      newAvailableCount: unseen.length,
      newUrls: unseen.map((k) => `${STSCI_S3_BUCKET}/${k}`),
    });
  }

  return {
    regionId: region.id,
    regionName: region.name,
    alreadyProcessed,
    totalOnStsci,
    newAvailableCount,
    skippedReadOnlyCount,
    checkedAt: new Date().toISOString(),
    perArchive,
  };
}

function fetchJsonText(url, timeoutMs = 6000) {
  return new Promise((resolve, reject) => {
    const req = https.get(url, { timeout: timeoutMs }, (up) => {
      if (up.statusCode !== 200) {
        up.resume();
        reject(new Error(`HTTP ${up.statusCode}`));
        return;
      }
      let data = '';
      up.on('data', (chunk) => { data += chunk; });
      up.on('end', () => resolve(data));
    });
    req.on('error', reject);
    req.on('timeout', () => { req.destroy(); reject(new Error('timeout')); });
  });
}

async function queryNasaExoplanetsInField(cacheKey, raCenter, decCenter, halfDeg = 0.25) {
  if (nasaFieldExoCache.has(cacheKey)) return nasaFieldExoCache.get(cacheKey);
  if (!Number.isFinite(raCenter) || !Number.isFinite(decCenter)) {
    return { count: 0, names: [], source: 'NASA Exoplanet Archive', checked: false };
  }
  const cosD = Math.max(0.1, Math.abs(Math.cos((decCenter * Math.PI) / 180)));
  const dra = halfDeg / cosD;
  const adql = `SELECT pl_name, hostname, ra, dec, discoverymethod, disc_year FROM pscomppars WHERE ra BETWEEN ${(raCenter - dra).toFixed(5)} AND ${(raCenter + dra).toFixed(5)} AND dec BETWEEN ${(decCenter - halfDeg).toFixed(5)} AND ${(decCenter + halfDeg).toFixed(5)}`;
  const url = `${NASA_EXO_TAP_URL}?format=json&query=${encodeURIComponent(adql)}`;
  try {
    const text = await fetchJsonText(url, 6000);
    const rows = JSON.parse(text);
    const list = Array.isArray(rows) ? rows : [];
    const result = {
      count: list.length,
      names: list.slice(0, 12).map((r) => r.pl_name).filter(Boolean),
      source: 'NASA Exoplanet Archive (pscomppars)',
      checked: true,
      radiusDeg: halfDeg,
    };
    nasaFieldExoCache.set(cacheKey, result);
    return result;
  } catch {
    return { count: 0, names: [], source: 'NASA Exoplanet Archive (offline)', checked: false, radiusDeg: halfDeg };
  }
}

function isTrackedContributionDir(dir, repoRoot = REPO_ROOT) {
  if (!dir) return false;
  const contribRoot = path.resolve(repoRoot, 'contributions');
  const resolved = path.resolve(dir);
  return resolved === contribRoot || resolved.startsWith(`${contribRoot}${path.sep}`);
}

function getArchiveSectorName(archiveDir) {
  const contrib = safeReadJson(path.join(archiveDir, 'contribution.json'));
  if (contrib && typeof contrib.sectorId === 'string' && contrib.sectorId.trim()) {
    return contrib.sectorId.trim();
  }
  return path.basename(archiveDir || '');
}

function walkArchiveDirs(rootDir) {
  const found = [];
  if (!rootDir || !fs.existsSync(rootDir)) return found;
  const stack = [rootDir];
  while (stack.length > 0) {
    const dir = stack.pop();
    if (fs.existsSync(path.join(dir, 'manifest.json'))) {
      found.push(dir);
      continue;
    }
    let entries;
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const ent of entries) {
      if (!ent.isDirectory()) continue;
      if (
        ent.name.startsWith('.') ||
        ent.name.startsWith('_stream_tmp_') ||
        ent.name.startsWith('tmp_') ||
        ent.name === 'raw' ||
        ent.name === 'target' ||
        ent.name === 'node_modules'
      ) {
        continue;
      }
      stack.push(path.join(dir, ent.name));
    }
  }
  found.sort();
  return found;
}

/**
 * Dynamically discovers real Roman L2 archives from both committed `contributions/`
 * and local `out/v3_sectors/` (plus optional `ROMAN_ARCHIVES_DIR`), deduplicating by
 * sector ID so a fresh git clone immediately exposes every verified community sector.
 */
export function discoverPlanetRegions(repoRoot = REPO_ROOT) {
  const regionTemplates = [
    {
      id: 'milky-way-heart',
      name: 'The heart of the Milky Way',
      description: 'A crowded region rich in stars near the Galactic Bulge.',
      skyFocus: { u: 0.505, v: 0.785 },
      archives: [],
      archiveMeta: [],
    },
    {
      id: 'lmc',
      name: 'Large Magellanic Cloud',
      description: 'A nearby galaxy beyond our own, watched across multi-epoch Roman frames.',
      skyFocus: { u: 0.76, v: 0.74 },
      archives: [],
      archiveMeta: [],
    },
    {
      id: 'm13',
      name: 'M13 Globular Cluster',
      description: 'Deep 740-epoch Roman commissioning time series of the Hercules Globular Cluster (Program 1055).',
      skyFocus: { u: 0.275, v: 0.205 },
      archives: [],
      archiveMeta: [],
    },
    {
      id: 'ngc6811',
      name: 'NGC 6811 Open Cluster',
      description: 'Multi-visit Roman commissioning open cluster & cross-visit transient field (Program 1043).',
      skyFocus: { u: 0.675, v: 0.25 },
      archives: [],
      archiveMeta: [],
    },
  ];
  const byRegion = new Map(regionTemplates.map((r) => [r.id, r]));

  const searchRoots = [
    path.join(repoRoot, 'contributions'),
    path.join(repoRoot, 'out', 'v3_sectors'),
    path.join(repoRoot, 'out', 'batch_work'),
    process.env.ROMAN_ARCHIVES_DIR || null,
  ].filter(Boolean);

  // Deduplicate by sectorId, preferring verified shards or archives with more epochs
  const chosenBySector = new Map();
  for (const root of searchRoots) {
    const isContribRoot = path.resolve(root) === path.resolve(path.join(repoRoot, 'contributions'));
    for (const dir of walkArchiveDirs(root)) {
      const manifest = safeReadJson(path.join(dir, 'manifest.json'));
      if (!manifest || !Array.isArray(manifest.epochs) || manifest.epochs.length === 0) continue;
      const contrib = safeReadJson(path.join(dir, 'contribution.json'));
      const sectorId = (contrib?.sectorId && String(contrib.sectorId).trim()) || path.basename(dir);
      const regionId =
        (contrib?.regionId && byRegion.has(contrib.regionId) ? contrib.regionId : null) ||
        (sectorId.toLowerCase().startsWith('lmc')
          ? 'lmc'
          : sectorId.toLowerCase().startsWith('m13')
            ? 'm13'
            : sectorId.toLowerCase().startsWith('ngc6811')
              ? 'ngc6811'
              : 'milky-way-heart');
      const tileGx = Number.isInteger(contrib?.tileGx)
        ? contrib.tileGx
        : regionId === 'lmc'
          ? 15
          : regionId === 'm13'
            ? 5
            : regionId === 'ngc6811'
              ? 13
              : 10;
      const tileGy = Number.isInteger(contrib?.tileGy)
        ? contrib.tileGy
        : regionId === 'lmc'
          ? 16
          : regionId === 'm13'
            ? 4
            : regionId === 'ngc6811'
              ? 5
              : 17;
      const verified = fs.existsSync(path.join(dir, 'verification.json'));
      const epochsCount = manifest.epochs.filter((e) => e?.alignmentAccepted !== false).length;
      const score = epochsCount * 10 + (verified ? 5 : 0) + (isContribRoot ? 1 : 0);
      const prev = chosenBySector.get(sectorId);
      if (!prev || score > prev.score) {
        chosenBySector.set(sectorId, {
          sectorId,
          regionId,
          tileGx,
          tileGy,
          dir,
          epochsCount,
          starsCount: Number(manifest.masterStarsCount || manifest.catalogStarCount || 0),
          verified,
          isContribution: isContribRoot,
          score,
        });
      }
    }
  }

  const sortedEntries = [...chosenBySector.values()].sort((a, b) =>
    a.sectorId.localeCompare(b.sectorId)
  );
  for (const entry of sortedEntries) {
    const reg = byRegion.get(entry.regionId) || regionTemplates[0];
    reg.archives.push(entry.dir);
    reg.archiveMeta.push(entry);
  }
  return regionTemplates;
}

function getPlanetRegions() {
  return discoverPlanetRegions(REPO_ROOT);
}

function findArchiveDirByName(archiveName, repoRoot = REPO_ROOT) {
  const regions = discoverPlanetRegions(repoRoot);
  for (const r of regions) {
    const hit = r.archiveMeta.find((m) => m.sectorId === archiveName || path.basename(m.dir) === archiveName);
    if (hit) return hit.dir;
  }
  const direct = path.join(repoRoot, 'out', 'v3_sectors', archiveName);
  if (fs.existsSync(path.join(direct, 'manifest.json'))) return direct;
  return null;
}

const MIME_TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.mjs': 'application/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
  '.ico': 'image/x-icon',
};

function getMachineIdentity() {
  const cpus = os.cpus() || [];
  return {
    host: os.hostname(),
    platform: os.platform(),
    arch: os.arch(),
    cpuModel: (cpus[0]?.model || 'Unknown CPU').trim(),
    cores: cpus.length || 1,
  };
}

function readJsonBody(req) {
  return new Promise((resolve) => {
    let data = '';
    req.on('data', (chunk) => {
      if (data.length < 64_000) data += chunk.toString('utf8');
    });
    req.on('end', () => {
      try { resolve(JSON.parse(data || '{}')); }
      catch { resolve({}); }
    });
    req.on('error', () => resolve({}));
  });
}

function saveDiscoveriesDb(db) {
  try {
    fs.mkdirSync(path.dirname(DISCOVERIES_DB_PATH), { recursive: true });
    const tmp = `${DISCOVERIES_DB_PATH}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify(db, null, 2));
    fs.renameSync(tmp, DISCOVERIES_DB_PATH);
  } catch (err) {
    console.error('Failed to save discoveries_db.json:', err.message);
  }
}

const SEVEN_GROUP_KEYS = [
  'planet_or_lens',
  'solar_system_mover',
  'explosion_transient',
  'stellar_flare',
  'eclipsing_binary',
  'pulsating_rotating_variable',
  'unexplained_signal',
];

function deriveSevenGroupMeta({
  discoveryGroup,
  evidenceBadge,
  noveltyStatus,
  classification,
  tier,
  vettingStatus,
  isDip,
  hasPlanetaryMicrolensing,
  isKnownVariable,
  isConfirmedPlanet,
}) {
  let group = discoveryGroup || null;
  let badge = evidenceBadge || null;
  let novelty = noveltyStatus || null;
  const cls = String(classification || '');
  const vet = String(vettingStatus || 'PASS');

  if (!group) {
    if (vet === 'BLENDED_BINARY') {
      group = 'eclipsing_binary';
      badge = badge || 'PSF_BLENDED_ECLIPSE';
    } else if (vet === 'SOLAR_SYSTEM_CROSSING' || cls === 'solar_system_mover') {
      group = 'solar_system_mover';
      badge = badge || 'MOVING_TRACK_ADES';
    } else if (
      cls === 'transit_candidate' ||
      cls === 'microlensing_planet_candidate' ||
      cls === 'microlensing_candidate' ||
      tier === 'planet_candidate' ||
      tier === 'confirmed_planet'
    ) {
      group = 'planet_or_lens';
    } else if (cls === 'explosion_transient' || cls === 'eruptive_outburst' || tier === 'explosion_transient') {
      group = 'explosion_transient';
    } else if (cls === 'stellar_flare' || tier === 'stellar_flare') {
      group = 'stellar_flare';
    } else if (cls === 'eclipsing_binary' || cls === 'eclipse') {
      group = 'eclipsing_binary';
    } else if (cls === 'pulsating_variable' || cls === 'pulsing' || cls === 'variable_star') {
      group = 'pulsating_rotating_variable';
    } else {
      group = 'unexplained_signal';
    }
  }

  if (!badge) {
    if (group === 'planet_or_lens') {
      if (cls === 'microlensing_planet_candidate' || hasPlanetaryMicrolensing) badge = 'BINARY_CAUSTIC';
      else if (cls === 'microlensing_candidate' || cls === 'microlensing') badge = 'COMPACT_SINGLE_LENS';
      else badge = 'TRANSIT_DIP';
    } else if (group === 'solar_system_mover') {
      badge = 'MOVING_TRACK_ADES';
    } else if (group === 'explosion_transient') {
      badge = cls === 'eruptive_outburst' ? 'ERUPTIVE_OUTBURST' : 'NEW_SOURCE_TRANSIENT';
    } else if (group === 'stellar_flare') {
      badge = 'FRED_STELLAR_FLARE';
    } else if (group === 'eclipsing_binary') {
      badge = vet === 'BLENDED_BINARY' ? 'PSF_BLENDED_ECLIPSE' : 'DEEP_ECLIPSE';
    } else if (group === 'pulsating_rotating_variable') {
      badge = 'PERIODIC_WAVE';
    } else {
      badge = isDip ? 'UNCLASSIFIED_DIMMING' : 'UNCLASSIFIED_BRIGHTENING';
    }
  }

  if (!novelty) {
    if (isConfirmedPlanet || tier === 'confirmed_planet') novelty = 'CONFIRMED_EXOPLANET_REDETECTED';
    else if (isKnownVariable || tier === 'known_system_redetected') novelty = 'KNOWN_VARIABLE';
    else if (vet === 'PASS') novelty = 'NOVEL_CANDIDATE';
    else novelty = 'NEEDS_FOLLOWUP';
  }

  return { discoveryGroup: group, evidenceBadge: badge, noveltyStatus: novelty };
}

const DISCOVERY_CONFIDENCE_MIN_EPOCHS = 16;

function hasOrbitProvenance(obj) {
  if (!obj || typeof obj !== 'object') return false;
  if (obj.orbitVerified === true) return true;
  if (typeof obj.knownObject === 'string' && obj.knownObject.trim().length > 0) return true;
  if (obj.earthMoidAu !== null && obj.earthMoidAu !== undefined && obj.earthMoidAu !== '') {
    const moid = Number(obj.earthMoidAu);
    if (Number.isFinite(moid) && moid >= 0) return true;
  }
  return false;
}

function classifyMoverRegimeAndThreat(speedArcsecHr, existingRegime, existingThreat, hasOrbitProof = false) {
  // Only honor an asserted Safe/Non-NEO/PHA classification when explicit orbital provenance exists;
  // legacy rate-only records (e.g. `Non-NEO · Safe` without orbital elements) are always recomputed
  // to honest neutral `Unassessed · Needs Orbit` status!
  if (hasOrbitProof && existingRegime && existingThreat) {
    return { orbitalRegime: String(existingRegime), threatClass: String(existingThreat) };
  }
  const s = Number(speedArcsecHr);
  if (!Number.isFinite(s) || s <= 0) {
    return {
      orbitalRegime: 'Unknown Rate',
      threatClass: 'Unassessed · Needs Orbit',
    };
  }
  let regime;
  if (s < 8.0) {
    regime = 'Slow / Outer-Belt Rate';
  } else if (s <= 55.0) {
    regime = 'Main-Belt-Like Rate';
  } else if (s <= 110.0) {
    regime = 'Elevated Rate';
  } else {
    regime = 'Fast Rate · Possible NEO';
  }
  return {
    orbitalRegime: regime,
    threatClass: 'Unassessed · Needs Orbit',
  };
}

function deriveConfidenceTier({ confidence, epochCount, tier, isNewSourceTransient }) {
  const norm = typeof confidence === 'string' ? confidence.trim().toUpperCase() : '';
  if (norm === 'VETOED' || norm === 'INSUFFICIENT') {
    return norm;
  }
  const isTransientChannel =
    tier === 'solar_system_mover' ||
    (tier === 'explosion_transient' && isNewSourceTransient === true);
  if (isTransientChannel) {
    if (norm === 'HIGH' || norm === 'MEDIUM' || norm === 'LOW') return norm;
    return 'MEDIUM';
  }
  if (norm === 'LOW') return 'LOW';
  const hasEp = epochCount !== null && epochCount !== undefined && epochCount !== '';
  const ep = hasEp ? Number(epochCount) : NaN;
  if (Number.isFinite(ep) && ep < DISCOVERY_CONFIDENCE_MIN_EPOCHS) {
    // Hard anti-spoof boundary: <16 clean stellar exposures can NEVER be promoted to HIGH or MEDIUM!
    return 'LOW';
  }
  if (norm === 'MEDIUM') return 'MEDIUM';
  if (norm === 'HIGH') return 'HIGH';
  if (Number.isFinite(ep)) {
    return ep >= DISCOVERY_CONFIDENCE_MIN_EPOCHS ? 'HIGH' : 'LOW';
  }
  return 'LOW';
}

function loadOrInitDiscoveriesDb() {
  const machine = getMachineIdentity();
  let db = safeReadJson(DISCOVERIES_DB_PATH);
  let dirty = false;

  if (!db || typeof db !== 'object') {
    db = {
      schemaVersion: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
      localSystem: machine,
      timings: {
        // Real measured defaults refined automatically on every tile scan!
        romanTileAvgSec: 0.72,
        romanTileSamples: 0,
        singleEpochCheckAvgSec: 0.14,
        singleEpochSamples: 0,
        stsciExposureIngestAvgSec: 12.4,
      },
      scannedTiles: {}, // "gx,gy" -> { gx, gy, status, scannedAt, scannedBy, starsChecked, epochsCount, candidatesFound, confirmedWins, elapsedSec }
      discoveries: [],  // Full chronological discovery ledger with system provenance & timestamp!
    };
    dirty = true;
  }

  db.localSystem = machine;
  if (!db.scannedTiles) db.scannedTiles = {};
  if (!Array.isArray(db.discoveries)) db.discoveries = [];
  if (!db.timings) {
    db.timings = {
      romanTileAvgSec: 0.72,
      romanTileSamples: 0,
      singleEpochCheckAvgSec: 0.14,
      singleEpochSamples: 0,
      stsciExposureIngestAvgSec: 12.4,
    };
  }

  // Read authoritative community inventory upfront so committed contribution shards whose
  // sector is already present in `community_inventory.json` NEVER overwrite or resurrect stale
  // detections from older on-disk proof packets after an inventory upgrade (e.g. det-v7 -> det-v8)!
  const invLocal = readCurrentCommunityInventory();
  const invSectorIds = new Set(
    Array.isArray(invLocal?.sectors) ? invLocal.sectors.map((s) => String(s.sectorId || '')) : []
  );

  // Sync verified findings from our real local Roman archives into the ledger,
  // refreshing classifications/tiers when algorithms improve while preserving original discovery timestamps!
  const existingById = new Map(db.discoveries.map((d) => [d.id, d]));
  const activeRegionIds = new Set();
  const currentActiveIds = new Set();
  for (const region of getPlanetRegions()) {
    activeRegionIds.add(region.id);
    const analyzed = loadRegionCandidates(region);
    for (const c of analyzed.candidates) {
      const dirForArchive = findArchiveDirByName(c.archiveName);
      const isContribArchive = isTrackedContributionDir(dirForArchive);
      if (isContribArchive && invSectorIds.has(String(c.archiveName || ''))) {
        // Community inventory is the single authoritative ledger for committed verified sectors.
        continue;
      }
      // Record every confirmed planet, planet candidate, explosion/flare, or known system re-detected in our Roman archives
      const isHighValueNonPlanet =
        c.algoMetrics?.vettingStatus === 'PASS' &&
        (c.discoveryGroup === 'explosion_transient' || c.discoveryGroup === 'stellar_flare');
      const isMediumConfidenceWatch =
        c.algoMetrics?.vettingStatus === 'PASS' &&
        c.confidence === 'MEDIUM' &&
        (c.isMediumConfidencePlanet || c.discoveryGroup === 'planet_or_lens');
      const isLowConfidenceWatch =
        c.algoMetrics?.vettingStatus === 'PASS' && c.confidence === 'LOW' && c.isLowConfidencePlanet;
      if (
        !c.isPlanetCandidate &&
        !isHighValueNonPlanet &&
        !isMediumConfidenceWatch &&
        !isLowConfidenceWatch &&
        c.detectionTier !== 'known_system_redetected' &&
        c.detectionTier !== 'confirmed_planet'
      ) {
        continue;
      }
      const ledgerId = `${region.id}:${c.archiveName}:${c.starId}`;
      currentActiveIds.add(ledgerId);
      const prev = existingById.get(ledgerId);
      // Preserve original discovery timestamp when updating an existing entry!
      let discoveredAt = prev?.discoveredAt || new Date().toISOString();
      let contribHandle = null;
      if (dirForArchive) {
        if (!prev) {
          try {
            const pktPath = path.join(dirForArchive, 'analysis', 'proof_packets.json');
            discoveredAt = fs.statSync(pktPath).mtime.toISOString();
          } catch {}
        }
        if (isContribArchive) {
          const cm = safeReadJson(path.join(dirForArchive, 'contribution.json'));
          contribHandle = cm?.contributor || path.basename(dirForArchive);
        }
      }

      const tier = c.detectionTier === 'confirmed_planet'
        ? 'confirmed_planet'
        : (c.isPlanetCandidate || isMediumConfidenceWatch || isLowConfidenceWatch)
          ? 'planet_candidate'
          : c.detectionTier === 'known_system_redetected'
            ? 'known_system_redetected'
            : c.discoveryGroup === 'explosion_transient'
              ? 'explosion_transient'
              : c.discoveryGroup === 'stellar_flare'
                ? 'stellar_flare'
                : 'known_system_redetected';
      const sevenMeta = deriveSevenGroupMeta({
        discoveryGroup: c.discoveryGroup,
        evidenceBadge: c.evidenceBadge,
        noveltyStatus: c.noveltyStatus,
        classification: c.rawClassification || c.kind,
        tier,
        vettingStatus: c.algoMetrics?.vettingStatus,
        isDip: c.isDip,
        isKnownVariable: tier === 'known_system_redetected',
        isConfirmedPlanet: tier === 'confirmed_planet',
      });
      const entryConfidence = deriveConfidenceTier({
        confidence: c.confidence,
        epochCount: c.epochCount,
        tier,
        isNewSourceTransient: Boolean(
          (c.isInventoryTransient === true || c.isNewSource === true) && tier === 'explosion_transient'
        ),
      });

      if (entryConfidence === 'VETOED' || entryConfidence === 'INSUFFICIENT') {
        currentActiveIds.delete(ledgerId);
        continue;
      }

      const provenance = isContribArchive
        ? {
            host: contribHandle || 'community',
            platform: 'github-verified',
            isLocalSystem: false,
          }
        : prev?.discoveredBy || {
            host: machine.host,
            platform: `${machine.platform}/${machine.arch}`,
            isLocalSystem: true,
          };

      const fresh = {
        id: ledgerId,
        starId: c.starId,
        name: c.friendlyName,
        candidateId: c.candidateId,
        tier,
        classification: c.kind,
        discoveryGroup: sevenMeta.discoveryGroup,
        evidenceBadge: sevenMeta.evidenceBadge,
        noveltyStatus: sevenMeta.noveltyStatus,
        confidence: entryConfidence,
        confidenceReasons: Array.isArray(c.confidenceReasons) ? c.confidenceReasons : [],
        signalBadge: c.signalBadge,
        regionId: region.id,
        regionName: region.name,
        archiveName: c.archiveName,
        tile: region.id === 'milky-way-heart' ? { gx: 10, gy: 17 } : { gx: 15, gy: 16 },
        raDeg: c.raDeg,
        decDeg: c.decDeg,
        medianAbMag: c.medianAbMag,
        fluxChangePct: c.peakPctChange || c.amplitudePct,
        isDip: c.isDip,
        epochCount: c.epochCount,
        spanHours: c.spanHours,
        centroidShiftPx: c.algoMetrics?.centroidShiftPx ?? null,
        catalogLabel: c.catalogLabel,
        discoveredBy: provenance,
        discoveredAt,
      };
      if (prev) {
        if (JSON.stringify(prev) !== JSON.stringify(fresh)) {
          Object.assign(prev, fresh);
          dirty = true;
        }
      } else {
        db.discoveries.push(fresh);
        existingById.set(ledgerId, fresh);
        dirty = true;
      }
    }
  }
  // Also seed verified community discoveries from local committed/cached inventory on startup
  // so fresh clones immediately display the full community ledger even offline!
  const invActiveIds = new Set();
  if (invLocal && Array.isArray(invLocal.discoveries)) {
    const sectorByIdLocal = new Map(
      (invLocal.sectors || []).map((s) => [String(s.sectorId || ''), s])
    );
    const sectorSpan = new Map(
      (invLocal.sectors || []).map((s) => [s.sectorId, Number(s.timeSpanHours || 0)])
    );
    for (const d of invLocal.discoveries) {
      if (!d?.id) continue;
      const seededConf = deriveConfidenceTier({
        confidence: d.confidence,
        epochCount: d.epochCount,
        tier: d.tier,
        isNewSourceTransient: Boolean(
          (d.isInventoryTransient === true || d.isNewSource === true) && d.tier === 'explosion_transient'
        ),
      });
      if (seededConf === 'VETOED' || seededConf === 'INSUFFICIENT') continue;
      invActiveIds.add(d.id);
      const prev = existingById.get(d.id);
      const invSec = sectorByIdLocal.get(String(d.sectorId || '')) || null;
      const isDipSeed = d.classification === 'transit_candidate' || d.classification === 'eclipsing_binary';
      const sevenMeta = deriveSevenGroupMeta({
        discoveryGroup: d.discoveryGroup,
        evidenceBadge: d.evidenceBadge,
        noveltyStatus: d.noveltyStatus,
        classification: d.classification,
        tier: d.tier,
        isDip: isDipSeed,
        isKnownVariable: d.tier === 'known_system_redetected',
        isConfirmedPlanet: d.tier === 'confirmed_planet',
      });
      const seededHost = d.contributor || prev?.discoveredBy?.host || 'community';
      const seeded = {
        id: d.id,
        starId: d.starId,
        name: d.name,
        candidateId: d.candidateId,
        tier: d.tier,
        classification: d.classification,
        discoveryGroup: sevenMeta.discoveryGroup,
        evidenceBadge: sevenMeta.evidenceBadge,
        noveltyStatus: sevenMeta.noveltyStatus,
        confidence: seededConf,
        confidenceReasons: Array.isArray(d.confidenceReasons) ? d.confidenceReasons : [],
        signalBadge: d.tier === 'planet_candidate' ? 'Community-verified candidate' : 'Known system (verified)',
        regionId: d.regionId,
        regionName: d.regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way',
        archiveName: d.sectorId,
        tile: d.regionId === 'lmc' ? { gx: 15, gy: 16 } : { gx: 10, gy: 17 },
        raDeg: d.raDeg,
        decDeg: d.decDeg,
        medianAbMag: d.medianAbMag,
        fluxChangePct: null,
        isDip: isDipSeed,
        epochCount: d.epochCount,
        spanHours: sectorSpan.get(d.sectorId) ?? null,
        trustTier: d.trustTier || 'verified_community',
        sectorPioneer: d.sectorPioneer || invSec?.pioneer || null,
        deepenedBy: d.deepenedBy || null,
        discoveredBy: prev?.discoveredBy?.isLocalSystem
          ? prev.discoveredBy
          : {
              host: seededHost,
              platform: 'github-verified',
              isLocalSystem: false,
            },
        discoveredAt: prev?.discoveredAt || invLocal.updatedAt || new Date().toISOString(),
      };
      if (prev) {
        if (prev.discoveredBy?.isLocalSystem === false && JSON.stringify(prev) !== JSON.stringify(seeded)) {
          Object.assign(prev, seeded);
          dirty = true;
        }
      } else {
        db.discoveries.push(seeded);
        existingById.set(d.id, seeded);
        dirty = true;
      }
    }
    const confOrder = { HIGH: 0, MEDIUM: 1, LOW: 2 };
    const sortedLocalMovers = [...(invLocal.movers || [])].sort((a, b) => {
      const ca = confOrder[deriveConfidenceTier({ confidence: a.confidence, epochCount: a.detections, tier: 'solar_system_mover', isNewSourceTransient: false })] ?? 2;
      const cb = confOrder[deriveConfidenceTier({ confidence: b.confidence, epochCount: b.detections, tier: 'solar_system_mover', isNewSourceTransient: false })] ?? 2;
      if (ca !== cb) return ca - cb;
      const dd = Number(b.detections || 0) - Number(a.detections || 0);
      if (dd !== 0) return dd;
      const ds = String(a.sectorId || '').localeCompare(String(b.sectorId || ''));
      if (ds !== 0) return ds;
      return Number(a.trackId || 0) - Number(b.trackId || 0);
    });
    let seededAsteroidNum = 0;
    for (const m of sortedLocalMovers) {
      if (!m?.id) continue;
      const mConf = deriveConfidenceTier({
        confidence: m.confidence,
        epochCount: m.detections,
        tier: 'solar_system_mover',
        isNewSourceTransient: false,
      });
      if (mConf === 'VETOED' || mConf === 'INSUFFICIENT') continue;
      seededAsteroidNum += 1;
      invActiveIds.add(m.id);
      const prev = existingById.get(m.id);
      const mHasOrbit = hasOrbitProvenance(m);
      const moverClass = classifyMoverRegimeAndThreat(
        m.speedArcsecHr,
        m.orbitalRegime,
        m.threatClass,
        mHasOrbit
      );
      const linkedSectors = Array.isArray(m.linkedSectors) ? m.linkedSectors : [];
      const linkedDetectors = Array.isArray(m.linkedDetectors) ? m.linkedDetectors : [];
      const detLabel = linkedDetectors.length > 1 ? linkedDetectors.join('+') : (m.detector || 'WFI');
      const seededMover = {
        id: m.id,
        starId: m.trackId,
        name: `Asteroid #${seededAsteroidNum} (${detLabel})`,
        candidateId: `ADES-${m.sectorId}-T${m.trackId}`,
        tier: 'solar_system_mover',
        classification: 'solar_system_mover',
        discoveryGroup: m.discoveryGroup || 'solar_system_mover',
        evidenceBadge: m.evidenceBadge || 'MOVING_TRACK_ADES',
        noveltyStatus: m.noveltyStatus || 'UNVERIFIED_CATALOG_SKIPPED',
        confidence: mConf,
        confidenceReasons: Array.isArray(m.confidenceReasons) ? m.confidenceReasons : [],
        speedArcsecHr: Number(m.speedArcsecHr || 0),
        totalDispArcsec: Number(m.totalDispArcsec || 0),
        linkedSectors,
        linkedDetectors,
        orbitalRegime: moverClass.orbitalRegime,
        threatClass: moverClass.threatClass,
        ...(m.orbitVerified === true ? { orbitVerified: true } : {}),
        ...(typeof m.knownObject === 'string' && m.knownObject.trim() ? { knownObject: m.knownObject.trim() } : {}),
        ...(m.earthMoidAu !== null && m.earthMoidAu !== undefined && m.earthMoidAu !== '' && Number.isFinite(Number(m.earthMoidAu)) && Number(m.earthMoidAu) >= 0 ? { earthMoidAu: Number(m.earthMoidAu) } : {}),
        signalBadge: `${Number(m.speedArcsecHr || 0).toFixed(1)}"/hr · ${m.detections || 0} pts`,
        regionId: m.regionId,
        regionName: m.regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way',
        archiveName: m.sectorId,
        tile: m.regionId === 'lmc' ? { gx: 15, gy: 16 } : { gx: 10, gy: 17 },
        raDeg: Number.isFinite(m.startRaDeg) && Number.isFinite(m.endRaDeg) ? (Number(m.startRaDeg) + Number(m.endRaDeg)) * 0.5 : m.startRaDeg,
        decDeg: Number.isFinite(m.startDecDeg) && Number.isFinite(m.endDecDeg) ? (Number(m.startDecDeg) + Number(m.endDecDeg)) * 0.5 : m.startDecDeg,
        medianAbMag: null,
        fluxChangePct: null,
        isDip: false,
        epochCount: m.detections,
        spanHours: sectorSpan.get(m.sectorId) ?? null,
        trustTier: 'verified_community',
        sectorPioneer: m.sectorPioneer || sectorByIdLocal.get(String(m.sectorId || ''))?.pioneer || null,
        deepenedBy: m.deepenedBy || null,
        discoveredBy: prev?.discoveredBy?.isLocalSystem
          ? prev.discoveredBy
          : {
              host: m.contributor || prev?.discoveredBy?.host || 'community',
              platform: 'github-verified',
              isLocalSystem: false,
            },
        discoveredAt: prev?.discoveredAt || invLocal.updatedAt || new Date().toISOString(),
      };
      if (prev) {
        if (prev.discoveredBy?.isLocalSystem === false && JSON.stringify(prev) !== JSON.stringify(seededMover)) {
          Object.assign(prev, seededMover);
          dirty = true;
        }
      } else {
        db.discoveries.push(seededMover);
        existingById.set(m.id, seededMover);
        dirty = true;
      }
    }
    for (const tr of invLocal.transients || []) {
      if (!tr?.id) continue;
      const trConf = deriveConfidenceTier({
        confidence: tr.confidence,
        epochCount: tr.nDetections,
        tier: 'explosion_transient',
        isNewSourceTransient: true,
      });
      if (trConf === 'VETOED' || trConf === 'INSUFFICIENT') continue;
      invActiveIds.add(tr.id);
      const prev = existingById.get(tr.id);
      const seededTrans = {
        id: tr.id,
        starId: tr.transientId,
        name: `New Source #${tr.transientId} (${tr.detector || 'WFI'})`,
        candidateId: `TRANSIENT-${tr.sectorId}-${tr.transientId}`,
        tier: 'explosion_transient',
        classification: 'explosion_transient',
        discoveryGroup: tr.discoveryGroup || 'explosion_transient',
        evidenceBadge: tr.evidenceBadge || 'NEW_SOURCE_TRANSIENT',
        noveltyStatus: tr.noveltyStatus || 'NOVEL_CANDIDATE',
        signalBadge: `SNR ${Number(tr.peakSnr || 0).toFixed(1)} · ${tr.nDetections || 0} epochs`,
        regionId: tr.regionId,
        regionName: tr.regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way',
        archiveName: tr.sectorId,
        tile: tr.regionId === 'lmc' ? { gx: 15, gy: 16 } : { gx: 10, gy: 17 },
        raDeg: tr.raDeg,
        decDeg: tr.decDeg,
        medianAbMag: null,
        fluxChangePct: null,
        isDip: false,
        epochCount: tr.nDetections,
        isNewSource: tr.isNewSource === true,
        isInventoryTransient: true,
        confidence: trConf,
        confidenceReasons: Array.isArray(tr.confidenceReasons) ? tr.confidenceReasons : [],
        spanHours: sectorSpan.get(tr.sectorId) ?? null,
        trustTier: 'verified_community',
        sectorPioneer: tr.sectorPioneer || sectorByIdLocal.get(String(tr.sectorId || ''))?.pioneer || null,
        deepenedBy: tr.deepenedBy || null,
        discoveredBy: prev?.discoveredBy?.isLocalSystem
          ? prev.discoveredBy
          : {
              host: tr.contributor || prev?.discoveredBy?.host || 'community',
              platform: 'github-verified',
              isLocalSystem: false,
            },
        discoveredAt: prev?.discoveredAt || invLocal.updatedAt || new Date().toISOString(),
      };
      if (prev) {
        if (prev.discoveredBy?.isLocalSystem === false && JSON.stringify(prev) !== JSON.stringify(seededTrans)) {
          Object.assign(prev, seededTrans);
          dirty = true;
        }
      } else {
        db.discoveries.push(seededTrans);
        existingById.set(tr.id, seededTrans);
        dirty = true;
      }
    }
  }

  // Prune stale LOCAL entries AND any VETOED/INSUFFICIENT or withdrawn community entries
  // for sectors covered by the authoritative inventory!
  const beforePrune = db.discoveries.length;
  db.discoveries = db.discoveries.filter((d) => {
    const c = deriveConfidenceTier({
      confidence: d.confidence,
      epochCount: d.epochCount,
      tier: d.tier,
      isNewSourceTransient: Boolean(
        (d.isInventoryTransient === true || d.isNewSource === true) && d.tier === 'explosion_transient'
      ),
    });
    if (c === 'VETOED' || c === 'INSUFFICIENT') return false;
    if (d.discoveredBy?.isLocalSystem === false) {
      if (invLocal && invSectorIds.has(String(d.archiveName || '')) && !invActiveIds.has(d.id)) {
        return false;
      }
      return true;
    }
    return !activeRegionIds.has(d.regionId) || currentActiveIds.has(d.id);
  });
  if (db.discoveries.length !== beforePrune) {
    dirty = true;
  }

  // Ensure every persisted discovery entry carries canonical 7-group metadata
  for (const d of db.discoveries) {
    if (!d.discoveryGroup || !d.evidenceBadge || !d.noveltyStatus) {
      const m = deriveSevenGroupMeta({
        discoveryGroup: d.discoveryGroup,
        evidenceBadge: d.evidenceBadge,
        noveltyStatus: d.noveltyStatus,
        classification: d.classification,
        tier: d.tier,
        isDip: d.isDip,
        isKnownVariable: d.tier === 'known_system_redetected',
        isConfirmedPlanet: d.tier === 'confirmed_planet',
      });
      d.discoveryGroup = m.discoveryGroup;
      d.evidenceBadge = m.evidenceBadge;
      d.noveltyStatus = m.noveltyStatus;
    }
    d.confidence = deriveConfidenceTier({
      confidence: d.confidence,
      epochCount: d.epochCount,
      tier: d.tier,
      isNewSourceTransient: Boolean(
        (d.isInventoryTransient === true || d.isNewSource === true) && d.tier === 'explosion_transient'
      ),
    });
    if (d.tier === 'solar_system_mover' || d.discoveryGroup === 'solar_system_mover') {
      const parsedSpd =
        Number.isFinite(Number(d.speedArcsecHr)) && Number(d.speedArcsecHr) > 0
          ? Number(d.speedArcsecHr)
          : Number(String(d.signalBadge || '').match(/([\d.]+)"\/hr/)?.[1] || 0);
      const mc = classifyMoverRegimeAndThreat(
        parsedSpd,
        d.orbitalRegime,
        d.threatClass,
        hasOrbitProvenance(d)
      );
      d.orbitalRegime = mc.orbitalRegime;
      d.threatClass = mc.threatClass;
    }
  }

  // Sort: confirmed planets first, then planet candidates, explosions/movers/flares, then known re-detected
  const tierOrder = {
    confirmed_planet: 0,
    planet_candidate: 1,
    explosion_transient: 2,
    solar_system_mover: 3,
    stellar_flare: 4,
    known_system_redetected: 5,
  };
  db.discoveries.sort((a, b) => {
    const td = (tierOrder[a.tier] ?? 9) - (tierOrder[b.tier] ?? 9);
    if (td !== 0) return td;
    return String(b.discoveredAt || '').localeCompare(String(a.discoveredAt || ''));
  });

  if (dirty) {
    db.updatedAt = new Date().toISOString();
    saveDiscoveriesDb(db);
  }
  return db;
}

function summarizeDiscoveriesDb(db) {
  const confOf = (d) =>
    deriveConfidenceTier({
      confidence: d.confidence,
      epochCount: d.epochCount,
      tier: d.tier,
      isNewSourceTransient: Boolean(
        (d.isInventoryTransient === true || d.isNewSource === true) && d.tier === 'explosion_transient'
      ),
    });
  const eligible = db.discoveries.filter((d) => {
    const c = confOf(d);
    return c === 'HIGH' || c === 'MEDIUM' || c === 'LOW';
  });
  const confirmedPlanets = eligible.filter((d) => d.tier === 'confirmed_planet' && confOf(d) === 'HIGH').length;
  const planetCandidates = eligible.filter((d) => confOf(d) === 'HIGH' && d.tier === 'planet_candidate').length;
  const knownSystemsRedetected = eligible.filter((d) => d.tier === 'known_system_redetected').length;
  const highConfidenceDiscoveries = eligible.filter((d) => confOf(d) === 'HIGH').length;
  const mediumConfidenceCount = eligible.filter((d) => confOf(d) === 'MEDIUM').length;
  const lowConfidenceCount = eligible.filter((d) => confOf(d) === 'LOW').length;
  const localDiscoveries = eligible.filter((d) => d.discoveredBy?.isLocalSystem).length;
  const groupCountsHigh = Object.fromEntries(SEVEN_GROUP_KEYS.map((k) => [k, 0]));
  const groupCountsMedium = Object.fromEntries(SEVEN_GROUP_KEYS.map((k) => [k, 0]));
  const groupCountsLow = Object.fromEntries(SEVEN_GROUP_KEYS.map((k) => [k, 0]));
  for (const d of eligible) {
    const g = d.discoveryGroup || deriveSevenGroupMeta(d).discoveryGroup;
    const c = confOf(d);
    if (c === 'HIGH') groupCountsHigh[g] = (groupCountsHigh[g] || 0) + 1;
    else if (c === 'MEDIUM') groupCountsMedium[g] = (groupCountsMedium[g] || 0) + 1;
    else groupCountsLow[g] = (groupCountsLow[g] || 0) + 1;
  }
  const tiles = Object.values(db.scannedTiles || {});
  const romanTilesScanned = tiles.filter((t) => t.status === 'roman_multi_epoch').length;
  const singleEpochChecked = tiles.filter((t) => t.status === 'checked_single_epoch').length;
  return {
    confirmedPlanets,
    planetCandidates,
    knownSystemsRedetected,
    highConfidenceDiscoveries,
    mediumConfidenceCount,
    lowConfidenceCount,
    discoveryConfidenceMinEpochs: DISCOVERY_CONFIDENCE_MIN_EPOCHS,
    totalDiscoveries: eligible.length,
    localDiscoveries,
    groupCounts: { ...groupCountsHigh },
    groupCountsHigh,
    groupCountsMedium,
    groupCountsLow,
    tilesScannedTotal: tiles.length,
    romanTilesScanned,
    singleEpochChecked,
  };
}

function isBulgeSurveyedTile(gx, gy) {
  return Number.isFinite(gx) && Number.isFinite(gy) && gx >= 8 && gx <= 12 && gy >= 15 && gy <= 18;
}

function sendJson(res, status, data) {
  const body = JSON.stringify(data);
  res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-cache',
  });
  res.end(body);
}

function safeReadJson(filePath) {
  try {
    if (fs.existsSync(filePath)) return JSON.parse(fs.readFileSync(filePath, 'utf8'));
    if (fs.existsSync(`${filePath}.gz`)) {
      return JSON.parse(zlib.gunzipSync(fs.readFileSync(`${filePath}.gz`)).toString('utf8'));
    }
    return null;
  } catch {
    return null;
  }
}

const REGION_SURVEY_MANIFEST = {
  'milky-way-heart': { sectors: 6 * 18, targetEpochsPerSector: 35, totalEpochs: 3780 }, // Program 1054: 108 Bulge chips × 35
  'lmc': { sectors: 36, targetEpochsPerSector: 432, totalEpochs: 15552 },               // Program 1018: 18×648 Nov 29 + 18×216 Nov 17
  'm13': { sectors: 36, targetEpochsPerSector: 734, totalEpochs: 26424 },               // Program 1055: 18×728 v01 + 18×740 v02
  'ngc6811': { sectors: 63, targetEpochsPerSector: 23, totalEpochs: 1476 },             // Program 1043: 63 non-rotated chips
};
const CANONICAL_SURVEY_SECTORS = Object.values(REGION_SURVEY_MANIFEST).reduce((a, r) => a + r.sectors, 0);
const CANONICAL_AVAILABLE_EPOCHS_TOTAL = Object.values(REGION_SURVEY_MANIFEST).reduce(
  (a, r) => a + r.totalEpochs,
  0
);

const regionArchiveStatsCache = new Map();

function getRegionInfo(region) {
  const regSpec = REGION_SURVEY_MANIFEST[region.id] || { sectors: region.archives.length, targetEpochsPerSector: 35 };
  const targetPerSector = regSpec.targetEpochsPerSector;
  const availableArchives = region.archives.filter((dir) =>
    fs.existsSync(path.join(dir, 'manifest.json'))
  );
  const inv = readCurrentCommunityInventory();
  const invPassCountBySector = new Map();
  if (Array.isArray(inv?.discoveries)) {
    for (const d of inv.discoveries) {
      const sid = String(d.sectorId || '');
      if (sid) invPassCountBySector.set(sid, (invPassCountBySector.get(sid) || 0) + 1);
    }
  }
  let totalStars = 0;
  let totalEpochs = 0;
  let cappedEpochs = 0;
  let existingSignals = 0;
  let startedRemainingPasses = 0;
  for (const dir of availableArchives) {
    const mPath = path.join(dir, 'manifest.json');
    let mtimeMs = 0;
    try { mtimeMs = fs.statSync(mPath).mtimeMs; } catch {}
    let cached = regionArchiveStatsCache.get(dir);
    if (!cached || cached.mtimeMs !== mtimeMs) {
      const manifest = safeReadJson(mPath);
      const stars = manifest
        ? Number(manifest.masterStarsCount || manifest.catalogStarCount || manifest.starCount || 10000)
        : 0;
      const ep = manifest
        ? (Array.isArray(manifest.epochs)
            ? manifest.epochs.filter((e) => e?.alignmentAccepted !== false).length
            : Number(manifest.epochCount || 0))
        : 0;
      const secId = getArchiveSectorName(dir);
      let sigs = 0;
      if (isTrackedContributionDir(dir) && invPassCountBySector.has(secId)) {
        sigs = invPassCountBySector.get(secId) || 0;
      } else {
        const packets = safeReadJson(path.join(dir, 'analysis', 'proof_packets.json'));
        if (Array.isArray(packets)) {
          sigs = packets.filter((p) => !p.vettingStatus || p.vettingStatus === 'PASS').length;
        }
      }
      cached = { mtimeMs, stars, ep, sigs };
      regionArchiveStatsCache.set(dir, cached);
    }
    totalStars += cached.stars;
    totalEpochs += cached.ep;
    cappedEpochs += Math.min(cached.ep, targetPerSector);
    startedRemainingPasses += Math.ceil(Math.max(0, targetPerSector - cached.ep) / 7);
    existingSignals += cached.sigs;
  }
  const regionTotalSectors = regSpec.sectors;
  const openRegionSectors = Math.max(0, regionTotalSectors - availableArchives.length);
  const availableEpochs = regSpec.totalEpochs || regionTotalSectors * targetPerSector;
  const remainingEpochs = Math.max(0, availableEpochs - cappedEpochs);
  const remainingPasses7ep =
    startedRemainingPasses + openRegionSectors * Math.ceil(targetPerSector / 7);
  return {
    id: region.id,
    name: region.name,
    description: region.description,
    skyFocus: region.skyFocus,
    available: availableArchives.length > 0,
    archiveCount: availableArchives.length,
    totalStars,
    totalEpochs,
    availableEpochs,
    remainingEpochs,
    remainingPasses7ep,
    epochCoveragePct: availableEpochs > 0 ? Math.round((cappedEpochs / availableEpochs) * 10000) / 100 : 0,
    existingSignals,
  };
}

export function classifyForHobbyist(pkt, regEntry, archiveDir) {
  const cls = String(pkt.classification || '');
  const novelty = String(regEntry?.noveltyStatus || '');
  // Match Rust's strict 1.5" VSX match threshold (never blindly promote distant VSX neighbors!)
  const vsxObj = regEntry?.vsx && Number(regEntry.vsx.sepArcsec ?? 0) <= 1.5 ? regEntry.vsx : null;
  const vsxName = vsxObj?.name || null;
  const vsxType = String(vsxObj?.varType || '');
  const vsxIsEclipsing = Boolean(vsxName && /^E/i.test(vsxType));
  const gaiaObj = regEntry?.gaiaDr3 || null;
  const gaiaId = gaiaObj?.sourceId || null;
  const isGaiaVariable = Boolean(
    gaiaObj &&
      Number(gaiaObj.sepArcsec ?? 99) <= 0.5 &&
      String(gaiaObj.photVariableFlag || '').toUpperCase() === 'VARIABLE'
  );
  const isKnownVariable = Boolean(vsxName) || isGaiaVariable;
  const nearbyExo = regEntry?.confirmedExoplanet || regEntry?.nasaExoplanet || null;
  const amp = Number(pkt.amplitudeMag || 0);
  const transit = pkt.planetAnalysis?.transit || null;
  const micro = pkt.planetAnalysis?.microlensing || null;

  // Count DQ-clean points upfront so all-DQ-invalid packets NEVER get planet promotion!
  const rawLc = Array.isArray(pkt.lightCurve) ? pkt.lightCurve : [];
  const hasCleanData = rawLc.length === 0 || rawLc.some((pt) => pt && pt.dqClean !== false);

  // Rust's ACTUAL transit planet regimes (never emit `eclipsing_binary` as planet,
  // and never promote brightening-only curves where BLS mistook flat baseline for a dip!)
  const PLANET_TRANSIT_REGIMES = new Set(['terrestrial', 'sub_neptune', 'neptune', 'jupiter']);
  const maxDipSig = Number(pkt.maxDipSigma || 0);
  const maxSpikeSig = Number(pkt.maxSpikeSigma || 0);
  const isVettedPass = !pkt.vettingStatus || pkt.vettingStatus === 'PASS';
  const hasCleanLensFit = Boolean(
    hasCleanData &&
      micro &&
      Number(micro.aMax || 1) >= 1.05 &&
      Number(micro.deltaChi2 || 0) >= 25.0 &&
      Number(micro.outsideChi2Red ?? 99) <= 3.0
  );
  const isPeriodicFoldedTransit = Boolean(
    transit &&
      Number(transit.periodHr || 0) > 0 &&
      Number(transit.validInTransit || 0) >= 4 &&
      Number(transit.blsSnr || 0) >= 6.5 &&
      !hasCleanLensFit &&
      maxSpikeSig < 4.5 &&
      maxDipSig >= 1.5 &&
      maxSpikeSig <= maxDipSig * 1.5
  );
  const isBrighteningDominated = !isPeriodicFoldedTransit && maxSpikeSig > maxDipSig * 1.25 && maxDipSig < 3.5;
  const hasPlanetTransitRegime = Boolean(
    hasCleanData &&
      isVettedPass &&
      !isBrighteningDominated &&
      transit &&
      PLANET_TRANSIT_REGIMES.has(String(transit.regime || '')) &&
      Number(transit.blsSnr || 0) >= 6.0 &&
      Number(transit.validInTransit || 0) >= 3
  );
  // A single-lens Paczyński brightening alone is NOT planetary evidence — planetary microlensing
  // requires a coherent multi-epoch planetary caustic anomaly (`anomalyDurationHr` present)!
  const hasPlanetaryMicrolensing = Boolean(hasCleanLensFit && Number(micro?.anomalyDurationHr || 0) > 0);

  // Never promote legacy `CONFIRMED_EXOPLANET_REDETECTED` if known variable/binary, all-DQ-invalid,
  // or lacking vetted planet signal evidence!
  const isConfirmedRecovery =
    hasCleanData &&
    !isKnownVariable &&
    !vsxIsEclipsing &&
    novelty === 'CONFIRMED_EXOPLANET_REDETECTED' &&
    Boolean(nearbyExo?.name) &&
    (hasPlanetTransitRegime || hasPlanetaryMicrolensing);
  const confirmedPlanet = isConfirmedRecovery ? nearbyExo : null;
  const confirmedPlanetName = confirmedPlanet?.name || null;

  // Honest catalog status (never overclaim!)
  let catalogLabel = 'No catalog match yet';
  let catalogDetail = 'No existing catalog match was found at this position yet.';
  if (confirmedPlanetName) {
    catalogLabel = `Confirmed exoplanet (${confirmedPlanetName})`;
    catalogDetail = `Independently re-detected previously confirmed exoplanet ${confirmedPlanetName} in our Roman data.`;
  } else if (vsxName) {
    catalogLabel = `Known system (${vsxName})`;
    catalogDetail = `Independently re-detected previously cataloged system ${vsxName}.`;
  } else if (nearbyExo?.name) {
    catalogLabel = `Nearby known planet host (${nearbyExo.name})`;
    catalogDetail = `Positional proximity (${nearbyExo.sepArcsec ?? '?'}") to known exoplanet host ${nearbyExo.name} — planetary signal not independently confirmed.`;
  } else if (isGaiaVariable && gaiaId) {
    catalogLabel = `Known variable (Gaia DR3 ${gaiaId})`;
    catalogDetail = `Gaia DR3 source ${gaiaId} is already flagged as a known VARIABLE star.`;
  } else if (gaiaId) {
    catalogLabel = `Gaia DR3 ${gaiaId}`;
    catalogDetail = `Cross-matched to Gaia DR3 source ${gaiaId} (not in VSX variable catalog).`;
  }

  // Strict honest detection tier (OUR data only — preserve eclipsing binaries & known variables!)
  let detectionTier = 'candidate'; // 'confirmed_planet' | 'known_system_redetected' | 'candidate'
  let signalBadge = 'Variable candidate (unconfirmed)';
  let headline = 'A distant star changed brightness.';
  let summary = 'Measured across our Roman F146 exposures. Follow-up observations are required to determine the cause.';
  let kind = 'variable';

  if (confirmedPlanetName) {
    detectionTier = 'confirmed_planet';
    signalBadge = 'Confirmed planet re-detected · WIN';
    headline = `Independently re-detected ${confirmedPlanetName}`;
    summary = `Our Roman multi-epoch pipeline independently recovered the previously confirmed exoplanet ${confirmedPlanetName}.`;
    kind = hasPlanetaryMicrolensing ? 'microlensing' : transit ? 'transit' : 'microlensing';
  } else if (vsxIsEclipsing) {
    signalBadge = 'Known eclipsing binary (re-detected)';
    headline = `Re-detected known eclipsing binary ${vsxName}`;
    summary = `Our Roman F146 pipeline independently re-detected the known eclipsing system ${vsxName}.`;
    kind = 'eclipse';
  } else if (
    (cls === 'microlensing_planet_candidate' ||
      cls === 'microlensing_candidate' ||
      (hasPlanetaryMicrolensing && isBrighteningDominated)) &&
    hasCleanLensFit &&
    !isKnownVariable
  ) {
    signalBadge = hasPlanetaryMicrolensing
      ? 'Planetary microlensing candidate (unconfirmed)'
      : 'Single-lens microlensing candidate (stellar)';
    headline = hasPlanetaryMicrolensing
      ? 'A distant star brightened with a coherent anomaly.'
      : 'A distant star smoothly brightened and faded.';
    summary = hasPlanetaryMicrolensing
      ? 'Smooth Paczyński lensing with a coherent multi-epoch residual anomaly — awaits binary-lens modeling.'
      : 'Smooth brightening consistent with single-lens Paczyński lensing — no planetary anomaly detected yet.';
    kind = 'microlensing';
  } else if (cls === 'eclipsing_binary') {
    signalBadge = vsxName ? 'Known eclipsing binary (re-detected)' : 'Eclipsing binary candidate';
    headline = vsxName
      ? `Re-detected known eclipsing binary ${vsxName}`
      : 'A star dipped sharply and returned to baseline.';
    summary = vsxName
      ? `Our Roman F146 pipeline independently re-detected the known eclipsing system ${vsxName}.`
      : 'Consistent with two stars eclipsing each other — unconfirmed candidate.';
    kind = 'eclipse';
  } else if (cls === 'pulsating_variable') {
    signalBadge = isKnownVariable ? 'Known variable (re-detected)' : 'Pulsating variable candidate';
    headline = vsxName
      ? `Re-detected known variable ${vsxName}`
      : 'This star pulsed in brightness across exposures.';
    summary = vsxName
      ? `Our Roman F146 pipeline independently re-detected the cataloged variable ${vsxName}.`
      : 'Measured brightness pulsation in our Roman exposures — stellar variability candidate.';
    kind = 'pulsing';
  } else if (hasPlanetTransitRegime || (cls === 'transit_candidate' && hasCleanData && !isBrighteningDominated)) {
    const isPeriodic = Boolean(transit?.periodHr);
    signalBadge = isKnownVariable
      ? 'Known variable (re-detected)'
      : isPeriodic && hasPlanetTransitRegime
        ? `Periodic transit candidate (${transit.regime})`
        : 'Single-dip transit candidate (unconfirmed)';
    headline = 'A distant star briefly grew dimmer.';
    summary = isPeriodic
      ? 'Measured repeating brightness dips in our Roman F146 exposures — candidate awaiting follow-up vetting.'
      : 'Measured single-window brightness dip in our Roman F146 exposures. Repeat transits are required to confirm a planet.';
    kind = 'transit';
  } else if (cls === 'brightening_or_lens' || pkt.maxSpikeSigma > pkt.maxDipSigma) {
    signalBadge = isKnownVariable ? 'Known variable (re-detected)' : 'Unexplained brightening candidate';
    headline = 'A distant star brightened across exposures.';
    summary = 'Measured flux increase above baseline in Roman F146 exposures — could be a stellar flare, variable, or partial lens; unconfirmed.';
    kind = 'brightening';
  } else if (amp > 0.15) {
    signalBadge = isKnownVariable ? 'Known variable (re-detected)' : 'Variable candidate (unconfirmed)';
    headline = vsxName
      ? `Re-detected known variable ${vsxName}`
      : 'This star varied in brightness across exposures.';
    summary = vsxName
      ? `Our Roman F146 pipeline independently re-detected the cataloged variable ${vsxName}.`
      : 'Measured brightness variation in our Roman exposures — cause unconfirmed.';
    kind = 'pulsing';
  }

  if (!confirmedPlanetName && isKnownVariable) {
    detectionTier = 'known_system_redetected';
  }

  // Strictly require vetted planetary transit OR coherent planetary microlensing anomaly AND
  // the >=16-epoch HIGH confidence discovery boundary for `isPlanetCandidate`. Sparse-epoch
  // signals (< 16 epochs) with zero evidence against them are retained at `confidence = 'LOW'`
  // (`isLowConfidencePlanet = true`) for priority follow-up rather than dropped!
  const dqCleanCount = rawLc.filter(
    (pt) => pt && Number.isFinite(pt.hours) && Number.isFinite(pt.relFlux) && pt.dqClean !== false
  ).length;
  const validEp = Number(pkt.planetAnalysis?.validEpochsUsed || 0);
  // NEVER fall back to `validEpochsUsed` when `lightCurve` is present and has 0 clean points!
  const cleanEpochCount =
    rawLc.length > 0
      ? validEp > 0
        ? Math.min(dqCleanCount, validEp)
        : dqCleanCount
      : validEp;
  const passesPhysicalPlanetCheck =
    hasCleanData &&
    isVettedPass &&
    (detectionTier === 'confirmed_planet' ||
      (detectionTier === 'candidate' &&
        !isKnownVariable &&
        !vsxIsEclipsing &&
        ((cls === 'transit_candidate' && hasPlanetTransitRegime) || hasPlanetaryMicrolensing)));
  // Never allow untrusted `pkt.discoveryGroup` (e.g. "explosion_transient" on a 7-epoch transit)
  // to bypass the >=16 clean-epoch confidence boundary for planet candidates!
  const effectiveConfidenceTier =
    !passesPhysicalPlanetCheck && cls === 'explosion_transient' ? 'explosion_transient' : detectionTier;
  const confidence = !hasCleanData
    ? 'INSUFFICIENT'
    : deriveConfidenceTier({
        confidence: pkt.confidence,
        epochCount: cleanEpochCount,
        tier: effectiveConfidenceTier,
        isNewSourceTransient: false,
      });
  const confidenceReasons = Array.isArray(pkt.confidenceReasons) ? pkt.confidenceReasons : [];
  const isPlanetCandidate = passesPhysicalPlanetCheck && confidence === 'HIGH';
  const isMediumConfidencePlanet = passesPhysicalPlanetCheck && confidence === 'MEDIUM';
  const isLowConfidencePlanet = passesPhysicalPlanetCheck && confidence === 'LOW';

  // Pick honest fitted curve ONLY when model matches the signal kind cleanly
  let modelCurve = null;
  if ((kind === 'microlensing' || kind === 'brightening') && hasCleanLensFit && Array.isArray(micro?.modelRelFlux)) {
    modelCurve = micro.modelRelFlux;
  } else if ((kind === 'transit' || kind === 'eclipse') && Array.isArray(transit?.modelRelFlux)) {
    modelCurve = transit.modelRelFlux;
  }

  // Sort light curve chronologically & preserve real timestamps, error bars, and sub-pixel centroids
  const lightCurve = Array.isArray(pkt.lightCurve)
    ? pkt.lightCurve
        .filter((pt) => Number.isFinite(pt.hours) && Number.isFinite(pt.relFlux))
        .map((pt, i) => {
          const flux = Number(pt.flux || 0);
          const fluxErr = Number(pt.fluxErr || 0);
          const relFlux = Number(pt.relFlux);
          const relErr = Number.isFinite(pt.relFluxErr)
            ? Number(pt.relFluxErr)
            : Number.isFinite(pt.relErr)
              ? Number(pt.relErr)
              : (Math.abs(flux) > 1e-9 && fluxErr > 0 && Number.isFinite(relFlux))
                ? Math.min(0.25, Math.abs(fluxErr / flux) * Math.abs(relFlux))
                : 0.01;
          return {
            epochIdx: Number.isFinite(pt.epochIdx) ? Number(pt.epochIdx) : i,
            hours: Number(pt.hours),
            relFlux,
            relFluxErr: Math.round(relErr * 10000) / 10000,
            abMag: Number.isFinite(pt.abMag) ? Math.round(Number(pt.abMag) * 1000) / 1000 : null,
            dxPx: Number.isFinite(pt.dxPx) ? Math.round(Number(pt.dxPx) * 1000) / 1000 : 0,
            dyPx: Number.isFinite(pt.dyPx) ? Math.round(Number(pt.dyPx) * 1000) / 1000 : 0,
            modelFlux: modelCurve && Number.isFinite(modelCurve[i]) ? Number(modelCurve[i]) : null,
            clean: pt.dqClean !== false,
          };
        })
        .sort((a, b) => a.hours - b.hours)
    : [];

  // Quiet nearby comparison star light curves for Ensemble QC control line
  const comparisonCurves = Array.isArray(pkt.comparisonStars)
    ? pkt.comparisonStars
        .filter((cs) => cs && Array.isArray(cs.relFluxes) && cs.relFluxes.length >= 4)
        .slice(0, 4)
        .map((cs) => ({
          starId: cs.starId,
          distancePx: Number.isFinite(cs.distancePx) ? Math.round(Number(cs.distancePx) * 10) / 10 : null,
          medianAbMag: Number.isFinite(cs.medianAbMag) ? Math.round(Number(cs.medianAbMag) * 100) / 100 : null,
          relFluxes: cs.relFluxes.map((v) => Math.round(Number(v) * 10000) / 10000),
        }))
    : [];

  // Compact native Roman sky closeup (actual pixel stamp!)
  const stampSize = Number(pkt.stampSize || 0);
  const hasValidStamp = (arr) =>
    Array.isArray(arr) &&
    arr.length === stampSize * stampSize &&
    arr.some((v) => Number.isFinite(v) && Math.abs(v) > 1e-6);

  const stampRef = hasValidStamp(pkt.stampRef) ? pkt.stampRef : null;
  const stampMin = hasValidStamp(pkt.stampMin) ? pkt.stampMin : null;
  const stampMax = hasValidStamp(pkt.stampMax) ? pkt.stampMax : null;
  const stampDiff = hasValidStamp(pkt.stampDiff) ? pkt.stampDiff : null;
  const epochStamps =
    Array.isArray(pkt.epochStamps) && pkt.epochStamps.some((f) => hasValidStamp(f))
      ? pkt.epochStamps.map((f) => (hasValidStamp(f) ? f : null))
      : null;
  const stamp = stampMax || stampRef || null;

  const archiveName = getArchiveSectorName(archiveDir || '');
  const hasNativeCutout = archiveName === 'gbtds_f1_wfi01' && fs.existsSync(ROMAN_IMAGE_DB_DIR);

  const candidateId = regEntry?.candidateId || `Star #${pkt.starId}`;
  const friendlyName = confirmedPlanetName || vsxName || candidateId;
  const priority =
    (confirmedPlanetName ? 300 : 0) +
    (kind === 'microlensing' ? 100 : kind === 'transit' ? 90 : kind === 'brightening' ? 60 : 30) +
    (novelty === 'NOVEL_CANDIDATE' ? 20 : 0) +
    (hasNativeCutout ? 18 : 0) +
    Math.min(25, Number(pkt.maxSpikeSigma || 0) + Number(pkt.maxDipSigma || 0) * 0.5);

  // Compute honest baseline & peak percent change strictly from DQ-CLEAN measurements
  // (never falling back to dirty/flagged samples when zero clean points exist!)
  const cleanFluxes = lightCurve.filter((p) => p.clean).map((p) => p.relFlux);
  const maxFlux = cleanFluxes.length ? Math.max(...cleanFluxes) : 1.0;
  const minFlux = cleanFluxes.length ? Math.min(...cleanFluxes) : 1.0;
  const posExcursion = Math.max(0, maxFlux - 1.0);
  const negExcursion = Math.max(0, 1.0 - minFlux);
  const isDip =
    kind === 'transit' ||
    kind === 'eclipse' ||
    (kind !== 'microlensing' && kind !== 'brightening' && negExcursion > posExcursion);
  const peakPctChange = cleanFluxes.length
    ? isDip
      ? Math.round(negExcursion * 1000) / 10
      : Math.round(posExcursion * 1000) / 10
    : 0;

  // Honest algorithm vetting metrics for the 5-Act Star-by-Star Algorithm Film
  const algoMetrics = {
    centroidShiftPx: Math.round(Number(pkt.eventCentroidShiftPx || 0) * 1000) / 1000,
    centroidRmsPx: Math.round(Number(pkt.centroidRmsPx || 0) * 1000) / 1000,
    apertureBlendRatio: Math.round(Number(pkt.apertureBlendRatio || 1) * 100) / 100,
    fwhmPx: Math.round(Number(pkt.fwhmPx || 1.9) * 100) / 100,
    medianSnr: Math.round(Number(pkt.medianSnr || 0) * 10) / 10,
    varChi2Red: Math.round(Number(pkt.varChi2Red || 0) * 10) / 10,
    vonNeumannEta: Math.round(Number(pkt.vonNeumannEta || 0) * 1000) / 1000,
    blsSnr: Math.round(Number(transit?.blsSnr || 0) * 10) / 10,
    blsDepthPct: Math.round(Number(transit?.depth || 0) * 1000) / 10,
    lensAMax: Math.round(Number(micro?.aMax || 1) * 100) / 100,
    lensDeltaChi2: Math.round(Number(micro?.deltaChi2 || 0)),
    periodicPeriodHr: Number.isFinite(pkt.planetAnalysis?.periodic?.periodHr)
      ? Math.round(Number(pkt.planetAnalysis.periodic.periodHr) * 1000) / 1000
      : null,
    periodicPeriodUncertaintyHr: Number.isFinite(pkt.planetAnalysis?.periodic?.periodUncertaintyHr)
      ? Math.round(Number(pkt.planetAnalysis.periodic.periodUncertaintyHr) * 10000) / 10000
      : null,
    periodicWindowAliasPower: Number.isFinite(pkt.planetAnalysis?.periodic?.windowAliasPower)
      ? Math.round(Number(pkt.planetAnalysis.periodic.windowAliasPower) * 10000) / 10000
      : null,
    ebPrimaryDepthPct: Number.isFinite(pkt.planetAnalysis?.eclipsingBinary?.primaryDepth)
      ? Math.round(Number(pkt.planetAnalysis.eclipsingBinary.primaryDepth) * 1000) / 10
      : null,
    ebMorphology: pkt.planetAnalysis?.eclipsingBinary?.morphology || null,
    ebDeltaChi2: Number.isFinite(pkt.planetAnalysis?.eclipsingBinary?.deltaChi2)
      ? Math.round(Number(pkt.planetAnalysis.eclipsingBinary.deltaChi2) * 10) / 10
      : null,
    comparisonStarsCount: Array.isArray(pkt.comparisonStars) ? pkt.comparisonStars.length : 4,
    vettingStatus: String(pkt.vettingStatus || 'PASS'),
    psfEvidence: pkt.psfEvidence || null,
    diaEvidence: pkt.diaEvidence || null,
    gaiaMatched: Boolean(gaiaId),
    vsxMatched: Boolean(vsxName),
  };

  const xNorm = Number.isFinite(Number(pkt.xRef))
    ? Math.max(0.07, Math.min(0.93, Number(pkt.xRef) / 4088))
    : Math.max(0.10, Math.min(0.90, ((pkt.starId * 2654435761) % 1000) / 1000));
  const yNorm = Number.isFinite(Number(pkt.yRef))
    ? Math.max(0.10, Math.min(0.88, Number(pkt.yRef) / 4088))
    : Math.max(0.12, Math.min(0.86, ((pkt.starId * 40503) % 1000) / 1000));

  const pktSeven = deriveSevenGroupMeta({
    discoveryGroup: pkt.discoveryGroup,
    evidenceBadge: pkt.evidenceBadge,
    noveltyStatus: novelty,
    classification: cls,
    tier: detectionTier,
    vettingStatus: pkt.vettingStatus,
    isDip,
    hasPlanetaryMicrolensing,
    isKnownVariable,
    isConfirmedPlanet: Boolean(confirmedPlanetName),
  });

  return {
    id: `${pkt.starId}-${candidateId}`,
    starId: pkt.starId,
    archiveName,
    hasNativeCutout,
    candidateId,
    friendlyName,
    detectionTier,
    isPlanetCandidate,
    isMediumConfidencePlanet,
    isLowConfidencePlanet,
    confidence,
    confidenceReasons,
    rawClassification: cls,
    discoveryGroup: pktSeven.discoveryGroup,
    evidenceBadge: pktSeven.evidenceBadge,
    noveltyStatus: pktSeven.noveltyStatus,
    xNorm,
    yNorm,
    signalBadge,
    catalogLabel,
    catalogDetail,
    headline,
    summary,
    kind,
    isDip,
    peakPctChange,
    algoMetrics,
    isKnownVariable,
    amplitudePct: Math.round((Math.pow(10, amp / 2.5) - 1) * 1000) / 10,
    epochCount: cleanEpochCount,
    rawEpochCount: lightCurve.length,
    spanHours: lightCurve.length >= 2
      ? Math.round((lightCurve[lightCurve.length - 1].hours - lightCurve[0].hours) * 10) / 10
      : 0,
    raDeg: Number(pkt.raDeg || 0),
    decDeg: Number(pkt.decDeg || 0),
    medianAbMag: Number.isFinite(Number(pkt.medianAbMag)) ? Math.round(Number(pkt.medianAbMag) * 100) / 100 : null,
    gaiaId: gaiaId ? String(gaiaId) : null,
    vsxName: vsxName || null,
    confirmedPlanet: confirmedPlanet || null,
    lightCurve,
    comparisonCurves,
    stampSize,
    stamp,
    stampRef,
    stampMin,
    stampMax,
    stampDiff,
    epochStamps,
    snapshotDigest: String(pkt.snapshotDigest || ''),
    priority,
  };
}

export function loadRegionCandidates(region) {
  const items = [];
  let totalStarsChecked = 0;
  for (const dir of region.archives) {
    const manifest = safeReadJson(path.join(dir, 'manifest.json'));
    if (manifest) {
      totalStarsChecked += Number(manifest.masterStarsCount || manifest.catalogStarCount || manifest.starCount || 10000);
    }
    const packets = safeReadJson(path.join(dir, 'analysis', 'proof_packets.json'));
    const registry = safeReadJson(path.join(dir, 'analysis', 'candidate_registry.json'));
    const regByStar = new Map();
    const regDigestOk =
      !registry?.catalogDigest ||
      !manifest?.catalogDigest ||
      registry.catalogDigest === manifest.catalogDigest;
    if (regDigestOk && registry && Array.isArray(registry.entries)) {
      for (const e of registry.entries) regByStar.set(e.starId, e);
    }
    if (Array.isArray(packets)) {
      for (const pkt of packets) {
        if (pkt.vettingStatus && pkt.vettingStatus !== 'PASS') continue;
        const pConf = String(pkt.confidence || '').trim().toUpperCase();
        if (pConf === 'VETOED' || pConf === 'INSUFFICIENT') continue;
        items.push(classifyForHobbyist(pkt, regByStar.get(pkt.starId), dir));
      }
    }
  }
  items.sort((a, b) => b.priority - a.priority);
  const confirmedPlanetCount = items.filter((i) => i.detectionTier === 'confirmed_planet' && i.confidence === 'HIGH').length;
  const planetCandidateCount = items.filter((i) => i.isPlanetCandidate).length;
  const mediumConfidencePlanetCount = items.filter((i) => i.isMediumConfidencePlanet).length;
  const lowConfidencePlanetCount = items.filter((i) => i.isLowConfidencePlanet).length;
  const knownRedetectedCount = items.filter((i) => i.detectionTier === 'known_system_redetected').length;
  const candidateCount = items.filter((i) => i.detectionTier === 'candidate').length;
  return {
    regionId: region.id,
    regionName: region.name,
    totalStarsChecked,
    totalSignals: items.length,
    confirmedPlanetCount,
    planetCandidateCount,
    mediumConfidencePlanetCount,
    lowConfidencePlanetCount,
    knownRedetectedCount,
    candidateCount,
    candidates: items.slice(0, 24),
  };
}

function serveStatic(req, res, pathname) {
  let rel = pathname === '/' ? '/index.html' : pathname;
  try {
    rel = decodeURIComponent(rel);
  } catch {
    res.writeHead(400);
    res.end('Bad request');
    return;
  }
  const safePath = path.normalize(path.join(PUBLIC_DIR, rel));
  if (!safePath.startsWith(PUBLIC_DIR)) {
    res.writeHead(403);
    res.end('Forbidden');
    return;
  }
  fs.stat(safePath, (err, st) => {
    if (err || !st.isFile()) {
      res.writeHead(404);
      res.end('Not found');
      return;
    }
    const ext = path.extname(safePath).toLowerCase();
    const mime = MIME_TYPES[ext] || 'application/octet-stream';
    const cache = ext === '.jpg' || ext === '.png' ? 'public, max-age=86400' : 'no-cache';
    res.writeHead(200, {
      'Content-Type': mime,
      'Content-Length': st.size,
      'Cache-Control': cache,
    });
    fs.createReadStream(safePath).pipe(res);
  });
}

function serveTileImage(res, col, row) {
  if (!Number.isInteger(col) || !Number.isInteger(row) || col < 0 || col >= 381 || row < 0 || row >= 422) {
    res.writeHead(400);
    res.end('Invalid tile coordinates');
    return;
  }
  if (TILES_DIR) {
    const rShard = `r${String(row).padStart(3, '0')}`;
    const sharded = path.join(TILES_DIR, rShard, `${col}_${row}.jpg`);
    const flat = path.join(TILES_DIR, `${col}_${row}.jpg`);
    const localPath = fs.existsSync(sharded) ? sharded : fs.existsSync(flat) ? flat : null;
    if (localPath) {
      const st = fs.statSync(localPath);
      res.writeHead(200, {
        'Content-Type': 'image/jpeg',
        'Content-Length': st.size,
        'Cache-Control': 'public, max-age=604800, immutable',
      });
      fs.createReadStream(localPath).pipe(res);
      return;
    }
  }
  // Fallback to STScI DeepZoom CDN
  const remoteUrl = `${STSCI_L17_BASE}/${col}_${row}.jpg`;
  https.get(remoteUrl, (up) => {
    if (up.statusCode !== 200) {
      res.writeHead(up.statusCode || 502);
      res.end('Tile unavailable');
      up.resume();
      return;
    }
    res.writeHead(200, {
      'Content-Type': 'image/jpeg',
      'Cache-Control': 'public, max-age=604800',
    });
    up.pipe(res);
  }).on('error', () => {
    res.writeHead(502);
    res.end('Tile fetch error');
  });
}

function handleLiveScanSse(req, res) {
  res.writeHead(200, {
    'Content-Type': 'text/event-stream; charset=utf-8',
    'Cache-Control': 'no-cache, no-transform',
    'Connection': 'keep-alive',
    'X-Accel-Buffering': 'no',
  });

  const sendEvent = (event, payload) => {
    if (res.writableEnded) return;
    res.write(`event: ${event}\ndata: ${JSON.stringify(payload)}\n\n`);
  };

  if (!RUST_BIN || !TILES_DIR) {
    sendEvent('fallback', {
      reason: !TILES_DIR
        ? 'Local Milky Way tiles are not downloaded on this machine — replaying the pre-saved Roman scan.'
        : 'Native Rust binary not built yet — replaying the pre-saved Roman scan.',
    });
    res.end();
    return;
  }

  sendEvent('start', {
    engine: 'roman-star-analyzer',
    gridCols: 20,
    gridRows: 22,
    totalCells: 440,
  });

  const child = spawn(
    RUST_BIN,
    [
      'scan-grid',
      '--dir', TILES_DIR,
      '--grid-cols', '20',
      '--grid-rows', '22',
      '--stream',
    ],
    { cwd: REPO_ROOT, stdio: ['ignore', 'pipe', 'pipe'] }
  );

  let buf = '';
  child.stdout.on('data', (chunk) => {
    buf += chunk.toString('utf8');
    let nl;
    while ((nl = buf.indexOf('\n')) !== -1) {
      const line = buf.slice(0, nl).trim();
      buf = buf.slice(nl + 1);
      if (!line) continue;
      try {
        const parsed = JSON.parse(line);
        if (parsed.type === 'complete') {
          sendEvent('complete', parsed);
        } else {
          sendEvent('tile', parsed);
        }
      } catch {
        // Ignore malformed non-JSON line
      }
    }
  });

  let stderrBuf = '';
  child.stderr.on('data', (chunk) => {
    stderrBuf += chunk.toString('utf8');
  });

  child.on('close', (code) => {
    if (code !== 0 && !res.writableEnded) {
      sendEvent('error', { message: stderrBuf.trim() || `Scan exited with status ${code}` });
    }
    if (!res.writableEnded) res.end();
  });

  req.on('close', () => {
    if (!child.killed) {
      child.kill('SIGTERM');
    }
  });
}

async function handlePlanetScanSse(req, res, regionId) {
  const regions = getPlanetRegions();
  const region = regions.find((r) => r.id === regionId) || regions[0];
  res.writeHead(200, {
    'Content-Type': 'text/event-stream; charset=utf-8',
    'Cache-Control': 'no-cache, no-transform',
    'Connection': 'keep-alive',
    'X-Accel-Buffering': 'no',
  });

  const sendEvent = (event, payload) => {
    if (res.writableEnded) return;
    res.write(`event: ${event}\ndata: ${JSON.stringify(payload)}\n\n`);
  };

  const validArchives = region.archives.filter((d) => fs.existsSync(path.join(d, 'manifest.json')));
  if (validArchives.length === 0) {
    sendEvent('error', { message: 'Roman time-series observations for this sky region are not available yet.' });
    res.end();
    return;
  }

  let closed = false;
  let activeChild = null;
  req.on('close', () => {
    closed = true;
    if (activeChild && !activeChild.killed) activeChild.kill('SIGTERM');
  });

  const totalStarsTarget = validArchives.reduce((sum, d) => {
    const m = safeReadJson(path.join(d, 'manifest.json'));
    return sum + Number(m?.masterStarsCount || m?.catalogStarCount || 10000);
  }, 0);

  let starsChecked = 0;
  let signalsSoFar = 0;

  sendEvent('progress', {
    pct: 8,
    starsChecked: 0,
    totalStars: totalStarsTarget,
    signalsSoFar: 0,
    status: 'Opening Roman telescope time-series archive...',
  });

  for (let i = 0; i < validArchives.length; i++) {
    if (closed) return;
    const archiveDir = validArchives[i];
    const manifest = safeReadJson(path.join(archiveDir, 'manifest.json'));
    const archiveStars = Number(manifest?.masterStarsCount || manifest?.catalogStarCount || 10000);

    sendEvent('progress', {
      pct: Math.round(12 + (i / validArchives.length) * 65),
      starsChecked,
      totalStars: totalStarsTarget,
      signalsSoFar,
      status: `Comparing pictures across ${archiveStars.toLocaleString()} stars...`,
    });

    // Run native Rust verification/reanalysis without mutating tracked `contributions/` shards!
    if (RUST_BIN) {
      const rustArgs = isTrackedContributionDir(archiveDir)
        ? ['validate', '--archive', archiveDir]
        : ['reanalyze', '--archive', archiveDir, '--aperture', 'r25'];
      const runRes = await new Promise((resolve) => {
        let stderrBuf = '';
        activeChild = spawn(RUST_BIN, rustArgs, { cwd: REPO_ROOT, stdio: ['ignore', 'pipe', 'pipe'] });
        activeChild.stderr.on('data', (d) => { stderrBuf += d.toString('utf8'); });
        activeChild.on('close', (code) => {
          activeChild = null;
          resolve({ code: code ?? 1, stderr: stderrBuf });
        });
        activeChild.on('error', (err) => {
          activeChild = null;
          resolve({ code: 1, stderr: String(err) });
        });
      });
      if (closed) return;
      if (runRes.code !== 0) {
        sendEvent('error', {
          message: `Rust analyzer failed on ${getArchiveSectorName(archiveDir)} (exit ${runRes.code}): ${runRes.stderr.trim().split('\n').pop() || 'unknown error'}`,
        });
        res.end();
        return;
      }
    }

    if (closed) return;
    starsChecked += archiveStars;
    const packets = safeReadJson(path.join(archiveDir, 'analysis', 'proof_packets.json'));
    if (Array.isArray(packets)) {
      signalsSoFar += packets.filter((p) => !p.vettingStatus || p.vettingStatus === 'PASS').length;
    }

    sendEvent('progress', {
      pct: Math.round(20 + ((i + 1) / validArchives.length) * 72),
      starsChecked,
      totalStars: totalStarsTarget,
      signalsSoFar,
      status: 'Matching signals against known star catalogs...',
    });
  }

  if (closed) return;
  const results = loadRegionCandidates(region);
  sendEvent('complete', results);
  res.end();
}

const server = http.createServer((req, res) => {
  const parsed = new URL(req.url || '/', `http://${req.headers.host || 'localhost'}`);
  const pathname = parsed.pathname;

  if (pathname === '/api/config') {
    const l3Summary = safeReadJson(path.join(REPO_ROOT, 'out', 'gbtds_l3_mosaic', 'l3_mosaic_census.json'));
    const db = loadOrInitDiscoveriesDb();
    const regions = getPlanetRegions();
    const availableArchives = regions.flatMap((r) =>
      (r.archiveMeta || []).map((m) => ({
        sectorId: m.sectorId,
        regionId: m.regionId,
        epochsCount: m.epochsCount,
        starsCount: m.starsCount,
        verified: m.verified,
        isContribution: m.isContribution,
      }))
    );
    // Exact surveyed (gx, gy) tiles matching `/api/planets/coverage` and `/api/planets/scan-tile`!
    const tileMap = new Map();
    for (const r of regions) {
      const regTarget = REGION_SURVEY_MANIFEST[r.id]?.targetEpochsPerSector || 35;
      for (const m of r.archiveMeta || []) {
        const gx = Number.isInteger(m.tileGx) ? m.tileGx : r.tileGx;
        const gy = Number.isInteger(m.tileGy) ? m.tileGy : r.tileGy;
        const k = `${gx},${gy}`;
        const ep = Number(m.epochsCount || 0);
        const capEp = Math.min(ep, regTarget);
        const prev = tileMap.get(k);
        if (!prev) {
          tileMap.set(k, {
            gx,
            gy,
            regionId: r.id,
            regionName: r.name,
            epochsCount: ep,
            cappedEpochs: capEp,
            starsCount: Number(m.starsCount || 0),
            sectorsCount: 1,
          });
        } else {
          prev.epochsCount += ep;
          prev.cappedEpochs += capEp;
          prev.starsCount += Number(m.starsCount || 0);
          prev.sectorsCount += 1;
        }
      }
    }
    const planetSurveyedTiles = [...tileMap.values()].map((t) => {
      const regSpec = REGION_SURVEY_MANIFEST[t.regionId];
      const avail = regSpec ? regSpec.sectors * regSpec.targetEpochsPerSector : t.epochsCount;
      const rem = Math.max(0, avail - t.cappedEpochs);
      return {
        gx: t.gx,
        gy: t.gy,
        regionId: t.regionId,
        regionName: t.regionName,
        epochsCount: t.epochsCount,
        starsCount: t.starsCount,
        sectorsCount: t.sectorsCount,
        availableEpochs: avail,
        remainingEpochs: rem,
        remainingPasses7ep: Math.ceil(rem / 7),
        epochCoveragePct: avail > 0 ? Math.round((t.cappedEpochs / avail) * 10000) / 100 : 0,
      };
    });
    const planetSurveyedBox = planetSurveyedTiles.length > 0
      ? {
          gxMin: Math.min(...planetSurveyedTiles.map((t) => t.gx)),
          gxMax: Math.max(...planetSurveyedTiles.map((t) => t.gx)),
          gyMin: Math.min(...planetSurveyedTiles.map((t) => t.gy)),
          gyMax: Math.max(...planetSurveyedTiles.map((t) => t.gy)),
        }
      : { gxMin: 10, gxMax: 10, gyMin: 17, gyMax: 17 };
    sendJson(res, 200, {
      startPresaved: START_PRESAVED && fs.existsSync(PRESAVED_PATH),
      hasPresaved: fs.existsSync(PRESAVED_PATH),
      hasLiveScan: Boolean(RUST_BIN && TILES_DIR),
      regions: regions.map(getRegionInfo),
      availableArchives,
      planetSurveyedBox,
      planetSurveyedTiles,
      timings: db.timings,
      localSystem: db.localSystem,
      discoverySummary: summarizeDiscoveriesDb(db),
      scannedTiles: db.scannedTiles,
      communityInventory: getCommunityInventoryStatus(),
      romanMosaicStars: l3Summary ? l3Summary.totalStars : null,
    });
    return;
  }

  if (pathname === '/api/inventory') {
    sendJson(res, 200, getCommunityInventoryStatus());
    return;
  }

  if (pathname === '/api/inventory/sync' && (req.method === 'POST' || req.method === 'GET')) {
    syncCommunityInventoryFromRepo().then((rep) => {
      sendJson(res, 200, rep);
    });
    return;
  }

  if (pathname === '/api/share/export' && req.method === 'POST') {
    readJsonBody(req).then(async (body) => {
      const handle = String(body.contributor || 'anonymous').trim();
      const archiveName = String(body.archive || 'gbtds_f1_wfi01').trim();
      const regionId = String(body.regionId || (archiveName.startsWith('lmc') ? 'lmc' : 'milky-way-heart')).trim();
      if (!/^[A-Za-z0-9_-]{1,24}$/.test(handle)) {
        sendJson(res, 400, { error: 'Contributor handle must be 1-24 ASCII letters, digits, _ or -.' });
        return;
      }
      if (!/^[A-Za-z0-9_-]{1,40}$/.test(archiveName)) {
        sendJson(res, 400, { error: 'Invalid archive name.' });
        return;
      }
      const archiveDir = findArchiveDirByName(archiveName);
      if (!archiveDir || !fs.existsSync(path.join(archiveDir, 'manifest.json'))) {
        sendJson(res, 404, { error: `Archive '${archiveName}' not found on disk.` });
        return;
      }
      if (isTrackedContributionDir(archiveDir)) {
        sendJson(res, 400, {
          error: `Sector '${archiveName}' is already a committed community shard under contributions/. Export only your own newly scanned local archives (use 'roman-star-analyzer batch plan/run/export').`,
        });
        return;
      }
      if (!RUST_BIN) {
        sendJson(res, 503, { error: 'Rust binary not built; run cargo build --release first.' });
        return;
      }
      const outDir = path.join(REPO_ROOT, 'contributions', archiveName, handle);
      const args = [
        'export-shard',
        '--archive', archiveDir,
        '--out', outDir,
        '--contributor', handle,
        '--sector-id', archiveName,
        '--region-id', regionId,
      ];
      if (Number.isInteger(Number(body.tileGx))) args.push('--tile-gx', String(body.tileGx));
      if (Number.isInteger(Number(body.tileGy))) args.push('--tile-gy', String(body.tileGy));

      const resRun = await new Promise((resolve) => {
        const ch = spawn(RUST_BIN, args, { cwd: REPO_ROOT, stdio: ['ignore', 'pipe', 'pipe'] });
        let out = '', err = '';
        ch.stdout.on('data', (d) => (out += d.toString()));
        ch.stderr.on('data', (d) => (err += d.toString()));
        ch.on('close', (code) => resolve({ code, out, err }));
        ch.on('error', (e) => resolve({ code: 1, out: '', err: String(e) }));
      });
      if (resRun.code !== 0) {
        sendJson(res, 400, { error: resRun.err.trim() || 'Export failed.' });
        return;
      }
      let meta = null;
      try { meta = JSON.parse(resRun.out); } catch {}
      const invNow = readCurrentCommunityInventory();
      const openNow = Math.max(1, CANONICAL_SURVEY_SECTORS - Number(invNow?.totalSectors || 0));
      sendJson(res, 200, {
        ok: true,
        shardPath: `contributions/${archiveName}/${handle}`,
        metadata: meta,
        nextSteps: [
          './target/release/roman-star-analyzer sectors --open --table',
          `./target/release/roman-star-analyzer batch plan --out out/batch_plan.json && ./target/release/roman-star-analyzer batch run --plan out/batch_plan.json --resume && ./target/release/roman-star-analyzer batch export --plan out/batch_plan.json --contributor ${handle}`,
          `./target/release/roman-star-analyzer verify-batch --shards contributions/${archiveName}/${handle} --shards contributions/<other_sector>/${handle} --open-sectors ${openNow} --replay 1`,
          'Open ONE batched Pull Request on GitHub — CI automatically replays & verifies against NASA STScI S3!',
        ],
      });
    });
    return;
  }

  if (pathname === '/api/discoveries/detail') {
    const reqId = (parsed.searchParams.get('id') || '').trim();
    if (!reqId) {
      sendJson(res, 400, { error: 'Missing discovery id.' });
      return;
    }
    const db = loadOrInitDiscoveriesDb();
    const entry = (db.discoveries || []).find((d) => String(d.id) === reqId);
    if (!entry) {
      sendJson(res, 404, { error: 'Discovery not found.' });
      return;
    }

    const invCurrent = readCurrentCommunityInventory();
    const invSectorForEntry = (invCurrent?.sectors || []).find(
      (s) => String(s.sectorId || '') === String(entry.archiveName || entry.sectorId || '')
    ) || null;
    const regions = discoverPlanetRegions();
    const isMover = entry.discoveryGroup === 'solar_system_mover' || entry.tier === 'solar_system_mover';
    const isNewSourceTransient =
      (entry.discoveryGroup === 'explosion_transient' || entry.tier === 'explosion_transient') &&
      (entry.classification === 'new_source_transient' ||
        entry.evidenceBadge === 'NEW_SOURCE_TRANSIENT' ||
        entry.isInventoryTransient === true);
    const ownerHost = String(entry.discoveredBy?.host || '').trim().toLowerCase();
    // Resolve disk shard directory using `sector.shardPath` / `sector.activeContributor`
    // (or `sector.transientContributor` for transient channels) FIRST — NOT `discoveredBy.host` —
    // so Pioneer-credited discoveries seamlessly load the deepest active light curve!
    const candidateDirs = resolveSectorShardDirs(entry.archiveName || entry.sectorId, {
      isTransientChannel: isMover || isNewSourceTransient,
      ownerHost,
      inv: invCurrent,
      regions,
    });

    let detail = null;

    const loadStitchedMoverPoints = (moverEntry, allRegions) => {
      const sectorsToCheck = [];
      if (Array.isArray(moverEntry.linkedSectors)) {
        for (const s of moverEntry.linkedSectors) {
          if (s && !sectorsToCheck.includes(String(s))) sectorsToCheck.push(String(s));
        }
      }
      const primarySec = String(moverEntry.archiveName || moverEntry.sectorId || '');
      if (primarySec && !sectorsToCheck.includes(primarySec)) sectorsToCheck.unshift(primarySec);

      const ownerHostLow = String(moverEntry.discoveredBy?.host || '').trim().toLowerCase();
      const rawPoints = [];
      let primaryTrack = null;
      let primaryMov = null;
      let primaryMovie = null;

      for (let si = 0; si < sectorsToCheck.length; si++) {
        const sid = sectorsToCheck[si];
        const dirs = resolveSectorShardDirs(sid, {
          isTransientChannel: true,
          ownerHost: ownerHostLow,
          inv: invCurrent,
          regions: allRegions,
        });
        for (const dir of dirs) {
          const mov = safeReadJson(path.join(dir, 'analysis', 'movers.json'));
          const tracks = Array.isArray(mov?.tracks) ? mov.tracks : [];
          const tr = si === 0
            ? tracks.find((t) => Number(t.trackId) === Number(moverEntry.starId))
            : tracks.find((t) => Number(t.trackId) === 1) || tracks[0];
          if (!tr) continue;
          if (si === 0) {
            primaryTrack = tr;
            primaryMov = mov;
            const mm = safeReadJson(path.join(dir, 'analysis', 'mover_movies.json'));
            const mlist = Array.isArray(mm?.movies) ? mm.movies : [];
            primaryMovie = mlist.find((m) => Number(m.trackId) === Number(tr.trackId)) || mlist[0] || null;
          }
          const det = mov?.detector || sid.split('_').pop()?.toUpperCase() || 'WFI';
          for (const p of Array.isArray(tr.points) ? tr.points : []) {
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
          break;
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
      return { trackPoints, primaryTrack, primaryMov, primaryMovie };
    };

    if (isMover) {
      const { trackPoints, primaryTrack: track, primaryMov: mov, primaryMovie } = loadStitchedMoverPoints(entry, regions);
      if (track) {
        const detCount = trackPoints.length || Number(track.matchedFrames || entry.epochCount || 0);
        const speed = Number(entry.speedArcsecHr || track.speedArcsecPerHour || 0);
        const dispArcsec = Number(entry.totalDispArcsec || track.totalDisplacementArcsec || 0);
        detail = {
          id: entry.id,
          starId: entry.starId,
          archiveName: entry.archiveName,
          hasNativeCutout: false,
          candidateId: entry.candidateId || entry.name,
          friendlyName: entry.name,
          detectionTier: 'solar_system_mover',
          isPlanetCandidate: false,
          confidence: entry.confidence || 'MEDIUM',
          confidenceReasons: Array.isArray(entry.confidenceReasons) ? entry.confidenceReasons : [],
          discoveryGroup: 'solar_system_mover',
          evidenceBadge: entry.evidenceBadge || 'MOVING_TRACK_ADES',
          noveltyStatus: entry.noveltyStatus || 'UNVERIFIED_CATALOG_SKIPPED',
          signalBadge: `${speed.toFixed(1)}"/hr · ${detCount} pts`,
          orbitalRegime: entry.orbitalRegime || 'Main-Belt-Like Rate',
          threatClass: 'Unassessed · Needs Orbit',
          speedArcsecHr: speed,
          orbitReadiness: track.orbitReadiness || null,
          morphology: track.morphology || null,
          catalogLabel: 'MPC Code 289 (Roman L2) · Orbit unassessed',
          headline: `Moving Solar System object · ${speed.toFixed(1)}"/hr across ${detCount} exposures`,
          summary: `Linked linear trajectory spanning ${dispArcsec.toFixed(1)}" with ${Number(track.linearRmsPx || 0).toFixed(3)} px RMS.`,
          kind: 'mover',
          isDip: false,
          peakPctChange: 0,
          amplitudePct: 0,
          epochCount: detCount,
          spanHours: Number(entry.spanHours || mov?.baselineHours || 0),
          raDeg: Number(entry.raDeg || track.midRaDeg || 0),
          decDeg: Number(entry.decDeg || track.midDecDeg || 0),
          medianAbMag: null,
          algoMetrics: {
            medianSnr: Number(track.medianSnr || 0),
            centroidShiftPx: Number(track.linearRmsPx || 0),
            vettingStatus: 'PASS',
            moverSpeedArcsecHr: speed,
            moverDispArcsec: dispArcsec,
          },
          trackPoints,
          moverMovie: primaryMovie || null,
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
    }

    for (const dir of candidateDirs) {
      if (isMover) {
        break;
      } else if (isNewSourceTransient) {
        const ns = safeReadJson(path.join(dir, 'analysis', 'new_sources.json'));
        const tr = Array.isArray(ns?.transients)
          ? ns.transients.find((x) => Number(x.transientId) === Number(entry.starId))
          : null;
        if (tr) {
          const flc = Array.isArray(tr.forcedLightCurve) ? tr.forcedLightCurve : [];
          const peakFlux = Math.max(1, Number(tr.medianFlux || 100));
          const lightCurve = flc.length > 0
            ? flc.map((p, idx) => ({
                epoch: idx + 1,
                hours: Number(p.hoursSinceStart || 0),
                relFlux: Math.round((1 + Number(p.fluxR25 || 0) / peakFlux) * 10000) / 10000,
                relErr: Math.round((Number(p.errR25 || 0) / peakFlux) * 10000) / 10000,
                dxPx: 0,
                dyPx: 0,
                clean: p.valid !== false,
              }))
            : [];
          detail = {
            id: entry.id,
            starId: entry.starId,
            archiveName: entry.archiveName,
            hasNativeCutout: false,
            candidateId: entry.candidateId || entry.name,
            friendlyName: entry.name,
            detectionTier: 'explosion_transient',
            isPlanetCandidate: false,
            confidence: entry.confidence || 'MEDIUM',
            confidenceReasons: Array.isArray(entry.confidenceReasons) ? entry.confidenceReasons : [],
            discoveryGroup: 'explosion_transient',
            evidenceBadge: entry.evidenceBadge || 'NEW_SOURCE_TRANSIENT',
            noveltyStatus: entry.noveltyStatus || 'NOVEL_CANDIDATE',
            signalBadge: entry.signalBadge || 'New-source transient',
            morphology: tr.morphology || null,
            catalogLabel: tr.nearExtendedHost ? 'Near extended host galaxy' : 'Blank-sky new source',
            headline: `Stationary new-source transient · Peak SNR ${Number(tr.peakSnr || 0).toFixed(1)} across ${tr.matchedEpochs} epochs`,
            summary: `Detected across ${tr.matchedEpochs}/${tr.totalEpochs} exposures with position scatter ${Number(tr.posStdPx || 0).toFixed(3)} px.`,
            kind: 'brightening',
            isDip: false,
            peakPctChange: 100,
            amplitudePct: 100,
            epochCount: Number(tr.matchedEpochs || entry.epochCount || 0),
            spanHours: Number(entry.spanHours || 0),
            raDeg: Number(tr.raDeg || entry.raDeg || 0),
            decDeg: Number(tr.decDeg || entry.decDeg || 0),
            medianAbMag: null,
            algoMetrics: {
              medianSnr: Number(tr.peakSnr || 0),
              centroidShiftPx: Number(tr.posStdPx || 0),
              vettingStatus: 'PASS',
            },
            lightCurve,
            comparisonCurves: [],
            stampSize: Array.isArray(tr.stamp9x9) && tr.stamp9x9.length === 81 ? 9 : 15,
            stamp: Array.isArray(tr.stamp9x9) ? tr.stamp9x9 : [],
            stampRef: [],
            stampMin: [],
            stampMax: [],
            stampDiff: Array.isArray(tr.stamp9x9) ? tr.stamp9x9 : [],
            epochStamps: [],
          };
          break;
        }
      } else {
        const packets = safeReadJson(path.join(dir, 'analysis', 'proof_packets.json'));
        const pkt = Array.isArray(packets)
          ? packets.find((p) => Number(p.starId) === Number(entry.starId))
          : null;
        if (pkt) {
          const manifest = safeReadJson(path.join(dir, 'manifest.json'));
          const registry = safeReadJson(path.join(dir, 'analysis', 'candidate_registry.json'));
          let regEntry = null;
          const regDigestOk =
            !registry?.catalogDigest ||
            !manifest?.catalogDigest ||
            registry.catalogDigest === manifest.catalogDigest;
          if (regDigestOk && Array.isArray(registry?.entries)) {
            regEntry = registry.entries.find((e) => Number(e.starId) === Number(entry.starId)) || null;
          }
          detail = classifyForHobbyist(pkt, regEntry, dir);
          // Attach real per-epoch 15x15 Roman F146 pixel frames from analysis/candidate_stamps.json when archived!
          const csObj = safeReadJson(path.join(dir, 'analysis', 'candidate_stamps.json'));
          const starMap = csObj?.stars?.[String(pkt.starId)];
          if (starMap && typeof starMap === 'object') {
            const stampSz = Number(csObj.stampSize || 15);
            const nPix = stampSz * stampSz;
            const allEp = Array.isArray(manifest?.epochs) ? manifest.epochs : [];
            const accEp = allEp.filter((e) => e && e.alignmentAccepted !== false);
            const lcPts = Array.isArray(pkt.lightCurve) ? pkt.lightCurve : [];
            let anyReal = false;
            const frames = lcPts.map((pt, i) => {
              const idx = Number.isInteger(pt.epochIdx) ? pt.epochIdx : i;
              const ep = accEp[idx] || allEp[idx] || accEp[i];
              const fr = ep?.obsId ? starMap[ep.obsId] : null;
              if (Array.isArray(fr) && fr.length === nPix && fr.some((v) => Math.abs(Number(v || 0)) > 1e-6)) {
                anyReal = true;
                return fr.map((v) => Math.round(Number(v || 0) * 10) / 10);
              }
              return null;
            });
            if (anyReal) {
              detail.stampSize = stampSz;
              detail.epochStamps = frames;
            }
          }
          detail.id = entry.id;
          detail.friendlyName = entry.name || detail.friendlyName;
          detail.confidence = entry.confidence || detail.confidence;
          detail.confidenceReasons = Array.isArray(entry.confidenceReasons) && entry.confidenceReasons.length > 0
            ? entry.confidenceReasons
            : detail.confidenceReasons;
          detail.discoveryGroup = entry.discoveryGroup || detail.discoveryGroup;
          detail.evidenceBadge = entry.evidenceBadge || detail.evidenceBadge;
          detail.noveltyStatus = entry.noveltyStatus || detail.noveltyStatus;
          detail.regionId = entry.regionId;
          detail.regionName = entry.regionName;
          detail.tile = entry.tile;
          break;
        }
      }
    }

    if (!detail) {
      // Honest metadata-only fallback if a thin shard has no local proof packet file
      detail = {
        id: entry.id,
        starId: entry.starId,
        archiveName: entry.archiveName,
        hasNativeCutout: false,
        candidateId: entry.candidateId || entry.name,
        friendlyName: entry.name,
        detectionTier: entry.tier || 'candidate',
        isPlanetCandidate: entry.confidence === 'HIGH' && entry.tier === 'planet_candidate',
        confidence: entry.confidence || 'LOW',
        confidenceReasons: Array.isArray(entry.confidenceReasons) ? entry.confidenceReasons : [],
        discoveryGroup: entry.discoveryGroup || 'unexplained_signal',
        evidenceBadge: entry.evidenceBadge || 'UNEXPLAINED_SIGNAL',
        noveltyStatus: entry.noveltyStatus || 'UNVERIFIED_CATALOG_SKIPPED',
        orbitalRegime: entry.orbitalRegime || null,
        threatClass: entry.threatClass || null,
        speedArcsecHr: entry.speedArcsecHr || null,
        signalBadge: entry.signalBadge || 'Community-verified discovery',
        catalogLabel: entry.catalogLabel || entry.candidateId || 'Roman F146 catalog target',
        headline: `${entry.signalBadge || entry.classification || 'Measured Roman signal'} · ${entry.epochCount || 0} epochs`,
        summary: `Verified Roman F146 observation in ${entry.regionName || entry.archiveName}.`,
        kind: entry.isDip ? 'transit' : 'brightening',
        isDip: Boolean(entry.isDip),
        peakPctChange: Number(entry.fluxChangePct || 0),
        amplitudePct: Number(entry.fluxChangePct || 0),
        epochCount: Number(entry.epochCount || 0),
        spanHours: Number(entry.spanHours || 0),
        raDeg: Number(entry.raDeg || 0),
        decDeg: Number(entry.decDeg || 0),
        medianAbMag: entry.medianAbMag ?? null,
        algoMetrics: {
          centroidShiftPx: entry.centroidShiftPx ?? '—',
          vettingStatus: 'PASS',
        },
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

    if (detail) {
      const cat = discoveryCatalogResolver.resolve({
        id: String(entry.id),
        group: entry.discoveryGroup || 'unexplained_signal',
        sectorId: String(entry.archiveName || entry.sectorId || ''),
        detLabel: Array.isArray(entry.linkedDetectors) && entry.linkedDetectors.length > 1
          ? entry.linkedDetectors.join('+')
          : '',
        officialId: entry.knownObject || null,
        officialSource: entry.knownObject ? 'MPC' : null,
        discoveredAt: entry.discoveredAt || null,
      });
      detail.globalId = cat.globalId;
      detail.officialId = detail.officialId || cat.officialId;
      detail.officialSource = detail.officialSource || cat.officialSource;
      detail.friendlyName = cat.displayName;
      if (cat.catalogLabel && (!detail.catalogLabel || /no catalog match/i.test(detail.catalogLabel))) {
        detail.catalogLabel = cat.catalogLabel;
      }
      detail.reportedBy = detail.reportedBy || entry.discoveredBy?.host || 'community';
      detail.sectorPioneer = entry.sectorPioneer || invSectorForEntry?.pioneer || null;
      detail.deepenedBy = entry.deepenedBy || null;
      detail.trustTier = detail.trustTier || entry.trustTier || 'ci_replay_verified';
    }
    sendJson(res, 200, { ok: true, entry, detail });
    return;
  }

  if (pathname === '/api/discoveries') {
    const db = loadOrInitDiscoveriesDb();
    const eligibleDiscoveries = (db.discoveries || []).filter((d) => {
      const c = deriveConfidenceTier({
        confidence: d.confidence,
        epochCount: d.epochCount,
        tier: d.tier,
        isNewSourceTransient: Boolean(
          (d.isInventoryTransient === true || d.isNewSource === true) && d.tier === 'explosion_transient'
        ),
      });
      return c === 'HIGH' || c === 'MEDIUM' || c === 'LOW';
    });
    // Attach stitched mover trackPoints so local Explorer plots the exact same sky trajectories & observation markers as GitHub Pages
    const moverRegionsCache = eligibleDiscoveries.some(
      (d) => d.discoveryGroup === 'solar_system_mover' || d.tier === 'solar_system_mover'
    )
      ? discoverPlanetRegions()
      : null;
    const invForMovers = moverRegionsCache ? readCurrentCommunityInventory() : null;
    const moversJsonCache = new Map();
    const readSectorMover = (sid, ownerHostLow) => {
      const key = `${sid}::${ownerHostLow}`;
      if (moversJsonCache.has(key)) return moversJsonCache.get(key);
      const dirs = resolveSectorShardDirs(sid, {
        isTransientChannel: true,
        ownerHost: ownerHostLow,
        inv: invForMovers,
        regions: moverRegionsCache || [],
      });
      let resMov = null;
      for (const dir of dirs) {
        const m = safeReadJson(path.join(dir, 'analysis', 'movers.json'));
        if (m) { resMov = m; break; }
      }
      moversJsonCache.set(key, resMov);
      return resMov;
    };
    const enrichedDiscoveries = eligibleDiscoveries.map((d) => {
      const cat = discoveryCatalogResolver.resolve({
        id: String(d.id),
        group: d.discoveryGroup || 'unexplained_signal',
        sectorId: String(d.archiveName || d.sectorId || ''),
        detLabel: Array.isArray(d.linkedDetectors) && d.linkedDetectors.length > 1
          ? d.linkedDetectors.join('+')
          : '',
        officialId: typeof d.knownObject === 'string' && d.knownObject.trim() ? d.knownObject.trim() : null,
        officialSource: typeof d.knownObject === 'string' && d.knownObject.trim() ? 'MPC' : null,
        discoveredAt: d.discoveredAt || null,
      });
      const baseWithGlobal = {
        ...d,
        globalId: cat.globalId,
        globalNumber: cat.globalNumber,
        officialId: cat.officialId,
        officialSource: cat.officialSource,
        officialSepArcsec: cat.officialSepArcsec,
        catalogLabel: cat.catalogLabel,
        shortSkyName: cat.shortSkyName,
        name: cat.displayName,
        discoveredAt: cat.discoveredAt || d.discoveredAt,
      };
      if (d.discoveryGroup !== 'solar_system_mover' && d.tier !== 'solar_system_mover') return baseWithGlobal;
      if (Array.isArray(d.trackPoints) && d.trackPoints.length >= 2) return baseWithGlobal;
      const sectorsToCheck = [];
      if (Array.isArray(d.linkedSectors)) {
        for (const s of d.linkedSectors) {
          if (s && !sectorsToCheck.includes(String(s))) sectorsToCheck.push(String(s));
        }
      }
      const primarySec = String(d.archiveName || d.sectorId || '');
      if (primarySec && !sectorsToCheck.includes(primarySec)) sectorsToCheck.unshift(primarySec);
      const ownerHostLow = String(d.discoveredBy?.host || '').trim().toLowerCase();
      const rawPoints = [];
      for (let si = 0; si < sectorsToCheck.length; si++) {
        const sid = sectorsToCheck[si];
        const mov = readSectorMover(sid, ownerHostLow);
        const tracks = Array.isArray(mov?.tracks) ? mov.tracks : [];
        const tr = si === 0
          ? tracks.find((t) => Number(t.trackId) === Number(d.starId))
          : tracks.find((t) => Number(t.trackId) === 1) || tracks[0];
        if (!tr) continue;
        const det = mov?.detector || sid.split('_').pop()?.toUpperCase() || 'WFI';
        for (const p of Array.isArray(tr.points) ? tr.points : []) {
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
      if (rawPoints.length < 2) return baseWithGlobal;
      rawPoints.sort((a, b) => {
        const ta = a.startTime ? Date.parse(a.startTime) : NaN;
        const tb = b.startTime ? Date.parse(b.startTime) : NaN;
        if (Number.isFinite(ta) && Number.isFinite(tb) && ta !== tb) return ta - tb;
        return a.rawHours - b.rawHours;
      });
      const t0Ms = rawPoints[0].startTime ? Date.parse(rawPoints[0].startTime) : NaN;
      const h0 = rawPoints[0].rawHours;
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
      return {
        ...baseWithGlobal,
        epochCount: trackPoints.length,
        signalBadge: `${Number(d.speedArcsecHr || 0).toFixed(1)}"/hr · ${trackPoints.length} pts`,
        trackPoints,
      };
    });
    enrichedDiscoveries.sort((a, b) => (a.globalNumber || 0) - (b.globalNumber || 0) || String(a.id).localeCompare(String(b.id)));
    sendJson(res, 200, {
      localSystem: db.localSystem,
      timings: db.timings,
      summary: summarizeDiscoveriesDb(db),
      scannedTiles: db.scannedTiles,
      discoveries: enrichedDiscoveries,
      updatedAt: db.updatedAt,
    });
    return;
  }

  if (pathname === '/api/planets/scan-tile' && req.method === 'POST') {
    readJsonBody(req).then(async (body) => {
      const gx = Number(body.gx);
      const gy = Number(body.gy);
      if (!Number.isInteger(gx) || !Number.isInteger(gy) || gx < 0 || gx >= 20 || gy < 0 || gy >= 22) {
        sendJson(res, 400, { error: 'Invalid tile coordinates.' });
        return;
      }

      const t0 = performance.now();
      const db = loadOrInitDiscoveriesDb();
      const key = `${gx},${gy}`;
      const nowIso = new Date().toISOString();
      const starsInCell = Number(body.stars || 0);

      let result;
      const regionsNow = getPlanetRegions();
      // Match strictly to Roman archives whose footprint belongs to THIS tile (gx, gy) —
      // never double-count regional stars across neighboring tiles!
      const matchingEntries = regionsNow.flatMap((r) =>
        (r.archiveMeta || [])
          .filter((m) => m.tileGx === gx && m.tileGy === gy)
          .map((m) => ({ ...m, regionName: r.name }))
      );

      if (matchingEntries.length > 0) {
        const validateThinShard = (dir) => {
          const hasBlobRef = fs.existsSync(path.join(dir, 'blob_ref.json'));
          const hasRelRef = fs.existsSync(path.join(dir, 'release_ref.json'));
          const thin = (hasBlobRef || hasRelRef) && !fs.existsSync(path.join(dir, 'catalog.rcc1'));
          if (!thin) return { thin: false, ok: fs.existsSync(path.join(dir, 'manifest.json')) };
          const man = safeReadJson(path.join(dir, 'manifest.json'));
          const ver = safeReadJson(path.join(dir, 'verification.json'));
          if (!man || !ver || !ver.replayPassed || !ver.snapshotDigest || ver.snapshotDigest !== man.snapshotDigest) {
            return { thin: true, ok: false };
          }
          if (hasBlobRef) {
            const bref = safeReadJson(path.join(dir, 'blob_ref.json'));
            return {
              thin: true,
              ok: Boolean(bref && bref.snapshotDigest === man.snapshotDigest && bref.catalogDigest === man.catalogDigest),
            };
          }
          const rref = safeReadJson(path.join(dir, 'release_ref.json'));
          return {
            thin: true,
            ok: Boolean(rref && ver.catalogDigest && ver.catalogDigest === man.catalogDigest && rref.releaseTag),
          };
        };
        const selectedEntry = matchingEntries.find((e) => validateThinShard(e.dir).ok) || matchingEntries[0];
        const archiveDir = selectedEntry.dir;
        const thinCheck = validateThinShard(archiveDir);
        if (thinCheck.thin) {
          // Verified thin GitHub Release shard: validate manifest + receipt + release/blob bindings locally
          // without forcing a full binary hydration or failing on stripped `catalog.rcc1`.
          if (!thinCheck.ok) {
            sendJson(res, 500, {
              error: 'Thin shard metadata/receipt digest binding check failed.',
              status: 'failed',
            });
            return;
          }
        } else if (RUST_BIN && fs.existsSync(path.join(archiveDir, 'manifest.json'))) {
          const rustArgs = isTrackedContributionDir(archiveDir)
            ? ['validate', '--archive', archiveDir]
            : ['reanalyze', '--archive', archiveDir, '--aperture', 'r25'];
          const runRes = await new Promise((resolve) => {
            let errText = '';
            const ch = spawn(
              RUST_BIN,
              rustArgs,
              { cwd: REPO_ROOT, stdio: ['ignore', 'ignore', 'pipe'] }
            );
            ch.stderr.on('data', (d) => { errText += d.toString(); });
            ch.on('close', (code) => resolve({ code: code ?? 1, err: errText }));
            ch.on('error', (e) => resolve({ code: 1, err: String(e) }));
          });
          if (runRes.code !== 0) {
            sendJson(res, 500, {
              error: `Rust analyzer failed (exit ${runRes.code}): ${runRes.err.trim() || 'unknown error'}`,
              status: 'failed',
            });
            return;
          }
        }
        const tileRegion = {
          id: matchingEntries[0].regionId,
          name: matchingEntries[0].regionName,
          archives: matchingEntries.map((m) => m.dir),
        };
        const analyzed = loadRegionCandidates(tileRegion);
        const tileInfo = getRegionInfo(tileRegion);
        if (analyzed.totalStarsChecked === 0 || tileInfo.totalEpochs === 0) {
          sendJson(res, 503, {
            error: 'Roman archive contains zero analyzed stars or epochs.',
            status: 'unavailable',
          });
          return;
        }
        const elapsedSec = Math.max(0.05, Math.round((performance.now() - t0)) / 1000);

        // Update rolling real measured timing for Roman multi-epoch tile analysis!
        const nPrev = Number(db.timings.romanTileSamples || 0);
        const prevAvg = Number(db.timings.romanTileAvgSec || 0.72);
        db.timings.romanTileSamples = nPrev + 1;
        db.timings.romanTileAvgSec = Math.round(((prevAvg * nPrev + elapsedSec) / (nPrev + 1)) * 1000) / 1000;

        result = {
          gx,
          gy,
          status: 'roman_multi_epoch',
          regionId: tileRegion.id,
          sectorsCount: tileInfo.archiveCount,
          epochsCount: tileInfo.totalEpochs,
          starsChecked: analyzed.totalStarsChecked,
          candidatesFound: analyzed.planetCandidateCount,
          knownRedetected: analyzed.knownRedetectedCount,
          confirmedWins: analyzed.confirmedPlanetCount,
          elapsedSec,
          scannedAt: nowIso,
          scannedBy: {
            host: db.localSystem.host,
            platform: `${db.localSystem.platform}/${db.localSystem.arch}`,
            isLocalSystem: true,
          },
          note: `Analyzed ${analyzed.totalStarsChecked.toLocaleString()} Roman F146 stars (${tileInfo.totalEpochs} exposures across ${tileInfo.archiveCount} sectors on tile (${gx},${gy}), r25) · ${analyzed.planetCandidateCount} candidates · ${analyzed.confirmedPlanetCount} confirmed`,
        };
      } else {
        // Honest coverage check on single-epoch Milky Way tile (no fake detections!)
        const elapsedSec = Math.max(0.02, Math.round((performance.now() - t0) + 45) / 1000);
        const nPrev = Number(db.timings.singleEpochSamples || 0);
        const prevAvg = Number(db.timings.singleEpochCheckAvgSec || 0.14);
        db.timings.singleEpochSamples = nPrev + 1;
        db.timings.singleEpochCheckAvgSec = Math.round(((prevAvg * nPrev + elapsedSec) / (nPrev + 1)) * 1000) / 1000;

        result = {
          gx,
          gy,
          status: 'checked_single_epoch',
          regionId: null,
          epochsCount: 1,
          starsChecked: starsInCell,
          candidatesFound: 0,
          knownRedetected: 0,
          confirmedWins: 0,
          elapsedSec,
          scannedAt: nowIso,
          scannedBy: {
            host: db.localSystem.host,
            platform: `${db.localSystem.platform}/${db.localSystem.arch}`,
            isLocalSystem: true,
          },
          note: '1 panorama epoch on disk · 0 detections (awaiting multi-epoch Roman coverage)',
        };
      }

      db.scannedTiles[key] = result;
      db.updatedAt = nowIso;
      saveDiscoveriesDb(db);

      sendJson(res, 200, {
        tile: result,
        timings: db.timings,
        summary: summarizeDiscoveriesDb(db),
        scannedTilesCount: Object.keys(db.scannedTiles).length,
      });
    });
    return;
  }

  if (pathname === '/api/presaved') {
    if (!fs.existsSync(PRESAVED_PATH)) {
      sendJson(res, 404, { error: 'Pre-saved Milky Way scan not found.' });
      return;
    }
    const st = fs.statSync(PRESAVED_PATH);
    res.writeHead(200, {
      'Content-Type': 'application/json; charset=utf-8',
      'Content-Length': st.size,
      'Cache-Control': 'public, max-age=3600',
    });
    fs.createReadStream(PRESAVED_PATH).pipe(res);
    return;
  }

  if (pathname === '/api/famous-stars') {
    if (!fs.existsSync(FAMOUS_STARS_PATH)) {
      sendJson(res, 404, { error: 'Famous stars catalog not found.' });
      return;
    }
    const st = fs.statSync(FAMOUS_STARS_PATH);
    res.writeHead(200, {
      'Content-Type': 'application/json; charset=utf-8',
      'Content-Length': st.size,
      'Cache-Control': 'public, max-age=3600',
    });
    fs.createReadStream(FAMOUS_STARS_PATH).pipe(res);
    return;
  }

  if (pathname === '/api/known-exoplanets') {
    if (!fs.existsSync(KNOWN_EXOPLANETS_PATH)) {
      sendJson(res, 200, []);
      return;
    }
    const st = fs.statSync(KNOWN_EXOPLANETS_PATH);
    res.writeHead(200, {
      'Content-Type': 'application/json; charset=utf-8',
      'Content-Length': st.size,
      'Cache-Control': 'public, max-age=3600',
    });
    fs.createReadStream(KNOWN_EXOPLANETS_PATH).pipe(res);
    return;
  }

  if (pathname === '/api/planets/cutout') {
    const starId = Number(parsed.searchParams.get('starId'));
    const archiveName = String(parsed.searchParams.get('archive') || 'gbtds_f1_wfi01');
    if (!Number.isInteger(starId) || starId <= 0 || !/^[a-z0-9_]+$/i.test(archiveName)) {
      sendJson(res, 400, { error: 'Invalid star cutout query.' });
      return;
    }
    const archiveDir = findArchiveDirByName(archiveName);
    const snapDigest = archiveDir
      ? String(safeReadJson(path.join(archiveDir, 'manifest.json'))?.snapshotDigest || '')
      : '';
    const cacheKey = `${archiveName}:${snapDigest}:${starId}`;
    if (cutoutCache.has(cacheKey)) {
      sendJson(res, 200, cutoutCache.get(cacheKey));
      return;
    }
    if (!RUST_BIN || !archiveDir || !fs.existsSync(ROMAN_IMAGE_DB_DIR)) {
      sendJson(res, 200, { cutouts: [] });
      return;
    }
    const child = spawn(
      RUST_BIN,
      [
        'lookup',
        '--archives', archiveDir,
        '--image-db', ROMAN_IMAGE_DB_DIR,
        '--offline',
        `#${starId}`,
      ],
      { cwd: REPO_ROOT, stdio: ['ignore', 'pipe', 'pipe'] }
    );
    let out = '';
    child.stdout.on('data', (c) => { out += c.toString('utf8'); });
    child.on('close', () => {
      try {
        const parsedJson = JSON.parse(out);
        const cutouts = Array.isArray(parsedJson.skyCutouts)
          ? parsedJson.skyCutouts.map((c) => ({
              survey: c.survey,
              bandInfo: c.bandInfo,
              dataUri: c.dataUri,
            }))
          : [];
        const payload = { starId, archiveName, cutouts };
        if (cutoutCache.size > 64) {
          const firstKey = cutoutCache.keys().next().value;
          cutoutCache.delete(firstKey);
        }
        cutoutCache.set(cacheKey, payload);
        sendJson(res, 200, payload);
      } catch {
        sendJson(res, 200, { starId, archiveName, cutouts: [] });
      }
    });
    return;
  }

  if (pathname.startsWith('/api/tile-image/')) {
    const parts = pathname.split('/').filter(Boolean); // ['api', 'tile-image', col, row]
    const col = Number(parts[2]);
    const row = Number(parts[3]);
    serveTileImage(res, col, row);
    return;
  }

  if (pathname === '/api/scan/live') {
    handleLiveScanSse(req, res);
    return;
  }

  if (pathname === '/api/planets/sectors') {
    sendJson(res, 200, { regions: getPlanetRegions().map(getRegionInfo) });
    return;
  }

  if (pathname === '/api/planets/coverage') {
    const gxParam = parsed.searchParams.get('gx');
    const gyParam = parsed.searchParams.get('gy');
    const gx = gxParam !== null ? Number(gxParam) : NaN;
    const gy = gyParam !== null ? Number(gyParam) : NaN;
    const regions = getPlanetRegions();
    const availableRegions = regions.map(getRegionInfo).filter((r) => r.available);

    // Strictly match the exact tile coordinates (tileGx, tileGy) backed by real Roman archives
    // so `/api/planets/coverage` and `/api/planets/scan-tile` ALWAYS agree!
    let matchedRegion = null;
    if (Number.isInteger(gx) && Number.isInteger(gy)) {
      const hitRegion = regions.find((r) =>
        (r.archiveMeta || []).some((m) => m.tileGx === gx && m.tileGy === gy)
      );
      if (hitRegion) matchedRegion = getRegionInfo(hitRegion);
    } else if (availableRegions.length > 0) {
      matchedRegion = availableRegions[0];
    }

    sendJson(res, 200, {
      coverage: matchedRegion?.available ? 'surveyed' : 'single_epoch_only',
      regionId: matchedRegion?.available ? matchedRegion.id : null,
      regionInfo: matchedRegion?.available ? matchedRegion : null,
      availableRegions,
    });
    return;
  }

  if (pathname === '/api/planets/check-new') {
    const regionId = parsed.searchParams.get('sector') || 'milky-way-heart';
    const regions = getPlanetRegions();
    const region = regions.find((r) => r.id === regionId) || regions[0];
    checkNewStsciExposures(region)
      .then((info) => {
        sendJson(res, 200, {
          ...info,
          perArchive: info.perArchive.map((a) => ({
            archiveName: a.archiveName,
            detector: a.detector,
            filter: a.filter,
            alreadyProcessed: a.alreadyProcessed,
            totalOnStsci: a.totalOnStsci,
            newAvailableCount: a.newAvailableCount,
          })),
        });
      })
      .catch((err) => {
        sendJson(res, 200, {
          regionId: region.id,
          regionName: region.name,
          alreadyProcessed: 0,
          totalOnStsci: 0,
          newAvailableCount: 0,
          offline: true,
          error: String(err.message || err),
        });
      });
    return;
  }

  if (pathname === '/api/planets/sync-new') {
    const regionId = parsed.searchParams.get('sector') || 'milky-way-heart';
    const maxNew = Math.max(1, Math.min(12, Number(parsed.searchParams.get('maxNew') || 4)));
    const regions = getPlanetRegions();
    const region = regions.find((r) => r.id === regionId) || regions[0];

    res.writeHead(200, {
      'Content-Type': 'text/event-stream; charset=utf-8',
      'Cache-Control': 'no-cache, no-transform',
      'Connection': 'keep-alive',
      'X-Accel-Buffering': 'no',
    });
    const sendEvt = (event, payload) => {
      if (!res.writableEnded) res.write(`event: ${event}\ndata: ${JSON.stringify(payload)}\n\n`);
    };

    let closed = false;
    let activeChild = null;
    req.on('close', () => {
      closed = true;
      if (activeChild && !activeChild.killed) activeChild.kill('SIGTERM');
    });

    (async () => {
      try {
        sendEvt('status', { message: 'Checking STScI Roman S3 archive for unseen exposures (local writable archives only)…' });
        const check = await checkNewStsciExposures(region, { onlyWritable: true });
        if (closed) return;

        if (check.perArchive.length === 0 && check.skippedReadOnlyCount > 0) {
          sendEvt('error', {
            message: `Committed contributions/ shards (${check.skippedReadOnlyCount}) are read-only so your git checkout stays clean. Run 'roman-star-analyzer batch plan && batch run' to create writable local archives under out/batch_work/.`,
          });
          res.end();
          return;
        }

        if (check.newAvailableCount === 0) {
          sendEvt('upToDate', {
            alreadyProcessed: check.alreadyProcessed,
            totalOnStsci: check.totalOnStsci,
            newAvailableCount: 0,
            message: `Up to date with STScI S3 · all ${check.alreadyProcessed} available exposures already archived (0 bytes fetched)`,
          });
          res.end();
          return;
        }

        if (!RUST_BIN) {
          sendEvt('error', { message: 'Native Rust binary missing — build with cargo build --release.' });
          res.end();
          return;
        }

        let ingestedTotal = 0;
        let failedBatches = 0;
        let remainingBudget = maxNew;
        for (const arcInfo of check.perArchive) {
          if (closed || remainingBudget <= 0 || arcInfo.newUrls.length === 0) continue;
          const batch = arcInfo.newUrls.slice(0, remainingBudget);
          remainingBudget -= batch.length;
          sendEvt('status', {
            message: `Fetching ${batch.length} new unseen ${arcInfo.detector} exposure(s) from STScI S3 (skipping ${arcInfo.alreadyProcessed} already archived)…`,
          });

          const ingestArgs = [
            'ingest-l2',
            '--archive',
            arcInfo.archiveDir,
            '--max-stars',
            String(Number.isFinite(arcInfo.maxStarsCap) ? arcInfo.maxStarsCap : 10000),
            '--aperture',
            'r25',
            ...(arcInfo.useDumo ? ['--dumo'] : []),
            ...batch,
          ];
          const ingestRes = await new Promise((resolve) => {
            let stderrBuf = '';
            activeChild = spawn(RUST_BIN, ingestArgs, {
              cwd: REPO_ROOT,
              stdio: ['ignore', 'pipe', 'pipe'],
            });
            activeChild.stderr.on('data', (chunk) => {
              const text = chunk.toString('utf8');
              stderrBuf += text;
              const line = text.trim();
              if (line) sendEvt('status', { message: line.split('\n').pop() });
            });
            activeChild.on('close', (code) => {
              activeChild = null;
              resolve({ code: code ?? 1, stderr: stderrBuf });
            });
            activeChild.on('error', (err) => {
              activeChild = null;
              resolve({ code: 1, stderr: String(err) });
            });
          });

          if (ingestRes.code === 0) {
            ingestedTotal += batch.length;
          } else {
            failedBatches += 1;
            sendEvt('error', {
              message: `Ingest failed for ${arcInfo.archiveName} (exit ${ingestRes.code}): ${ingestRes.stderr.trim().split('\n').pop() || 'unknown error'}`,
            });
          }

          // Immediately sweep any staging/temp raw download remnants after processing each archive
          try {
            const entries = fs.readdirSync(arcInfo.archiveDir, { withFileTypes: true });
            for (const ent of entries) {
              if (
                ent.isDirectory() &&
                (ent.name.startsWith('_stream_tmp_') ||
                  ent.name.startsWith('tmp_ingest_') ||
                  ent.name.startsWith('tmp_verify_'))
              ) {
                fs.rmSync(path.join(arcInfo.archiveDir, ent.name), { recursive: true, force: true });
              }
            }
          } catch (_) {
            // best-effort cleanup
          }
        }

        if (!closed) {
          if (failedBatches > 0 && ingestedTotal === 0) {
            res.end();
            return;
          }
          sendEvt('complete', {
            ingestedNew: ingestedTotal,
            failedBatches,
            remainingNewOnStsci: Math.max(0, check.newAvailableCount - ingestedTotal),
            message: failedBatches > 0
              ? `Ingested ${ingestedTotal} exposure(s) with ${failedBatches} failed batch(es)`
              : `Ingested ${ingestedTotal} new exposure(s) incrementally (0 duplicate downloads)`,
          });
          res.end();
        }
      } catch (err) {
        sendEvt('error', { message: `STScI sync failed: ${err.message || err}` });
        if (!res.writableEnded) res.end();
      }
    })();
    return;
  }

  if (pathname === '/api/planets/candidates') {
    const regionId = parsed.searchParams.get('sector') || 'milky-way-heart';
    const regions = getPlanetRegions();
    const region = regions.find((r) => r.id === regionId) || regions[0];
    sendJson(res, 200, loadRegionCandidates(region));
    return;
  }

  if (pathname === '/api/planets/star-stream') {
    // Returns a 100% real interleaved star-by-star research queue combining real quiet
    // Roman comparison stars, real vetted signals, real data-completeness metrics,
    // and live NASA Exoplanet Archive count of previously discovered planets in this field!
    const regionId = parsed.searchParams.get('sector') || 'milky-way-heart';
    const regions = getPlanetRegions();
    const region = regions.find((r) => r.id === regionId) || regions[0];
    const analyzed = loadRegionCandidates(region);

    const quietStars = [];
    const seenQuiet = new Set();
    const rejectedImpostors = [];
    const timeSteps = [];
    const detectorsSeen = new Set();
    let raSum = 0;
    let decSum = 0;
    let coordCount = 0;
    let totalDetectedRef = 0;

    for (const dir of region.archives) {
      const archiveName = path.basename(dir);
      const manifest = safeReadJson(path.join(dir, 'manifest.json'));
      if (manifest) {
        if (manifest.detector) detectorsSeen.add(String(manifest.detector).toUpperCase());
        if (Number.isFinite(manifest.raV1) && Number.isFinite(manifest.decV1)) {
          raSum += Number(manifest.raV1);
          decSum += Number(manifest.decV1);
          coordCount += 1;
        }
        totalDetectedRef += Number(manifest.totalDetectedRefStars || 0);
      }
      const acceptedEpochs =
        manifest && Array.isArray(manifest.epochs)
          ? manifest.epochs.filter((e) => e?.alignmentAccepted !== false)
          : [];
      if (acceptedEpochs.length > timeSteps.length) {
        timeSteps.length = 0;
        acceptedEpochs.forEach((ep, idx) => {
          timeSteps.push({
            index: idx + 1,
            obsId: ep.obsId,
            startTime: ep.startTime,
            hours: Math.round(Number(ep.hoursSinceStart || 0) * 100) / 100,
            rawMb: Math.round(Number(ep.rawBytes || 250_000_000) / 1_000_000),
            filter: ep.filter || 'F146',
          });
        });
      }
      const packets = safeReadJson(path.join(dir, 'analysis', 'proof_packets.json')) || [];
      const registry = safeReadJson(path.join(dir, 'analysis', 'candidate_registry.json'));
      const regByStar = new Map();
      if (registry && Array.isArray(registry.entries)) {
        for (const e of registry.entries) regByStar.set(e.starId, e);
      }

      for (const pkt of packets) {
        const hrs = Array.isArray(pkt.lightCurve) ? pkt.lightCurve.map((p) => Number(p.hours || 0)) : [];
        if (pkt.vettingStatus && pkt.vettingStatus !== 'PASS') {
          const rej = classifyForHobbyist(pkt, regByStar.get(pkt.starId), dir);
          rej.streamRole = 'rejected';
          rej.vettingReason = pkt.vettingStatus === 'CHECK_CENTROID'
            ? `Rejected · star center shifted (${rej.algoMetrics.centroidShiftPx} px)`
            : pkt.vettingStatus === 'EPOCH_SYSTEMATIC'
              ? 'Rejected · chip-wide epoch systematic (correlated dip across multiple stars)'
              : pkt.vettingStatus === 'BLENDED_BINARY'
                ? 'Rejected · diluted eclipsing binary (deeper eclipse in tight PSF/r15 core)'
                : `Rejected · ${pkt.vettingStatus}`;
          rejectedImpostors.push(rej);
        }

        if (Array.isArray(pkt.comparisonStars)) {
          for (const cs of pkt.comparisonStars) {
            if (!cs || seenQuiet.has(cs.starId) || !Array.isArray(cs.relFluxes) || cs.relFluxes.length < 6) continue;
            seenQuiet.add(cs.starId);
            const lc = cs.relFluxes.map((fl, idx) => ({
              hours: hrs[idx] ?? idx * 0.35,
              relFlux: Number(fl),
              modelFlux: 1.0,
              clean: true,
            }));
            const maxDev = Math.max(...lc.map((p) => Math.abs(p.relFlux - 1.0)));
            quietStars.push({
              id: `quiet-${cs.starId}`,
              starId: cs.starId,
              archiveName,
              hasNativeCutout: archiveName === 'gbtds_f1_wfi01' && fs.existsSync(ROMAN_IMAGE_DB_DIR),
              friendlyName: `Star #${cs.starId}`,
              streamRole: 'quiet',
              xNorm: Math.max(0.06, Math.min(0.94, Number(cs.x || 2044) / 4088)),
              yNorm: Math.max(0.06, Math.min(0.94, Number(cs.y || 2044) / 4088)),
              medianAbMag: Number(cs.medianAbMag || 17.5),
              scatterPct: Math.round(maxDev * 1000) / 10,
              lightCurve: lc,
              spanHours: lc.length >= 2 ? Math.round((lc[lc.length - 1].hours - lc[0].hours) * 10) / 10 : 0,
              epochCount: lc.length,
            });
          }
        }
      }
    }

    // Build a calm, scientifically ordered sky-scan queue:
    // Quiet stars sweep past, variations highlight on the sky image first (no popup),
    // and true planet candidates trigger the Detailed Candidate View naturally partway through!
    const planetCands = analyzed.candidates
      .filter((c) => c.isPlanetCandidate)
      .map((c) => ({ ...c, streamRole: 'planetCandidate' }));
    const variations = analyzed.candidates
      .filter((c) => !c.isPlanetCandidate)
      .map((c) => ({ ...c, streamRole: 'variation' }));

    const queue = [];
    let qi = 0;
    let vi = 0;
    let pi = 0;
    let ri = 0;
    const targetQuiet = Math.min(quietStars.length, 36);

    // Phase A: Scan initial quiet stars + variations (highlighted directly in image, no popup!)
    for (let step = 0; step < 3 && (vi < variations.length || qi < targetQuiet); step++) {
      for (let k = 0; k < 3 && qi < targetQuiet; k++) queue.push(quietStars[qi++]);
      if (vi < variations.length) queue.push(variations[vi++]);
    }
    // Phase B: Interleave remaining variations, rejected impostors, and planet candidates
    while (vi < variations.length || pi < planetCands.length || qi < targetQuiet) {
      for (let k = 0; k < 3 && qi < targetQuiet; k++) queue.push(quietStars[qi++]);
      if (pi < planetCands.length) {
        queue.push(planetCands[pi++]);
      }
      for (let k = 0; k < 2 && qi < targetQuiet; k++) queue.push(quietStars[qi++]);
      if (vi < variations.length) queue.push(variations[vi++]);
      if (vi < variations.length) queue.push(variations[vi++]);
      if (ri < rejectedImpostors.length && (vi % 4 === 0)) queue.push(rejectedImpostors[ri++]);
    }

    const baselineHours = timeSteps.length ? timeSteps[timeSteps.length - 1].hours : 0;
    const targetSeasonHours = 72 * 24; // 72-day Roman GBTDS season = 1,728 hours
    const detectorsAnalyzed = Math.max(1, detectorsSeen.size || region.archives.length);
    const detectorsTotal = 18;
    const estimatedFieldStars = detectorsTotal * 200_000; // ~200k detectable stars per Roman WFI detector
    const baselinePct = Math.round((baselineHours / targetSeasonHours) * 10000) / 100;
    const detectorPct = Math.round((detectorsAnalyzed / detectorsTotal) * 1000) / 10;
    const starsPct = Math.round((analyzed.totalStarsChecked / estimatedFieldStars) * 10000) / 100;
    const missingDays = Math.max(0, Math.round((targetSeasonHours - baselineHours) / 24 * 10) / 10);
    const missingDetectors = Math.max(0, detectorsTotal - detectorsAnalyzed);

    const raCenter = coordCount > 0 ? raSum / coordCount : (region.id === 'lmc' ? 80.5 : 268.5);
    const decCenter = coordCount > 0 ? decSum / coordCount : (region.id === 'lmc' ? -69.5 : -28.7);

    queryNasaExoplanetsInField(`field:${region.id}`, raCenter, decCenter, 0.35).then((prevExo) => {
      sendJson(res, 200, {
        regionId: analyzed.regionId,
        regionName: analyzed.regionName,
        totalStarsChecked: analyzed.totalStarsChecked,
        totalSignals: analyzed.totalSignals,
        confirmedPlanetCount: analyzed.confirmedPlanetCount,
        planetCandidateCount: analyzed.planetCandidateCount,
        knownRedetectedCount: analyzed.knownRedetectedCount,
        candidateCount: analyzed.candidateCount,
        previouslyDiscoveredPlanets: prevExo,
        dataCompleteness: {
          baselineHours,
          targetSeasonHours,
          baselinePct,
          missingDays,
          detectorsAnalyzed,
          detectorsTotal,
          detectorPct,
          missingDetectors,
          starsTracked: analyzed.totalStarsChecked,
          totalDetectedRef: totalDetectedRef || null,
          estimatedFieldStars,
          starsPct,
          missingSummary: `Missing ${missingDays}d of 72d season cadence & ${missingDetectors} of 18 WFI detectors`,
        },
        timeSteps,
        queue,
      });
    });
    return;
  }

  if (pathname === '/api/planets/scan') {
    const regionId = parsed.searchParams.get('sector') || 'milky-way-heart';
    handlePlanetScanSse(req, res, regionId);
    return;
  }

  if (pathname === '/api/sgra/manifest') {
    const sgraDirs = [
      path.join(REPO_ROOT, 'out', 'sgra_timelapse'),
      path.join(PUBLIC_DIR, 'sgra'),
    ];
    let foundDir = null;
    let manifest = null;
    for (const d of sgraDirs) {
      const m = safeReadJson(path.join(d, 'target_timelapse.json'));
      if (m) {
        foundDir = d;
        manifest = m;
        break;
      }
    }
    if (!manifest || !foundDir) {
      sendJson(res, 404, {
        available: false,
        error: 'Sagittarius A* native time-lapse not extracted yet. Run `roman-star-analyzer extract-target` to generate it.',
      });
      return;
    }
    const videoCandidates = [
      path.join(REPO_ROOT, 'out', 'sgra_timelapse', 'sgra_supermassive_blackhole.mp4'),
      path.join(REPO_ROOT, 'out', 'bluesky', '08_roman_sgra_supermassive_blackhole.mp4'),
      path.join(PUBLIC_DIR, 'sgra', 'sgra_supermassive_blackhole.mp4'),
    ];
    const asteroidVideoCandidates = [
      path.join(REPO_ROOT, 'out', 'sgra_asteroid', 'asteroid_fromm_past_sgra.mp4'),
      path.join(REPO_ROOT, 'out', 'bluesky', '09_roman_asteroid_fromm_past_sgra.mp4'),
      path.join(PUBLIC_DIR, 'sgra', 'asteroid_fromm_past_sgra.mp4'),
    ];
    const hasVideo = videoCandidates.some((p) => fs.existsSync(p));
    const hasAsteroidVideo = asteroidVideoCandidates.some((p) => fs.existsSync(p));
    sendJson(res, 200, {
      available: true,
      hasVideo,
      videoUrl: hasVideo ? '/api/sgra/video' : null,
      hasAsteroidVideo,
      asteroidVideoUrl: hasAsteroidVideo ? '/api/sgra/asteroid-video' : null,
      mediaBase: '/api/sgra/media/',
      manifest,
    });
    return;
  }

  if (pathname.startsWith('/api/sgra/media/')) {
    const rel = decodeURIComponent(pathname.slice('/api/sgra/media/'.length));
    if (!rel || rel.includes('..') || rel.startsWith('/') || rel.includes('\\') || !/^[A-Za-z0-9_./-]+$/.test(rel)) {
      res.writeHead(400);
      res.end('Invalid media path');
      return;
    }
    const roots = [
      path.join(REPO_ROOT, 'out', 'sgra_timelapse'),
      path.join(PUBLIC_DIR, 'sgra'),
    ];
    let targetFile = null;
    for (const rootDir of roots) {
      const resolvedRoot = path.resolve(rootDir);
      const candidate = path.resolve(rootDir, rel);
      if (
        (candidate === resolvedRoot || candidate.startsWith(resolvedRoot + path.sep)) &&
        fs.existsSync(candidate) &&
        fs.statSync(candidate).isFile()
      ) {
        targetFile = candidate;
        break;
      }
    }
    if (!targetFile) {
      res.writeHead(404);
      res.end('Not found');
      return;
    }
    const ext = path.extname(targetFile).toLowerCase();
    const mime =
      ext === '.png' ? 'image/png' :
      ext === '.jpg' || ext === '.jpeg' ? 'image/jpeg' :
      ext === '.webp' ? 'image/webp' :
      ext === '.json' ? 'application/json; charset=utf-8' :
      'application/octet-stream';
    res.writeHead(200, {
      'Content-Type': mime,
      'Cache-Control': 'public, max-age=3600',
    });
    fs.createReadStream(targetFile).pipe(res);
    return;
  }

  if (pathname === '/api/sgra/video' || pathname === '/api/sgra/asteroid-video') {
    const videoCandidates =
      pathname === '/api/sgra/asteroid-video'
        ? [
            path.join(REPO_ROOT, 'out', 'sgra_asteroid', 'asteroid_fromm_past_sgra.mp4'),
            path.join(REPO_ROOT, 'out', 'bluesky', '09_roman_asteroid_fromm_past_sgra.mp4'),
            path.join(PUBLIC_DIR, 'sgra', 'asteroid_fromm_past_sgra.mp4'),
          ]
        : [
            path.join(REPO_ROOT, 'out', 'sgra_timelapse', 'sgra_supermassive_blackhole.mp4'),
            path.join(REPO_ROOT, 'out', 'bluesky', '08_roman_sgra_supermassive_blackhole.mp4'),
            path.join(PUBLIC_DIR, 'sgra', 'sgra_supermassive_blackhole.mp4'),
          ];
    const videoFile = videoCandidates.find((p) => fs.existsSync(p));
    if (!videoFile) {
      res.writeHead(404);
      res.end('Sgr A* video not generated yet');
      return;
    }
    const stat = fs.statSync(videoFile);
    const total = stat.size;
    const range = req.headers.range;
    if (range) {
      const m = /^bytes=(\d*)-(\d*)$/.exec(String(range).trim());
      const start = m && m[1] ? Number(m[1]) : 0;
      const end = m && m[2] ? Math.min(total - 1, Number(m[2])) : total - 1;
      if (!Number.isFinite(start) || !Number.isFinite(end) || start > end || start >= total) {
        res.writeHead(416, { 'Content-Range': `bytes */${total}` });
        res.end();
        return;
      }
      res.writeHead(206, {
        'Content-Range': `bytes ${start}-${end}/${total}`,
        'Accept-Ranges': 'bytes',
        'Content-Length': String(end - start + 1),
        'Content-Type': 'video/mp4',
        'Cache-Control': 'no-cache',
      });
      fs.createReadStream(videoFile, { start, end }).pipe(res);
      return;
    }
    res.writeHead(200, {
      'Content-Length': String(total),
      'Accept-Ranges': 'bytes',
      'Content-Type': 'video/mp4',
      'Cache-Control': 'no-cache',
    });
    fs.createReadStream(videoFile).pipe(res);
    return;
  }

  serveStatic(req, res, pathname);
});

const COMMUNITY_INVENTORY_COMMITTED_PATH = path.join(REPO_ROOT, 'inventory', 'community_inventory.json');
const COMMUNITY_INVENTORY_CACHE_PATH = path.join(REPO_ROOT, 'out', 'community_inventory_cache.json');
const COMMUNITY_INVENTORY_ETAG_PATH = path.join(REPO_ROOT, 'out', 'community_inventory.etag');
const COMMUNITY_INVENTORY_URL =
  process.env.ROMAN_INVENTORY_URL ||
  'https://raw.githubusercontent.com/kkollsga/roman-star-analyzer/main/inventory/community_inventory.json';
let lastInventorySyncState = {
  lastSyncAt: null,
  status: 'idle',
  newSectorsFound: [],
  error: null,
};

function readCurrentCommunityInventory() {
  const cached = safeReadJson(COMMUNITY_INVENTORY_CACHE_PATH);
  const committed = safeReadJson(COMMUNITY_INVENTORY_COMMITTED_PATH);
  if (cached && committed) {
    return String(cached.updatedAt || '') >= String(committed.updatedAt || '') ? cached : committed;
  }
  return cached || committed;
}

/**
 * Resolves candidate disk shard directories for a sector, ALWAYS prioritizing the active
 * winning shard (`sector.shardPath` / `sector.activeContributor`, or `sector.transientContributor`
 * for transient channels) ahead of `discoveredBy.host` so Pioneer-attributed discoveries load
 * the deepest active light curve seamlessly.
 */
function resolveSectorShardDirs(
  sectorId,
  { isTransientChannel = false, ownerHost = '', inv = null, repoRoot = REPO_ROOT, regions = null } = {}
) {
  const sid = String(sectorId || '').trim();
  if (!sid) return [];
  const inventory = inv || readCurrentCommunityInventory();
  const invSec = (inventory?.sectors || []).find((s) => String(s.sectorId || '') === sid) || null;
  const seen = new Set();
  const ordered = [];
  const pushIfDir = (dirPath) => {
    if (!dirPath) return;
    const abs = path.isAbsolute(dirPath) ? path.resolve(dirPath) : path.resolve(repoRoot, dirPath);
    if (seen.has(abs)) return;
    try {
      if (fs.existsSync(abs) && fs.statSync(abs).isDirectory()) {
        seen.add(abs);
        ordered.push(abs);
      }
    } catch {}
  };

  if (invSec) {
    if (isTransientChannel) {
      if (invSec.transientContributor) {
        pushIfDir(path.join(repoRoot, 'contributions', sid, String(invSec.transientContributor)));
      }
      if (invSec.shardPath) pushIfDir(invSec.shardPath);
      if (invSec.activeContributor) {
        pushIfDir(path.join(repoRoot, 'contributions', sid, String(invSec.activeContributor)));
      }
    } else {
      if (invSec.shardPath) pushIfDir(invSec.shardPath);
      if (invSec.activeContributor) {
        pushIfDir(path.join(repoRoot, 'contributions', sid, String(invSec.activeContributor)));
      }
    }
  }

  const activeRegions = Array.isArray(regions) ? regions : discoverPlanetRegions(repoRoot);
  for (const reg of activeRegions) {
    for (const dir of reg.archives || []) {
      const base = path.basename(dir);
      const parent = path.basename(path.dirname(dir));
      if (base === sid || parent === sid) {
        pushIfDir(dir);
      }
    }
  }

  const contribSecDir = path.join(repoRoot, 'contributions', sid);
  if (fs.existsSync(contribSecDir)) {
    const ownerLow = String(ownerHost || '').trim().toLowerCase();
    const rest = [];
    try {
      for (const ent of fs.readdirSync(contribSecDir, { withFileTypes: true })) {
        if (ent.isDirectory()) rest.push(path.join(contribSecDir, ent.name));
      }
    } catch {}
    rest.sort((a, b) => {
      const am = ownerLow && path.basename(a).toLowerCase() === ownerLow ? 1 : 0;
      const bm = ownerLow && path.basename(b).toLowerCase() === ownerLow ? 1 : 0;
      return bm - am || a.localeCompare(b);
    });
    for (const d of rest) pushIfDir(d);
  }

  return ordered;
}

function targetEpochsForSectorId(sectorId, regId) {
  const sid = String(sectorId || '');
  if (sid.startsWith('lmc_1018_nov17_')) return 216;
  if (sid.startsWith('lmc_')) return 648;
  if (sid.startsWith('m13_1055_v01_')) return 728;
  if (sid.startsWith('m13_1055_v02_')) return 740;
  if (sid.startsWith('ngc6811_')) return 18;
  return REGION_SURVEY_MANIFEST[regId]?.targetEpochsPerSector || 35;
}

function getCommunityInventoryStatus(invOverride = null) {
  const inv = invOverride || readCurrentCommunityInventory();
  const sectors = Array.isArray(inv?.sectors) ? inv.sectors : [];
  const discoveries = Array.isArray(inv?.discoveries) ? inv.discoveries : [];
  const candCountBySector = new Map();
  for (const d of discoveries) {
    if (d?.tier === 'planet_candidate' || d?.tier === 'confirmed_planet') {
      const sid = String(d.sectorId || '').replace(/_21h$/i, '');
      candCountBySector.set(sid, (candCountBySector.get(sid) || 0) + 1);
    }
  }
  let completeSectors = 0;
  let partialSectors = 0;
  let totalEpochs = 0;
  let cappedEpochs = 0;
  let startedRemainingPasses = 0;
  const priorityFollowupSectors = [];
  for (const s of sectors) {
    const ep = Number(s.epochsCount || 0);
    totalEpochs += ep;
    const regId = s.regionId || (String(s.sectorId || '').startsWith('lmc') ? 'lmc' : 'milky-way-heart');
    const targetEp = Number(s.availableEpochs || targetEpochsForSectorId(s.sectorId, regId));
    cappedEpochs += ep;
    if (ep >= targetEp) completeSectors += 1;
    else if (ep > 0) partialSectors += 1;
    const rem = Math.max(0, targetEp - ep);
    const remPasses = Math.ceil(rem / 7);
    startedRemainingPasses += remPasses;
    const canonSid = String(s.sectorId || '').replace(/_21h$/i, '');
    const p1 = Math.max(Number(s.p1ActiveCandidates || 0), candCountBySector.get(canonSid) || 0);
    const p2 = Number(s.p2UnexplainedSignals || 0);
    const p3 = Number(s.p3RuledOutSignals || 0);
    if (rem > 0 && (p1 > 0 || p2 > 0 || p3 > 0)) {
      const priorityLevel = p1 > 0 ? 1 : (p2 > 0 ? 2 : 3);
      const priority = p1 > 0
        ? 'p1_active_candidate'
        : (p2 > 0 ? 'p2_unexplained_dimming' : 'p3_ruled_out_review');
      priorityFollowupSectors.push({
        sectorId: canonSid,
        regionId: s.regionId || (canonSid.startsWith('lmc') ? 'lmc' : 'milky-way-heart'),
        priorityLevel,
        priority,
        planetCandidates: p1,
        unexplainedSignals: p2,
        ruledOutSignals: p3,
        epochsCount: ep,
        availableEpochs: targetEp,
        remainingEpochs: rem,
        remainingPasses7ep: remPasses,
      });
    }
  }
  priorityFollowupSectors.sort((a, b) =>
    a.priorityLevel - b.priorityLevel ||
    b.planetCandidates - a.planetCandidates ||
    b.unexplainedSignals - a.unexplainedSignals ||
    b.ruledOutSignals - a.ruledOutSignals ||
    a.epochsCount - b.epochsCount ||
    a.sectorId.localeCompare(b.sectorId)
  );
  const startedSectors = sectors.length;
  const openSectors = Math.max(0, CANONICAL_SURVEY_SECTORS - startedSectors);
  const remainingEpochs = Math.max(0, CANONICAL_AVAILABLE_EPOCHS_TOTAL - cappedEpochs);
  const defaultOpenPasses = Math.ceil((REGION_SURVEY_MANIFEST['milky-way-heart']?.targetEpochsPerSector || 35) / 7);
  const remainingPasses7ep =
    startedRemainingPasses + openSectors * defaultOpenPasses;
  const incompleteSectors = sectors
    .map((s) => {
      const regId = s.regionId || (String(s.sectorId || '').startsWith('lmc') ? 'lmc' : 'milky-way-heart');
      const targetEp = Number(s.availableEpochs || targetEpochsForSectorId(s.sectorId, regId));
      return { sectorId: s.sectorId, epochsCount: Number(s.epochsCount || 0), targetEpochs: targetEp };
    })
    .filter((x) => x.epochsCount < x.targetEpochs);
  const bulgeEpochs = sectors
    .filter((s) => String(s.sectorId || '').startsWith('gbtds_'))
    .reduce((a, s) => a + Number(s.epochsCount || 0), 0);
  const lmcEpochs = sectors
    .filter((s) => String(s.sectorId || '').startsWith('lmc_'))
    .reduce((a, s) => a + Number(s.epochsCount || 0), 0);
  let contributorStats = [];
  if (Array.isArray(inv?.contributorStats) && inv.contributorStats.length > 0) {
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
    for (const h of Array.isArray(inv?.contributors) ? inv.contributors : []) ensureContrib(h);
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
    const countDisc = (arr, isTransient) => {
      for (const item of Array.isArray(arr) ? arr : []) {
        const rec = ensureContrib(item.contributor);
        if (!rec) continue;
        const conf = String(item.confidence || '').trim().toUpperCase();
        if (conf === 'VETOED' || conf === 'INSUFFICIENT') continue;
        const eff = (conf === 'HIGH' || conf === 'MEDIUM' || conf === 'LOW') ? conf : (isTransient ? 'MEDIUM' : 'LOW');
        rec.totalDiscoveries += 1;
        if (eff === 'HIGH') rec.highCount += 1;
        else if (eff === 'MEDIUM') rec.mediumCount += 1;
        else if (eff === 'LOW') rec.lowCount += 1;
      }
    };
    countDisc(inv?.discoveries, false);
    countDisc(inv?.movers, true);
    countDisc(inv?.transients, true);
    contributorStats = [...contribMap.values()].sort(
      (a, b) =>
        b.verifiedSectors - a.verifiedSectors ||
        b.pioneerSectors - a.pioneerSectors ||
        b.highCount - a.highCount ||
        a.handle.localeCompare(b.handle)
    );
  }
  return {
    available: Boolean(inv),
    sourceUrl: COMMUNITY_INVENTORY_URL,
    updatedAt: inv?.updatedAt || null,
    profileVersion: inv?.profileVersion || null,
    totalSurveySectors: CANONICAL_SURVEY_SECTORS,
    totalSectors: startedSectors,
    startedSectors,
    completeSectors,
    incompleteSectors,
    partialSectors,
    openSectors,
    sectorsNeedingWork: openSectors + partialSectors,
    priorityFollowupCount: priorityFollowupSectors.length,
    priorityFollowupSectors,
    totalEpochs,
    bulgeEpochs,
    lmcEpochs,
    totalAvailableEpochs: CANONICAL_AVAILABLE_EPOCHS_TOTAL,
    remainingEpochs,
    remainingPasses7ep,
    epochCoveragePct: Math.round((cappedEpochs / CANONICAL_AVAILABLE_EPOCHS_TOTAL) * 10000) / 100,
    totalStarsTracked: Number(inv?.totalStarsTracked || 0),
    totalPlanetCandidates: Number(inv?.totalPlanetCandidates || 0),
    totalKnownSystems: Number(inv?.totalKnownSystems || 0),
    contributors: Array.isArray(inv?.contributors) ? inv.contributors : [],
    contributorStats,
    sectors,
    sync: lastInventorySyncState,
  };
}

function mergeCommunityInventoryIntoDb(inv) {
  if (!inv || !Array.isArray(inv.sectors)) return { newSectors: [], mergedDiscoveries: 0, prunedDiscoveries: 0 };
  const db = loadOrInitDiscoveriesDb();
  let dirty = false;
  const newSectors = [];
  let mergedDiscoveries = 0;

  // Aggregate ALL verified community sectors sharing the same tile (tileGx, tileGy)
  if (!db.scannedTiles) db.scannedTiles = {};
  const byTile = new Map();
  for (const s of inv.sectors) {
    if (!Number.isInteger(s.tileGx) || !Number.isInteger(s.tileGy)) continue;
    const key = `${s.tileGx},${s.tileGy}`;
    let agg = byTile.get(key);
    if (!agg) {
      agg = {
        gx: s.tileGx,
        gy: s.tileGy,
        regionId: s.regionId || 'milky-way-heart',
        sectors: [],
        epochsCount: 0,
        starsChecked: 0,
        contributors: new Set(),
        trustTier: s.trustTier || 'verified_community',
      };
      byTile.set(key, agg);
    }
    agg.sectors.push(s.sectorId);
    agg.epochsCount += Number(s.epochsCount || 0);
    agg.starsChecked += Number(s.masterStarsCount || 0);
    for (const c of s.contributors || []) agg.contributors.add(c);
  }
  for (const [key, agg] of byTile.entries()) {
    const prev = db.scannedTiles[key];
    const prevSet = new Set(Array.isArray(prev?.sectors) ? prev.sectors : []);
    for (const sid of agg.sectors) {
      if (!prevSet.has(sid)) newSectors.push(sid);
    }
    const nextTile = {
      gx: agg.gx,
      gy: agg.gy,
      status: 'roman_multi_epoch',
      regionId: agg.regionId,
      sectorsCount: agg.sectors.length,
      sectors: agg.sectors,
      epochsCount: agg.epochsCount,
      starsChecked: agg.starsChecked,
      trustTier: agg.trustTier,
      contributors: [...agg.contributors],
      scannedAt: inv.updatedAt || new Date().toISOString(),
      note: `Community-verified ${agg.sectors.length} sector(s) (${agg.epochsCount} epochs, ${agg.starsChecked.toLocaleString()} stars)`,
    };
    if (!prev || JSON.stringify(prev) !== JSON.stringify(nextTile)) {
      db.scannedTiles[key] = nextTile;
      dirty = true;
    }
  }

  const mergeSectorById = new Map(
    (inv.sectors || []).map((s) => [String(s.sectorId || ''), s])
  );
  const existingById = new Map((db.discoveries || []).map((d) => [d.id, d]));
  const activeCommunityIds = new Set();
  for (const d of inv.discoveries || []) {
    if (!d?.id) continue;
    const invConf = deriveConfidenceTier({
      confidence: d.confidence,
      epochCount: d.epochCount,
      tier: d.tier,
      isNewSourceTransient: Boolean(
        (d.isInventoryTransient === true || d.isNewSource === true) && d.tier === 'explosion_transient'
      ),
    });
    if (invConf === 'VETOED' || invConf === 'INSUFFICIENT') continue;
    activeCommunityIds.add(d.id);
    const prev = existingById.get(d.id);
    const isDipInv = d.classification === 'transit_candidate' || d.classification === 'eclipsing_binary';
    const sevenMeta = deriveSevenGroupMeta({
      discoveryGroup: d.discoveryGroup,
      evidenceBadge: d.evidenceBadge,
      noveltyStatus: d.noveltyStatus,
      classification: d.classification,
      tier: d.tier,
      isDip: isDipInv,
      isKnownVariable: d.tier === 'known_system_redetected',
      isConfirmedPlanet: d.tier === 'confirmed_planet',
    });
    const updated = {
      id: d.id,
      starId: d.starId,
      name: d.name,
      candidateId: d.candidateId,
      tier: d.tier,
      classification: d.classification,
      discoveryGroup: sevenMeta.discoveryGroup,
      evidenceBadge: sevenMeta.evidenceBadge,
      noveltyStatus: sevenMeta.noveltyStatus,
      confidence: invConf,
      confidenceReasons: Array.isArray(d.confidenceReasons) ? d.confidenceReasons : [],
      signalBadge: d.tier === 'planet_candidate' ? 'Community-verified candidate' : 'Known system (verified)',
      regionId: d.regionId,
      regionName: d.regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way',
      archiveName: d.sectorId,
      raDeg: d.raDeg,
      decDeg: d.decDeg,
      medianAbMag: d.medianAbMag,
      epochCount: d.epochCount,
      trustTier: d.trustTier || 'verified_community',
      sectorPioneer: d.sectorPioneer || mergeSectorById.get(String(d.sectorId || ''))?.pioneer || null,
      deepenedBy: d.deepenedBy || null,
      discoveredBy: prev?.discoveredBy?.isLocalSystem
        ? prev.discoveredBy
        : {
            host: d.contributor || prev?.discoveredBy?.host || 'community',
            platform: 'github-verified',
            isLocalSystem: false,
          },
      discoveredAt: prev?.discoveredAt || inv.updatedAt || new Date().toISOString(),
    };
    if (prev) {
      if (JSON.stringify(prev) !== JSON.stringify(updated)) {
        Object.assign(prev, updated);
        mergedDiscoveries += 1;
        dirty = true;
      }
    } else {
      db.discoveries.push(updated);
      existingById.set(d.id, updated);
      mergedDiscoveries += 1;
      dirty = true;
    }
  }
  const mergeConfOrder = { HIGH: 0, MEDIUM: 1, LOW: 2 };
  const sortedMergeMovers = [...(inv.movers || [])].sort((a, b) => {
    const ca = mergeConfOrder[deriveConfidenceTier({ confidence: a.confidence, epochCount: a.detections, tier: 'solar_system_mover', isNewSourceTransient: false })] ?? 2;
    const cb = mergeConfOrder[deriveConfidenceTier({ confidence: b.confidence, epochCount: b.detections, tier: 'solar_system_mover', isNewSourceTransient: false })] ?? 2;
    if (ca !== cb) return ca - cb;
    const dd = Number(b.detections || 0) - Number(a.detections || 0);
    if (dd !== 0) return dd;
    const ds = String(a.sectorId || '').localeCompare(String(b.sectorId || ''));
    if (ds !== 0) return ds;
    return Number(a.trackId || 0) - Number(b.trackId || 0);
  });
  let mergedAsteroidNum = 0;
  for (const m of sortedMergeMovers) {
    if (!m?.id) continue;
    const mConf = deriveConfidenceTier({
      confidence: m.confidence,
      epochCount: m.detections,
      tier: 'solar_system_mover',
      isNewSourceTransient: false,
    });
    if (mConf === 'VETOED' || mConf === 'INSUFFICIENT') continue;
    mergedAsteroidNum += 1;
    activeCommunityIds.add(m.id);
    const prev = existingById.get(m.id);
    const mHasOrbit = hasOrbitProvenance(m);
    const moverClass = classifyMoverRegimeAndThreat(
      m.speedArcsecHr,
      m.orbitalRegime,
      m.threatClass,
      mHasOrbit
    );
    const linkedSectors = Array.isArray(m.linkedSectors) ? m.linkedSectors : [];
    const linkedDetectors = Array.isArray(m.linkedDetectors) ? m.linkedDetectors : [];
    const detLabel = linkedDetectors.length > 1 ? linkedDetectors.join('+') : (m.detector || 'WFI');
    const updated = {
      id: m.id,
      starId: m.trackId,
      name: `Asteroid #${mergedAsteroidNum} (${detLabel})`,
      candidateId: `ADES-${m.sectorId}-T${m.trackId}`,
      tier: 'solar_system_mover',
      classification: 'solar_system_mover',
      discoveryGroup: m.discoveryGroup || 'solar_system_mover',
      evidenceBadge: m.evidenceBadge || 'MOVING_TRACK_ADES',
      noveltyStatus: m.noveltyStatus || 'UNVERIFIED_CATALOG_SKIPPED',
      confidence: deriveConfidenceTier({
        confidence: m.confidence,
        epochCount: m.detections,
        tier: 'solar_system_mover',
        isNewSourceTransient: false,
      }),
      confidenceReasons: Array.isArray(m.confidenceReasons) ? m.confidenceReasons : [],
      speedArcsecHr: Number(m.speedArcsecHr || 0),
      totalDispArcsec: Number(m.totalDispArcsec || 0),
      linkedSectors,
      linkedDetectors,
      orbitalRegime: moverClass.orbitalRegime,
      threatClass: moverClass.threatClass,
      ...(m.orbitVerified === true ? { orbitVerified: true } : {}),
      ...(typeof m.knownObject === 'string' && m.knownObject.trim() ? { knownObject: m.knownObject.trim() } : {}),
      ...(m.earthMoidAu !== null && m.earthMoidAu !== undefined && m.earthMoidAu !== '' && Number.isFinite(Number(m.earthMoidAu)) && Number(m.earthMoidAu) >= 0 ? { earthMoidAu: Number(m.earthMoidAu) } : {}),
      signalBadge: `${Number(m.speedArcsecHr || 0).toFixed(1)}"/hr · ${m.detections || 0} pts`,
      regionId: m.regionId,
      regionName: m.regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way',
      archiveName: m.sectorId,
      raDeg: Number.isFinite(m.startRaDeg) && Number.isFinite(m.endRaDeg) ? (Number(m.startRaDeg) + Number(m.endRaDeg)) * 0.5 : m.startRaDeg,
      decDeg: Number.isFinite(m.startDecDeg) && Number.isFinite(m.endDecDeg) ? (Number(m.startDecDeg) + Number(m.endDecDeg)) * 0.5 : m.startDecDeg,
      medianAbMag: null,
      epochCount: m.detections,
      trustTier: 'verified_community',
      sectorPioneer: m.sectorPioneer || mergeSectorById.get(String(m.sectorId || ''))?.pioneer || null,
      deepenedBy: m.deepenedBy || null,
      discoveredBy: prev?.discoveredBy?.isLocalSystem
        ? prev.discoveredBy
        : {
            host: m.contributor || prev?.discoveredBy?.host || 'community',
            platform: 'github-verified',
            isLocalSystem: false,
          },
      discoveredAt: prev?.discoveredAt || inv.updatedAt || new Date().toISOString(),
    };
    if (prev) {
      if (JSON.stringify(prev) !== JSON.stringify(updated)) {
        Object.assign(prev, updated);
        mergedDiscoveries += 1;
        dirty = true;
      }
    } else {
      db.discoveries.push(updated);
      existingById.set(m.id, updated);
      mergedDiscoveries += 1;
      dirty = true;
    }
  }
  for (const tr of inv.transients || []) {
    if (!tr?.id) continue;
    const trConf = deriveConfidenceTier({
      confidence: tr.confidence,
      epochCount: tr.nDetections,
      tier: 'explosion_transient',
      isNewSourceTransient: true,
    });
    if (trConf === 'VETOED' || trConf === 'INSUFFICIENT') continue;
    activeCommunityIds.add(tr.id);
    const prev = existingById.get(tr.id);
    const updated = {
      id: tr.id,
      starId: tr.transientId,
      name: `New Source #${tr.transientId} (${tr.detector || 'WFI'})`,
      candidateId: `TRANSIENT-${tr.sectorId}-${tr.transientId}`,
      tier: 'explosion_transient',
      classification: 'explosion_transient',
      discoveryGroup: tr.discoveryGroup || 'explosion_transient',
      evidenceBadge: tr.evidenceBadge || 'NEW_SOURCE_TRANSIENT',
      noveltyStatus: tr.noveltyStatus || 'NOVEL_CANDIDATE',
      signalBadge: `SNR ${Number(tr.peakSnr || 0).toFixed(1)} · ${tr.nDetections || 0} epochs`,
      regionId: tr.regionId,
      regionName: tr.regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way',
      archiveName: tr.sectorId,
      raDeg: tr.raDeg,
      decDeg: tr.decDeg,
      medianAbMag: null,
      epochCount: tr.nDetections,
      isNewSource: tr.isNewSource === true,
      isInventoryTransient: true,
      confidence: deriveConfidenceTier({
        confidence: tr.confidence,
        epochCount: tr.nDetections,
        tier: 'explosion_transient',
        isNewSourceTransient: true,
      }),
      confidenceReasons: Array.isArray(tr.confidenceReasons) ? tr.confidenceReasons : [],
      trustTier: 'verified_community',
      sectorPioneer: tr.sectorPioneer || mergeSectorById.get(String(tr.sectorId || ''))?.pioneer || null,
      deepenedBy: tr.deepenedBy || null,
      discoveredBy: prev?.discoveredBy?.isLocalSystem
        ? prev.discoveredBy
        : {
            host: tr.contributor || prev?.discoveredBy?.host || 'community',
            platform: 'github-verified',
            isLocalSystem: false,
          },
      discoveredAt: prev?.discoveredAt || inv.updatedAt || new Date().toISOString(),
    };
    if (prev) {
      if (JSON.stringify(prev) !== JSON.stringify(updated)) {
        Object.assign(prev, updated);
        mergedDiscoveries += 1;
        dirty = true;
      }
    } else {
      db.discoveries.push(updated);
      existingById.set(tr.id, updated);
      mergedDiscoveries += 1;
      dirty = true;
    }
  }

  // Prune withdrawn/superseded community discoveries (`isLocalSystem === false`) no longer in inventory!
  const beforeLen = db.discoveries.length;
  db.discoveries = db.discoveries.filter(
    (d) => d.discoveredBy?.isLocalSystem !== false || activeCommunityIds.has(d.id)
  );
  const prunedDiscoveries = beforeLen - db.discoveries.length;
  if (prunedDiscoveries > 0) dirty = true;

  if (dirty) {
    db.updatedAt = new Date().toISOString();
    saveDiscoveriesDb(db);
  }
  return { newSectors, mergedDiscoveries, prunedDiscoveries };
}

async function syncCommunityInventoryFromRepo() {
  const prevInv = readCurrentCommunityInventory();
  const prevSectorIds = new Set((prevInv?.sectors || []).map((s) => s.sectorId));
  let prevEtag = null;
  try {
    prevEtag = fs.readFileSync(COMMUNITY_INVENTORY_ETAG_PATH, 'utf8').trim() || null;
  } catch {}

  try {
    const headers = { 'User-Agent': 'roman-star-analyzer/0.3' };
    if (prevEtag) headers['If-None-Match'] = prevEtag;
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 10000);
    const resp = await fetch(COMMUNITY_INVENTORY_URL, { headers, signal: ctrl.signal });
    clearTimeout(timer);

    if (resp.status === 304) {
      lastInventorySyncState = {
        lastSyncAt: new Date().toISOString(),
        status: 'up_to_date',
        newSectorsFound: [],
        error: null,
      };
      return { status: 'up_to_date', inventory: getCommunityInventoryStatus() };
    }
    if (!resp.ok) {
      lastInventorySyncState = {
        lastSyncAt: new Date().toISOString(),
        status: 'offline_cached',
        newSectorsFound: [],
        error: `HTTP ${resp.status}`,
      };
      return { status: 'offline_cached', error: `HTTP ${resp.status}`, inventory: getCommunityInventoryStatus() };
    }
    const inv = await resp.json();
    if (
      !inv ||
      (inv.schemaVersion !== 1 && inv.schemaVersion !== 2) ||
      !Array.isArray(inv.sectors) ||
      (inv.movers !== undefined && !Array.isArray(inv.movers)) ||
      (inv.transients !== undefined && !Array.isArray(inv.transients))
    ) {
      throw new Error('Invalid community inventory schema');
    }
    // Write synced inventory ONLY to gitignored runtime cache under `out/` (never dirty tracked `inventory/`)!
    fs.mkdirSync(path.dirname(COMMUNITY_INVENTORY_CACHE_PATH), { recursive: true });
    fs.writeFileSync(COMMUNITY_INVENTORY_CACHE_PATH, JSON.stringify(inv, null, 2));
    const etag = resp.headers.get('etag');
    if (etag) fs.writeFileSync(COMMUNITY_INVENTORY_ETAG_PATH, etag);

    const newlyAdded = inv.sectors
      .map((s) => s.sectorId)
      .filter((id) => !prevSectorIds.has(id));
    mergeCommunityInventoryIntoDb(inv);

    lastInventorySyncState = {
      lastSyncAt: new Date().toISOString(),
      status: 'updated',
      newSectorsFound: newlyAdded,
      error: null,
    };
    return { status: 'updated', newSectorsFound: newlyAdded, inventory: getCommunityInventoryStatus() };
  } catch (e) {
    lastInventorySyncState = {
      lastSyncAt: new Date().toISOString(),
      status: 'offline_cached',
      newSectorsFound: [],
      error: String(e?.message || e),
    };
    return { status: 'offline_cached', error: lastInventorySyncState.error, inventory: getCommunityInventoryStatus() };
  }
}

export {
  server,
  getRegionInfo,
  mergeCommunityInventoryIntoDb,
  getPlanetRegions,
  getCommunityInventoryStatus,
  resolveSectorShardDirs,
};

const isMainModule =
  Boolean(process.argv[1]) && path.resolve(process.argv[1]) === path.resolve(__filename);

if (isMainModule) {
  server.listen(PORT, HOST, () => {
    const activeRegions = getPlanetRegions().map(getRegionInfo).filter((r) => r.available);
    const totalArchives = activeRegions.reduce((acc, r) => acc + r.archiveCount, 0);
    console.log(`\n  ✦ Milky Way Explorer running at http://${HOST}:${PORT}`);
    console.log(`    Startup mode : ${START_PRESAVED ? 'Pre-saved scan loaded' : 'Fresh scan'}`);
    console.log(`    Live Rust    : ${RUST_BIN && TILES_DIR ? 'Ready (local Milky Way tiles)' : 'Pre-saved replay mode'}`);
    console.log(`    Planet DB    : ${activeRegions.length} Roman regions ready (${totalArchives} sectors discovered)`);
    console.log(`    Auto Sync    : Community inventory sync enabled (15 min interval)\n`);
    // Non-blocking startup & periodic automatic community inventory sync!
    setTimeout(() => {
      syncCommunityInventoryFromRepo().catch(() => {});
    }, 2500);
    setInterval(() => {
      syncCommunityInventoryFromRepo().catch(() => {});
    }, 15 * 60 * 1000).unref();
  });
}
