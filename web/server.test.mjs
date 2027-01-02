import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  discoverPlanetRegions,
  classifyForHobbyist,
  getRegionInfo,
  loadRegionCandidates,
  mergeCommunityInventoryIntoDb,
  getCommunityInventoryStatus,
  resolveSectorShardDirs,
  server,
} from './server.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..');

test('discoverPlanetRegions discovers all committed contribution shards without local out/', () => {
  const regions = discoverPlanetRegions(REPO_ROOT);
  const byId = new Map(regions.map((r) => [r.id, getRegionInfo(r)]));
  const bulge = byId.get('milky-way-heart');
  const lmc = byId.get('lmc');

  assert.ok(bulge?.available, 'Galactic Bulge region should be available from contributions/');
  assert.ok(lmc?.available, 'LMC region should be available from contributions/');
  assert.ok(bulge.archiveCount >= 16, `Expected >=16 Bulge sectors, got ${bulge.archiveCount}`);
  assert.ok(lmc.archiveCount >= 9, `Expected >=9 LMC sectors, got ${lmc.archiveCount}`);
  assert.ok(bulge.totalStars >= 160000, `Expected >=160k Bulge stars, got ${bulge.totalStars}`);
  assert.ok(lmc.totalStars >= 90000, `Expected >=90k LMC stars, got ${lmc.totalStars}`);
});

test('classifyForHobbyist enforces scientific honesty vetoes', () => {
  const basePkt = {
    starId: 42,
    classification: 'transit_candidate',
    vettingStatus: 'PASS',
    maxDipSigma: 6.2,
    maxSpikeSigma: 1.1,
    amplitudeMag: 0.04,
    lightCurve: Array.from({ length: 16 }, (_, i) => ({
      hours: i,
      relFlux: i === 2 || i === 3 || i === 8 || i === 9 ? 0.99 : 1.0,
      dqClean: true,
    })),
    planetAnalysis: {
      transit: {
        regime: 'sub_neptune',
        periodHr: 3.0,
        validInTransit: 4,
        blsSnr: 8.5,
        depth: 0.01,
      },
      microlensing: null,
    },
  };

  // 1. Clean vetted periodic transit -> planet candidate (with epochStamps & snapshotDigest preserved)
  const sampleFrame = new Array(225).fill(0);
  sampleFrame[112] = 180.0;
  const ok = classifyForHobbyist(
    { ...basePkt, stampSize: 15, snapshotDigest: 'snap123', epochStamps: [sampleFrame] },
    null,
    'contributions/gbtds_f1_wfi03/kkollsga'
  );
  assert.equal(ok.isPlanetCandidate, true);
  assert.equal(ok.kind, 'transit');
  assert.equal(ok.snapshotDigest, 'snap123');
  assert.equal(Array.isArray(ok.epochStamps) && ok.epochStamps.length, 1);

  // 2. EPOCH_SYSTEMATIC / BLENDED_BINARY / CHECK_CENTROID -> never planet candidate
  for (const veto of ['EPOCH_SYSTEMATIC', 'BLENDED_BINARY', 'CHECK_CENTROID']) {
    const res = classifyForHobbyist({ ...basePkt, vettingStatus: veto }, null, 'x');
    assert.equal(res.isPlanetCandidate, false, `${veto} must not be promoted`);
  }

  // 3. Known Gaia DR3 VARIABLE -> known_system_redetected, never planet candidate
  const gaiaVar = classifyForHobbyist(
    basePkt,
    { gaiaDr3: { sourceId: '123456', sepArcsec: 0.1, photVariableFlag: 'VARIABLE' } },
    'x'
  );
  assert.equal(gaiaVar.isPlanetCandidate, false);
  assert.equal(gaiaVar.detectionTier, 'known_system_redetected');

  // 4. Smooth single-lens microlensing without anomaly -> never planet candidate
  const smoothLens = classifyForHobbyist(
    {
      ...basePkt,
      classification: 'microlensing_candidate',
      maxDipSigma: 0.8,
      maxSpikeSigma: 12.0,
      planetAnalysis: {
        transit: null,
        microlensing: { aMax: 1.5, deltaChi2: 120, outsideChi2Red: 0.9, anomalyDurationHr: null },
      },
    },
    null,
    'x'
  );
  assert.equal(smoothLens.isPlanetCandidate, false);
  assert.equal(smoothLens.kind, 'microlensing');
});

test('frontend and server source have zero broken symbols or hardcoded developer paths', () => {
  const appJs = fs.readFileSync(path.join(__dirname, 'public', 'app.js'), 'utf8');
  const theaterJs = fs.readFileSync(path.join(__dirname, 'public', 'theater.js'), 'utf8');
  const serverMjs = fs.readFileSync(path.join(__dirname, 'server.mjs'), 'utf8');

  assert.equal(appJs.includes('showSkyCaption'), false, 'app.js must not call undefined showSkyCaption');
  assert.equal(appJs.includes('|| 20000'), false, 'app.js must not fabricate 20,000 stars');
  assert.equal(theaterJs.includes('|| 20000'), false, 'theater.js must not fabricate 20,000 stars');
  assert.equal(
    serverMjs.includes('/Volumes/EksternalHome'),
    false,
    'server.mjs must not hardcode developer-specific paths'
  );
});

test('HTTP endpoints serve discovered regions and validate scan-tile input', async (t) => {
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise((resolve) => server.close(resolve)));

  const addr = server.address();
  const baseUrl = `http://127.0.0.1:${addr.port}`;

  const cfgRes = await fetch(`${baseUrl}/api/config`);
  assert.equal(cfgRes.status, 200);
  const cfg = await cfgRes.json();
  assert.ok(Array.isArray(cfg.regions) && cfg.regions.length >= 2);
  assert.ok(Array.isArray(cfg.availableArchives) && cfg.availableArchives.length >= 25);

  const secRes = await fetch(`${baseUrl}/api/planets/sectors`);
  assert.equal(secRes.status, 200);
  const sec = await secRes.json();
  assert.ok(sec.regions.every((r) => r.available && r.totalStars > 0));

  const badTile = await fetch(`${baseUrl}/api/planets/scan-tile`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ gx: 99, gy: 99 }),
  });
  assert.equal(badTile.status, 400);

  const singleEpoch = await fetch(`${baseUrl}/api/planets/scan-tile`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ gx: 1, gy: 1, stars: 500 }),
  });
  assert.equal(singleEpoch.status, 200);
  const singleData = await singleEpoch.json();
  assert.equal(singleData.tile.status, 'checked_single_epoch');
  assert.equal(singleData.tile.candidatesFound, 0);

  // Neighboring Bulge tile (8,15) has NO sectors mapped to it -> must NOT double-count 160k regional stars!
  // Surveyed Bulge tile (10,17) MUST return 200 even when shards are thin (blob_ref.json) and RUST_BIN exists!
  const surveyed = await fetch(`${baseUrl}/api/planets/scan-tile`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ gx: 10, gy: 17, stars: 1000 }),
  });
  assert.equal(surveyed.status, 200, 'Surveyed thin-shard tile must return HTTP 200');
  const surveyedData = await surveyed.json();
  assert.equal(surveyedData.tile.status, 'roman_multi_epoch');

  const neighbor = await fetch(`${baseUrl}/api/planets/scan-tile`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ gx: 8, gy: 15, stars: 1000 }),
  });
  assert.equal(neighbor.status, 200);
  const neighborData = await neighbor.json();
  assert.equal(neighborData.tile.status, 'checked_single_epoch');

  // Share endpoint MUST reject re-exporting an already-committed shard under contributions/
  const committedOnlyArc = (cfg.availableArchives || []).find((a) => a.isContribution);
  assert.ok(committedOnlyArc, 'Expected at least one committed-only contribution shard');
  const badShare = await fetch(`${baseUrl}/api/share/export`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ contributor: 'bob', archive: committedOnlyArc.sectorId }),
  });
  assert.equal(badShare.status, 400);

  // Candidate responses MUST NOT leak local absolute archiveDir paths and MUST match inventory parity!
  const candRes = await fetch(`${baseUrl}/api/planets/candidates?sector=milky-way-heart`);
  assert.equal(candRes.status, 200);
  const candJson = await candRes.json();
  for (const c of candJson.candidates) {
    assert.equal('archiveDir' in c, false, 'Candidate payload must not expose local archiveDir');
  }

  // Coverage endpoint AND /api/config planetSurveyedTiles MUST agree with scan-tile:
  // (8,15) is single_epoch_only, (10,17) & (15,16) are surveyed!
  const covNeighbor = await (await fetch(`${baseUrl}/api/planets/coverage?gx=8&gy=15`)).json();
  assert.equal(covNeighbor.coverage, 'single_epoch_only');
  const covLmc = await (await fetch(`${baseUrl}/api/planets/coverage?gx=15&gy=16`)).json();
  assert.equal(covLmc.coverage, 'surveyed');
  assert.equal(covLmc.regionId, 'lmc');
  const cfgTiles = Array.isArray(cfg.planetSurveyedTiles) ? cfg.planetSurveyedTiles : [];
  assert.equal(cfgTiles.some((t) => t.gx === 8 && t.gy === 15), false, 'Visual map must NOT mark (8,15) surveyed');
  assert.equal(cfgTiles.some((t) => t.gx === 10 && t.gy === 17), true, 'Visual map must mark Bulge (10,17) surveyed');
  assert.equal(cfgTiles.some((t) => t.gx === 15 && t.gy === 16), true, 'Visual map must mark LMC (15,16) surveyed');
  assert.ok(cfg.communityInventory.totalAvailableEpochs === 47232, 'Community inventory must track all 4 Roman commissioning programs (47,232 curated exposures)');
  assert.equal(
    cfg.communityInventory.remainingEpochs,
    Math.max(0, cfg.communityInventory.totalAvailableEpochs - cfg.communityInventory.totalEpochs),
    'Community inventory remainingEpochs must match totalAvailableEpochs - totalEpochs'
  );
  assert.equal(
    cfg.communityInventory.completeSectors + cfg.communityInventory.partialSectors,
    cfg.communityInventory.startedSectors,
    'Complete + partial sectors must equal started sectors'
  );

  // Discovery ledger MUST include all committed community discoveries and NOT mislabel them as local!
  const invCommitted = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'inventory', 'community_inventory.json'), 'utf8'));
  const discRes = await (await fetch(`${baseUrl}/api/discoveries`)).json();
  assert.ok(
    invCommitted.discoveries.length > 0 && discRes.discoveries.length >= invCommitted.discoveries.length,
    `Expected >=${invCommitted.discoveries.length} discoveries matching inventory, got ${discRes.discoveries.length}`
  );
  const committedOnlySectors = new Set(
    (cfg.availableArchives || []).filter((a) => a.isContribution).map((a) => a.sectorId)
  );
  const contribEntries = discRes.discoveries.filter((d) =>
    committedOnlySectors.has(String(d.archiveName || ''))
  );
  assert.ok(contribEntries.length > 0, 'Expected at least one committed-only contribution discovery');
  for (const e of contribEntries) {
    assert.equal(e.discoveredBy?.isLocalSystem, false, 'Committed contribution must not be labeled local');
  }
});

test('committed contributions/ proof packets match inventory/community_inventory.json candidate parity', () => {
  const inv = JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, 'inventory', 'community_inventory.json'), 'utf8')
  );
  // Load ONLY verified committed contributions/ shards included in `inv.sectors` whose
  // `snapshotDigest` matches the committed inventory (newly pushed shards awaiting post-merge
  // `mint-inventory.yml` receipt minting have a newer snapshotDigest than `community_inventory.json`).
  const invSectorByPath = new Map((inv.sectors || []).map((s) => [String(s.shardPath || ''), s]));
  const contribRoot = path.join(REPO_ROOT, 'contributions');
  const regions = [
    { id: 'milky-way-heart', name: 'The heart of the Milky Way', archives: [] },
    { id: 'lmc', name: 'Large Magellanic Cloud', archives: [] },
  ];
  const matchedSectorIds = new Set();
  let expectedMatchedLegacyP1 = 0;
  let allInvSectorsMatched = true;
  for (const [relShard, invSec] of invSectorByPath.entries()) {
    const shardDir = path.join(REPO_ROOT, relShard);
    const manPath = path.join(shardDir, 'manifest.json');
    if (!fs.existsSync(manPath)) {
      allInvSectorsMatched = false;
      continue;
    }
    const man = JSON.parse(fs.readFileSync(manPath, 'utf8'));
    if (invSec.snapshotDigest && man.snapshotDigest !== invSec.snapshotDigest) {
      allInvSectorsMatched = false;
      continue;
    }
    const target = String(invSec.regionId || '').startsWith('lmc') ? regions[1] : regions[0];
    target.archives.push(shardDir);
    matchedSectorIds.add(String(invSec.sectorId || ''));
    expectedMatchedLegacyP1 += Number(invSec.p1ActiveCandidates || 0);
  }
  if ((inv.sectors || []).length > 0) {
    assert.ok(
      matchedSectorIds.size > 0,
      'Expected at least one committed sector to match inventory snapshotDigest'
    );
  }
  const totalDisplayedPlanetCandidates = regions.reduce(
    (sum, r) => sum + loadRegionCandidates(r).planetCandidateCount,
    0
  );
  const totalDisplayedLowConf = regions.reduce(
    (sum, r) => sum + loadRegionCandidates(r).lowConfidencePlanetCount,
    0
  );
  // Support both post-confidence-boundary inventories (which emit `totalLowConfidence` and count
  // only >=16-epoch HIGH-confidence discoveries in `totalPlanetCandidates`) and legacy inventories
  // prior to CI minting (where `totalPlanetCandidates` combined HIGH + LOW sparse candidates).
  if (typeof inv.totalLowConfidence === 'number') {
    const isLegacyDetV6 =
      inv.detectionVersion &&
      inv.detectionVersion !== 'det-v7-zero-rescan-vetoes' &&
      inv.detectionVersion !== 'det-v8-three-tier-evidence' &&
      inv.detectionVersion !== 'det-v9-visit-baseline-eb-morphology' &&
      inv.detectionVersion !== 'det-v10-empirical-noise-vetting' &&
      inv.detectionVersion !== 'det-v11-sysrem-early-veto';
    const legacyTwoPointIds = new Set();
    if (isLegacyDetV6) {
      for (const [relShard, invSec] of invSectorByPath.entries()) {
        const ppPath = path.join(REPO_ROOT, relShard, 'analysis', 'proof_packets.json');
        if (!fs.existsSync(ppPath)) continue;
        const pkts = JSON.parse(fs.readFileSync(ppPath, 'utf8'));
        for (const p of Array.isArray(pkts) ? pkts : []) {
          if (
            p.classification === 'transit_candidate' &&
            Number(p.planetAnalysis?.transit?.validInTransit || 0) < 3
          ) {
            legacyTwoPointIds.add(`${invSec.sectorId}:${p.starId}`);
          }
        }
      }
    }
    const expectedMatchedHighPlanets = (inv.discoveries || []).filter(
      (d) =>
        matchedSectorIds.has(String(d.sectorId || '')) &&
        d.confidence === 'HIGH' &&
        (d.tier === 'planet_candidate' || d.tier === 'confirmed_planet') &&
        d.classification !== 'microlensing_candidate' &&
        !legacyTwoPointIds.has(`${d.sectorId}:${d.starId}`)
    ).length;
    const expectedTotal =
      !isLegacyDetV6 &&
      allInvSectorsMatched &&
      !(inv.discoveries || []).some(
        (d) => d.tier === 'planet_candidate' && d.classification === 'microlensing_candidate'
      )
        ? inv.totalPlanetCandidates
        : expectedMatchedHighPlanets;
    assert.equal(
      totalDisplayedPlanetCandidates,
      expectedTotal,
      `Explorer displayed ${totalDisplayedPlanetCandidates} high-confidence candidates vs inventory ${expectedTotal}`
    );
  } else {
    const expectedTotal = allInvSectorsMatched
      ? inv.totalPlanetCandidates
      : expectedMatchedLegacyP1;
    assert.equal(
      totalDisplayedPlanetCandidates + totalDisplayedLowConf,
      expectedTotal,
      `Explorer displayed ${totalDisplayedPlanetCandidates + totalDisplayedLowConf} total candidates vs legacy inventory ${expectedTotal}`
    );
  }
});

test('mergeCommunityInventoryIntoDb aggregates shared tiles and prunes withdrawn discoveries', () => {
  const inv1 = {
    schemaVersion: 1,
    updatedAt: '2026-12-30T00:00:00Z',
    sectors: [
      { sectorId: 'test_sec_1', regionId: 'milky-way-heart', tileGx: 2, tileGy: 2, epochsCount: 7, masterStarsCount: 10000, contributors: ['a'], trustTier: 'ci_replay_verified' },
      { sectorId: 'test_sec_2', regionId: 'milky-way-heart', tileGx: 2, tileGy: 2, epochsCount: 8, masterStarsCount: 10000, contributors: ['b'], trustTier: 'ci_replay_verified' },
    ],
    discoveries: [
      { id: 'test:withdrawn:1', sectorId: 'test_sec_1', regionId: 'milky-way-heart', starId: 1, name: 'Test 1', candidateId: 'T1', tier: 'planet_candidate', classification: 'transit_candidate', raDeg: 0, decDeg: 0, medianAbMag: 18, epochCount: 7, trustTier: 'ci_replay_verified', contributor: 'a' },
    ],
  };
  const r1 = mergeCommunityInventoryIntoDb(inv1);
  assert.ok(r1.mergedDiscoveries >= 1);
  const inv2 = {
    schemaVersion: 1,
    updatedAt: '2026-12-30T00:01:00Z',
    sectors: inv1.sectors,
    discoveries: [],
  };
  const r2 = mergeCommunityInventoryIntoDb(inv2);
  assert.ok(r2.prunedDiscoveries >= 1);
});

test('theater.js avoids cross-module state ReferenceError and never labels missing epoch frames as ROMAN F146', () => {
  const src = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'theater.js'), 'utf8');
  assert.equal(/\bstate\.config\b/.test(src), false, 'theater.js must NOT reference app.js state.config');
  assert.equal(/\.slice\(0,\s*20\)/.test(src), false, 'theater.js must NOT truncate timelines to 20 epochs');
  assert.ok(
    src.includes('const hasPerEpochFrame =') && src.includes('epochIdx >= 0') && src.includes('? (hasPerEpochFrame ? item.epochStamps[epochIdx] : null)'),
    'drawIsolatedSingleStar must NOT substitute stampRef for missing per-epoch frames'
  );
  assert.equal(
    src.includes('VISUALIZATION (NO FRAME)'),
    false,
    'renderDetailFrame must never flash synthetic VISUALIZATION (NO FRAME) placeholders'
  );
  assert.ok(
    src.includes('function findNearestRealVisit(') && src.includes('const resolvedFrame = findNearestRealVisit(visits, idx);'),
    'renderDetailFrame must hold the nearest genuine Roman F146 cutout instead of placeholder graphics'
  );
  const filmstripFn = src.slice(src.indexOf('function buildDetailFilmstrip('), src.indexOf('function decodeMoverB64('));
  assert.equal(
    filmstripFn.includes('drawIsolatedSingleStar'),
    false,
    'buildDetailFilmstrip must only show genuine archived Roman F146 cutouts (no placeholder orbs)'
  );
  assert.ok(
    src.includes('function buildTransientPsfProfileSvg(') && src.includes('if (detailQcCardEl) detailQcCardEl.hidden = true;'),
    'new-source transient detail cards must show real 9x9 PSF cross-section + cutout and hide empty QC box'
  );
});

test('7-group Discovery Ledger supports movers, transients, evidence badges, and groupCounts', () => {
  const appSrc = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'app.js'), 'utf8');
  for (const grp of [
    'planet_or_lens',
    'solar_system_mover',
    'explosion_transient',
    'stellar_flare',
    'eclipsing_binary',
    'pulsating_rotating_variable',
    'unexplained_signal',
  ]) {
    assert.ok(appSrc.includes(grp), `app.js Discovery Ledger must include 7-group filter ${grp}`);
  }
  const invV2 = {
    schemaVersion: 2,
    updatedAt: '2026-12-30T16:30:00Z',
    sectors: [
      { sectorId: 'test_v2_sec', regionId: 'milky-way-heart', tileGx: 10, tileGy: 17, epochsCount: 8, masterStarsCount: 10000, contributors: ['a'], trustTier: 'ci_replay_verified' },
    ],
    discoveries: [],
    movers: [
      { id: 'test:mover:1', sectorId: 'test_v2_sec', regionId: 'milky-way-heart', trackId: 1, detector: 'WFI14', detections: 6, speedArcsecHr: 44.2, startRaDeg: 268.5, startDecDeg: -28.7, discoveryGroup: 'solar_system_mover', evidenceBadge: 'MOVING_TRACK_ADES', noveltyStatus: 'NOVEL_CANDIDATE', contributor: 'a' },
    ],
    transients: [
      { id: 'test:trans:1', sectorId: 'test_v2_sec', regionId: 'milky-way-heart', transientId: 1, detector: 'WFI14', raDeg: 268.54, decDeg: -28.65, peakSnr: 16.5, medianFlux: 310, nDetections: 6, nearExtendedHost: false, isNewSource: true, confidence: 'HIGH', discoveryGroup: 'explosion_transient', evidenceBadge: 'NEW_SOURCE_TRANSIENT', noveltyStatus: 'NOVEL_CANDIDATE', contributor: 'a' },
      { id: 'test:trans:missing_conf', sectorId: 'test_v2_sec', regionId: 'milky-way-heart', transientId: 2, detector: 'WFI14', raDeg: 268.55, decDeg: -28.66, peakSnr: 10.2, medianFlux: 180, nDetections: 4, nearExtendedHost: false, isNewSource: true, discoveryGroup: 'explosion_transient', evidenceBadge: 'NEW_SOURCE_TRANSIENT', noveltyStatus: 'NOVEL_CANDIDATE', contributor: 'a' },
    ],
  };
  const rAdd = mergeCommunityInventoryIntoDb(invV2);
  assert.ok(rAdd.mergedDiscoveries >= 3, 'Movers and transients from inventory v2 must merge into ledger');
  const dbAfterAdd = JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, 'out', 'discoveries_db.json'), 'utf8')
  );
  const mergedMover = dbAfterAdd.discoveries.find((d) => d.id === 'test:mover:1');
  assert.ok(mergedMover?.orbitalRegime?.includes('Main-Belt'), 'Mover must derive orbitalRegime');
  assert.ok(
    mergedMover?.threatClass?.includes('Unassessed'),
    'Rate-only mover must keep neutral Unassessed threatClass until orbital evidence exists'
  );
  const mergedTrans = dbAfterAdd.discoveries.find((d) => d.id === 'test:trans:1');
  assert.equal(mergedTrans?.isNewSource, true, 'isNewSource must persist on merged inventory transient');
  assert.equal(mergedTrans?.isInventoryTransient, true, 'isInventoryTransient must persist on merged inventory transient');
  assert.equal(mergedTrans?.confidence, 'HIGH', 'Explicitly HIGH inventory new-source transient must retain HIGH confidence');
  const mergedTransDefault = dbAfterAdd.discoveries.find((d) => d.id === 'test:trans:missing_conf');
  assert.equal(mergedTransDefault?.confidence, 'MEDIUM', 'Missing transient confidence must default conservatively to MEDIUM (parity with build-pages.mjs)');
  // Legacy f41fff2 safety label without orbital proof MUST downgrade to neutral Unassessed on merge!
  mergeCommunityInventoryIntoDb({
    ...invV2,
    movers: [
      {
        ...invV2.movers[0],
        id: 'test:mover:legacy_safe',
        trackId: 2,
        orbitalRegime: 'Main-Belt Asteroid (rate est.)',
        threatClass: 'Non-NEO · Safe',
        earthMoidAu: null,
      },
      {
        ...invV2.movers[0],
        id: 'test:mover:verified_orbit',
        trackId: 3,
        orbitalRegime: 'Outer Main-Belt',
        threatClass: 'Non-NEO · Safe',
        orbitVerified: true,
        knownObject: '(28949) 2000 WV100',
        earthMoidAu: 1.99,
      },
    ],
  });
  const dbAfterLegacy = JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, 'out', 'discoveries_db.json'), 'utf8')
  );
  const legMover = dbAfterLegacy.discoveries.find((d) => d.id === 'test:mover:legacy_safe');
  assert.ok(
    legMover?.threatClass?.includes('Unassessed'),
    `Legacy rate-only Safe label with earthMoidAu:null must downgrade to Unassessed, got ${legMover?.threatClass}`
  );
  const verMover = dbAfterLegacy.discoveries.find((d) => d.id === 'test:mover:verified_orbit');
  assert.equal(verMover?.orbitVerified, true, 'Genuine orbitVerified provenance must persist');
  assert.equal(verMover?.threatClass, 'Non-NEO · Safe', 'Verified non-NEO orbit must retain Safe label');
  assert.equal(verMover?.earthMoidAu, 1.99, 'Genuine earthMoidAu must persist');
  // Clean up test entries so discoveries_db.json stays clean
  const rClean = mergeCommunityInventoryIntoDb({
    schemaVersion: 2,
    updatedAt: '2026-12-30T16:31:00Z',
    sectors: invV2.sectors,
    discoveries: [],
    movers: [],
    transients: [],
  });
  assert.ok(rClean.prunedDiscoveries >= 2, 'Withdrawn movers and transients must prune cleanly');
  const srvSrc = fs.readFileSync(path.join(REPO_ROOT, 'web', 'server.mjs'), 'utf8');
  assert.ok(
    srvSrc.includes('inv.schemaVersion !== 1 && inv.schemaVersion !== 2'),
    'syncCommunityInventoryFromRepo must accept both schemaVersion 1 and 2'
  );
  assert.equal(
    srvSrc.includes("noveltyStatus: novelty || 'UNCHECKED'"),
    false,
    'classifyForHobbyist must not overwrite derived seven-group noveltyStatus'
  );
  // Confidence boundary check: 7-epoch transit is retained at LOW confidence (isPlanetCandidate=false),
  // while 16-epoch transit crosses into HIGH confidence (isPlanetCandidate=true)!
  const makeTransitPkt = (nEp) => ({
    starId: 42,
    classification: 'transit_candidate',
    vettingStatus: 'PASS',
    maxDipSigma: 6.2,
    maxSpikeSigma: 1.1,
    raDeg: 268.5,
    decDeg: -28.7,
    medianAbMag: 18.5,
    amplitudeMag: 0.04,
    planetAnalysis: {
      validEpochsUsed: nEp,
      transit: { depth: 0.015, periodHr: 3.0, blsSnr: 9.5, regime: 'jupiter', estRadiusEarth: 12.0, validInTransit: 4 },
    },
    lightCurve: Array.from({ length: nEp }, (_, i) => ({
      hours: i * 0.5,
      flux: 1000,
      fluxErr: 5,
      relFlux: i === 3 ? 0.985 : 1.0,
      dqClean: true,
    })),
  });
  const lowC = classifyForHobbyist(makeTransitPkt(7), null, 'gbtds_f1_wfi01');
  assert.equal(lowC.confidence, 'LOW');
  assert.equal(lowC.isPlanetCandidate, false, '7-epoch candidate must NOT cross HIGH discovery boundary');
  assert.equal(lowC.isLowConfidencePlanet, true, '7-epoch candidate must be retained as low-confidence follow-up');
  const spoofedLow = classifyForHobbyist({ ...makeTransitPkt(7), confidence: 'HIGH' }, null, 'gbtds_f1_wfi01');
  assert.equal(spoofedLow.confidence, 'LOW', '7-epoch packet must NEVER spoof HIGH confidence');
  assert.equal(spoofedLow.isPlanetCandidate, false);
  for (const spoofGrp of ['explosion_transient', 'solar_system_mover']) {
    const grpSpoof = classifyForHobbyist(
      { ...makeTransitPkt(7), discoveryGroup: spoofGrp },
      null,
      'gbtds_f1_wfi01'
    );
    assert.equal(grpSpoof.confidence, 'LOW', `7-epoch transit must NEVER spoof HIGH via discoveryGroup=${spoofGrp}`);
    assert.equal(grpSpoof.isPlanetCandidate, false);
  }
  const badgeSpoof = classifyForHobbyist(
    { ...makeTransitPkt(7), confidence: 'LOW', evidenceBadge: 'NEW_SOURCE_TRANSIENT' },
    null,
    'gbtds_f1_wfi01'
  );
  assert.equal(badgeSpoof.confidence, 'LOW', '7-epoch transit must NEVER spoof HIGH via evidenceBadge=NEW_SOURCE_TRANSIENT');
  assert.equal(badgeSpoof.isPlanetCandidate, false);
  const twoPtPkt = makeTransitPkt(16);
  twoPtPkt.planetAnalysis.transit.validInTransit = 2;
  const twoPtRes = classifyForHobbyist(twoPtPkt, null, 'gbtds_f1_wfi01');
  assert.equal(twoPtRes.isPlanetCandidate, false, '2-point transit must NOT be promoted to planet candidate (Rust/Node parity)');
  const mixedDirty = makeTransitPkt(18);
  mixedDirty.planetAnalysis.validEpochsUsed = 7;
  mixedDirty.lightCurve = mixedDirty.lightCurve.map((pt, i) => ({ ...pt, dqClean: i < 7 }));
  const dirtyRes = classifyForHobbyist(mixedDirty, null, 'gbtds_f1_wfi01');
  assert.equal(dirtyRes.epochCount, 7, 'Clean epochCount must be reported instead of raw 18');
  assert.equal(dirtyRes.confidence, 'LOW', '7 clean out of 18 raw epochs must remain LOW confidence');
  assert.equal(dirtyRes.isPlanetCandidate, false);
  const highC = classifyForHobbyist(makeTransitPkt(16), null, 'gbtds_f1_wfi01');
  assert.equal(highC.confidence, 'HIGH');
  assert.equal(highC.isPlanetCandidate, true, '16-epoch vetted candidate must cross HIGH discovery boundary');

  // Phase 1 3-tier confidence: MEDIUM preserved on >=16 ep, <16 ep cannot spoof MEDIUM, VETOED excluded!
  const medC = classifyForHobbyist(
    { ...makeTransitPkt(16), confidence: 'MEDIUM', confidenceReasons: ['ODD_EVEN_AMBIGUOUS'] },
    null,
    'gbtds_f1_wfi01'
  );
  assert.equal(medC.confidence, 'MEDIUM');
  assert.equal(medC.isPlanetCandidate, false);
  assert.equal(medC.isMediumConfidencePlanet, true);
  assert.deepEqual(medC.confidenceReasons, ['ODD_EVEN_AMBIGUOUS']);

  const spoofMed = classifyForHobbyist({ ...makeTransitPkt(7), confidence: 'MEDIUM' }, null, 'gbtds_f1_wfi01');
  assert.equal(spoofMed.confidence, 'LOW', '7-epoch packet must NEVER spoof MEDIUM confidence');
  assert.equal(spoofMed.isPlanetCandidate, false);

  const vetoedC = classifyForHobbyist(
    { ...makeTransitPkt(16), confidence: 'VETOED', vettingStatus: 'PSF_MISMATCH' },
    null,
    'gbtds_f1_wfi01'
  );
  assert.equal(vetoedC.confidence, 'VETOED');
  assert.equal(vetoedC.isPlanetCandidate, false);

  // Astra P0 #3: all-DQ-invalid flare with fabricated validEpochsUsed=16 must NEVER become HIGH or MEDIUM!
  const allInvalidFlare = {
    ...makeTransitPkt(16),
    classification: 'stellar_flare',
    discoveryGroup: 'stellar_flare',
    confidence: 'HIGH',
    planetAnalysis: { validEpochsUsed: 16, flare: { deltaChi2: 90, l1oSnr: 6 } },
    lightCurve: Array.from({ length: 16 }, (_, i) => ({
      hours: i * 0.5,
      flux: 1000,
      fluxErr: 5,
      relFlux: i === 5 ? 1.2 : 1.0,
      dqClean: false,
    })),
  };
  const invFlareRes = classifyForHobbyist(allInvalidFlare, null, 'gbtds_f1_wfi01');
  assert.equal(invFlareRes.epochCount, 0, '0 clean points must yield epochCount=0, never fallback to validEpochsUsed');
  assert.equal(invFlareRes.confidence, 'INSUFFICIENT', 'All-DQ-invalid packet must be INSUFFICIENT');
  assert.equal(invFlareRes.isPlanetCandidate, false);

  // Astra P0 #4: VETOED and INSUFFICIENT inventory entries must NEVER enter discoveries DB!
  const mergeVetoInv = {
    schemaVersion: 2,
    updatedAt: '2026-12-31T12:00:00Z',
    sectors: [],
    discoveries: [
      {
        id: 'test:vetoed:1',
        sectorId: 'gbtds_f1_wfi01',
        regionId: 'milky-way-heart',
        starId: 1,
        name: 'Vetoed Star',
        candidateId: 'V1',
        classification: 'transit_candidate',
        tier: 'planet_candidate',
        discoveryGroup: 'planet_or_lens',
        confidence: 'VETOED',
        raDeg: 266.4,
        decDeg: -29.0,
        epochCount: 20,
      },
      {
        id: 'test:insuff:2',
        sectorId: 'gbtds_f1_wfi01',
        regionId: 'milky-way-heart',
        starId: 2,
        name: 'Insuff Star',
        candidateId: 'I2',
        classification: 'stellar_flare',
        tier: 'stellar_flare',
        discoveryGroup: 'stellar_flare',
        confidence: 'INSUFFICIENT',
        raDeg: 266.4,
        decDeg: -29.0,
        epochCount: 20,
      },
    ],
  };
  const mergeVetoRes = mergeCommunityInventoryIntoDb(mergeVetoInv);
  assert.equal(mergeVetoRes.mergedDiscoveries, 0, 'VETOED and INSUFFICIENT inventory entries must never merge');

  // VSX-known stellar flare must retain detectionTier='known_system_redetected'
  const vsxFlare = classifyForHobbyist(
    {
      ...makeTransitPkt(20),
      classification: 'stellar_flare',
      discoveryGroup: 'stellar_flare',
      confidence: 'MEDIUM',
      planetAnalysis: { validEpochsUsed: 20, flare: { deltaChi2: 80, l1oSnr: 5 } },
    },
    { vsx: { name: 'V* TEST FLARE', varType: 'UV', sepArcsec: 0.2 } },
    'gbtds_f6_wfi06'
  );
  assert.equal(vsxFlare.detectionTier, 'known_system_redetected');
  assert.equal(vsxFlare.confidence, 'MEDIUM');
});

test('GET /api/discoveries/detail serves stellar & mover details and sky overlay hooks exist', async (t) => {
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise((resolve) => {
    server.closeAllConnections?.();
    server.close(resolve);
  }));

  const addr = server.address();
  const baseUrl = `http://127.0.0.1:${addr.port}`;

  const missingRes = await fetch(`${baseUrl}/api/discoveries/detail`);
  assert.equal(missingRes.status, 400);

  const notFoundRes = await fetch(`${baseUrl}/api/discoveries/detail?id=nonexistent_id_12345`);
  assert.equal(notFoundRes.status, 404);

  const listRes = await fetch(`${baseUrl}/api/discoveries`);
  assert.equal(listRes.status, 200);
  const listData = await listRes.json();
  assert.ok(Array.isArray(listData.discoveries) && listData.discoveries.length > 0);

  const stellarEntry = listData.discoveries.find(
    (d) => d.discoveryGroup !== 'solar_system_mover' && d.discoveryGroup !== 'explosion_transient'
  );
  assert.ok(stellarEntry, 'Expected at least one stellar discovery in DB');
  const stellarRes = await fetch(`${baseUrl}/api/discoveries/detail?id=${encodeURIComponent(stellarEntry.id)}`);
  assert.equal(stellarRes.status, 200);
  const stellarPayload = await stellarRes.json();
  assert.equal(stellarPayload.ok, true);
  assert.equal(stellarPayload.entry.id, stellarEntry.id);
  assert.ok(stellarPayload.detail && stellarPayload.detail.friendlyName);
  assert.equal(stellarPayload.detail.confidence, stellarEntry.confidence);

  const moverEntry = listData.discoveries.find((d) => d.discoveryGroup === 'solar_system_mover');
  if (moverEntry) {
    const moverRes = await fetch(`${baseUrl}/api/discoveries/detail?id=${encodeURIComponent(moverEntry.id)}`);
    assert.equal(moverRes.status, 200);
    const moverPayload = await moverRes.json();
    assert.equal(moverPayload.ok, true);
    assert.equal(moverPayload.detail.discoveryGroup, 'solar_system_mover');
    assert.equal(moverPayload.detail.threatClass, 'Unassessed · Needs Orbit');
    assert.equal(moverPayload.detail.lightCurve.length, 0, 'Mover detail must not fabricate stellar lightCurve points');
    assert.ok(Array.isArray(moverPayload.detail.trackPoints) && moverPayload.detail.trackPoints.length >= 2, 'Mover detail must provide astrometric trackPoints');
  }

  const indexHtml = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'index.html'), 'utf8');
  const appSrc = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'app.js'), 'utf8');
  const theaterSrc = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'theater.js'), 'utf8');
  assert.ok(indexHtml.includes('id="btn-toggle-discoveries"'), 'index.html must include sky discoveries toggle');
  assert.ok(
    appSrc.includes('drawDiscoveryPinsOnSky') && appSrc.includes('hitTestDiscoveryPin') && appSrc.includes('openDiscoveryDetailFromSky'),
    'app.js must wire sky discovery pins, hit-testing, and click-to-detail'
  );
  assert.ok(theaterSrc.includes('openStandaloneDetail'), 'theater.js must expose openStandaloneDetail');
  assert.ok(theaterSrc.includes('buildMoverTrajectorySvg'), 'theater.js must render astrometric sky trajectory for movers');
});

test('Unified frontend supports read-only GitHub Pages mode with zero double coding', () => {
  const pubHtml = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'index.html'), 'utf8');
  const pubJs = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'app.js'), 'utf8');
  const pubCss = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'styles.css'), 'utf8');
  const builder = fs.readFileSync(path.join(REPO_ROOT, 'web', 'build-pages.mjs'), 'utf8');
  const deployWf = fs.readFileSync(path.join(REPO_ROOT, '.github', 'workflows', 'deploy-pages.yml'), 'utf8');
  assert.equal(fs.existsSync(path.join(REPO_ROOT, 'web', 'pages')), false, 'web/pages/ must not exist (single unified frontend in web/public/)');
  assert.ok(pubJs.includes('window.__ROMAN_STATIC_PAGES__'), 'app.js must support static GitHub Pages mode');
  assert.ok(pubJs.includes("document.querySelectorAll('[data-requires-backend=\"true\"]').forEach((el) => el.remove())"), 'app.js must strip backend DOM nodes in static Pages mode');
  assert.ok(pubJs.includes("key === 'r' && !IS_STATIC_PAGES"), 'app.js must block R replay shortcut in static Pages mode');
  assert.ok(pubCss.includes('body.static-pages [data-requires-backend="true"]'), 'styles.css must hide backend scan controls in static-pages mode');
  assert.ok(pubHtml.includes('id="about-backdrop"'), 'index.html must include shared About Roman survey modal');
  assert.ok(pubHtml.includes('id="algo-backdrop"'), 'index.html must include shared Algorithm & Methodology modal');
  assert.ok(pubHtml.includes('id="popout-reported-bar"'), 'index.html must include designated Reported by bar in detail view');
  assert.ok(builder.includes("'algorithm-docs.js'"), 'build-pages.mjs must bundle algorithm-docs.js into static Pages');
  assert.ok(builder.includes("path.join(REPO_ROOT, 'web', 'public')"), 'build-pages.mjs must build directly from web/public/');
  assert.ok(deployWf.includes('workflow_run:'), 'deploy-pages.yml must trigger after Mint completes so fresh minted inventory deploys');
});

test('Algorithm documentation covers all 7 discovery groups with verified Markdown pages and DOI references', async () => {
  const { ALGORITHM_DOCS } = await import('./public/algorithm-docs.js');
  const expectedGroups = [
    ['planet_or_lens', 'planets-and-lenses.md'],
    ['solar_system_mover', 'asteroids-and-movers.md'],
    ['explosion_transient', 'supernovae-and-transients.md'],
    ['stellar_flare', 'stellar-flares.md'],
    ['eclipsing_binary', 'eclipsing-binaries.md'],
    ['pulsating_rotating_variable', 'variable-stars.md'],
    ['unexplained_signal', 'unexplained-signals.md'],
  ];
  assert.ok(fs.existsSync(path.join(REPO_ROOT, 'docs', 'algorithms', 'README.md')), 'docs/algorithms/README.md must exist');
  for (const [grp, slug] of expectedGroups) {
    const doc = ALGORITHM_DOCS[grp];
    assert.ok(doc, `ALGORITHM_DOCS missing ${grp}`);
    assert.ok(doc.summary && doc.summary.length > 40, `${grp} summary must be populated`);
    assert.ok(Array.isArray(doc.steps) && doc.steps.length >= 3, `${grp} must list detection steps`);
    assert.ok(Array.isArray(doc.vetoes) && doc.vetoes.length >= 3, `${grp} must list QC vetoes`);
    assert.ok(Array.isArray(doc.references) && doc.references.length >= 3, `${grp} must include peer-reviewed references`);
    for (const ref of doc.references) {
      assert.match(ref.url, /^https:\/\/(doi\.org|arxiv\.org)\//, `${grp} reference URL must be a DOI or arXiv link`);
    }
    const mdPath = path.join(REPO_ROOT, 'docs', 'algorithms', slug);
    assert.ok(fs.existsSync(mdPath), `Missing repository doc ${mdPath}`);
    for (const mod of doc.sourceModules || []) {
      assert.ok(fs.existsSync(path.join(REPO_ROOT, mod)), `${grp} cites missing source module ${mod}`);
    }
  }
});

test('build-pages.mjs matches Rust proof_packet schema, circular RA midpoint, and mover rate boundaries', async () => {
  const { deriveMoverRegime, circularMidRaDeg, compactPacketDetail, normalizeConfidence } = await import('./build-pages.mjs');

  // 1. Mover regime parity with Rust transients.rs (>110"/hr for Possible NEO, <=55 Main-Belt, <=110 Elevated)
  assert.equal(deriveMoverRegime(4.0).orbitalRegime, 'Slow / Outer-Belt Rate');
  assert.equal(deriveMoverRegime(35.0).orbitalRegime, 'Main-Belt-Like Rate');
  assert.equal(deriveMoverRegime(80.0).orbitalRegime, 'Elevated Rate');
  assert.equal(deriveMoverRegime(125.0).orbitalRegime, 'Fast Rate · Possible NEO');
  assert.equal(deriveMoverRegime(125.0).threatClass, 'Unassessed · Needs Orbit');

  // 2. Circular RA midpoint across 0/360 wrap boundary
  const wrappedMid = circularMidRaDeg(359.9, 0.1);
  assert.ok(wrappedMid < 0.05 || wrappedMid > 359.95, `Expected wrapped RA midpoint near 0°, got ${wrappedMid}`);
  assert.ok(Math.abs(circularMidRaDeg(267.0, 267.2) - 267.1) < 1e-6);

  // 3. Rust proof_packet field names: transit/depth, fluxErr/flux, gaiaDr3, confirmedExoplanet
  const pkt = {
    starId: 42,
    medianSnr: 120.4,
    varChi2Red: 15.2,
    vettingStatus: 'PASS',
    planetAnalysis: {
      transit: { blsSnr: 11.4, depth: 0.024 },
      microlensing: { aMax: 1.0, deltaChi2: 0 },
      flare: { deltaChi2: 0 },
    },
    lightCurve: [
      { hoursSinceStart: 0.0, flux: 1000, fluxErr: 2.5, relFlux: 1.0, dqClean: true },
      { hoursSinceStart: 1.0, flux: 976, fluxErr: 2.44, relFlux: 0.976, dqClean: true },
    ],
  };
  const reg = { gaiaDr3: { sourceId: '4057437741823293952', photVariableFlag: 'VARIABLE' } };
  const entry = {
    id: 'test:42',
    starId: 42,
    archiveName: 'gbtds_f1_wfi01',
    name: 'Planet #1',
    tier: 'planet_candidate',
    discoveryGroup: 'planet_or_lens',
    evidenceBadge: 'TRANSIT_DIP',
    noveltyStatus: 'NOVEL_CANDIDATE',
    confidence: 'MEDIUM',
    epochCount: 35,
    spanHours: 5.2,
    raDeg: 268.1,
    decDeg: -28.4,
    medianAbMag: 18.2,
    reportedBy: 'rokyholler',
    trustTier: 'ci_replay_verified',
  };
  const detail = compactPacketDetail(pkt, reg, entry);
  assert.equal(detail.algoMetrics.blsSnr, 11.4, 'Must read Rust pa.transit.blsSnr');
  assert.equal(detail.algoMetrics.blsDepthPct, 2.4, 'Must read Rust pa.transit.depth');
  assert.equal(detail.lightCurve[0].relFluxErr, 0.0025, 'Must compute real relFluxErr from fluxErr/flux instead of 1% fallback');
  assert.equal(detail.catalogLabel, 'Gaia DR3 4057437741823293952 (Variable)', 'Must read Rust regEntry.gaiaDr3 and photVariableFlag');
  const constantReg = { gaiaDr3: { sourceId: '4057437741823293952', photVariableFlag: 'CONSTANT' } };
  const detailConst = compactPacketDetail(pkt, constantReg, entry);
  assert.equal(detailConst.catalogLabel, 'Gaia DR3 4057437741823293952', 'Gaia photVariableFlag=CONSTANT must NOT be labeled (Variable)');
  assert.equal(normalizeConfidence('', 5, true), 'MEDIUM', 'Missing transient confidence must default to MEDIUM');

  // 4. Live server classifyForHobbyist vs static compactPacketDetail baseline-normalized relFluxErr parity!
  const deepDipPkt = {
    ...pkt,
    lightCurve: [
      { hours: 0.0, hoursSinceStart: 0.0, flux: 532.7, fluxErr: 5.3, relFlux: 1.0, dqClean: true },
      { hours: 1.0, hoursSinceStart: 1.0, flux: 95.62, fluxErr: 4.74, relFlux: 0.1795, dqClean: true },
    ],
  };
  const staticDeep = compactPacketDetail(deepDipPkt, null, entry);
  const liveDeep = classifyForHobbyist(deepDipPkt, { epochsCount: 35, timeSpanHours: 5.2, archiveName: 'gbtds_f4_wfi17' }, '/tmp/gbtds_f4_wfi17');
  assert.equal(staticDeep.lightCurve[1].relFluxErr, 0.0089, 'Static relFluxErr must scale by |relFlux|');
  assert.equal(liveDeep.lightCurve[1].relFluxErr, staticDeep.lightCurve[1].relFluxErr, 'Live and static relFluxErr must match identically');

  // 5. Verify live server does NOT trap catalog-star ERUPTIVE_OUTBURST entries in stationary new_sources.json lookup
  const srvSrc = fs.readFileSync(path.join(REPO_ROOT, 'web', 'server.mjs'), 'utf8');
  assert.ok(srvSrc.includes('const isNewSourceTransient ='), 'server.mjs must only route stationary new_source_transient to new_sources.json');
  const theaterSrc = fs.readFileSync(path.join(REPO_ROOT, 'web', 'public', 'theater.js'), 'utf8');
  assert.ok(theaterSrc.includes('Catalog-Star Eruptive Outburst'), 'theater.js must distinguish catalog-star outbursts from stationary new sources');
});

test('Issue #32: contributorStats preserves non-zero verified sectors after deepening and detail loads from active shardPath', async (t) => {
  // 1. getCommunityInventoryStatus prefers inv.contributorStats directly and exposes verified/pioneer/active/epochs!
  const mockInv = {
    schemaVersion: 2,
    updatedAt: '2027-01-02T00:00:00Z',
    totalEpochs: 35,
    totalStarsTracked: 10000,
    totalPlanetCandidates: 1,
    totalKnownSystems: 0,
    contributors: ['thaumoscientific', 'rokyholler'],
    contributorStats: [
      {
        handle: 'rokyholler',
        verifiedSectors: 121,
        pioneerSectors: 63,
        activeSectors: 121,
        verifiedEpochs: 4235,
        highCount: 40,
        mediumCount: 20,
        lowCount: 5,
        totalDiscoveries: 65,
      },
      {
        handle: 'thaumoscientific',
        verifiedSectors: 16,
        pioneerSectors: 12,
        activeSectors: 0,
        verifiedEpochs: 112,
        highCount: 4,
        mediumCount: 2,
        lowCount: 1,
        totalDiscoveries: 7,
      },
    ],
    sectors: [
      {
        sectorId: 'gbtds_f6_wfi12',
        regionId: 'milky-way-heart',
        epochsCount: 35,
        masterStarsCount: 10000,
        contributors: ['thaumoscientific', 'rokyholler'],
        pioneer: 'thaumoscientific',
        pioneerVerifiedAt: '2026-12-31T00:05:04Z',
        activeContributor: 'rokyholler',
        shardPath: 'contributions/gbtds_f6_wfi12/rokyholler',
      },
    ],
    discoveries: [],
  };
  const status = getCommunityInventoryStatus(mockInv);
  assert.equal(status.contributorStats.length, 2);
  const thaumo = status.contributorStats.find((c) => c.handle === 'thaumoscientific');
  assert.ok(thaumo, 'thaumoscientific must remain in contributorStats after deepening');
  assert.equal(thaumo.sectorsCount, 16);
  assert.equal(thaumo.verifiedSectors, 16);
  assert.equal(thaumo.pioneerSectors, 12);
  assert.equal(thaumo.verifiedEpochs, 112);

  // 2. resolveSectorShardDirs prioritizes sector.shardPath / sector.activeContributor over discoveredBy.host!
  const fakeRoot = fs.mkdtempSync(path.join(REPO_ROOT, 'out', 'tmp_issue32_detail_'));
  t.after(() => fs.rmSync(fakeRoot, { recursive: true, force: true }));
  const pioneerDir = path.join(fakeRoot, 'contributions', 'gbtds_f6_wfi12', 'thaumoscientific');
  const activeDir = path.join(fakeRoot, 'contributions', 'gbtds_f6_wfi12', 'rokyholler');
  fs.mkdirSync(path.join(pioneerDir, 'analysis'), { recursive: true });
  fs.mkdirSync(path.join(activeDir, 'analysis'), { recursive: true });

  const resolved = resolveSectorShardDirs('gbtds_f6_wfi12', {
    isTransientChannel: false,
    ownerHost: 'thaumoscientific',
    inv: mockInv,
    repoRoot: fakeRoot,
    regions: [],
  });
  assert.equal(
    path.resolve(resolved[0]),
    path.resolve(activeDir),
    'Stellar detail lookup must prioritize active sector.shardPath/activeContributor over Pioneer discoveredBy.host'
  );
  assert.equal(
    path.resolve(resolved[1]),
    path.resolve(pioneerDir),
    'Pioneer shard should remain as secondary fallback after active shard'
  );

  // 3. End-to-end HTTP /api/discoveries/detail test with Pioneer-credited discovery whose active
  //    shard belongs to a different contributor (`gbtds_f6_wfi12`: thaumoscientific pioneer, rokyholler active)!
  const activePktsPath = path.join(REPO_ROOT, 'contributions', 'gbtds_f6_wfi12', 'rokyholler', 'analysis', 'proof_packets.json');
  if (fs.existsSync(activePktsPath)) {
    const activePkts = JSON.parse(fs.readFileSync(activePktsPath, 'utf8'));
    const activeStar = Array.isArray(activePkts) && activePkts.length > 0 ? activePkts[0] : null;
    if (activeStar) {
      const cachePath = path.join(REPO_ROOT, 'out', 'community_inventory_cache.json');
      const dbPath = path.join(REPO_ROOT, 'out', 'discoveries_db.json');
      const prevCache = fs.existsSync(cachePath) ? fs.readFileSync(cachePath) : null;
      const prevDb = fs.existsSync(dbPath) ? fs.readFileSync(dbPath) : null;
      const syntheticId = `milky-way-heart:gbtds_f6_wfi12:${activeStar.starId}`;
      const invWithPioneer = {
        schemaVersion: 2,
        updatedAt: '2099-01-01T00:00:00Z',
        totalSectors: 1,
        totalEpochs: 35,
        totalStarsTracked: 10000,
        totalPlanetCandidates: 0,
        totalKnownSystems: 0,
        contributors: ['thaumoscientific', 'rokyholler'],
        contributorStats: mockInv.contributorStats,
        sectors: [
          {
            sectorId: 'gbtds_f6_wfi12',
            regionId: 'milky-way-heart',
            tileGx: 10,
            tileGy: 17,
            epochsCount: 35,
            masterStarsCount: 10000,
            contributors: ['thaumoscientific', 'rokyholler'],
            pioneer: 'thaumoscientific',
            pioneerVerifiedAt: '2026-12-31T00:05:04Z',
            activeContributor: 'rokyholler',
            shardPath: 'contributions/gbtds_f6_wfi12/rokyholler',
            trustTier: 'ci_replay_verified',
          },
        ],
        discoveries: [
          {
            id: syntheticId,
            sectorId: 'gbtds_f6_wfi12',
            regionId: 'milky-way-heart',
            starId: activeStar.starId,
            name: `Star #${activeStar.starId}`,
            candidateId: `Star #${activeStar.starId}`,
            tier: 'variable_star',
            classification: activeStar.classification || 'pulsating_variable',
            discoveryGroup: 'pulsating_rotating_variable',
            evidenceBadge: 'PERIODIC_WAVE',
            noveltyStatus: 'NOVEL_CANDIDATE',
            confidence: 'HIGH',
            raDeg: activeStar.raDeg || 268.5,
            decDeg: activeStar.decDeg || -28.6,
            medianAbMag: activeStar.medianAbMag || 18.0,
            epochCount: 35,
            trustTier: 'ci_replay_verified',
            contributor: 'thaumoscientific',
            sectorPioneer: 'thaumoscientific',
            deepenedBy: 'rokyholler',
          },
        ],
        movers: [],
        transients: [],
      };
      fs.mkdirSync(path.dirname(cachePath), { recursive: true });
      fs.writeFileSync(cachePath, JSON.stringify(invWithPioneer, null, 2));
      await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
      t.after(async () => {
        if (prevCache !== null) fs.writeFileSync(cachePath, prevCache);
        else fs.rmSync(cachePath, { force: true });
        if (prevDb !== null) fs.writeFileSync(dbPath, prevDb);
        else fs.rmSync(dbPath, { force: true });
        await new Promise((resolve) => {
          server.closeAllConnections?.();
          server.close(resolve);
        });
      });
      const addr = server.address();
      const detailRes = await fetch(
        `http://127.0.0.1:${addr.port}/api/discoveries/detail?id=${encodeURIComponent(syntheticId)}`
      );
      assert.equal(detailRes.status, 200);
      const detailPayload = await detailRes.json();
      assert.equal(detailPayload.ok, true);
      assert.equal(detailPayload.detail.reportedBy, 'thaumoscientific');
      assert.equal(detailPayload.detail.sectorPioneer, 'thaumoscientific');
      assert.equal(detailPayload.detail.deepenedBy, 'rokyholler');
      assert.ok(
        Array.isArray(detailPayload.detail.lightCurve) && detailPayload.detail.lightCurve.length >= 20,
        `Expected deep active light curve (>=20 pts) from rokyholler's active shard, got ${detailPayload.detail.lightCurve?.length}`
      );
    }
  }
});
