/**
 * Planet Scan — Calm Roman Space Telescope Research Interface (Strictly Our Data Only)
 *
 * Design principles:
 * 1. Single progress bar below the sky image — zero visual clutter or duplicate bars.
 * 2. Stars showing variations are highlighted calmly right in the sky image (no popup).
 * 3. When a planet candidate (or confirmed planet win) is detected, automatically opens
 *    the Detailed Candidate View: isolated single-star image timeline playing in a loop
 *    alongside real Roman F146 analytical plots (photometric light curve + ±1σ error bars
 *    + neighbor reference curves + fitted model + astrometric centroid stability).
 */

const prefersReducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
const GRID_COLS = 20;
const GRID_ROWS = 22;

function escapeHtml(str) {
  return String(str ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function clamp01(x) {
  return Math.max(0, Math.min(1, x));
}

export function createStarlightTheater({ getCamera, animateCameraTo, getTileByGrid, requestSkyRender }) {
  const view = document.getElementById('theater-view');
  const backBtn = document.getElementById('theater-back-btn');
  const closeBtn = document.getElementById('theater-close-btn');

  const scanLivePill = document.getElementById('scan-live-pill');
  const scanPulseDot = document.getElementById('scan-pulse-dot');
  const scanLiveLabel = document.getElementById('scan-live-label');
  const scanPauseBtn = document.getElementById('scan-pause-btn');
  const scanSpeedBtn = document.getElementById('scan-speed-btn');
  const scanRescanBtn = document.getElementById('scan-rescan-btn');
  const scanSyncBtn = document.getElementById('scan-sync-btn');

  const kickerEl = document.getElementById('theater-kicker');
  const headlineEl = document.getElementById('theater-headline');
  const subcopyEl = document.getElementById('theater-subcopy');

  const stageEl = document.getElementById('theater-stage');
  const tileBgImg = document.getElementById('theater-tile-bg');
  const canvas = document.getElementById('theater-canvas');
  const ctx = canvas.getContext('2d');
  const stageBadgeEl = document.getElementById('theater-stage-badge');
  const modeTabsEl = document.getElementById('theater-mode-tabs');
  const peakCalloutEl = document.getElementById('theater-peak-callout');

  const skyScanHudEl = document.getElementById('sky-scan-hud');
  const skyHudDotEl = document.getElementById('sky-hud-dot');
  const skyHudTextEl = document.getElementById('sky-hud-text');

  // Single Data-Coverage-Honest Progress Bar below the sky image
  const singleBarEl = document.getElementById('scan-single-bar');
  const singleBarStatusEl = document.getElementById('single-bar-status');
  const singleBarPctEl = document.getElementById('single-bar-pct');
  const singleBarFillEl = document.getElementById('single-bar-fill');
  const singleBarSubEl = document.getElementById('single-bar-sub');
  const covAvailZoneEl = document.getElementById('coverage-avail-zone');
  const covMissingLabelEl = document.getElementById('coverage-missing-label');
  const covChipTimeEl = document.getElementById('cov-chip-time');
  const covChipDetEl = document.getElementById('cov-chip-det');
  const covChipStarsEl = document.getElementById('cov-chip-stars');

  // Deep 5-Step Algorithm elements
  const romanBoxEl = document.getElementById('theater-roman-box');
  const romanFrameTagEl = document.getElementById('roman-frame-tag');
  const romanCutoutImg = document.getElementById('roman-cutout-img');
  const romanTabsEl = document.getElementById('roman-tabs');
  const romanCaptionEl = document.getElementById('roman-caption');
  const algoFilmBarEl = document.getElementById('algo-film-bar');
  const algoFilmCaptionEl = document.getElementById('algo-film-caption');
  const algoStepsEl = document.getElementById('algo-steps');

  const timelineEl = document.getElementById('theater-timeline');
  const scanPlotsCardEl = document.getElementById('scan-plots-card');
  const scanMainPlotTitleEl = document.getElementById('scan-main-plot-title');
  const scanMainPlotLegendEl = document.getElementById('scan-main-plot-legend');
  const scanMainPlotStageEl = document.getElementById('scan-main-plot-stage');
  const scanQcBadgeEl = document.getElementById('scan-qc-badge');
  const scanQcStageEl = document.getElementById('scan-qc-stage');
  const timelineSvg = document.getElementById('timeline-svg');
  const playBtn = document.getElementById('timeline-play-btn');
  const playLabel = document.getElementById('timeline-play-label');
  const replayBtn = document.getElementById('timeline-replay-btn');
  const readoutEl = document.getElementById('timeline-readout');

  const intuitionEl = document.getElementById('theater-intuition');
  const panelTitleEl = document.getElementById('theater-panel-title');
  const panelBodyEl = document.getElementById('theater-panel-body');

  // Detailed Candidate View Modal (Looping Star Timeline + Analytical Plots)
  const popoutBackdrop = document.getElementById('planet-popout-backdrop');
  const popoutCloseBtn = document.getElementById('popout-close-btn');
  const popoutBadge = document.getElementById('popout-badge');
  const popoutHonestTag = document.getElementById('popout-honest-tag');
  const popoutName = document.getElementById('popout-name');
  const popoutSub = document.getElementById('popout-sub');
  const popoutReportedBar = document.getElementById('popout-reported-bar');
  const detailStarCanvas = document.getElementById('detail-star-canvas');
  const detailStarCtx = detailStarCanvas.getContext('2d');
  const detailDiffCanvas = document.getElementById('detail-diff-canvas');
  const detailDiffCtx = detailDiffCanvas ? detailDiffCanvas.getContext('2d') : null;
  const detailClockEl = document.getElementById('detail-loop-clock');
  const detailRawCaptionEl = document.getElementById('detail-raw-caption');
  const detailCadenceSvg = document.getElementById('detail-cadence-ruler');
  const detailLoopEpochEl = document.getElementById('detail-loop-epoch');
  const detailLoopFluxEl = document.getElementById('detail-loop-flux');
  const detailLoopShiftEl = document.getElementById('detail-loop-shift');
  const detailCadenceModeBtn = document.getElementById('detail-cadence-mode');
  const detailLoopToggleBtn = document.getElementById('detail-loop-toggle');
  const detailFilmstripEl = document.getElementById('detail-filmstrip');
  const detailLoopBoxEl = document.querySelector('#planet-popout .detail-loop-box');
  const detailCadenceWrapEl = document.querySelector('#planet-popout .detail-cadence-wrap');
  const detailStripWrapEl = document.querySelector('#planet-popout .detail-strip-wrap');
  const popoutStatusBox = document.getElementById('popout-status-box');
  const detailMainPlotTitleEl = document.getElementById('detail-main-plot-title');
  const detailMainPlotLegendEl = document.getElementById('detail-main-plot-legend');
  const detailMainPlotStageEl = document.getElementById('detail-main-plot-stage');
  const detailQcCardEl = document.querySelector('#planet-popout .qc-strip-card');
  const detailQcTitleEl = document.getElementById('detail-qc-title');
  const detailQcBadgeEl = document.getElementById('detail-qc-badge');
  const detailQcStageEl = document.getElementById('detail-qc-stage');
  const detailCentroidBadgeEl = document.getElementById('detail-centroid-badge');
  const popoutFacts = document.getElementById('popout-facts');
  const popoutContinueBtn = document.getElementById('popout-continue-btn');
  const popoutInspectBtn = document.getElementById('popout-inspect-btn');

  const t = {
    open: false,
    prevCam: null,
    tile: null,
    contextLabel: '',

    // 'noTimeSeries' | 'downloading' | 'scanning' | 'inspectSignal'
    mode: 'downloading',
    activeRegionId: 'milky-way-heart',
    coverage: null,
    streamData: null,

    // Stage 1: Calm exposure staging (0..100%)
    timeSteps: [],
    dlProgress: 0,
    dlTimer: null,

    // Stage 2: Calm Sky Scan
    scanQueue: [],
    scanIdx: 0,
    scanStepAccMs: 0,
    scanPaused: false,
    scanComplete: false,
    scanSpeed: 1,

    // Live markers & sparkling discovery bursts painted directly on the sky image!
    currentTarget: null,
    quietPulse: null, // { x, y, bornAt }
    lockOnCandidate: null, // { item, bornAt, sparks: [...] } -> sparkles + opens Detailed View after 1350ms
    skyMarkers: [], // persistent variations & planet candidates highlighted on sky
    hoveredMarker: null,

    // Strictly honest counters + NASA Exoplanet Archive previously-discovered countdown
    previouslyDiscovered: { count: 0, names: [], checked: false },
    dataCompleteness: null,
    planetCandidates: [],
    variations: [],
    statsPlanetCandidates: 0,
    statsVariations: 0,
    statsKnownRedetected: 0,
    statsConfirmedWins: 0,
    statsQuiet: 0,
    statsTotalArchive: 20000,

    // Detailed Candidate View (Visit-Grouped Real-Time Dual Pixel Timeline + Analytical Plots)
    detailOpen: false,
    detailItem: null,
    detailPlaying: true,
    detailFrameIdx: 0,
    detailClockHours: 0,
    detailVisits: [],
    detailBaselineCache: null,
    detailLastTickMs: 0,
    detailStripCanvases: [],
    detailOnOpenRegion: null,

    // Deep 5-Step Algorithm sub-mode
    activeSignal: null,
    romanViewTab: 'algo',
    pixelTab: 'original',
    cutoutCache: new Map(),
    regions: [],
    blinkTimer: null,
    blinkState: false,
    algoAct: 0,

    // Animation loop
    phase: 0.05,
    playing: !prefersReducedMotion,
    lastFrameMs: 0,
    rafId: null,
  };

  // -------------------------------------------------------------------------
  // Open / Close
  // -------------------------------------------------------------------------
  async function openForTile(cell, contextLabel = '') {
    stopAllAsync();
    t.prevCam = { ...getCamera() };
    t.tile = cell;
    t.contextLabel = contextLabel;
    t.open = true;
    t.detailOpen = false;
    t.detailItem = null;
    popoutBackdrop.hidden = true;
    t.scanPaused = false;
    t.scanComplete = false;
    t.scanSpeed = 1;

    tileBgImg.src = `/api/tile-image/${cell.sampleCol}/${cell.sampleRow}`;
    stageEl.classList.add('photo-focus');

    const uCenter = (cell.gx + 0.5) / GRID_COLS;
    const vCenter = (cell.gy + 0.5) / GRID_ROWS;
    animateCameraTo(uCenter + 0.08, vCenter, Math.max(getCamera().scale, 2.2), 760);

    view.hidden = false;
    requestAnimationFrame(() => {
      document.body.classList.add('theater-mode');
      resizeCanvas();
      startLoop();
    });

    const covResp = await fetch(`/api/planets/coverage?gx=${cell.gx}&gy=${cell.gy}`).catch(() => null);
    if (!t.open) return;
    t.coverage = covResp && covResp.ok ? await covResp.json() : { coverage: 'single_epoch_only', availableRegions: [] };
    if (Array.isArray(t.coverage?.availableRegions) && t.coverage.availableRegions.length > 0) {
      t.regions = t.coverage.availableRegions;
    }

    if (t.coverage.coverage === 'surveyed' && t.coverage.regionId) {
      await loadAndStartRomanScan(t.coverage.regionId);
    } else {
      enterSingleEpochHonestView(cell);
    }
  }

  async function loadAndStartRomanScan(regionId) {
    t.activeRegionId = regionId;
    const [streamResp, secResp] = await Promise.all([
      fetch(`/api/planets/star-stream?sector=${encodeURIComponent(regionId)}`).catch(() => null),
      t.regions.length > 0 ? Promise.resolve(null) : fetch('/api/planets/sectors').catch(() => null),
    ]);
    if (!t.open) return;
    if (secResp && secResp.ok) {
      const secData = await secResp.json().catch(() => null);
      if (Array.isArray(secData?.regions)) t.regions = secData.regions;
    }
    t.streamData = streamResp && streamResp.ok
      ? await streamResp.json()
      : { timeSteps: [], queue: [], totalStarsChecked: 0 };
    startCalmScan();
  }

  function enterSingleEpochHonestView(cell) {
    stopAllAsync();
    t.mode = 'noTimeSeries';
    t.skyMarkers = [];
    t.currentTarget = null;
    t.lockOnCandidate = null;
    t.planetCandidates = [];
    t.variations = [];
    t.statsPlanetCandidates = 0;
    t.statsVariations = 0;
    t.statsKnownRedetected = 0;
    t.statsConfirmedWins = 0;

    const patchTitle = t.contextLabel || `Sky Tile (${cell.gx + 1}, ${cell.gy + 1})`;
    kickerEl.textContent = `${patchTitle.toUpperCase()} · SINGLE-EPOCH TILE ONLY`;
    headlineEl.textContent = 'No planet detections in this tile';
    subcopyEl.textContent = `We counted ${Number(cell.stars || 0).toLocaleString()} stars in this single Milky Way snapshot, but we have not downloaded multi-epoch Roman time-series exposures for this patch yet.`;

    skyScanHudEl.hidden = true;
    singleBarEl.hidden = true;
    romanBoxEl.hidden = true;
    algoFilmBarEl.hidden = true;
    modeTabsEl.hidden = true;
    peakCalloutEl.hidden = true;
    scanLivePill.hidden = true;
    timelineEl.hidden = true;
    if (scanPlotsCardEl) scanPlotsCardEl.hidden = true;
    if (intuitionEl) intuitionEl.hidden = false;
    stageBadgeEl.hidden = false;
    stageBadgeEl.textContent = '1 epoch on disk · Multi-epoch Roman exposures required';
    stageEl.classList.add('photo-focus');

    intuitionEl.innerHTML = `
      <div class="intuition-cell">
        <span class="intuition-label">Stars Counted (Our Data)</span>
        <span class="intuition-val">${Number(cell.stars || 0).toLocaleString()}</span>
        <span class="intuition-sub">Single-epoch Milky Way scan</span>
      </div>
      <div class="intuition-cell">
        <span class="intuition-label">Planet Candidates</span>
        <span class="intuition-val">0 detected</span>
        <span class="intuition-sub">Needs ≥ 2 Roman time-step exposures</span>
      </div>
      <div class="intuition-cell">
        <span class="intuition-label">Confirmed Planets</span>
        <span class="intuition-val">0</span>
        <span class="intuition-sub">No multi-epoch archive for this tile</span>
      </div>
    `;

    panelTitleEl.textContent = patchTitle;
    panelBodyEl.innerHTML = '';

    const pill = document.createElement('span');
    pill.className = 'coverage-pill known';
    pill.textContent = '1 image epoch on disk · 0 detections';
    panelBodyEl.appendChild(pill);

    const msg = document.createElement('p');
    msg.className = 'sheet-intro';
    msg.textContent = 'We rely strictly on our own analyzed data. Planet searches require multi-epoch exposures to measure starlight over time.';
    panelBodyEl.appendChild(msg);

    const jump = document.createElement('div');
    jump.className = 'jump-box';
    jump.innerHTML = `
      <strong>Scan our real multi-epoch Roman archives</strong>
      <p>Multi-epoch Roman Space Telescope F146 archives on disk are ready to inspect for two surveyed sky regions:</p>
      <button type="button" class="btn btn-primary full-width" id="honest-bulge-btn">Scan Heart of the Milky Way (Roman F146) →</button>
      <button type="button" class="btn btn-subtle full-width" id="honest-lmc-btn">Scan Large Magellanic Cloud (Roman F146) →</button>
    `;
    panelBodyEl.appendChild(jump);

    jump.querySelector('#honest-bulge-btn').addEventListener('click', () => {
      const bulgeCell = getTileByGrid(10, 17);
      if (bulgeCell) {
        t.tile = bulgeCell;
        tileBgImg.src = `/api/tile-image/${bulgeCell.sampleCol}/${bulgeCell.sampleRow}`;
        animateCameraTo((bulgeCell.gx + 0.5) / GRID_COLS + 0.08, (bulgeCell.gy + 0.5) / GRID_ROWS, 2.2, 760);
      }
      t.contextLabel = 'The heart of the Milky Way';
      loadAndStartRomanScan('milky-way-heart');
    });

    jump.querySelector('#honest-lmc-btn').addEventListener('click', () => {
      t.contextLabel = 'Large Magellanic Cloud';
      loadAndStartRomanScan('lmc');
    });
  }

  function close() {
    if (!t.open) return;
    t.open = false;
    t.detailOpen = false;
    popoutBackdrop.hidden = true;
    stopAllAsync();
    stopLoop();
    document.body.classList.remove('theater-mode');
    setTimeout(() => {
      if (!t.open) view.hidden = true;
    }, 420);
    if (t.prevCam) {
      animateCameraTo(t.prevCam.u, t.prevCam.v, t.prevCam.scale, 680);
    }
    requestSkyRender();
  }

  function isOpen() {
    return t.open;
  }

  // -------------------------------------------------------------------------
  // STAGE 1 -> STAGE 2: Calm Exposure Staging + Full-Sky Scan (Single Progress Bar)
  // -------------------------------------------------------------------------
  function startCalmScan() {
    stopAllAsync();
    t.mode = 'downloading';
    t.dlProgress = 0;
    t.scanQueue = (t.streamData?.queue || []).map((item) => ({ ...item }));
    t.scanIdx = 0;
    t.scanStepAccMs = 0;
    t.scanPaused = false;
    t.scanComplete = false;
    t.currentTarget = null;
    t.quietPulse = null;
    t.lockOnCandidate = null;
    t.skyMarkers = [];
    t.hoveredMarker = null;

    t.planetCandidates = [];
    t.variations = [];
    t.statsPlanetCandidates = 0;
    t.statsVariations = 0;
    t.statsKnownRedetected = 0;
    t.statsConfirmedWins = 0;
    t.statsQuiet = 0;
    t.statsTotalArchive = Number(t.streamData?.totalStarsChecked || 0);
    t.timeSteps = t.streamData?.timeSteps || [];
    t.previouslyDiscovered = t.streamData?.previouslyDiscoveredPlanets || { count: 0, names: [], checked: false };
    t.dataCompleteness = t.streamData?.dataCompleteness || {
      baselineHours: 0,
      targetSeasonHours: 1728,
      baselinePct: 0,
      missingDays: 72,
      detectorsAnalyzed: 0,
      detectorsTotal: 18,
      missingDetectors: 18,
      starsTracked: t.statsTotalArchive,
      estimatedFieldStars: 3600000,
      missingSummary: 'No multi-epoch Roman exposures loaded for this region yet',
    };

    const patchTitle = t.contextLabel || t.streamData?.regionName || 'The heart of the Milky Way';
    const maxHours = t.timeSteps.length ? t.timeSteps[t.timeSteps.length - 1].hours : 0;

    if (t.statsTotalArchive === 0 || t.timeSteps.length === 0) {
      t.mode = 'singleEpoch';
      kickerEl.textContent = `${patchTitle.toUpperCase()} · ARCHIVE UNAVAILABLE`;
      headlineEl.textContent = 'No multi-epoch Roman archive on disk';
      subcopyEl.textContent = 'No verified Roman multi-epoch exposures were found locally for this sky region.';
      stageBadgeEl.hidden = false;
      stageBadgeEl.textContent = '0 exposures loaded';
      singleBarEl.hidden = true;
      scanLivePill.hidden = true;
      skyScanHudEl.hidden = true;
      panelTitleEl.textContent = patchTitle;
      panelBodyEl.innerHTML = '<p class="sheet-intro">No multi-epoch Roman archive is available on disk for this region yet. Run <code>roman-star-analyzer batch run</code> or sync community contributions to populate it.</p>';
      return;
    }

    kickerEl.textContent = `${patchTitle.toUpperCase()} · ROMAN F146 MULTI-EPOCH ARCHIVE`;
    headlineEl.textContent = 'Scanning Roman starlight';
    subcopyEl.textContent = `${t.statsTotalArchive.toLocaleString()} stars across ${t.timeSteps.length} aligned Roman F146 exposures (${maxHours.toFixed(1)}h). Variations highlight directly in the sky; planet candidates open the full looping timeline & analytical plots.`;

    stageEl.classList.add('photo-focus');
    stageBadgeEl.hidden = false;
    stageBadgeEl.textContent = `Roman F146 · ${t.timeSteps.length} aligned exposures`;
    modeTabsEl.hidden = true;
    romanBoxEl.hidden = true;
    algoFilmBarEl.hidden = true;
    peakCalloutEl.hidden = true;
    timelineEl.hidden = true;
    if (scanPlotsCardEl) scanPlotsCardEl.hidden = true;
    if (intuitionEl) intuitionEl.hidden = false;
    scanLivePill.hidden = false;
    skyScanHudEl.hidden = false;
    singleBarEl.hidden = false;

    panelTitleEl.textContent = patchTitle;

    // Pre-fetch native RCI1 cutouts for planet candidates & top variations silently in background
    t.scanQueue
      .filter((q) => (q.streamRole === 'planetCandidate' || q.streamRole === 'variation') && q.hasNativeCutout)
      .slice(0, 8)
      .forEach((c) => prefetchCutout(c));

    updateSingleProgressBar();
    updateIntuitionStrip();
    syncScanControls();
    renderPanel();

    // Stage 1: Smooth, unhurried single-bar exposure staging (~2.2s, 0% -> 20% of overall progress!)
    t.dlTimer = setInterval(() => {
      if (!t.open || t.mode !== 'downloading' || t.scanPaused) return;
      t.dlProgress = Math.min(100, t.dlProgress + 6.5 * t.scanSpeed);
      const stepIdx = Math.min(
        Math.max(1, t.timeSteps.length),
        Math.max(1, Math.ceil((t.dlProgress / 100) * Math.max(1, t.timeSteps.length)))
      );
      const stepHr = t.timeSteps[stepIdx - 1]?.hours ?? 0;

      skyHudTextEl.textContent = `Loading Roman exposure ${String(stepIdx).padStart(2, '0')} / ${t.timeSteps.length} · T + ${stepHr.toFixed(2)}h`;
      scanLiveLabel.textContent = `Loading T + ${stepHr.toFixed(2)}h`;
      updateSingleProgressBar();

      if (t.dlProgress >= 100) {
        clearInterval(t.dlTimer);
        t.dlTimer = null;
        t.mode = 'scanning';
        skyHudTextEl.textContent = 'Scanning stars · variations highlight in sky';
        updateSingleProgressBar();
        syncScanControls();
      }
    }, 90);
  }

  function updateSingleProgressBar() {
    const dc = t.dataCompleteness || {};
    const baseHr = Number(dc.baselineHours || 0);
    const targetHr = Number(dc.targetSeasonHours || 1728);
    const basePct = Number(dc.baselinePct ?? 0);
    const detHave = Number(dc.detectorsAnalyzed || 0);
    const detTot = Number(dc.detectorsTotal || 18);
    const starsHave = Number(dc.starsTracked || t.statsTotalArchive || 0);
    const starsEst = Number(dc.estimatedFieldStars || 3600000);

    // Keep the available-on-disk zone visibly proportional (clamped 16%..75% so missing data ALWAYS dominates clearly!)
    const availZoneWidthPct = Math.max(16, Math.min(75, Math.round((detHave / detTot) * 60 + basePct * 0.4 + 10)));
    if (covAvailZoneEl) covAvailZoneEl.style.width = `${availZoneWidthPct}%`;
    if (covMissingLabelEl) {
      covMissingLabelEl.textContent = `Missing Roman data · ${dc.missingSummary || `Need ${Math.round((targetHr - baseHr) / 24)}d more cadence & ${detTot - detHave} WFI chips`}`;
    }
    if (covChipTimeEl) covChipTimeEl.textContent = `Baseline: ${baseHr.toFixed(1)}h / 72d (${basePct.toFixed(2)}%)`;
    if (covChipDetEl) covChipDetEl.textContent = `Detectors: ${detHave} / ${detTot} WFI chips`;
    if (covChipStarsEl) covChipStarsEl.textContent = `Stars: ${starsHave.toLocaleString()} / ~${(starsEst / 1e6).toFixed(1)}M`;

    let pct = 0;
    if (t.mode === 'downloading') {
      pct = Math.round((t.dlProgress / 100) * 18);
      const stepIdx = Math.min(
        Math.max(1, t.timeSteps.length),
        Math.max(1, Math.ceil((t.dlProgress / 100) * Math.max(1, t.timeSteps.length)))
      );
      const stepHr = t.timeSteps[stepIdx - 1]?.hours ?? 0;
      singleBarStatusEl.textContent = `Loading Roman F146 time step ${stepIdx} / ${t.timeSteps.length} (T + ${stepHr.toFixed(2)}h)`;
    } else if (t.scanComplete) {
      pct = 100;
      singleBarStatusEl.textContent = `Available archive scanned (${starsHave.toLocaleString()} stars · ${baseHr.toFixed(1)}h) — awaiting more Roman data`;
    } else {
      const scanFrac = t.scanIdx / Math.max(1, t.scanQueue.length);
      pct = Math.min(99, Math.round(18 + scanFrac * 82));
      const curName = t.currentTarget ? `Checking ${t.currentTarget.friendlyName}` : 'Scanning sky patch';
      singleBarStatusEl.textContent = `${curName} · ${t.statsVariations} variations · ${t.statsPlanetCandidates} possible new ${t.statsPlanetCandidates === 1 ? 'planet' : 'planets'}`;
    }

    singleBarPctEl.textContent = `${pct}% of available slice (${basePct.toFixed(2)}% of 72d season)`;
    singleBarFillEl.style.width = `${pct}%`;
  }

  function updateIntuitionStrip() {
    intuitionEl.innerHTML = `
      <div class="intuition-cell">
        <span class="intuition-label">Roman Archive</span>
        <span class="intuition-val">${t.statsTotalArchive.toLocaleString()} stars</span>
        <span class="intuition-sub">${t.timeSteps.length} F146 epochs</span>
      </div>
      <div class="intuition-cell">
        <span class="intuition-label">Variations Highlighted</span>
        <span class="intuition-val">${t.statsVariations} on sky</span>
        <span class="intuition-sub">${t.statsKnownRedetected} known OGLE/Gaia systems re-detected</span>
      </div>
      <div class="intuition-cell">
        <span class="intuition-label">Planet Candidates</span>
        <span class="intuition-val" style="color:var(--accent-bright);">${t.statsPlanetCandidates} found</span>
        <span class="intuition-sub">${t.statsConfirmedWins} confirmed planets so far</span>
      </div>
    `;
  }

  // Advance calm sky scan one star at a time
  function updateSkyScan(now, dt) {
    if (t.mode !== 'scanning' || t.scanPaused || t.detailOpen || t.scanComplete) return;

    // If locked onto a planet candidate, show refined sparkling burst + "Possible new planet detected" callout for 1.35s, then open Detailed View!
    if (t.lockOnCandidate) {
      if (now - t.lockOnCandidate.bornAt >= 1350 / t.scanSpeed) {
        const cand = t.lockOnCandidate.item;
        t.lockOnCandidate = null;
        openCandidateDetailView(cand);
      }
      return;
    }

    const baseInterval = t.currentTarget?.streamRole === 'variation' ? 540 : 210;
    t.scanStepAccMs += dt * t.scanSpeed;
    if (t.scanStepAccMs < baseInterval) return;
    t.scanStepAccMs = 0;

    if (t.scanIdx >= t.scanQueue.length) {
      t.scanComplete = true;
      t.currentTarget = null;
      skyHudTextEl.textContent = `Scan complete · Click any highlighted star on sky to inspect`;
      scanLiveLabel.textContent = `Complete · ${t.statsPlanetCandidates} cand`;
      updateSingleProgressBar();
      updateIntuitionStrip();
      syncScanControls();
      renderPanel();
      return;
    }

    const item = t.scanQueue[t.scanIdx++];
    t.currentTarget = item;
    renderScanSwappablePlots(item);

    if (item.streamRole === 'planetCandidate') {
      // Planet candidate (or confirmed planet win)! Sparkle burst on sky + callout -> open Detailed View!
      t.statsPlanetCandidates += 1;
      if (item.detectionTier === 'confirmed_planet') t.statsConfirmedWins += 1;
      t.planetCandidates.unshift(item);
      t.skyMarkers.push({ item, kind: item.detectionTier === 'confirmed_planet' ? 'confirmed' : 'planetCandidate', bornAt: now });

      // Generate 18 deterministic starlight sparkle particles radiating from this star!
      const sparks = Array.from({ length: 18 }, (_, i) => ({
        angle: (i / 18) * Math.PI * 2 + (i % 3) * 0.14,
        speed: 22 + ((i * 19) % 34),
        size: i % 3 === 0 ? 4.2 : 2.4,
        twinkleOffset: i * 0.7,
      }));
      t.lockOnCandidate = { item, bornAt: now, sparks };

      skyHudTextEl.textContent = item.detectionTier === 'confirmed_planet'
        ? `★ Confirmed planet re-detected: ${item.friendlyName}!`
        : `✦ Possible new planet detected: ${item.friendlyName} (unconfirmed)`;
      scanLiveLabel.textContent = item.detectionTier === 'confirmed_planet'
        ? `★ Win · ${item.friendlyName}`
        : `✦ Possible new planet`;
      updateSingleProgressBar();
      updateIntuitionStrip();
      renderPanel();
      return;
    }

    if (item.streamRole === 'variation') {
      // Variation star (known OGLE/Gaia system or non-planet variable):
      // Highlight calmly RIGHT IN THE SKY IMAGE — NO POPUP!
      t.statsVariations += 1;
      const isKnown = item.detectionTier === 'known_system_redetected';
      if (isKnown) t.statsKnownRedetected += 1;
      t.variations.unshift(item);
      t.skyMarkers.push({ item, kind: isKnown ? 'known' : 'variation', bornAt: now });

      const pctStr = item.isDip ? `−${item.peakPctChange}%` : `+${item.peakPctChange || item.amplitudePct}%`;
      skyHudTextEl.textContent = isKnown
        ? `✓ Known system re-detected in sky: ${item.friendlyName} (${pctStr})`
        : `Variation highlighted in sky: ${item.friendlyName} (${pctStr})`;
      scanLiveLabel.textContent = `Scanning · ${t.statsVariations} variations`;
      updateSingleProgressBar();
      updateIntuitionStrip();
      renderPanel();
      return;
    }

    // Quiet star or rejected impostor — gentle silent pulse on sky image
    t.statsQuiet += 1;
    t.quietPulse = { xNorm: item.xNorm ?? 0.5, yNorm: item.yNorm ?? 0.5, rejected: item.streamRole === 'rejected', bornAt: now };
    skyHudTextEl.textContent = item.streamRole === 'rejected'
      ? `Rejected centroid blend · ${item.friendlyName}`
      : `Scanning Roman starlight · ${item.friendlyName} quiet`;
    scanLiveLabel.textContent = `Scanning · ${Math.min(99, Math.round(18 + (t.scanIdx / Math.max(1, t.scanQueue.length)) * 82))}%`;
    updateSingleProgressBar();
  }

  // -------------------------------------------------------------------------
  // Sky Image Canvas Renderer (Calm Highlights Directly in the Sky Image!)
  // -------------------------------------------------------------------------
  function drawSkyOverlay(now) {
    const rect = stageEl.getBoundingClientRect();
    const w = rect.width;
    const h = rect.height;
    ctx.clearRect(0, 0, w, h);

    if (t.mode === 'inspectSignal') {
      drawAlgoCanvas(now, w, h);
      return;
    }
    if (t.mode !== 'downloading' && t.mode !== 'scanning') return;

    // Subtle dark vignette for crisp star-ring readability
    const vig = ctx.createRadialGradient(w * 0.5, h * 0.5, Math.min(w, h) * 0.3, w * 0.5, h * 0.5, Math.max(w, h) * 0.72);
    vig.addColorStop(0, 'rgba(7,9,13,0)');
    vig.addColorStop(1, 'rgba(7,9,13,0.42)');
    ctx.fillStyle = vig;
    ctx.fillRect(0, 0, w, h);

    // Stage 1: Whisper-subtle horizontal exposure alignment sweep across the sky image
    if (t.mode === 'downloading') {
      const scanY = ((t.dlProgress / 100) * h);
      const grad = ctx.createLinearGradient(0, scanY - 36, 0, scanY + 6);
      grad.addColorStop(0, 'rgba(244, 217, 172, 0)');
      grad.addColorStop(1, 'rgba(244, 217, 172, 0.24)');
      ctx.fillStyle = grad;
      ctx.fillRect(0, scanY - 36, w, 42);
      ctx.fillStyle = 'rgba(255, 240, 214, 0.65)';
      ctx.fillRect(0, scanY, w, 1.2);
      return;
    }

    // Quiet star ephemeral pulse (fades gently over 360ms)
    if (t.quietPulse) {
      const age = now - t.quietPulse.bornAt;
      if (age < 380) {
        const alpha = 1 - age / 380;
        const px = t.quietPulse.xNorm * w;
        const py = t.quietPulse.yNorm * h;
        const r = 6 + (1 - alpha) * 14;
        ctx.beginPath();
        ctx.arc(px, py, r, 0, Math.PI * 2);
        ctx.strokeStyle = t.quietPulse.rejected
          ? `rgba(243, 170, 142, ${(alpha * 0.55).toFixed(3)})`
          : `rgba(183, 216, 255, ${(alpha * 0.45).toFixed(3)})`;
        ctx.lineWidth = 1.1;
        ctx.stroke();
      }
    }

    // Persistent markers for every variation & planet candidate directly IN the sky image!
    for (const m of t.skyMarkers) {
      const px = m.item.xNorm * w;
      const py = m.item.yNorm * h;
      const age = now - m.bornAt;
      const isHovered = t.hoveredMarker === m;
      const isCand = m.kind === 'planetCandidate' || m.kind === 'confirmed';
      const isKnown = m.kind === 'known' || m.kind === 'confirmed';

      // Initial soft ripple on first discovery
      if (age < 900) {
        const k = age / 900;
        ctx.beginPath();
        ctx.arc(px, py, 10 + k * (isCand ? 32 : 20), 0, Math.PI * 2);
        ctx.strokeStyle = isCand
          ? `rgba(244, 217, 172, ${((1 - k) * 0.75).toFixed(3)})`
          : isKnown
            ? `rgba(124, 226, 178, ${((1 - k) * 0.65).toFixed(3)})`
            : `rgba(183, 216, 255, ${((1 - k) * 0.55).toFixed(3)})`;
        ctx.lineWidth = 1.5;
        ctx.stroke();
      }

      // Crisp persistent ring around the star
      const baseR = isCand ? 12 : isHovered ? 11 : 8;
      const pulse = isCand ? Math.sin(now * 0.005) * 1.4 : 0;
      const strokeCol = isCand
        ? '#F4D9AC'
        : isKnown
          ? '#7CE2B2'
          : '#B7D8FF';

      ctx.beginPath();
      ctx.arc(px, py, baseR + pulse, 0, Math.PI * 2);
      ctx.strokeStyle = strokeCol;
      ctx.lineWidth = isCand || isHovered ? 2.0 : 1.35;
      ctx.stroke();

      // Tiny center pinpoint glow
      ctx.beginPath();
      ctx.arc(px, py, isCand ? 2.6 : 2.0, 0, Math.PI * 2);
      ctx.fillStyle = strokeCol;
      ctx.fill();

      // Show clean micro-label for planet candidates, hovered stars, or recently highlighted variations
      if (isCand || isHovered || age < 2600) {
        const lbl = isCand
          ? `✦ ${m.item.friendlyName}`
          : isKnown
            ? `✓ ${m.item.friendlyName}`
            : m.item.friendlyName;
        ctx.font = '550 11px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif';
        const tw = ctx.measureText(lbl).width;
        const bx = Math.min(w - tw - 18, Math.max(10, px + 14));
        const by = Math.max(22, py - 10);
        ctx.fillStyle = 'rgba(10, 13, 20, 0.78)';
        ctx.beginPath();
        ctx.roundRect(bx - 6, by - 11, tw + 12, 18, 9);
        ctx.fill();
        ctx.strokeStyle = isCand ? 'rgba(244,217,172,0.45)' : isKnown ? 'rgba(124,226,178,0.4)' : 'rgba(183,216,255,0.35)';
        ctx.lineWidth = 0.8;
        ctx.stroke();
        ctx.fillStyle = strokeCol;
        ctx.fillText(lbl, bx, by + 2);
      }
    }

    // Sparkling "Possible new planet detected" burst + lock-on effect right on the star!
    if (t.lockOnCandidate) {
      const item = t.lockOnCandidate.item;
      const isWin = item.detectionTier === 'confirmed_planet';
      const px = item.xNorm * w;
      const py = item.yNorm * h;
      const k = clamp01((now - t.lockOnCandidate.bornAt) / (1350 / t.scanSpeed));
      const mainCol = isWin ? '#7CE2B2' : '#F4D9AC';

      // Soft radiant starburst aura
      const auraR = 24 + Math.sin(k * Math.PI) * 34;
      const aura = ctx.createRadialGradient(px, py, 1, px, py, auraR);
      aura.addColorStop(0, isWin ? 'rgba(124, 226, 178, 0.55)' : 'rgba(255, 240, 214, 0.58)');
      aura.addColorStop(0.5, isWin ? 'rgba(124, 226, 178, 0.16)' : 'rgba(244, 217, 172, 0.18)');
      aura.addColorStop(1, 'rgba(7, 9, 13, 0)');
      ctx.fillStyle = aura;
      ctx.beginPath();
      ctx.arc(px, py, auraR, 0, Math.PI * 2);
      ctx.fill();

      // Delicate 4-point starlight diffraction spike at the star center
      const spikeLen = 14 + Math.sin(k * Math.PI) * 20;
      ctx.strokeStyle = 'rgba(255, 248, 232, 0.85)';
      ctx.lineWidth = 1.25;
      ctx.beginPath();
      ctx.moveTo(px - spikeLen, py); ctx.lineTo(px + spikeLen, py);
      ctx.moveTo(px, py - spikeLen); ctx.lineTo(px, py + spikeLen);
      ctx.stroke();

      // Radiating twinkling 4-point starlight sparkles!
      for (const sp of (t.lockOnCandidate.sparks || [])) {
        const dist = 6 + k * sp.speed;
        const sx = px + Math.cos(sp.angle) * dist;
        const sy = py + Math.sin(sp.angle) * dist;
        const twinkle = 0.5 + 0.5 * Math.sin(now * 0.02 + sp.twinkleOffset);
        const alpha = (1 - k * 0.85) * (0.45 + 0.55 * twinkle);
        const sr = sp.size * (0.7 + 0.5 * twinkle);
        ctx.save();
        ctx.translate(sx, sy);
        ctx.fillStyle = isWin
          ? `rgba(195, 255, 226, ${alpha.toFixed(3)})`
          : `rgba(255, 244, 218, ${alpha.toFixed(3)})`;
        ctx.beginPath();
        ctx.moveTo(0, -sr);
        ctx.lineTo(sr * 0.32, -sr * 0.32);
        ctx.lineTo(sr, 0);
        ctx.lineTo(sr * 0.32, sr * 0.32);
        ctx.lineTo(0, sr);
        ctx.lineTo(-sr * 0.32, sr * 0.32);
        ctx.lineTo(-sr, 0);
        ctx.lineTo(-sr * 0.32, -sr * 0.32);
        ctx.closePath();
        ctx.fill();
        ctx.restore();
      }

      // Expanding delicate lock ring
      const ringR = 30 - k * 14;
      ctx.strokeStyle = mainCol;
      ctx.lineWidth = 1.8;
      ctx.beginPath();
      ctx.arc(px, py, Math.max(12, ringR), 0, Math.PI * 2);
      ctx.stroke();

      // Luminous floating callout pill right beside the star
      const titleTxt = isWin
        ? `★ Confirmed planet re-detected!`
        : `✦ Possible new planet detected`;
      const subTxt = `${item.friendlyName} · Opening timeline & plots…`;
      ctx.font = '650 12.5px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif';
      const w1 = ctx.measureText(titleTxt).width;
      ctx.font = '450 11px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif';
      const w2 = ctx.measureText(subTxt).width;
      const boxW = Math.max(w1, w2) + 26;
      const boxH = 42;
      const bx = Math.min(w - boxW - 14, Math.max(14, px + 22));
      const by = Math.min(h - boxH - 54, Math.max(14, py - boxH * 0.5));

      ctx.fillStyle = 'rgba(11, 14, 21, 0.88)';
      ctx.beginPath();
      ctx.roundRect(bx, by, boxW, boxH, 14);
      ctx.fill();
      ctx.strokeStyle = isWin ? 'rgba(124, 226, 178, 0.72)' : 'rgba(244, 217, 172, 0.78)';
      ctx.lineWidth = 1.2;
      ctx.stroke();

      ctx.font = '650 12.5px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif';
      ctx.fillStyle = mainCol;
      ctx.fillText(titleTxt, bx + 13, by + 18);
      ctx.font = '450 11px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif';
      ctx.fillStyle = 'rgba(235, 235, 245, 0.78)';
      ctx.fillText(subTxt, bx + 13, by + 33);
    }
  }

  // Click / hover directly on any highlighted star in the sky image!
  function getMarkerAtCanvasPoint(clientX, clientY) {
    const rect = canvas.getBoundingClientRect();
    const mx = clientX - rect.left;
    const my = clientY - rect.top;
    let best = null;
    let bestDist = 20;
    for (const m of t.skyMarkers) {
      const px = m.item.xNorm * rect.width;
      const py = m.item.yNorm * rect.height;
      const d = Math.hypot(mx - px, my - py);
      if (d < bestDist) {
        bestDist = d;
        best = m;
      }
    }
    return best;
  }

  canvas.addEventListener('mousemove', (e) => {
    if (t.mode !== 'scanning') return;
    t.hoveredMarker = getMarkerAtCanvasPoint(e.clientX, e.clientY);
    canvas.style.cursor = t.hoveredMarker ? 'pointer' : 'default';
  });

  canvas.addEventListener('click', (e) => {
    if (t.mode !== 'scanning') return;
    const hit = getMarkerAtCanvasPoint(e.clientX, e.clientY);
    if (hit) openCandidateDetailView(hit.item);
  });

  // -------------------------------------------------------------------------
  // DETAILED CANDIDATE VIEW: Looping Isolated Star Timeline + Real Analytical Plots
  // -------------------------------------------------------------------------
  function openCandidateDetailView(item) {
    t.detailOpen = true;
    t.detailItem = item;
    t.detailPlaying = true;
    t.detailFrameIdx = 0;
    t.detailClockHours = 0;
    t.detailShowAllExposures = false;
    t.detailVisits = buildDetailSteps(item, false);
    t.detailBaselineCache = computeDetailBaseline(item, t.detailVisits);
    t.detailLastTickMs = performance.now();
    popoutBackdrop.hidden = false;
    detailLoopToggleBtn.textContent = 'Pause loop';
    syncDetailCadenceModeBtn(item);

    const tier = item.detectionTier || 'candidate';
    const grp = item.discoveryGroup || '';
    const conf = String(item.confidence || '').trim().toUpperCase();
    const confTag = conf ? ` · ${conf} CONF` : '';
    const reasons = Array.isArray(item.confidenceReasons) ? item.confidenceReasons : [];
    const reasonNote = reasons.length > 0 ? ` (${reasons.slice(0, 3).join(', ')})` : '';
    const isWin = tier === 'confirmed_planet' || tier === 'known_system_redetected';
    popoutBadge.classList.toggle('win', isWin);

    const dir = item.isDip ? 'dimmer' : 'brighter';
    const raStr = Number.isFinite(item.raDeg) && item.raDeg !== 0 ? item.raDeg.toFixed(5) + '°' : '—';
    const decStr = Number.isFinite(item.decDeg) && item.decDeg !== 0 ? item.decDeg.toFixed(5) + '°' : '—';
    const magStr = item.medianAbMag ? `AB ${item.medianAbMag}` : 'Roman F146';

    if (tier === 'confirmed_planet') {
      popoutBadge.textContent = '★ CONFIRMED PLANET RE-DETECTED · WIN';
      popoutHonestTag.textContent = 'Confirmed real discovery';
      popoutStatusBox.innerHTML = `
        <div class="popout-honest-box win">
          <strong>Confirmed Planet Re-Detected</strong>
          <p>Independently recovered in our Roman F146 multi-epoch photometry and matched to a confirmed exoplanet.</p>
        </div>
      `;
    } else if (tier === 'known_system_redetected') {
      popoutBadge.textContent = '✓ KNOWN SYSTEM RE-DETECTED · VERIFICATION WIN';
      popoutHonestTag.textContent = 'Cataloged stellar system (not a planet)';
      popoutStatusBox.innerHTML = `
        <div class="popout-honest-box win">
          <strong>Pipeline Verification Win</strong>
          <p>Independently recovered <b>${escapeHtml(item.vsxName || item.friendlyName)}</b> in our Roman F146 stack without prior catalog guidance.</p>
        </div>
      `;
    } else if (tier === 'solar_system_mover' || grp === 'solar_system_mover') {
      const threat = item.threatClass || 'Unassessed · Needs Orbit';
      const regime = item.orbitalRegime || 'Main-Belt-Like Rate';
      const ready = item.orbitReadiness?.readyForOrbitFit === true;
      popoutBadge.textContent = `☄ SOLAR SYSTEM MOVER${confTag}`;
      popoutHonestTag.textContent = `${regime} · ${threat}`;
      popoutStatusBox.innerHTML = `
        <div class="popout-honest-box">
          <strong>Moving Solar System Tracklet (${escapeHtml(threat)})</strong>
          <p>${escapeHtml(item.summary || `Linked moving object traveling at ${Number(item.speedArcsecHr || 0).toFixed(1)}"/hr across ${item.epochCount || 0} Roman exposures.`)} ${ready ? 'Tracklet meets orbit-readiness criteria for multi-night follow-up.' : 'Additional follow-up arc is required before orbital determination.'}${escapeHtml(reasonNote)}</p>
        </div>
      `;
    } else if (tier === 'explosion_transient' || grp === 'explosion_transient') {
      const isCatalogOutburst =
        item.evidenceBadge === 'ERUPTIVE_OUTBURST' ||
        (item.classification && item.classification !== 'new_source_transient' && item.evidenceBadge !== 'NEW_SOURCE_TRANSIENT');
      popoutBadge.textContent = isCatalogOutburst
        ? `✦ ERUPTIVE STELLAR OUTBURST${confTag}`
        : `✦ NEW-SOURCE TRANSIENT${confTag}`;
      popoutHonestTag.textContent = isCatalogOutburst
        ? (conf === 'HIGH' ? 'High-confidence catalog-star outburst' : 'Unconfirmed stellar outburst — Follow-up required')
        : (conf === 'HIGH' ? 'High-confidence transient candidate' : 'Unconfirmed transient — Follow-up required');
      popoutStatusBox.innerHTML = isCatalogOutburst
        ? `
        <div class="popout-honest-box">
          <strong>Catalog-Star Eruptive Outburst</strong>
          <p>${escapeHtml(item.summary || `Measured large sustained brightening across ${item.epochCount || 0} Roman F146 exposures.`)} Follow-up spectroscopy/imaging is needed to classify the underlying outburst mechanism.${escapeHtml(reasonNote)}</p>
        </div>
      `
        : `
        <div class="popout-honest-box">
          <strong>Stationary New-Source Transient</strong>
          <p>${escapeHtml(item.summary || `Detected across ${item.epochCount || 0} Roman F146 difference-imaging epochs.`)} Follow-up spectroscopy/imaging is needed to confirm nature (supernova, nova, or outburst).${escapeHtml(reasonNote)}</p>
        </div>
      `;
    } else if (grp === 'stellar_flare') {
      popoutBadge.textContent = `✦ STELLAR FLARE${confTag}`;
      popoutHonestTag.textContent = conf === 'HIGH' ? 'FRED stellar flare detection' : `Follow-up recommended${reasonNote}`;
      popoutStatusBox.innerHTML = `
        <div class="popout-honest-box">
          <strong>Impulsive Stellar Flare (FRED)</strong>
          <p>Measured ${item.peakPctChange || item.amplitudePct}% ${dir} impulsive brightening over ${item.epochCount} Roman exposures (${item.spanHours}h) with steady sub-pixel centroid (${item.algoMetrics?.centroidShiftPx ?? '—'} px).${escapeHtml(reasonNote)}</p>
        </div>
      `;
    } else if (item.isPlanetCandidate || grp === 'planet_or_lens') {
      popoutBadge.textContent = `✦ PLANET / LENS CANDIDATE${confTag || ' · UNCONFIRMED'}`;
      popoutHonestTag.textContent = conf === 'HIGH' ? 'Unconfirmed — Follow-up required' : `Follow-up required${reasonNote}`;
      popoutStatusBox.innerHTML = `
        <div class="popout-honest-box">
          <strong>Unconfirmed Planet-Like Candidate</strong>
          <p>Measured ${item.peakPctChange || item.amplitudePct}% ${dir} excursion over ${item.epochCount} Roman exposures (${item.spanHours}h) with steady sub-pixel centroid (${item.algoMetrics?.centroidShiftPx ?? '—'} px). Follow-up epochs are needed to confirm.${escapeHtml(reasonNote)}</p>
        </div>
      `;
    } else {
      const isPartialEdgeEb = grp === 'eclipsing_binary' && reasons.includes('PARTIAL_ECLIPSE_EDGE');
      const hasCompStars = Array.isArray(item.comparisonCurves) && item.comparisonCurves.length > 0;
      const compPhrase = hasCompStars ? ' with quiet comparison stars' : '';
      const safePct = escapeHtml(String(item.peakPctChange || item.amplitudePct || 0));
      const safeEp = escapeHtml(String(item.epochCount || 0));
      const safeSpan = escapeHtml(String(item.spanHours ?? '—'));
      const grpTitle = isPartialEdgeEb
        ? 'PARTIAL ECLIPSE CANDIDATE'
        : grp === 'eclipsing_binary'
          ? 'ECLIPSING BINARY'
          : grp === 'pulsating_rotating_variable'
            ? 'VARIABLE STAR'
            : 'STELLAR VARIATION';
      popoutBadge.textContent = `✦ ${grpTitle}${confTag || ' · UNCONFIRMED'}`;
      popoutHonestTag.textContent = isPartialEdgeEb
        ? `${conf || 'MEDIUM'} confidence · Ingress/egress only${reasonNote}`
        : conf
          ? `${conf} confidence${reasonNote}`
          : 'Variable star candidate';
      popoutStatusBox.innerHTML = isPartialEdgeEb
        ? `
        <div class="popout-honest-box">
          <strong>Partial Eclipse (One-Sided Edge Drop)</strong>
          <p>Measured ${safePct}% ${escapeHtml(dir)} across ${safeEp} Roman F146 exposures (${safeSpan}h)${compPhrase}, but only one side of the dip fell inside this observation window. Follow-up visits are required to capture full recovery and distinguish a binary eclipse from a longer-period variable.${escapeHtml(reasonNote)}</p>
        </div>
      `
        : `
        <div class="popout-honest-box">
          <strong>Uncatalogued Stellar Variation</strong>
          <p>Measured ${safePct}% ${escapeHtml(dir)} variation across ${safeEp} Roman F146 exposures (${safeSpan}h). Consistent with stellar variability or an eclipsing binary.${escapeHtml(reasonNote)}</p>
        </div>
      `;
    }

    popoutName.textContent = item.friendlyName;
    popoutSub.textContent = item.headline;

    const reporter = String(item.reportedBy || item.contributor || '').trim();
    const sectorPioneer = String(item.sectorPioneer || '').trim();
    const deepenedBy = String(item.deepenedBy || '').trim();
    if (popoutReportedBar) {
      if (reporter) {
        const formatHandleLink = (handle) => (/^[A-Za-z0-9_-]{1,39}$/.test(handle)
          ? `<a href="https://github.com/${encodeURIComponent(handle)}" target="_blank" rel="noopener noreferrer">@${escapeHtml(handle)}</a>`
          : `<strong>${escapeHtml(handle)}</strong>`);
        const attributionHtml = deepenedBy && deepenedBy !== reporter
          ? `First detected by ${formatHandleLink(reporter)} · Deepened by ${formatHandleLink(deepenedBy)}`
          : sectorPioneer && sectorPioneer !== reporter
            ? `Reported by ${formatHandleLink(reporter)} · Sector pioneered by ${formatHandleLink(sectorPioneer)}`
            : `Reported by ${formatHandleLink(reporter)}`;
        const trustLabel = item.trustTier === 'consensus_verified'
          ? '✓ Consensus-verified (2+ independent STScI replays)'
          : '✓ Verified against NASA STScI S3';
        const internalRef = item.starId != null
          ? (tier === 'solar_system_mover' || grp === 'solar_system_mover' ? ` · Track #${item.starId}` : ` · Star #${item.starId}`)
          : '';
        popoutReportedBar.innerHTML = `
          <span>${attributionHtml} · Sector <code>${escapeHtml(item.archiveName || 'Roman F146')}${escapeHtml(internalRef)}</code></span>
          <span class="detail-reported-verified">${trustLabel}</span>
        `;
        popoutReportedBar.hidden = false;
      } else {
        popoutReportedBar.hidden = true;
      }
    }

    if (tier === 'solar_system_mover' || grp === 'solar_system_mover') {
      const morph = item.morphology;
      const morphStr = morph && Number.isFinite(morph.axisRatio)
        ? `Axis ratio ${Number(morph.axisRatio).toFixed(2)} · PA ${Number(morph.positionAngleDeg || 0).toFixed(0)}°`
        : '—';
      const orbStr = item.orbitReadiness
        ? `${item.orbitReadiness.readyForOrbitFit ? 'Ready' : 'Needs arc'} · ${item.orbitReadiness.arcHours?.toFixed?.(2) ?? item.spanHours ?? '—'}h`
        : 'Unassessed';
      popoutFacts.innerHTML = `
        <div class="fact-row"><span class="label">Apparent motion</span><span class="value">${Number(item.speedArcsecHr || item.algoMetrics?.moverSpeedArcsecHr || 0).toFixed(2)}"/hr (${Number(item.algoMetrics?.moverDispArcsec || 0).toFixed(1)}" total)</span></div>
        <div class="fact-row"><span class="label">Orbital regime</span><span class="value">${escapeHtml(item.orbitalRegime || 'Main-Belt-Like Rate')} · ${escapeHtml(item.threatClass || 'Unassessed · Needs Orbit')}</span></div>
        <div class="fact-row"><span class="label">ICRS RA, Dec</span><span class="value">${raStr}, ${decStr}</span></div>
        <div class="fact-row"><span class="label">Roman F146</span><span class="value">${item.epochCount} detections · ${item.spanHours}h · ${escapeHtml(item.archiveName)}</span></div>
        <div class="fact-row"><span class="label">Orbit readiness</span><span class="value">${escapeHtml(orbStr)} · Morph: ${escapeHtml(morphStr)}</span></div>
        <div class="fact-row"><span class="label">Reported by</span><span class="value">${escapeHtml(reporter ? `@${reporter}` : 'Roman community')} · ${escapeHtml(item.catalogLabel || 'MPC Code 289')}</span></div>
      `;
    } else if (tier === 'explosion_transient' || grp === 'explosion_transient') {
      const morph = item.morphology;
      const morphStr = morph && Number.isFinite(morph.axisRatio)
        ? `Axis ratio ${Number(morph.axisRatio).toFixed(2)} · FWHM ${Number(morph.fwhmMajorPx || 0).toFixed(2)} px`
        : '—';
      popoutFacts.innerHTML = `
        <div class="fact-row"><span class="label">Detection SNR</span><span class="value">Peak SNR ${item.algoMetrics?.medianSnr ?? '—'} · ${item.epochCount} matched epochs</span></div>
        <div class="fact-row"><span class="label">ICRS RA, Dec</span><span class="value">${raStr}, ${decStr}</span></div>
        <div class="fact-row"><span class="label">Roman F146</span><span class="value">${item.epochCount} epochs · ${item.spanHours}h · ${escapeHtml(item.archiveName)}</span></div>
        <div class="fact-row"><span class="label">Stamp morphology</span><span class="value">${escapeHtml(morphStr)}</span></div>
        <div class="fact-row"><span class="label">Confidence</span><span class="value">${escapeHtml(conf || 'MEDIUM')}${escapeHtml(reasonNote)}</span></div>
        <div class="fact-row"><span class="label">Reported by</span><span class="value">${escapeHtml(reporter ? `@${reporter}` : 'Roman community')} · ${escapeHtml(item.catalogLabel || 'F146 stack')}</span></div>
      `;
    } else {
      const fitMetric = item.kind === 'microlensing' || item.kind === 'brightening'
        ? `A_max ${item.algoMetrics?.lensAMax ?? '—'} (Δχ² ${item.algoMetrics?.lensDeltaChi2 ?? '—'})`
        : `BLS SNR ${item.algoMetrics?.blsSnr ?? '—'} (depth ${item.algoMetrics?.blsDepthPct ?? '—'}%)`;

      const idRow = item.globalId
        ? `<div class="fact-row"><span class="label">Catalog ID</span><span class="value">${escapeHtml(item.globalId)}${item.officialId ? ` · ${escapeHtml(item.officialId)}` : ' · Unmatched'}</span></div>`
        : '';
      popoutFacts.innerHTML = `
        ${idRow}
        <div class="fact-row"><span class="label">Flux excursion</span><span class="value">${item.peakPctChange || item.amplitudePct}% ${dir} (${magStr})</span></div>
        <div class="fact-row"><span class="label">ICRS RA, Dec</span><span class="value">${raStr}, ${decStr}</span></div>
        <div class="fact-row"><span class="label">Roman F146</span><span class="value">${item.epochCount} epochs · ${item.spanHours}h · ${escapeHtml(item.archiveName)}</span></div>
        <div class="fact-row"><span class="label">SNR / χ²_ν / η</span><span class="value">${item.algoMetrics?.medianSnr ?? '—'} / ${item.algoMetrics?.varChi2Red ?? '—'} / ${item.algoMetrics?.vonNeumannEta ?? '—'}</span></div>
        <div class="fact-row"><span class="label">Model fit</span><span class="value">${escapeHtml(fitMetric)}</span></div>
        <div class="fact-row"><span class="label">Reported by</span><span class="value">${escapeHtml(reporter ? `@${reporter}` : 'Roman community')} · ${escapeHtml(item.catalogLabel || 'No catalog match yet')}</span></div>
      `;
    }

    detailCentroidBadgeEl.textContent = `Δr ${item.algoMetrics?.centroidShiftPx ?? '—'} px · ${item.algoMetrics?.vettingStatus || 'PASS'}`;

    // Prefetch native RCI1 cutout if not cached yet
    if (item.hasNativeCutout) {
      prefetchCutout(item).then(() => {
        if (t.detailOpen && t.detailItem === item) {
          buildDetailFilmstrip(item);
          renderDetailFrame(item, t.detailFrameIdx);
        }
      });
    }

    buildDetailFilmstrip(item);
    // Hide the empty pixel-loop & filmstrip stage when a discovery genuinely has no archived pixel cutouts,
    // while ALWAYS showing single-epoch 9x9 Roman F146 difference cutouts for new-source transients!
    const hasMoverMovie = Boolean(item?.moverMovie && Array.isArray(item.moverMovie.frames) && item.moverMovie.frames.length >= 2);
    const singleSz = Number(item?.stampSize || 15);
    const hasSingleStamp = Array.isArray(item?.stamp) && item.stamp.length === singleSz * singleSz;
    const hasRealFrames = Boolean(t.detailBaselineCache?.hasReal) || hasMoverMovie || hasSingleStamp;
    const hasMultiFrameStrip = Boolean(t.detailBaselineCache?.hasReal) || hasMoverMovie;
    if (detailLoopBoxEl) detailLoopBoxEl.hidden = !hasRealFrames;
    if (detailStripWrapEl) detailStripWrapEl.hidden = !hasMultiFrameStrip;
    if (detailCadenceWrapEl) detailCadenceWrapEl.hidden = !hasMultiFrameStrip;
    if (detailLoopToggleBtn) detailLoopToggleBtn.hidden = !hasMultiFrameStrip;
    if (!hasRealFrames && popoutStatusBox && !item.hasNativeCutout) {
      const note = document.createElement('p');
      note.style.cssText = 'margin:8px 0 0;font-size:11.5px;color:var(--tertiary);';
      note.textContent = (tier === 'solar_system_mover' || grp === 'solar_system_mover')
        ? 'Astrometric trajectory & per-epoch difference-image SNR shown at right (moving targets do not have a fixed single-star cutout).'
        : 'Full multi-epoch Roman F146 photometry recorded; raw 15×15 pixel cutouts were archived for top-priority targets in the lightweight v4 archive profile.';
      const box = popoutStatusBox.querySelector('.popout-honest-box');
      if (box) box.appendChild(note);
    }
    renderDetailFrame(item, 0);
    syncScanControls();
  }

  function closeCandidateDetailView(resumeScan = true) {
    t.detailOpen = false;
    t.detailOnOpenRegion = null;
    popoutBackdrop.hidden = true;
    popoutContinueBtn.textContent = 'Continue Scanning';
    if (popoutInspectBtn) {
      popoutInspectBtn.hidden = false;
      popoutInspectBtn.style.display = '';
    }
    if (!t.open) {
      stopLoop();
      return;
    }
    if (resumeScan && t.mode === 'scanning') {
      t.scanPaused = false;
      syncScanControls();
    }
  }

  function openStandaloneDetail(item, onOpenRegion = null, primaryLabel = null) {
    if (!item) return;
    t.detailOnOpenRegion = typeof onOpenRegion === 'function' ? onOpenRegion : null;
    popoutContinueBtn.textContent = primaryLabel || (t.detailOnOpenRegion ? 'Open Full Region Scan →' : 'Close');
    if (popoutInspectBtn) {
      popoutInspectBtn.hidden = !t.open;
      popoutInspectBtn.style.display = t.open ? '' : 'none';
    }
    openCandidateDetailView(item);
    startLoop();
  }

  // Group DQ-clean dithered bursts taken within ~7.2 min (0.12h, covers full 5-dither Roman bursts)
  // into clean Visits. Excludes Roman DQ-flagged (`clean === false`) dead/masked center-pixel frames
  // so a single masked sensor pixel never produces a fake -78% cliff or black center pixel!
  function buildDetailVisits(item) {
    const allPts = item?.lightCurve || [];
    const stamps = Array.isArray(item?.epochStamps) ? item.epochStamps : [];
    const sz = Number(item?.stampSize || 15);
    const nPix = sz * sz;
    const hasClean = allPts.some((p) => p && p.clean !== false);
    const visits = [];
    for (let i = 0; i < allPts.length; i++) {
      const pt = allPts[i];
      if (hasClean && pt.clean === false) continue;
      const h = Number(pt.hours || 0);
      const fr = Array.isArray(stamps[i]) && stamps[i].length === nPix ? stamps[i] : null;
      const prev = visits[visits.length - 1];
      if (prev && Math.abs(h - prev.firstHours) <= 0.12) {
        prev.indices.push(i);
        prev.points.push(pt);
        if (fr) prev.realFrames.push(fr);
      } else {
        visits.push({
          firstHours: h,
          indices: [i],
          points: [pt],
          realFrames: fr ? [fr] : [],
        });
      }
    }
    return visits.map((v) => {
      const fluxes = v.points.map((p) => Number(p.relFlux || 1)).sort((a, b) => a - b);
      const medFlux = fluxes[Math.floor(fluxes.length / 2)] || 1;
      const spread = fluxes.length > 1 ? fluxes[fluxes.length - 1] - fluxes[0] : 0;
      const ditherGlitch = fluxes.length > 1 && spread > 0.15;
      // Co-add (average) all DQ-clean real 15x15 Roman F146 stamps within this visit!
      let frame = null;
      if (v.realFrames.length > 0) {
        frame = new Array(nPix).fill(0);
        for (const fr of v.realFrames) {
          for (let k = 0; k < nPix; k++) frame[k] += Number(fr[k] || 0) / v.realFrames.length;
        }
      }
      const hours = v.points.reduce((a, p) => a + Number(p.hours || 0), 0) / v.points.length;
      const dxPx = v.points.reduce((a, p) => a + Number(p.dxPx || 0), 0) / v.points.length;
      const dyPx = v.points.reduce((a, p) => a + Number(p.dyPx || 0), 0) / v.points.length;
      return {
        hours,
        relFlux: medFlux,
        dxPx,
        dyPx,
        ditherCount: v.points.length,
        ditherGlitch,
        dqMasked: false,
        frame,
        repIdx: v.indices[v.indices.length - 1],
      };
    });
  }

  function buildDetailSteps(item, showAllExposures = false) {
    if (item?.moverMovie && Array.isArray(item.moverMovie.frames) && item.moverMovie.frames.length >= 2) {
      return item.moverMovie.frames.map((f, i) => ({
        hours: Number(f.hours || 0),
        relFlux: 1,
        dxPx: 0,
        dyPx: 0,
        ditherCount: 1,
        ditherGlitch: false,
        dqMasked: false,
        frame: null,
        moverFrameIdx: i,
        moverSnr: Number(f.snr || 0),
        repIdx: i,
      }));
    }
    if (!showAllExposures) return buildDetailVisits(item);
    const pts = item?.lightCurve || [];
    const stamps = Array.isArray(item?.epochStamps) ? item.epochStamps : [];
    const sz = Number(item?.stampSize || 15);
    const nPix = sz * sz;
    return pts.map((pt, i) => ({
      hours: Number(pt.hours || 0),
      relFlux: Number(pt.relFlux || 1),
      dxPx: Number(pt.dxPx || 0),
      dyPx: Number(pt.dyPx || 0),
      ditherCount: 1,
      ditherGlitch: false,
      dqMasked: pt.clean === false,
      frame: Array.isArray(stamps[i]) && stamps[i].length === nPix ? stamps[i] : null,
      repIdx: i,
    }));
  }

  function syncDetailCadenceModeBtn(item) {
    if (!detailCadenceModeBtn) return;
    const totalExp = (item?.lightCurve || []).length;
    const nVisits = buildDetailVisits(item).length;
    if (totalExp <= nVisits) {
      detailCadenceModeBtn.hidden = true;
      return;
    }
    detailCadenceModeBtn.hidden = false;
    detailCadenceModeBtn.textContent = t.detailShowAllExposures
      ? `All ${totalExp} exp`
      : `${nVisits} visits (${totalExp} exp)`;
  }

  function computeDetailBaseline(item, visitsArg = null) {
    const sz = Number(item?.stampSize || 15);
    const nPix = sz * sz;
    const visits = visitsArg || buildDetailVisits(item);
    let minIdx = 0;
    visits.forEach((v, i) => {
      if (Number(v.relFlux || 1) < Number(visits[minIdx]?.relFlux || 1)) minIdx = i;
    });
    const realIndices = [];
    for (let i = 0; i < visits.length; i++) {
      if (visits[i].frame && visits[i].frame.length === nPix) realIndices.push(i);
    }
    const baseFrame = new Array(nPix).fill(0);
    let peakRef = 1.0;
    let maxDiff = 1.0;
    if (realIndices.length > 0) {
      const pool = realIndices.filter((i) => i !== minIdx);
      const usePool = pool.length > 0 ? pool : realIndices;
      for (let k = 0; k < nPix; k++) {
        const vals = usePool.map((i) => Number(visits[i].frame[k] || 0)).sort((a, b) => a - b);
        baseFrame[k] = vals[Math.floor(vals.length / 2)] || 0;
      }
      for (const i of realIndices) {
        for (let k = 0; k < nPix; k++) {
          const v = Number(visits[i].frame[k] || 0);
          if (v > peakRef) peakRef = v;
          const d = Math.abs(v - baseFrame[k]);
          if (d > maxDiff) maxDiff = d;
        }
      }
    }
    return {
      sz,
      minIdx,
      hasReal: realIndices.length > 0,
      baseFrame,
      peakRef: Math.max(1e-6, peakRef),
      diffScale: Math.max(8.0, maxDiff * 0.72),
    };
  }

  function formatHoursHM(hours) {
    const mins = Math.max(0, Math.round(Number(hours || 0) * 60));
    const h = Math.floor(mins / 60);
    const m = mins % 60;
    return `${h}h ${String(m).padStart(2, '0')}m`;
  }

  function paintDetailPixelGrid(c, s, frame, baseInfo, mode, isDip) {
    c.clearRect(0, 0, s, s);
    c.fillStyle = mode === 'diff' ? '#0c0f18' : '#050811';
    c.fillRect(0, 0, s, s);
    if (!frame) {
      // Honest empty state when an epoch has no archived real cutout
      c.fillStyle = 'rgba(148,163,184,0.65)';
      c.font = '600 10px -apple-system, sans-serif';
      c.textAlign = 'center';
      c.fillText(mode === 'diff' ? 'NO DIFFERENCE FRAME' : 'NO REAL CUTOUT', s * 0.5, s * 0.52);
      return;
    }
    const sz = baseInfo.sz;
    const off = document.createElement('canvas');
    off.width = sz;
    off.height = sz;
    const octx = off.getContext('2d');
    const img = octx.createImageData(sz, sz);
    for (let i = 0; i < sz * sz; i++) {
      const j = i * 4;
      if (mode === 'diff') {
        const d = Number(frame[i] || 0) - baseInfo.baseFrame[i];
        const norm = Math.max(-1, Math.min(1, d / baseInfo.diffScale));
        if (norm < 0) {
          const k = Math.pow(-norm, 0.72);
          img.data[j] = Math.round(14 + k * 241);
          img.data[j + 1] = Math.round(16 + k * 88);
          img.data[j + 2] = Math.round(24 + k * 26);
        } else {
          const k = Math.pow(norm, 0.72);
          img.data[j] = Math.round(14 + k * 38);
          img.data[j + 1] = Math.round(16 + k * 175);
          img.data[j + 2] = Math.round(24 + k * 231);
        }
      } else {
        const v = Math.max(0, Number(frame[i] || 0));
        const n = Math.max(0, Math.min(1, Math.pow(v / baseInfo.peakRef, 0.72)));
        img.data[j] = Math.round(6 + n * 249);
        img.data[j + 1] = Math.round(10 + Math.pow(n, 1.05) * 238);
        img.data[j + 2] = Math.round(18 + Math.pow(n, 1.25) * 218);
      }
      img.data[j + 3] = 255;
    }
    octx.putImageData(img, 0, 0);
    c.imageSmoothingEnabled = false;
    c.drawImage(off, 0, 0, s, s);
    if (s >= 100) {
      const cell = s / sz;
      c.strokeStyle = 'rgba(255,255,255,0.05)';
      c.lineWidth = 1;
      for (let g = 1; g < sz; g++) {
        c.beginPath(); c.moveTo(g * cell, 0); c.lineTo(g * cell, s); c.stroke();
        c.beginPath(); c.moveTo(0, g * cell); c.lineTo(s, g * cell); c.stroke();
      }
      c.strokeStyle = isDip ? 'rgba(255,155,106,0.85)' : 'rgba(124,226,178,0.65)';
      c.lineWidth = 1.6;
      c.beginPath();
      c.arc(s * 0.5, s * 0.5, cell * 2.5, 0, Math.PI * 2);
      c.stroke();
    }
  }

  function renderCadenceRuler(item, activeVisitIdx, clockHours) {
    if (!detailCadenceSvg) return;
    const visits = t.detailVisits?.length ? t.detailVisits : buildDetailVisits(item);
    if (visits.length === 0) { detailCadenceSvg.innerHTML = ''; return; }
    const W = 380, pad = 16, trackW = W - pad * 2, y = 21;
    const maxH = Math.max(0.01, Number(visits[visits.length - 1]?.hours || 0));
    const gx = (h) => pad + Math.max(0, Math.min(1, h / maxH)) * trackW;
    const curX = gx(clockHours);
    const minIdx = t.detailBaselineCache?.minIdx ?? -1;

    let gaps = '';
    let dots = '';
    for (let i = 0; i < visits.length; i++) {
      const v = visits[i];
      const x = gx(Number(v.hours || 0));
      const isAct = i === activeVisitIdx;
      const isDip = i === minIdx;
      const col = isAct ? '#ffffff' : (v.ditherGlitch ? '#ff5c47' : (isDip ? '#ff9b6a' : (i < activeVisitIdx ? '#7ce2b2' : '#586782')));
      if (isAct) {
        dots += `<circle cx="${x.toFixed(1)}" cy="${y}" r="6.5" fill="none" stroke="${isDip ? '#ff9b6a' : '#7ce2b2'}" stroke-width="1.6"/>`;
      }
      dots += `<circle cx="${x.toFixed(1)}" cy="${y}" r="${isAct ? 3.8 : 2.8}" fill="${col}"/>`;
      if (visits.length <= 10 || i === 0 || i === visits.length - 1 || isAct) {
        const anchor = i === 0 ? 'start' : (i === visits.length - 1 ? 'end' : 'middle');
        dots += `<text x="${x.toFixed(1)}" y="37" text-anchor="${anchor}" fill="${isAct ? '#f3f6fc' : '#8595b0'}" font-size="8.5" font-family="ui-monospace,monospace">+${Number(v.hours || 0).toFixed(1)}h</text>`;
      }
      if (i > 0 && visits.length <= 10) {
        const px = gx(Number(visits[i - 1].hours || 0));
        const gapMin = Math.round((Number(v.hours) - Number(visits[i - 1].hours)) * 60);
        if (x - px >= 22) {
          gaps += `<text x="${((px + x) / 2).toFixed(1)}" y="11" text-anchor="middle" fill="${gapMin >= 60 ? '#ffcf86' : '#7888a3'}" font-size="8.5" font-family="ui-monospace,monospace">${gapMin}m</text>`;
        }
      }
    }
    detailCadenceSvg.innerHTML = `
      <rect x="${pad}" y="${y - 2}" width="${trackW}" height="4" rx="2" fill="rgba(255,255,255,0.1)"/>
      <rect x="${pad}" y="${y - 2}" width="${Math.max(0, curX - pad).toFixed(1)}" height="4" rx="2" fill="#7ce2b2"/>
      ${gaps}
      ${dots}
    `;
  }

  function findNearestRealVisit(visits, idx) {
    if (!Array.isArray(visits) || visits.length === 0) return null;
    const cur = visits[idx];
    if (cur && cur.frame) {
      return { visit: cur, visitIdx: idx, exact: true };
    }
    const targetH = Number(cur?.hours || 0);
    let bestIdx = -1;
    let bestDt = Infinity;
    let bestDi = Infinity;
    for (let i = 0; i < visits.length; i++) {
      if (!visits[i]?.frame) continue;
      const dt = Math.abs(Number(visits[i].hours || 0) - targetH);
      const di = Math.abs(i - idx);
      if (dt < bestDt - 1e-9 || (Math.abs(dt - bestDt) <= 1e-9 && di < bestDi)) {
        bestDt = dt;
        bestDi = di;
        bestIdx = i;
      }
    }
    return bestIdx >= 0 ? { visit: visits[bestIdx], visitIdx: bestIdx, exact: false } : null;
  }

  function buildDetailFilmstrip(item) {
    const visits = t.detailVisits?.length ? t.detailVisits : buildDetailVisits(item);
    const baseInfo = t.detailBaselineCache || computeDetailBaseline(item, visits);
    detailFilmstripEl.innerHTML = '';
    t.detailStripCanvases = [];

    let selectedIndices = [];
    const isMoverMovie = Boolean(item?.moverMovie && Array.isArray(item.moverMovie.frames) && item.moverMovie.frames.length >= 2);
    if (isMoverMovie) {
      const count = Math.min(12, visits.length);
      for (let k = 0; k < count; k++) {
        const idx = count <= 1 ? 0 : Math.round((k / (count - 1)) * (visits.length - 1));
        if (!selectedIndices.includes(idx)) selectedIndices.push(idx);
      }
    } else {
      // Strictly include ONLY visits that have genuine archived Roman F146 cutouts (no synthetic placeholder orbs).
      const realIndices = [];
      for (let i = 0; i < visits.length; i++) {
        if (visits[i]?.frame) realIndices.push(i);
      }
      if (realIndices.length === 0) return;

      const maxThumbs = 12;
      if (realIndices.length <= maxThumbs) {
        selectedIndices = realIndices;
      } else {
        let extremaIdx = realIndices[0];
        let maxDev = -1;
        for (const ri of realIndices) {
          const dev = Math.abs(Number(visits[ri]?.relFlux || 1) - 1);
          if (dev > maxDev) {
            maxDev = dev;
            extremaIdx = ri;
          }
        }
        const picked = new Set();
        for (let k = 0; k < maxThumbs; k++) {
          const pos = Math.round((k / (maxThumbs - 1)) * (realIndices.length - 1));
          picked.add(realIndices[pos]);
        }
        picked.add(extremaIdx);
        selectedIndices = Array.from(picked).sort((a, b) => a - b);
      }
    }

    for (const idx of selectedIndices) {
      const v = visits[idx];
      const cell = document.createElement('div');
      cell.className = 'filmstrip-cell';
      cell.dataset.epochIdx = String(idx);
      const c = document.createElement('canvas');
      c.width = 36;
      c.height = 36;
      const lbl = document.createElement('span');
      lbl.textContent = `+${v.hours.toFixed(1)}h`;
      cell.appendChild(c);
      cell.appendChild(lbl);
      cell.addEventListener('click', () => {
        t.detailPlaying = false;
        detailLoopToggleBtn.textContent = 'Play loop';
        t.detailFrameIdx = idx;
        t.detailClockHours = Number(v.hours || 0);
        renderDetailFrame(item, idx, t.detailClockHours);
      });
      detailFilmstripEl.appendChild(cell);
      if (isMoverMovie && Number.isInteger(v.moverFrameIdx)) {
        paintMoverZoomPatch(c.getContext('2d'), 36, item.moverMovie, v.moverFrameIdx);
      } else if (v.frame && baseInfo.hasReal) {
        paintDetailPixelGrid(c.getContext('2d'), 36, v.frame, baseInfo, 'diff', idx === baseInfo.minIdx);
      }
      t.detailStripCanvases.push({ cell, idx });
    }
  }

  function decodeMoverB64(b64) {
    if (!b64 || typeof b64 !== 'string') return null;
    try {
      const bin = atob(b64);
      const out = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
      return out;
    } catch {
      return null;
    }
  }

  function getMoverBaseCanvas(movie) {
    if (!movie || !movie.baseSkyB64) return null;
    if (movie._baseCanvas) return movie._baseCanvas;
    const bytes = decodeMoverB64(movie.baseSkyB64);
    const w = Number(movie.width || 180);
    const h = Number(movie.height || 180);
    if (!bytes || bytes.length !== w * h) return null;
    const off = document.createElement('canvas');
    off.width = w;
    off.height = h;
    const octx = off.getContext('2d');
    const img = octx.createImageData(w, h);
    for (let i = 0; i < bytes.length; i++) {
      const n = bytes[i] / 255;
      const k = i * 4;
      // Cool deep-space silver-blue starfield so warm amber asteroid pixels pop crisply on top
      img.data[k] = Math.round(7 + Math.pow(n, 1.15) * 195);
      img.data[k + 1] = Math.round(10 + Math.pow(n, 1.05) * 212);
      img.data[k + 2] = Math.round(18 + n * 234);
      img.data[k + 3] = 255;
    }
    octx.putImageData(img, 0, 0);
    movie._baseCanvas = off;
    return off;
  }

  function paintMoverSkyMapAndPatch(c, s, movie, frameIdx) {
    if (!c || !movie) return;
    c.clearRect(0, 0, s, s);
    c.fillStyle = '#070a12';
    c.fillRect(0, 0, s, s);
    const baseCanvas = getMoverBaseCanvas(movie);
    const w = Number(movie.width || 180);
    const h = Number(movie.height || 180);
    if (baseCanvas) {
      c.imageSmoothingEnabled = false;
      c.drawImage(baseCanvas, 0, 0, s, s);
    }
    const frames = Array.isArray(movie.frames) ? movie.frames : [];
    if (frames.length === 0) return;
    const fi = Math.max(0, Math.min(frames.length - 1, frameIdx));
    const sx = s / w;
    const sy = s / h;

    // Subtle full trajectory guide + bright trail behind current asteroid position
    if (frames.length >= 2) {
      c.save();
      c.strokeStyle = 'rgba(255, 210, 128, 0.25)';
      c.lineWidth = 1;
      c.setLineDash([3, 3]);
      c.beginPath();
      frames.forEach((f, i) => {
        const px = Number(f.cx || 0) * sx;
        const py = Number(f.cy || 0) * sy;
        if (i === 0) c.moveTo(px, py);
        else c.lineTo(px, py);
      });
      c.stroke();
      c.setLineDash([]);

      // Past positions breadcrumb dots
      for (let i = 0; i < fi; i++) {
        const f = frames[i];
        c.fillStyle = 'rgba(124, 226, 178, 0.55)';
        c.beginPath();
        c.arc(Number(f.cx || 0) * sx, Number(f.cy || 0) * sy, 1.8, 0, Math.PI * 2);
        c.fill();
      }
      c.restore();
    }

    // Composite the REAL background-subtracted Roman F146 asteroid pixels directly on top of the stars!
    const cur = frames[fi];
    const px = Number(cur.cx || 0) * sx;
    const py = Number(cur.cy || 0) * sy;
    const psz = Number(movie.patchSize || 13);
    const patchBytes = decodeMoverB64(cur.patchB64);
    if (patchBytes && patchBytes.length === psz * psz) {
      const poff = document.createElement('canvas');
      poff.width = psz;
      poff.height = psz;
      const pctx = poff.getContext('2d');
      const pimg = pctx.createImageData(psz, psz);
      for (let i = 0; i < patchBytes.length; i++) {
        const v = patchBytes[i];
        const n = v / 255;
        const k = i * 4;
        // Glowing warm gold-amber real asteroid pixels (transparent where background == 0)
        pimg.data[k] = 255;
        pimg.data[k + 1] = Math.round(165 + n * 85);
        pimg.data[k + 2] = Math.round(65 + Math.pow(n, 2) * 165);
        pimg.data[k + 3] = v < 18 ? 0 : Math.min(255, Math.round(n * 255));
      }
      pctx.putImageData(pimg, 0, 0);
      // Draw the real asteroid pixels cleanly visible (~18x18 px on the 180x180 zoomed star map)
      const drawSz = Math.max(15, Math.round(s * 0.11));
      c.save();
      c.globalCompositeOperation = 'screen';
      c.imageSmoothingEnabled = false;
      c.drawImage(poff, px - drawSz * 0.5, py - drawSz * 0.5, drawSz, drawSz);
      c.restore();
    }

    // Crisp target reticle around the moving asteroid
    c.save();
    c.strokeStyle = 'rgba(255, 206, 112, 0.92)';
    c.lineWidth = 1.4;
    c.beginPath();
    c.arc(px, py, 10.5, 0, Math.PI * 2);
    c.stroke();
    c.restore();
  }

  function paintMoverZoomPatch(c, s, movie, frameIdx) {
    if (!c || !movie) return;
    c.clearRect(0, 0, s, s);
    c.fillStyle = '#070a12';
    c.fillRect(0, 0, s, s);
    const frames = Array.isArray(movie.frames) ? movie.frames : [];
    if (frames.length === 0) return;
    const fi = Math.max(0, Math.min(frames.length - 1, frameIdx));
    const cur = frames[fi];
    const psz = Number(movie.patchSize || 13);
    const patchBytes = decodeMoverB64(cur.patchB64);
    if (patchBytes && patchBytes.length === psz * psz) {
      const poff = document.createElement('canvas');
      poff.width = psz;
      poff.height = psz;
      const pctx = poff.getContext('2d');
      const pimg = pctx.createImageData(psz, psz);
      for (let i = 0; i < patchBytes.length; i++) {
        const n = patchBytes[i] / 255;
        const k = i * 4;
        pimg.data[k] = Math.round(7 + n * 248);
        pimg.data[k + 1] = Math.round(10 + Math.pow(n, 1.05) * 212);
        pimg.data[k + 2] = Math.round(18 + Math.pow(n, 1.6) * 160);
        pimg.data[k + 3] = 255;
      }
      pctx.putImageData(pimg, 0, 0);
      c.imageSmoothingEnabled = false;
      c.drawImage(poff, 0, 0, s, s);
    }
    if (s >= 100) {
      const cell = s / psz;
      c.strokeStyle = 'rgba(255,255,255,0.06)';
      c.lineWidth = 1;
      for (let g = 1; g < psz; g++) {
        c.beginPath(); c.moveTo(g * cell, 0); c.lineTo(g * cell, s); c.stroke();
        c.beginPath(); c.moveTo(0, g * cell); c.lineTo(s, g * cell); c.stroke();
      }
      c.strokeStyle = 'rgba(255, 206, 112, 0.85)';
      c.lineWidth = 1.5;
      c.beginPath();
      c.arc(s * 0.5, s * 0.5, cell * 2.4, 0, Math.PI * 2);
      c.stroke();
    }
  }

  function buildMoverTrajectorySvg(item) {
    const pts = Array.isArray(item?.trackPoints) ? item.trackPoints : [];
    if (pts.length < 2) {
      return '<div style="padding:26px 16px;text-align:center;color:#989DA8;font-size:13px;">Insufficient astrometric track points for trajectory plot.</div>';
    }
    const W = 500, H = 206;
    const padL = 54, padR = 22, padT = 18, padB = 30;
    const plotW = W - padL - padR;
    const plotH = H - padT - padB;

    const ra0 = Number(pts[0].raDeg || 0);
    const dec0 = Number(pts[0].decDeg || 0);
    const cosDec = Math.cos((dec0 * Math.PI) / 180) || 1;
    const skyPts = pts.map((p, idx) => ({
      idx,
      hours: Number(p.hours || 0),
      draArcsec: (Number(p.raDeg || ra0) - ra0) * cosDec * 3600,
      ddecArcsec: (Number(p.decDeg || dec0) - dec0) * 3600,
      snr: Number(p.peakSnr || 0),
    }));
    const xs = skyPts.map((p) => p.draArcsec);
    const ys = skyPts.map((p) => p.ddecArcsec);
    const minX = Math.min(...xs);
    const maxX = Math.max(...xs);
    const minY = Math.min(...ys);
    const maxY = Math.max(...ys);
    const spanX = Math.max(1, maxX - minX);
    const spanY = Math.max(1, maxY - minY);
    const mapX = (v) => padL + ((v - minX) / spanX) * plotW;
    const mapY = (v) => padT + plotH - ((v - minY) / spanY) * plotH;

    const pathStr = skyPts.map((p, i) => `${i === 0 ? 'M' : 'L'} ${mapX(p.draArcsec).toFixed(1)} ${mapY(p.ddecArcsec).toFixed(1)}`).join(' ');
    const dots = skyPts.map((p, i) => {
      const cx = mapX(p.draArcsec).toFixed(1);
      const cy = mapY(p.ddecArcsec).toFixed(1);
      const isEdge = i === 0 || i === skyPts.length - 1;
      const lbl = isEdge ? `<text x="${cx}" y="${(Number(cy) - 9).toFixed(1)}" text-anchor="middle" fill="#FFF0D6" font-size="9.5">T+${p.hours.toFixed(1)}h</text>` : '';
      return `<circle cx="${cx}" cy="${cy}" r="${isEdge ? 4.8 : 3.6}" fill="${isEdge ? '#FFB85C' : '#FFF0D6'}" stroke="#06080D" stroke-width="1.1" />${lbl}`;
    }).join('');

    return `
      <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid meet">
        <line x1="${padL}" y1="${padT + plotH}" x2="${W - padR}" y2="${padT + plotH}" stroke="rgba(255,255,255,0.16)" />
        <line x1="${padL}" y1="${padT}" x2="${padL}" y2="${padT + plotH}" stroke="rgba(255,255,255,0.16)" />
        <path d="${pathStr}" fill="none" stroke="#FFB85C" stroke-width="2.2" stroke-dasharray="4 3" />
        ${dots}
        <text x="${padL - 6}" y="${padT + 9}" text-anchor="end" fill="#989DA8" font-size="9.5">${maxY >= 0 ? '+' : ''}${maxY.toFixed(1)}"</text>
        <text x="${padL - 6}" y="${padT + plotH}" text-anchor="end" fill="#989DA8" font-size="9.5">${minY >= 0 ? '+' : ''}${minY.toFixed(1)}"</text>
        <text x="${padL}" y="${H - 8}" fill="#989DA8" font-size="9.5">ΔRA ${minX >= 0 ? '+' : ''}${minX.toFixed(1)}"</text>
        <text x="${(padL + plotW * 0.5).toFixed(1)}" y="${H - 8}" text-anchor="middle" fill="#989DA8" font-size="9.5">Astrometric Sky Motion (${skyPts.length} detections · ΔRA cos δ vs ΔDec)</text>
        <text x="${W - padR}" y="${H - 8}" text-anchor="end" fill="#989DA8" font-size="9.5">${maxX >= 0 ? '+' : ''}${maxX.toFixed(1)}"</text>
      </svg>
    `;
  }

  function buildMoverSnrSvg(item) {
    const pts = Array.isArray(item?.trackPoints) ? item.trackPoints : [];
    if (pts.length === 0) {
      return '<div style="padding:12px;text-align:center;color:#7888a3;font-size:12px;">No per-epoch detection SNR points available.</div>';
    }
    const W = 500, H = 74;
    const padL = 48, padR = 16, padT = 12, padB = 18;
    const plotW = W - padL - padR;
    const plotH = H - padT - padB;
    const maxSnr = Math.max(10, ...pts.map((p) => Number(p.peakSnr || 0))) * 1.12;
    const minT = Number(pts[0].hours || 0);
    const maxT = Math.max(minT + 0.01, Number(pts[pts.length - 1].hours || 0));
    const mapX = (h) => padL + ((h - minT) / (maxT - minT)) * plotW;
    const bars = pts.map((p) => {
      const snr = Math.max(0, Number(p.peakSnr || 0));
      const x = mapX(Number(p.hours || 0));
      const bh = Math.max(3, (snr / maxSnr) * plotH);
      const y = padT + plotH - bh;
      return `<rect x="${(x - 5).toFixed(1)}" y="${y.toFixed(1)}" width="10" height="${bh.toFixed(1)}" rx="2.5" fill="rgba(255,184,92,0.85)" />`;
    }).join('');
    return `
      <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid meet">
        <line x1="${padL}" y1="${padT + plotH}" x2="${W - padR}" y2="${padT + plotH}" stroke="rgba(255,255,255,0.16)" />
        ${bars}
        <text x="${padL - 6}" y="${padT + 8}" text-anchor="end" fill="#989DA8" font-size="9">${maxSnr.toFixed(0)}σ</text>
        <text x="${padL - 6}" y="${padT + plotH}" text-anchor="end" fill="#989DA8" font-size="9">0σ</text>
        <text x="${(padL + plotW * 0.5).toFixed(1)}" y="${H - 4}" text-anchor="middle" fill="#989DA8" font-size="9">Difference-image detection SNR per epoch (no stationary star comparison curve)</text>
      </svg>
    `;
  }

  function buildTransientPsfProfileSvg(item) {
    const sz = Number(item?.stampSize || 9);
    const stamp = Array.isArray(item?.stamp) ? item.stamp : [];
    if (stamp.length !== sz * sz || sz < 3) {
      return `<div style="padding:24px 18px;text-align:center;color:#989DA8;font-size:13px;">${escapeHtml(item.summary || 'Per-epoch photometry available in the full region scan.')}</div>`;
    }
    const mid = Math.floor(sz / 2);
    const xSlice = [];
    const ySlice = [];
    for (let i = 0; i < sz; i++) {
      xSlice.push(Number(stamp[mid * sz + i] || 0));
      ySlice.push(Number(stamp[i * sz + mid] || 0));
    }
    const allVals = [...xSlice, ...ySlice, 0];
    const maxV = Math.max(1, ...allVals) * 1.12;
    const minV = Math.min(0, ...allVals) - maxV * 0.08;
    const spanV = Math.max(1e-6, maxV - minV);

    const W = 500, H = 192;
    const padL = 52, padR = 18, padT = 16, padB = 34;
    const plotW = W - padL - padR;
    const plotH = H - padT - padB;
    const mapX = (i) => padL + (i / (sz - 1)) * plotW;
    const mapY = (v) => padT + ((maxV - v) / spanV) * plotH;
    const zeroY = mapY(0);

    const pathFor = (arr) => arr.map((v, i) => `${i === 0 ? 'M' : 'L'} ${mapX(i).toFixed(1)} ${mapY(v).toFixed(1)}`).join(' ');
    const dotsFor = (arr, col) => arr.map((v, i) => `<circle cx="${mapX(i).toFixed(1)}" cy="${mapY(v).toFixed(1)}" r="3.2" fill="${col}" stroke="#06080D" stroke-width="1" />`).join('');

    const peak = Math.max(...stamp.map((v) => Number(v || 0)));
    const trough = Math.min(...stamp.map((v) => Number(v || 0)));
    const negPct = peak > 0 ? Math.max(0, (-trough / peak) * 100) : 0;
    const halfArcsec = ((sz - 1) * 0.5 * 0.11).toFixed(2);
    const morphNote = item.morphology
      ? `Axis ${Number(item.morphology.axisRatio || 0).toFixed(2)} · FWHM ${Number(item.morphology.fwhmMajorPx || 0).toFixed(2)} px · Dipole ${negPct.toFixed(1)}%`
      : `Peak ${peak.toFixed(1)} DN · Dipole ${negPct.toFixed(1)}%`;

    return `
      <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid meet">
        <line x1="${padL}" y1="${padT}" x2="${padL}" y2="${padT + plotH}" stroke="rgba(255,255,255,0.16)" />
        <line x1="${padL}" y1="${zeroY.toFixed(1)}" x2="${W - padR}" y2="${zeroY.toFixed(1)}" stroke="rgba(255,255,255,0.22)" stroke-dasharray="3 3" />
        <line x1="${mapX(mid).toFixed(1)}" y1="${padT}" x2="${mapX(mid).toFixed(1)}" y2="${padT + plotH}" stroke="rgba(255,255,255,0.10)" />
        <path d="${pathFor(xSlice)}" fill="none" stroke="#7ce2b2" stroke-width="2.2" />
        <path d="${pathFor(ySlice)}" fill="none" stroke="#5bc5ff" stroke-width="2.0" stroke-dasharray="5 3" />
        ${dotsFor(xSlice, '#7ce2b2')}
        ${dotsFor(ySlice, '#5bc5ff')}
        <text x="${padL - 6}" y="${padT + 9}" text-anchor="end" fill="#989DA8" font-size="9.5">${maxV.toFixed(0)}</text>
        <text x="${padL - 6}" y="${(zeroY + 3).toFixed(1)}" text-anchor="end" fill="#989DA8" font-size="9.5">0</text>
        <text x="${padL}" y="${H - 14}" fill="#989DA8" font-size="9.5">−${halfArcsec}″</text>
        <text x="${(padL + plotW * 0.5).toFixed(1)}" y="${H - 14}" text-anchor="middle" fill="#cbd5e1" font-size="9.5">${escapeHtml(morphNote)}</text>
        <text x="${W - padR}" y="${H - 14}" text-anchor="end" fill="#989DA8" font-size="9.5">+${halfArcsec}″</text>
        <text x="${(padL + plotW * 0.5).toFixed(1)}" y="${H - 2}" text-anchor="middle" fill="#7888a3" font-size="8.5">${escapeHtml(item.summary || '')}</text>
      </svg>
    `;
  }

  function renderDetailFrame(item, visitIdx, clockHoursOverride = null) {
    const isMover = item?.kind === 'mover' || item?.discoveryGroup === 'solar_system_mover' || item?.detectionTier === 'solar_system_mover';
    if (isMover) {
      if (detailQcCardEl) detailQcCardEl.hidden = false;
      const movie = item?.moverMovie && Array.isArray(item.moverMovie.frames) && item.moverMovie.frames.length >= 2
        ? item.moverMovie
        : null;
      if (movie) {
        const fi = Math.max(0, Math.min(movie.frames.length - 1, visitIdx || 0));
        const mf = movie.frames[fi];
        const clockH = clockHoursOverride !== null ? clockHoursOverride : Number(mf.hours || 0);
        paintMoverSkyMapAndPatch(detailStarCtx, 180, movie, fi);
        const fovArcsec = Math.round(Number(movie.boxPx || 0) * 0.11);
        if (detailRawCaptionEl) {
          detailRawCaptionEl.textContent = `STAR MAP (${fovArcsec}″) + MOVING ASTEROID`;
        }
        if (detailDiffCtx) {
          paintMoverZoomPatch(detailDiffCtx, 180, movie, fi);
        }
        if (detailClockEl) detailClockEl.textContent = `T + ${clockH.toFixed(2)}h · Frame ${fi + 1}/${movie.frames.length}`;
        detailLoopEpochEl.textContent = `${item.signalBadge || `${Number(item.speedArcsecHr || 0).toFixed(1)}"/hr`} · ${mf.obsId ? mf.obsId.slice(-11) : ''}`;
        detailLoopFluxEl.textContent = `Frame SNR: ${Number(mf.snr || 0).toFixed(1)} (med ${item.algoMetrics?.medianSnr ?? '—'})`;
        detailLoopShiftEl.textContent = `Linear RMS: ${item.algoMetrics?.centroidShiftPx ?? '—'} px`;
        renderCadenceRuler(item, fi, clockH);
        for (const sc of t.detailStripCanvases || []) {
          sc.cell.classList.toggle('active', sc.idx === fi);
        }
      } else {
        const baseInfo = t.detailBaselineCache || computeDetailBaseline(item, []);
        paintDetailPixelGrid(detailStarCtx, 180, null, baseInfo, 'raw', false);
        if (detailRawCaptionEl) detailRawCaptionEl.textContent = 'MOVER · NO FIXED STAMP';
        if (detailDiffCtx) paintDetailPixelGrid(detailDiffCtx, 180, null, baseInfo, 'diff', false);
        if (detailClockEl) detailClockEl.textContent = `${item.epochCount || (item.trackPoints || []).length} detections`;
        detailLoopEpochEl.textContent = item.signalBadge || `${Number(item.speedArcsecHr || 0).toFixed(1)}"/hr`;
        detailLoopFluxEl.textContent = `Median SNR: ${item.algoMetrics?.medianSnr ?? '—'}`;
        detailLoopShiftEl.textContent = `Linear RMS: ${item.algoMetrics?.centroidShiftPx ?? '—'} px`;
        if (detailCadenceSvg) detailCadenceSvg.innerHTML = '';
      }
      if (detailMainPlotTitleEl) detailMainPlotTitleEl.textContent = 'Moving Object Sky Trajectory (ICRS ΔRA vs ΔDec)';
      if (detailMainPlotLegendEl) detailMainPlotLegendEl.textContent = `${Number(item.speedArcsecHr || 0).toFixed(2)}"/hr · ${item.epochCount || 0} detections`;
      if (detailMainPlotStageEl) detailMainPlotStageEl.innerHTML = buildMoverTrajectorySvg(item);
      if (detailQcTitleEl) detailQcTitleEl.textContent = 'Detection SNR Per Epoch (Difference Frames)';
      if (detailQcBadgeEl) detailQcBadgeEl.textContent = 'DETECTION SNR · NO STELLAR QC';
      if (detailQcStageEl) detailQcStageEl.innerHTML = buildMoverSnrSvg(item);
      return;
    }
    const visits = t.detailVisits?.length ? t.detailVisits : buildDetailVisits(item);
    if (visits.length === 0) {
      const sz = Number(item?.stampSize || 9);
      const baseInfo = t.detailBaselineCache || computeDetailBaseline(item, []);
      const hasStamp = Array.isArray(item?.stamp) && item.stamp.length === sz * sz;
      if (hasStamp) {
        const peakPos = Math.max(1e-6, ...item.stamp.map((x) => Math.max(0, Number(x || 0))));
        const maxAbs = Math.max(1e-6, ...item.stamp.map((x) => Math.abs(Number(x || 0))));
        const singleInfo = {
          ...baseInfo,
          sz,
          baseFrame: new Array(sz * sz).fill(0),
          peakRef: peakPos,
          diffScale: Math.max(4.0, maxAbs * 0.85),
        };
        paintDetailPixelGrid(detailStarCtx, 180, item.stamp, singleInfo, 'raw', false);
        if (detailRawCaptionEl) detailRawCaptionEl.textContent = `ROMAN F146 · ${sz}×${sz} px (PEAK DIFF)`;
        if (detailDiffCtx) paintDetailPixelGrid(detailDiffCtx, 180, item.stamp, singleInfo, 'diff', false);
      } else {
        paintDetailPixelGrid(detailStarCtx, 180, null, baseInfo, 'raw', false);
        if (detailRawCaptionEl) detailRawCaptionEl.textContent = 'NO REAL CUTOUT ARCHIVED';
        if (detailDiffCtx) paintDetailPixelGrid(detailDiffCtx, 180, null, baseInfo, 'diff', false);
      }
      if (detailClockEl) detailClockEl.textContent = `${item.epochCount || 0} matched epochs`;
      detailLoopEpochEl.textContent = item.signalBadge || `${item.archiveName || 'Roman F146'}`;
      detailLoopFluxEl.textContent = item.algoMetrics?.medianSnr ? `Peak SNR: ${item.algoMetrics.medianSnr}σ` : '—';
      detailLoopShiftEl.textContent = `Scatter Δr: ${item.algoMetrics?.centroidShiftPx ?? '—'} px`;
      if (detailCadenceSvg) detailCadenceSvg.innerHTML = '';
      if (detailMainPlotTitleEl) {
        detailMainPlotTitleEl.textContent = hasStamp
          ? `Roman F146 ${sz}×${sz} PSF Cross-Section (Difference Cutout)`
          : 'Discovery Summary';
      }
      if (detailMainPlotLegendEl) {
        detailMainPlotLegendEl.innerHTML = hasStamp
          ? '<span><i class="pleg-dot" style="background:#7ce2b2;"></i>X-cut</span><span><i class="pleg-model" style="background:#5bc5ff;"></i>Y-cut</span>'
          : `${escapeHtml(item.archiveName || 'Roman shard')} · ${item.epochCount || 0} epochs`;
      }
      if (detailMainPlotStageEl) {
        detailMainPlotStageEl.innerHTML = buildTransientPsfProfileSvg(item);
      }
      // Hide empty QC control card for blank-sky transients without comparison star light curves
      if (detailQcCardEl) detailQcCardEl.hidden = true;
      if (detailQcStageEl) detailQcStageEl.innerHTML = '';
      return;
    }
    if (detailQcCardEl) detailQcCardEl.hidden = false;
    const idx = Math.max(0, Math.min(visits.length - 1, visitIdx));
    const v = visits[idx];
    const clockH = clockHoursOverride !== null ? clockHoursOverride : Number(v.hours || 0);
    const dr = Math.hypot(Number(v.dxPx || 0), Number(v.dyPx || 0));
    const baseInfo = t.detailBaselineCache || computeDetailBaseline(item, visits);
    const sz = baseInfo.sz;
    const isDip = Number(v.relFlux || 1) <= 0.985;

    // 1. Unified visit-grouped dual pixel stage — ALWAYS show genuine Roman F146 pixels (never synthetic placeholder orbs).
    // On dense long-baseline sectors where 12–14 real cutouts are stored across 100+ visits, hold the nearest real cutout
    // and clearly label its timestamp while the light-curve cursor glides across all visits.
    const resolvedFrame = findNearestRealVisit(visits, idx);
    if (resolvedFrame) {
      const fv = resolvedFrame.visit;
      const frameIsDip = Number(fv.relFlux || 1) <= 0.985;
      paintDetailPixelGrid(detailStarCtx, 180, fv.frame, baseInfo, 'raw', frameIsDip);
      if (detailRawCaptionEl) {
        if (resolvedFrame.exact) {
          detailRawCaptionEl.textContent = fv.dqMasked
            ? `DQ MASKED (BAD PIXEL) · ${sz}×${sz} px`
            : `ROMAN F146 · ${sz}×${sz} px`;
        } else {
          detailRawCaptionEl.textContent = `ROMAN F146 · ${sz}×${sz} px (NEAREST +${Number(fv.hours || 0).toFixed(1)}h)`;
        }
      }
      if (detailDiffCtx) paintDetailPixelGrid(detailDiffCtx, 180, fv.frame, baseInfo, 'diff', frameIsDip);
    } else {
      paintDetailPixelGrid(detailStarCtx, 180, null, baseInfo, 'raw', false);
      if (detailRawCaptionEl) detailRawCaptionEl.textContent = 'NO REAL CUTOUT ARCHIVED';
      if (detailDiffCtx) paintDetailPixelGrid(detailDiffCtx, 180, null, baseInfo, 'diff', false);
    }

    const dtPrevMin = idx > 0
      ? Math.round((Number(v.hours || 0) - Number(visits[idx - 1]?.hours || 0)) * 60)
      : 0;
    const allPts = item?.lightCurve || [];
    const totalExp = allPts.length;
    const dqMaskedCount = allPts.filter((p) => p && p.clean === false).length;
    const stepKind = t.detailShowAllExposures ? 'Exp' : 'Visit';
    const ditherTag = v.dqMasked
      ? ' · DQ BAD PX'
      : (!t.detailShowAllExposures && v.ditherCount > 1
          ? (v.ditherGlitch ? ` · ${v.ditherCount}d ⚠` : ` · ${v.ditherCount}d ✓`)
          : '');
    const dqNote = !t.detailShowAllExposures && dqMaskedCount > 0 ? ` · ${dqMaskedCount} DQ masked` : '';
    if (detailClockEl) detailClockEl.textContent = `T + ${formatHoursHM(clockH)}`;
    detailLoopEpochEl.textContent = idx > 0
      ? `${stepKind} ${idx + 1}/${visits.length}${ditherTag} · +${dtPrevMin}m`
      : `${stepKind} 1/${visits.length}${ditherTag} · ${totalExp - dqMaskedCount}/${totalExp} clean${dqNote}`;
    const pct = ((Number(v.relFlux || 1) - 1) * 100);
    detailLoopFluxEl.textContent = `Flux: ${v.relFlux.toFixed(3)}× (${pct >= 0 ? '+' : ''}${pct.toFixed(1)}%)`;
    detailLoopShiftEl.textContent = `Δr: ${dr.toFixed(3)} px`;

    // Proportional real-time cadence ruler
    renderCadenceRuler(item, idx, clockH);

    // Highlight filmstrip thumbnail matching the displayed real Roman F146 frame
    const activeStripTargetIdx = resolvedFrame ? resolvedFrame.visitIdx : idx;
    let bestCell = null;
    let bestDist = Infinity;
    for (const s of t.detailStripCanvases) {
      s.cell.classList.remove('active');
      const d = Math.abs(s.idx - activeStripTargetIdx);
      if (d < bestDist) { bestDist = d; bestCell = s.cell; }
    }
    if (bestCell) bestCell.classList.add('active');

    // 2. Render clean Target Star Light Curve + aligned Ensemble QC Control Strip
    renderDetailPlotsWithQc(item, idx, v);
  }

  function computeSharedFluxRange(item) {
    const rawPts = item.lightCurve || [];
    const cleanPts = rawPts.filter((p) => p && p.clean !== false);
    const pts = cleanPts.length >= 2 ? cleanPts : rawPts;
    const allFluxes = pts.flatMap((p) => {
      const e = Number(p.relFluxErr || 0.012);
      const arr = [Number(p.relFlux || 1) - e, Number(p.relFlux || 1) + e];
      if (Number.isFinite(p.modelFlux)) arr.push(Number(p.modelFlux));
      return arr;
    });
    const minF = Math.min(0.96, ...allFluxes) - 0.012;
    const maxF = Math.max(1.04, ...allFluxes) + 0.012;
    return { minF, maxF };
  }

  function buildTargetLcSvg(item, activeIdx) {
    const rawPts = item.lightCurve || [];
    const cleanPts = rawPts.filter((p) => p && p.clean !== false);
    const pts = cleanPts.length >= 2 ? cleanPts : rawPts;
    const visits = buildDetailVisits(item);
    if (pts.length < 2) return '<svg viewBox="0 0 500 206"></svg>';
    const W = 500, H = 206;
    const padL = 48, padR = 16, padT = 16, padB = 28;
    const plotW = W - padL - padR;
    const plotH = H - padT - padB;

    const minT = rawPts[0].hours;
    const maxT = Math.max(minT + 0.01, rawPts[rawPts.length - 1].hours);
    const { minF, maxF } = computeSharedFluxRange(item);
    const mapX = (hr) => padL + ((hr - minT) / (maxT - minT)) * plotW;
    const mapY = (fl) => padT + plotH - ((fl - minF) / Math.max(0.02, maxF - minF)) * plotH;

    const yBase = mapY(1.0);
    const rawActive = rawPts[Math.max(0, Math.min(rawPts.length - 1, activeIdx))] || pts[0];
    const activePt = rawActive.clean !== false ? rawActive : (pts.find((p) => p.hours >= rawActive.hours) || pts[pts.length - 1]);
    const playX = mapX(activePt.hours);
    const playY = mapY(activePt.relFlux);
    const maskedN = rawPts.length - pts.length;

    const rawDots = pts.map((p) =>
      `<circle cx="${mapX(p.hours).toFixed(1)}" cy="${mapY(p.relFlux).toFixed(1)}" r="2.5" fill="rgba(130,205,255,0.34)" />`
    ).join('');

    const visitPath = visits.length >= 2
      ? `<path d="${visits.map((vv, i) => `${i === 0 ? 'M' : 'L'} ${mapX(vv.hours).toFixed(1)} ${mapY(vv.relFlux).toFixed(1)}`).join(' ')}" fill="none" stroke="#6ec8ff" stroke-width="2.6" />`
      : '';

    const visitDots = visits.map((vv) =>
      `<circle cx="${mapX(vv.hours).toFixed(1)}" cy="${mapY(vv.relFlux).toFixed(1)}" r="4.2" fill="#FFF0D6" stroke="#06080D" stroke-width="1.1" />`
    ).join('');

    const modelPts = pts.filter((p) => Number.isFinite(p.modelFlux));
    const modelPath = modelPts.length >= 2
      ? `<path d="${modelPts.map((p, i) => `${i === 0 ? 'M' : 'L'} ${mapX(p.hours).toFixed(1)} ${mapY(p.modelFlux).toFixed(1)}`).join(' ')}" fill="none" stroke="rgba(244,217,172,0.75)" stroke-width="1.6" stroke-dasharray="4 3" />`
      : '';

    return `
      <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid meet">
        <line x1="${padL}" y1="${yBase.toFixed(1)}" x2="${W - padR}" y2="${yBase.toFixed(1)}" stroke="rgba(255,255,255,0.18)" stroke-dasharray="4 4" />
        <line x1="${playX.toFixed(1)}" y1="${padT}" x2="${playX.toFixed(1)}" y2="${padT + plotH}" stroke="rgba(255,240,214,0.5)" stroke-width="1.4" stroke-dasharray="3 3" />
        ${rawDots}
        ${modelPath}
        ${visitPath}
        ${visitDots}
        <circle cx="${playX.toFixed(1)}" cy="${playY.toFixed(1)}" r="8.5" fill="none" stroke="#FFF0D6" stroke-width="1.6" />
        <text x="${padL - 6}" y="${padT + 9}" text-anchor="end" fill="#989DA8" font-size="10">${maxF.toFixed(2)}×</text>
        <text x="${padL - 6}" y="${(yBase + 3).toFixed(1)}" text-anchor="end" fill="#989DA8" font-size="10">1.00×</text>
        <text x="${padL - 6}" y="${padT + plotH}" text-anchor="end" fill="#989DA8" font-size="10">${minF.toFixed(2)}×</text>
        <text x="${padL}" y="${H - 8}" fill="#989DA8" font-size="10">T + ${minT.toFixed(1)}h</text>
        <text x="${(padL + plotW * 0.5).toFixed(1)}" y="${H - 8}" text-anchor="middle" fill="#989DA8" font-size="10">Elapsed Time (${visits.length} visits · ${pts.length} clean${maskedN > 0 ? ` · ${maskedN} DQ-masked` : ''})</text>
        <text x="${W - padR}" y="${H - 8}" text-anchor="end" fill="#989DA8" font-size="10">T + ${maxT.toFixed(1)}h</text>
      </svg>
    `;
  }

  function buildEnsembleQcSeries(item) {
    const rawPts = item.lightCurve || [];
    const comps = (item.comparisonCurves || []).filter((c) => c && Array.isArray(c.relFluxes) && c.relFluxes.length >= 2);
    if (rawPts.length < 2 || comps.length === 0) return null;
    const hasClean = rawPts.some((p) => p && p.clean !== false);
    const groups = [];
    for (let i = 0; i < rawPts.length; i++) {
      const pt = rawPts[i];
      if (hasClean && pt.clean === false) continue;
      const vals = comps.map((c) => Number(c.relFluxes[i])).filter(Number.isFinite);
      if (vals.length === 0) continue;
      const mean = vals.reduce((a, b) => a + b, 0) / vals.length;
      const variance = vals.reduce((a, b) => a + (b - mean) ** 2, 0) / vals.length;
      const std = Math.sqrt(variance);
      const h = Number(pt.hours || 0);
      const prev = groups[groups.length - 1];
      if (prev && Math.abs(h - prev.firstH) <= 0.12) {
        prev.hs.push(h);
        prev.means.push(mean);
        prev.stds.push(std);
      } else {
        groups.push({ firstH: h, hs: [h], means: [mean], stds: [std] });
      }
    }
    if (groups.length < 2) return null;
    const visits = groups.map((g) => ({
      hours: g.hs.reduce((a, b) => a + b, 0) / g.hs.length,
      mean: g.means.reduce((a, b) => a + b, 0) / g.means.length,
      std: g.stds.reduce((a, b) => a + b, 0) / g.stds.length,
    }));
    const rmsPct = Math.sqrt(visits.reduce((a, v) => a + (v.mean - 1) ** 2, 0) / visits.length) * 100;
    return { visits, rmsPct, count: comps.length };
  }

  function buildEnsembleQcSvg(item, activeIdx, compact = false) {
    const rawPts = item.lightCurve || [];
    const W = 500, H = compact ? 58 : 78;
    const qc = buildEnsembleQcSeries(item);
    if (!qc || rawPts.length < 2) {
      return {
        svg: `<svg viewBox="0 0 ${W} ${H}"><text x="${W / 2}" y="${H / 2 + 4}" text-anchor="middle" fill="#8595b0" font-size="11">No nearby control star data</text></svg>`,
        badge: 'QC N/A',
      };
    }
    const padL = 48, padR = 16, padT = 10, padB = 10;
    const plotW = W - padL - padR;
    const plotH = H - padT - padB;
    const minT = rawPts[0].hours;
    const maxT = Math.max(minT + 0.01, rawPts[rawPts.length - 1].hours);
    const { minF, maxF } = computeSharedFluxRange(item);
    const mapX = (hr) => padL + ((hr - minT) / (maxT - minT)) * plotW;
    const mapY = (fl) => {
      const clamped = Math.max(minF, Math.min(maxF, fl));
      return padT + plotH - ((clamped - minF) / Math.max(0.02, maxF - minF)) * plotH;
    };
    const yBase = mapY(1.0);
    const activePt = rawPts[Math.max(0, Math.min(rawPts.length - 1, activeIdx))] || rawPts[0];
    const playX = mapX(activePt.hours);

    // ±1σ ensemble scatter envelope polygon
    const upperPts = qc.visits.map((v) => `${mapX(v.hours).toFixed(1)},${mapY(v.mean + v.std).toFixed(1)}`);
    const lowerPts = qc.visits.slice().reverse().map((v) => `${mapX(v.hours).toFixed(1)},${mapY(v.mean - v.std).toFixed(1)}`);
    const bandPoly = `<polygon points="${upperPts.concat(lowerPts).join(' ')}" fill="rgba(124,226,178,0.16)" />`;

    const lineD = qc.visits.map((v, i) => `${i === 0 ? 'M' : 'L'} ${mapX(v.hours).toFixed(1)} ${mapY(v.mean).toFixed(1)}`).join(' ');
    const dots = qc.visits.map((v) =>
      `<circle cx="${mapX(v.hours).toFixed(1)}" cy="${mapY(v.mean).toFixed(1)}" r="2.8" fill="#7ce2b2" stroke="#06080D" stroke-width="0.8" />`
    ).join('');

    const svg = `
      <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid meet">
        <line x1="${padL}" y1="${yBase.toFixed(1)}" x2="${W - padR}" y2="${yBase.toFixed(1)}" stroke="rgba(255,255,255,0.22)" stroke-dasharray="4 4" />
        <line x1="${playX.toFixed(1)}" y1="${padT}" x2="${playX.toFixed(1)}" y2="${padT + plotH}" stroke="rgba(255,240,214,0.45)" stroke-width="1.3" stroke-dasharray="3 3" />
        ${bandPoly}
        <path d="${lineD}" fill="none" stroke="#7ce2b2" stroke-width="2.2" />
        ${dots}
        <text x="${padL - 6}" y="${(yBase + 3).toFixed(1)}" text-anchor="end" fill="#7ce2b2" font-size="9.5">1.00×</text>
      </svg>
    `;
    const badge = `QC FLAT · ±${qc.rmsPct.toFixed(2)}% (${qc.count} stars)`;
    return { svg, badge };
  }

  function renderDetailPlotsWithQc(item, _visitIdx, visitObj) {
    if (detailMainPlotTitleEl) detailMainPlotTitleEl.textContent = 'Target Star Light Curve (Roman F146)';
    if (detailQcTitleEl) detailQcTitleEl.textContent = 'Telescope QC Control (Average of Nearby Quiet Stars)';
    if (detailMainPlotLegendEl) {
      detailMainPlotLegendEl.innerHTML = '<span><i class="pleg-dot"></i>Visit-combined</span><span><i class="pleg-model"></i>Model</span>';
    }
    if (detailMainPlotStageEl) detailMainPlotStageEl.innerHTML = buildTargetLcSvg(item, visitObj.repIdx);
    const qcOut = buildEnsembleQcSvg(item, visitObj.repIdx, false);
    if (detailQcStageEl) detailQcStageEl.innerHTML = qcOut.svg;
    if (detailQcBadgeEl) detailQcBadgeEl.textContent = qcOut.badge;
  }

  function renderScanSwappablePlots(item) {
    if (!scanPlotsCardEl || !item) return;
    scanPlotsCardEl.hidden = false;
    if (intuitionEl) intuitionEl.hidden = true;
    const visits = buildDetailVisits(item);
    const baseInfo = computeDetailBaseline(item, visits);
    const repVisit = visits[baseInfo.minIdx] || visits[0] || {
      hours: 0, relFlux: 1, dxPx: 0, dyPx: 0, ditherCount: 1, ditherGlitch: false, frame: null, repIdx: 0,
    };

    if (scanMainPlotTitleEl) {
      scanMainPlotTitleEl.textContent = `Target Star Light Curve · ${item.friendlyName || ''}`;
    }
    if (scanMainPlotLegendEl) {
      scanMainPlotLegendEl.innerHTML = '<span><i class="pleg-dot"></i>Visit-combined</span><span><i class="pleg-model"></i>Model</span>';
    }
    if (scanMainPlotStageEl) scanMainPlotStageEl.innerHTML = buildTargetLcSvg(item, repVisit.repIdx);
    const qcOut = buildEnsembleQcSvg(item, repVisit.repIdx, true);
    if (scanQcStageEl) scanQcStageEl.innerHTML = qcOut.svg;
    if (scanQcBadgeEl) scanQcBadgeEl.textContent = qcOut.badge;
  }

  function drawIsolatedSingleStar(c, s, item, flux, showProgressFrac = -1, showCrosshair = false, epochIdx = -1) {
    c.clearRect(0, 0, s, s);
    c.fillStyle = '#06080D';
    c.fillRect(0, 0, s, s);

    // Isolate the target star's PSF core (outer neighbors suppressed).
    const cx = s * 0.5;
    const cy = s * 0.5;
    const coreClipR = s * 0.30;
    const cacheKey = `${item?.archiveName}:${item?.snapshotDigest || ''}:${item?.starId}`;
    const cached = item?.hasNativeCutout ? t.cutoutCache.get(cacheKey) : null;
    const sz = Number(item?.stampSize || 15);
    const hasPerEpochFrame =
      epochIdx >= 0 &&
      Array.isArray(item?.epochStamps?.[epochIdx]) &&
      item.epochStamps[epochIdx].length === sz * sz;
    const realFrame =
      epochIdx >= 0
        ? (hasPerEpochFrame ? item.epochStamps[epochIdx] : null)
        : (Array.isArray(item?.stampRef) && item.stampRef.length === sz * sz ? item.stampRef : null);

    c.save();
    c.beginPath();
    c.arc(cx, cy, coreClipR, 0, Math.PI * 2);
    c.clip();

    if (realFrame) {
      // Render genuine per-epoch outer-neighbor-suppressed Roman F146 15x15 pixels!
      // Normalize against the candidate's consistent reference peak so dips & brightenings
      // remain photometrically faithful across every frame of the looping video.
      let refPeak = 0;
      const peakPool = Array.isArray(item?.stampMax) && item.stampMax.length === sz * sz
        ? item.stampMax
        : (Array.isArray(item?.stampRef) && item.stampRef.length === sz * sz ? item.stampRef : realFrame);
      for (let k = 0; k < peakPool.length; k++) {
        if (peakPool[k] > refPeak) refPeak = peakPool[k];
      }
      if (refPeak <= 1e-6) refPeak = 1.0;

      const off = document.createElement('canvas');
      off.width = sz;
      off.height = sz;
      const octx = off.getContext('2d');
      const imgData = octx.createImageData(sz, sz);
      const scaleK = 12.0;
      const normDenom = Math.asinh(scaleK);
      for (let k = 0; k < sz * sz; k++) {
        const v = Math.max(0, Number(realFrame[k] || 0));
        const norm = Math.max(0, Math.min(1, Math.asinh((v / refPeak) * scaleK) / normDenom));
        const idx4 = k * 4;
        imgData.data[idx4] = Math.round(6 + norm * 249);
        imgData.data[idx4 + 1] = Math.round(8 + Math.pow(norm, 1.08) * 238);
        imgData.data[idx4 + 2] = Math.round(13 + Math.pow(norm, 1.35) * 212);
        imgData.data[idx4 + 3] = 255;
      }
      octx.putImageData(imgData, 0, 0);
      c.imageSmoothingEnabled = s >= 120;
      c.drawImage(off, cx - coreClipR, cy - coreClipR, coreClipR * 2, coreClipR * 2);
      if (s >= 120) {
        c.save();
        c.font = '600 9px -apple-system, BlinkMacSystemFont, sans-serif';
        c.fillStyle = 'rgba(124, 226, 178, 0.82)';
        c.textAlign = 'center';
        c.fillText('ROMAN F146', cx, cy + coreClipR - 6);
        c.restore();
      }
    } else if (cached?.origImg && cached.origImg.complete && cached.origImg.naturalWidth > 0) {
      const iw = cached.origImg.naturalWidth;
      const ih = cached.origImg.naturalHeight;
      const crop = iw * 0.13;
      const brightness = Math.max(0.55, Math.min(1.65, Number(flux || 1.0)));
      c.filter = `brightness(${brightness.toFixed(2)})`;
      c.drawImage(
        cached.origImg,
        (iw - crop) * 0.5,
        (ih - crop) * 0.5,
        crop,
        crop,
        cx - coreClipR,
        cy - coreClipR,
        coreClipR * 2,
        coreClipR * 2
      );
      c.filter = 'none';
    } else {
      const coreR = Math.max(4, Math.min(coreClipR * 0.92, s * (0.14 + (Number(flux || 1.0) - 1.0) * 0.28)));
      const g = c.createRadialGradient(cx, cy, 0.5, cx, cy, coreR);
      g.addColorStop(0, '#FFFFFF');
      g.addColorStop(0.35, '#FFF4E0');
      g.addColorStop(1, 'rgba(6, 8, 13, 0)');
      c.fillStyle = g;
      c.fillRect(cx - coreClipR, cy - coreClipR, coreClipR * 2, coreClipR * 2);
      c.save();
      c.font = '600 9px -apple-system, BlinkMacSystemFont, sans-serif';
      c.fillStyle = 'rgba(180, 196, 224, 0.72)';
      c.textAlign = 'center';
      c.fillText('VISUALIZATION', cx, cy + coreClipR - 6);
      c.restore();
    }

    const mask = c.createRadialGradient(cx, cy, coreClipR * 0.45, cx, cy, coreClipR);
    mask.addColorStop(0, 'rgba(6, 8, 13, 0)');
    mask.addColorStop(1, 'rgba(6, 8, 13, 1)');
    c.fillStyle = mask;
    c.fillRect(cx - coreClipR, cy - coreClipR, coreClipR * 2, coreClipR * 2);
    c.restore();

    const isWin = item?.detectionTier === 'confirmed_planet' || item?.detectionTier === 'known_system_redetected';
    const haloR = Math.max(10, Math.min(s * 0.40, s * (0.20 + (Number(flux || 1.0) - 1.0) * 0.34)));
    const halo = c.createRadialGradient(cx, cy, 1, cx, cy, haloR);
    halo.addColorStop(0, isWin ? 'rgba(124, 226, 178, 0.36)' : 'rgba(255, 240, 214, 0.38)');
    halo.addColorStop(1, 'rgba(6, 8, 13, 0)');
    c.fillStyle = halo;
    c.beginPath();
    c.arc(cx, cy, haloR, 0, Math.PI * 2);
    c.fill();

    if (showCrosshair) {
      c.strokeStyle = 'rgba(255, 255, 255, 0.14)';
      c.lineWidth = 1;
      c.beginPath();
      c.moveTo(cx - 28, cy); c.lineTo(cx - 12, cy);
      c.moveTo(cx + 12, cy); c.lineTo(cx + 28, cy);
      c.moveTo(cx, cy - 28); c.lineTo(cx, cy - 12);
      c.moveTo(cx, cy + 12); c.lineTo(cx, cy + 28);
      c.stroke();
    }

    if (showProgressFrac >= 0) {
      c.fillStyle = isWin ? '#7CE2B2' : '#F4D9AC';
      c.fillRect(0, s - 3, s * clamp01(showProgressFrac), 3);
    }
  }

  // -------------------------------------------------------------------------
  // Deep 5-Step Algorithm Inspect Mode
  // -------------------------------------------------------------------------
  function openDeepInspect(item) {
    closeCandidateDetailView(false);
    t.mode = 'inspectSignal';
    t.activeSignal = item;
    t.romanViewTab = 'algo';
    t.phase = 0.02;
    t.playing = !prefersReducedMotion;

    skyScanHudEl.hidden = true;
    singleBarEl.hidden = true;
    timelineEl.hidden = false;
    if (scanPlotsCardEl) scanPlotsCardEl.hidden = true;
    if (intuitionEl) intuitionEl.hidden = false;
    stageEl.classList.remove('photo-focus');
    kickerEl.textContent = `ALGORITHM VERIFICATION · ${item.friendlyName.toUpperCase()}`;
    headlineEl.textContent = item.headline;
    subcopyEl.textContent = item.summary;

    buildModeTabs([
      { id: 'algo', label: 'Watch algorithm' },
      { id: 'pixels', label: 'Original pixels' },
    ], 'algo', (id) => {
      t.romanViewTab = id;
      updateInspectVisibility();
    });
    updateInspectVisibility();
    loadNativeRomanCutout(item);
    renderTimelineSvg(item);
    syncPlayButton();
    syncScanControls();
    renderPanel();
  }

  function updateInspectVisibility() {
    algoFilmBarEl.hidden = t.romanViewTab !== 'algo';
    romanBoxEl.hidden = t.romanViewTab === 'algo';
    stageBadgeEl.textContent = t.romanViewTab === 'algo'
      ? 'Star-by-star Roman F146 detection algorithm'
      : 'Original pixels · Roman Space Telescope (0.11″/px)';
  }

  function returnToSkyScan() {
    t.mode = 'scanning';
    t.activeSignal = null;
    t.scanPaused = false;
    stageEl.classList.add('photo-focus');
    modeTabsEl.hidden = true;
    romanBoxEl.hidden = true;
    algoFilmBarEl.hidden = true;
    timelineEl.hidden = true;
    if (scanPlotsCardEl) scanPlotsCardEl.hidden = true;
    if (intuitionEl) intuitionEl.hidden = false;
    skyScanHudEl.hidden = false;
    singleBarEl.hidden = false;
    headlineEl.textContent = 'Scanning Roman starlight';
    stageBadgeEl.textContent = `Roman F146 · ${t.timeSteps.length} aligned exposures`;
    updateSingleProgressBar();
    syncScanControls();
    renderPanel();
  }

  // -------------------------------------------------------------------------
  // Right-Hand Calm Glass Panel (NO duplicate progress bar, NO noisy log!)
  // -------------------------------------------------------------------------
  function renderPanel() {
    panelBodyEl.innerHTML = '';

    const pill = document.createElement('span');
    pill.className = 'coverage-pill roman';
    pill.textContent = t.mode === 'downloading'
      ? '↓ Staging Roman F146 time steps'
      : t.scanComplete
        ? `✓ ${t.statsTotalArchive.toLocaleString()} Roman stars vetted`
        : `✦ Live Roman F146 scan (${t.statsTotalArchive.toLocaleString()} stars)`;
    panelBodyEl.appendChild(pill);

    // Previously Discovered Planets Countdown Card (real NASA Exoplanet Archive count!)
    const nasaChecked = Boolean(t.previouslyDiscovered?.checked);
    const prevCount = Number(t.previouslyDiscovered?.count || 0);
    const remainingToRedetect = Math.max(0, prevCount - t.statsConfirmedWins);
    const countdownCard = document.createElement('div');
    countdownCard.className = 'countdown-card';
    countdownCard.innerHTML = `
      <div class="countdown-head">
        <span>Exoplanet Discovery Countdown</span>
        <span>${nasaChecked ? 'NASA Archive' : 'Offline'}</span>
      </div>
      <div class="countdown-row">
        <div class="countdown-cell">
          <span class="countdown-num">${nasaChecked ? `${remainingToRedetect} / ${prevCount}` : '—'}</span>
          <span class="countdown-lbl">${nasaChecked ? 'Known left to re-detect' : 'NASA lookup offline'}</span>
        </div>
        <div class="countdown-cell highlight">
          <span class="countdown-num">${t.statsPlanetCandidates}</span>
          <span class="countdown-lbl">Possible new planets</span>
        </div>
      </div>
      <div class="countdown-note">${
        !nasaChecked
          ? 'NASA Exoplanet Archive could not be reached (offline) — previously known exoplanet count in this footprint is unverified.'
          : prevCount > 0
            ? `${prevCount} confirmed exoplanet${prevCount === 1 ? '' : 's'} previously cataloged in this sky patch (${escapeHtml((t.previouslyDiscovered.names || []).slice(0, 2).join(', '))}).`
            : '0 previously confirmed exoplanets inside this Roman WFI footprint — any confirmed detection here would be a new discovery.'
      }</div>
    `;
    panelBodyEl.appendChild(countdownCard);

    const statsGrid = document.createElement('div');
    statsGrid.className = 'research-stats-grid';
    statsGrid.innerHTML = `
      <div class="research-stat-box accent">
        <span class="research-stat-val">${t.statsPlanetCandidates}</span>
        <span class="research-stat-lbl">Possible new</span>
      </div>
      <div class="research-stat-box win">
        <span class="research-stat-val">${t.statsVariations}</span>
        <span class="research-stat-lbl">Variations</span>
      </div>
      <div class="research-stat-box ${t.statsConfirmedWins > 0 ? 'win' : ''}">
        <span class="research-stat-val">${t.statsConfirmedWins}</span>
        <span class="research-stat-lbl">Confirmed wins</span>
      </div>
    `;
    panelBodyEl.appendChild(statsGrid);

    if (t.mode === 'inspectSignal') {
      const backScanBtn = document.createElement('button');
      backScanBtn.type = 'button';
      backScanBtn.className = 'btn btn-primary full-width';
      backScanBtn.textContent = '▶ Return to sky scan';
      backScanBtn.addEventListener('click', returnToSkyScan);
      panelBodyEl.appendChild(backScanBtn);
    }

    // 1. Planet Candidates (auto-open Detailed View on discovery)
    if (t.planetCandidates.length > 0) {
      const lbl = document.createElement('div');
      lbl.className = 'signal-group-label';
      lbl.textContent = `Planet candidates (${t.planetCandidates.length})`;
      panelBodyEl.appendChild(lbl);

      for (const s of t.planetCandidates) {
        const pctStr = s.isDip ? `−${s.peakPctChange}% dip` : `+${s.peakPctChange || s.amplitudePct}% peak`;
        const isWin = s.detectionTier === 'confirmed_planet';
        const row = document.createElement('button');
        row.type = 'button';
        row.className = `signal-row active${isWin ? ' win' : ''}`;
        row.innerHTML = `
          <div class="signal-row-info">
            <div class="signal-row-title">${isWin ? '★' : '✦'} ${escapeHtml(s.friendlyName)}</div>
            <div class="signal-row-sub">${isWin ? 'Confirmed planet WIN' : 'Unconfirmed candidate'} · ${escapeHtml(pctStr)}</div>
          </div>
          ${buildMiniSparklineSvg(s.lightCurve)}
        `;
        row.addEventListener('click', () => openCandidateDetailView(s));
        panelBodyEl.appendChild(row);
      }
    }

    // 2. Variations Highlighted Directly on Sky Image (clickable on demand, no auto-popup!)
    if (t.variations.length > 0) {
      const lbl = document.createElement('div');
      lbl.className = 'signal-group-label';
      lbl.textContent = `Variations highlighted on sky (${t.variations.length})`;
      panelBodyEl.appendChild(lbl);

      for (const s of t.variations.slice(0, 10)) {
        const pctStr = s.isDip ? `−${s.peakPctChange}% dip` : `+${s.peakPctChange || s.amplitudePct}% peak`;
        const isKnown = s.detectionTier === 'known_system_redetected';
        const row = document.createElement('button');
        row.type = 'button';
        row.className = `signal-row${isKnown ? ' win' : ''}`;
        row.innerHTML = `
          <div class="signal-row-info">
            <div class="signal-row-title">${isKnown ? '✓' : '•'} ${escapeHtml(s.friendlyName)}</div>
            <div class="signal-row-sub">${isKnown ? 'Known system re-detected' : 'Stellar variation'} · ${escapeHtml(pctStr)}</div>
          </div>
          ${buildMiniSparklineSvg(s.lightCurve)}
        `;
        row.addEventListener('click', () => openCandidateDetailView(s));
        panelBodyEl.appendChild(row);
      }
    }

    const div = document.createElement('div');
    div.className = 'panel-divider';
    panelBodyEl.appendChild(div);

    const switchBtn = document.createElement('button');
    switchBtn.type = 'button';
    switchBtn.className = 'btn btn-subtle full-width';
    const nextRegId = t.activeRegionId === 'lmc' ? 'milky-way-heart' : 'lmc';
    const nextRegMeta = (t.regions || []).find((r) => r.id === nextRegId);
    const nextEpLabel = nextRegMeta
      ? `${nextRegMeta.totalEpochs || 0}/${(nextRegMeta.availableEpochs || nextRegMeta.totalEpochs || 0).toLocaleString()} epochs`
      : 'multi-epoch';
    switchBtn.textContent = nextRegId === 'milky-way-heart'
      ? `Switch to Heart of the Milky Way (${nextEpLabel})`
      : `Switch to Large Magellanic Cloud (${nextEpLabel})`;
    switchBtn.addEventListener('click', async () => {
      const nextReg = t.activeRegionId === 'lmc' ? 'milky-way-heart' : 'lmc';
      t.contextLabel = nextReg === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way';
      await loadAndStartRomanScan(nextReg);
    });
    panelBodyEl.appendChild(switchBtn);

    const syncPanelBtn = document.createElement('button');
    syncPanelBtn.type = 'button';
    syncPanelBtn.className = 'btn btn-ghost full-width';
    syncPanelBtn.textContent = '↓ Check STScI S3 for newly released data';
    syncPanelBtn.addEventListener('click', checkAndSyncNewStsciData);
    panelBodyEl.appendChild(syncPanelBtn);
  }

  let syncSse = null;
  async function checkAndSyncNewStsciData() {
    if (syncSse) { syncSse.close(); syncSse = null; }
    t.scanPaused = true;
    syncScanControls();
    skyHudTextEl.textContent = 'Checking STScI Roman S3 archive for unseen exposures…';
    singleBarStatusEl.textContent = 'Querying STScI S3 for unseen Roman exposures (0 bytes downloaded)…';
    if (scanSyncBtn) scanSyncBtn.textContent = 'Checking…';

    try {
      const resp = await fetch(`/api/planets/check-new?sector=${encodeURIComponent(t.activeRegionId)}`);
      const info = await resp.json();
      if (info.offline) {
        skyHudTextEl.textContent = 'STScI S3 check failed (offline)';
        singleBarStatusEl.textContent = 'Could not reach STScI S3 — using local archive.';
        if (scanSyncBtn) scanSyncBtn.textContent = '↓ Check new data';
        t.scanPaused = false;
        syncScanControls();
        return;
      }

      if (info.newAvailableCount === 0) {
        skyHudTextEl.textContent = `✓ Up to date with STScI S3 · all ${info.alreadyProcessed} available exposures already archived (0 bytes fetched)`;
        singleBarStatusEl.textContent = `✓ Up to date (${info.alreadyProcessed} / ${info.totalOnStsci} STScI exposures already local · 0 new bytes fetched)`;
        if (scanSyncBtn) scanSyncBtn.textContent = '✓ Up to date';
        setTimeout(() => { if (scanSyncBtn) scanSyncBtn.textContent = '↓ Check new data'; }, 4000);
        t.scanPaused = false;
        syncScanControls();
        return;
      }

      // Stream ONLY unseen exposures via incremental Rust ingest-l2!
      skyHudTextEl.textContent = `Found ${info.newAvailableCount} unseen STScI exposure(s) — fetching only new data…`;
      if (scanSyncBtn) scanSyncBtn.textContent = `Syncing ${info.newAvailableCount}…`;
      syncSse = new EventSource(`/api/planets/sync-new?sector=${encodeURIComponent(t.activeRegionId)}&maxNew=2`);
      syncSse.addEventListener('status', (ev) => {
        try {
          const d = JSON.parse(ev.data);
          skyHudTextEl.textContent = d.message;
          singleBarStatusEl.textContent = d.message;
        } catch {}
      });
      syncSse.addEventListener('upToDate', (ev) => {
        syncSse?.close(); syncSse = null;
        const d = JSON.parse(ev.data);
        skyHudTextEl.textContent = d.message;
        singleBarStatusEl.textContent = d.message;
        if (scanSyncBtn) scanSyncBtn.textContent = '✓ Up to date';
        t.scanPaused = false;
        syncScanControls();
      });
      syncSse.addEventListener('complete', async (ev) => {
        syncSse?.close(); syncSse = null;
        const d = JSON.parse(ev.data);
        skyHudTextEl.textContent = d.message;
        if (scanSyncBtn) scanSyncBtn.textContent = '↓ Check new data';
        await loadAndStartRomanScan(t.activeRegionId);
      });
      syncSse.addEventListener('error', (ev) => {
        syncSse?.close(); syncSse = null;
        let msg = 'Sync unavailable (check local Rust binary or network).';
        if (ev && typeof ev.data === 'string' && ev.data.trim()) {
          try {
            const d = JSON.parse(ev.data);
            if (d?.message) msg = d.message;
          } catch {}
        }
        skyHudTextEl.textContent = msg;
        singleBarStatusEl.textContent = msg;
        if (scanSyncBtn) scanSyncBtn.textContent = '↓ Check new data';
        t.scanPaused = false;
        syncScanControls();
      });
    } catch {
      if (scanSyncBtn) scanSyncBtn.textContent = '↓ Check new data';
      t.scanPaused = false;
      syncScanControls();
    }
  }

  function buildMiniSparklineSvg(points) {
    if (!Array.isArray(points) || points.length < 2) return '<svg class="signal-spark" viewBox="0 0 64 26"></svg>';
    const minT = points[0].hours;
    const maxT = Math.max(minT + 0.01, points[points.length - 1].hours);
    const fluxes = points.map((p) => p.relFlux);
    const minF = Math.min(...fluxes);
    const maxF = Math.max(minF + 0.01, Math.max(...fluxes));
    const coords = points.map((p) => {
      const x = 3 + ((p.hours - minT) / (maxT - minT)) * 58;
      const y = 23 - ((p.relFlux - minF) / (maxF - minF)) * 20;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    });
    return `<svg class="signal-spark" viewBox="0 0 64 26"><polyline fill="none" stroke="#F4D9AC" stroke-width="1.6" points="${coords.join(' ')}" /></svg>`;
  }

  function buildModeTabs(items, activeId, onChange) {
    modeTabsEl.hidden = false;
    modeTabsEl.innerHTML = '';
    for (const item of items) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = `seg-btn${item.id === activeId ? ' active' : ''}`;
      btn.dataset.tabId = item.id;
      btn.textContent = item.label;
      btn.addEventListener('click', () => {
        modeTabsEl.querySelectorAll('.seg-btn').forEach((b) => b.classList.toggle('active', b.dataset.tabId === item.id));
        onChange(item.id);
      });
      modeTabsEl.appendChild(btn);
    }
  }

  // -------------------------------------------------------------------------
  // Native RCI1 Cutout Prefetch & Blinker
  // -------------------------------------------------------------------------
  async function prefetchCutout(sig) {
    if (!sig?.hasNativeCutout) return null;
    const key = `${sig.archiveName}:${sig.snapshotDigest || ''}:${sig.starId}`;
    if (t.cutoutCache.has(key)) return t.cutoutCache.get(key);
    try {
      const resp = await fetch(`/api/planets/cutout?starId=${sig.starId}&archive=${encodeURIComponent(sig.archiveName)}`);
      if (!resp.ok) return null;
      const data = await resp.json();
      const list = data.cutouts || [];
      const loadImg = (uri) => { if (!uri) return null; const im = new Image(); im.src = uri; return im; };
      const entry = {
        original: list[0]?.dataUri || null,
        model: list[1]?.dataUri || null,
        origImg: loadImg(list[0]?.dataUri),
        modelImg: loadImg(list[1]?.dataUri),
      };
      t.cutoutCache.set(key, entry);
      return entry;
    } catch {
      return null;
    }
  }

  async function loadNativeRomanCutout(sig) {
    stopBlink();
    t.pixelTab = 'original';
    updateRomanTabsDom();
    const entry = await prefetchCutout(sig);
    if (entry?.original) {
      romanCutoutImg.src = entry.original;
      romanFrameTagEl.textContent = 'Original';
      romanCaptionEl.textContent = `Native 0.11″/px Roman F146 · ${sig.friendlyName}`;
    } else if (t.tile) {
      romanCutoutImg.src = `/api/tile-image/${t.tile.sampleCol}/${t.tile.sampleRow}`;
      romanFrameTagEl.textContent = 'Sky patch';
    }
  }

  function setPixelTab(tabId) {
    t.pixelTab = tabId;
    stopBlink();
    updateRomanTabsDom();
    const sig = t.activeSignal;
    if (!sig) return;
    const entry = t.cutoutCache.get(`${sig.archiveName}:${sig.snapshotDigest || ''}:${sig.starId}`);
    if (tabId === 'original' && entry?.original) {
      romanCutoutImg.src = entry.original;
      romanFrameTagEl.textContent = 'Original';
    } else if (tabId === 'model' && entry?.model) {
      romanCutoutImg.src = entry.model;
      romanFrameTagEl.textContent = 'Star model';
    } else if (tabId === 'blink' && entry?.original && entry?.model) {
      t.blinkState = false;
      const tick = () => {
        t.blinkState = !t.blinkState;
        romanCutoutImg.src = t.blinkState ? entry.model : entry.original;
        romanFrameTagEl.textContent = t.blinkState ? 'Star model' : 'Original';
      };
      tick();
      t.blinkTimer = setInterval(tick, 900);
    }
  }

  function updateRomanTabsDom() {
    romanTabsEl.querySelectorAll('.roman-tab').forEach((b) => b.classList.toggle('active', b.dataset.view === t.pixelTab));
  }

  function renderTimelineSvg(active) {
    if (!active || !Array.isArray(active.lightCurve) || active.lightCurve.length === 0) return;
    const W = 820;
    const H = 124;
    const padL = 62;
    const padR = 18;
    const padT = 14;
    const padB = 22;
    const plotW = W - padL - padR;
    const plotH = H - padT - padB;
    const pts = active.lightCurve;
    const minT = pts[0].hours;
    const maxT = Math.max(minT + 0.01, pts[pts.length - 1].hours);
    const fluxes = pts.map((p) => p.relFlux);
    const minF = Math.min(0.95, ...fluxes) - 0.02;
    const maxF = Math.max(1.05, ...fluxes) + 0.02;
    const mapX = (hr) => padL + ((hr - minT) / (maxT - minT)) * plotW;
    const mapY = (fl) => padT + plotH - ((fl - minF) / (maxF - minF)) * plotH;
    const yNorm = mapY(1.0);
    const pathPts = pts.map((p, i) => `${i === 0 ? 'M' : 'L'} ${mapX(p.hours).toFixed(1)} ${mapY(p.modelFlux ?? p.relFlux).toFixed(1)}`).join(' ');
    const dots = pts.map((p) => `<circle cx="${mapX(p.hours).toFixed(1)}" cy="${mapY(p.relFlux).toFixed(1)}" r="3.4" fill="#FFF0D6" />`).join('');
    readoutEl.textContent = `${active.friendlyName} · ${active.epochCount} Roman F146 exposures`;
    timelineSvg.innerHTML = `
      <line x1="${padL}" y1="${yNorm.toFixed(1)}" x2="${W - padR}" y2="${yNorm.toFixed(1)}" stroke="rgba(255,255,255,0.12)" stroke-dasharray="4 4" />
      <text x="${padL - 8}" y="${(yNorm + 4).toFixed(1)}" text-anchor="end" fill="#989DA8" font-size="11">1.00×</text>
      <path d="${pathPts}" fill="none" stroke="#F4D9AC" stroke-width="2" />
      ${dots}
      <text x="${padL}" y="${H - 4}" fill="#989DA8" font-size="11">0h</text>
      <text x="${W - padR}" y="${H - 4}" text-anchor="end" fill="#989DA8" font-size="11">${(maxT - minT).toFixed(1)}h</text>
    `;
  }

  // -------------------------------------------------------------------------
  // Main 60 FPS Loop
  // -------------------------------------------------------------------------
  function resizeCanvas() {
    const rect = stageEl.getBoundingClientRect();
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.max(1, Math.round(rect.width * dpr));
    canvas.height = Math.max(1, Math.round(rect.height * dpr));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }

  function startLoop() {
    if (t.rafId) return;
    t.lastFrameMs = performance.now();
    t.rafId = requestAnimationFrame(tickFrame);
  }

  function stopLoop() {
    if (t.rafId) cancelAnimationFrame(t.rafId);
    t.rafId = null;
  }

  function tickFrame(now) {
    t.rafId = null;
    if (!t.open && !t.detailOpen) return;

    const dt = Math.min(80, now - t.lastFrameMs);
    t.lastFrameMs = now;

    if (t.open) {
      if (t.mode === 'scanning') {
        updateSkyScan(now, dt);
      }

      drawSkyOverlay(now);
    }

    // Advance Detailed Candidate View using REAL-TIME PROPORTIONAL CADENCE across Visits (10.5s loop!)
    if (t.detailOpen && t.detailItem && t.detailPlaying) {
      const visits = t.detailVisits || [];
      if (visits.length > 1) {
        const totalH = Math.max(0.01, Number(visits[visits.length - 1]?.hours || 0));
        const loopSec = 10.5;
        t.detailClockHours = (t.detailClockHours + (dt / 1000) * (totalH / loopSec)) % (totalH * 1.08);
        const clampedH = Math.min(totalH, t.detailClockHours);
        let nextIdx = 0;
        for (let i = 0; i < visits.length; i++) {
          if (Number(visits[i].hours || 0) <= clampedH + 1e-6) nextIdx = i;
        }
        t.detailFrameIdx = nextIdx;
        if (now - t.detailLastTickMs >= 50) {
          t.detailLastTickMs = now;
          renderDetailFrame(t.detailItem, nextIdx, clampedH);
        }
      }
    }

    if (t.mode === 'inspectSignal' && t.playing) {
      t.phase = (t.phase + dt / 20000) % 1.0;
    }

    t.rafId = requestAnimationFrame(tickFrame);
  }

  const ALGO_CAPTIONS = [
    'Step 1 · Finding each star — Separating this target from its crowded neighbors.',
    'Step 2 · Measuring starlight — Three concentric aperture rings + dark sky ring.',
    'Step 3 · Comparing with steady neighbors — Proving the star itself changed.',
    'Step 4 · Testing planet shapes — Sliding transit dip & gravity-lens curves.',
    'Step 5 · Checking for impostors — Sub-pixel center shift & Gaia/VSX catalogs.',
  ];

  function drawAlgoCanvas(now, w, h) {
    if (!t.activeSignal || t.romanViewTab !== 'algo') return;
    const act = Math.min(4, Math.floor(t.phase * 5));
    if (act !== t.algoAct) {
      t.algoAct = act;
      algoFilmCaptionEl.textContent = ALGO_CAPTIONS[act];
      algoStepsEl.querySelectorAll('.algo-step').forEach((b) => b.classList.toggle('active', Number(b.dataset.act) === act));
    }
    const boxSize = Math.min(200, h - 130);
    const bx = Math.max(30, w * 0.24 - boxSize * 0.5);
    const by = Math.max(54, (h - 90 - boxSize) * 0.5 + 14);
    const entry = t.cutoutCache.get(`${t.activeSignal.archiveName}:${t.activeSignal.snapshotDigest || ''}:${t.activeSignal.starId}`);
    ctx.fillStyle = 'rgba(7,9,13,0.68)';
    ctx.fillRect(0, 0, w, h);
    if (entry?.origImg && entry.origImg.complete) ctx.drawImage(entry.origImg, bx, by, boxSize, boxSize);
    ctx.strokeStyle = '#FFF0D6';
    ctx.lineWidth = 1.6;
    const pulse = 1 + Math.sin(now * 0.006) * 0.04;
    [14, 26, 38].forEach((r) => {
      ctx.beginPath(); ctx.arc(bx + boxSize * 0.5, by + boxSize * 0.5, r * pulse, 0, Math.PI * 2); ctx.stroke();
    });
    const rx = bx + boxSize + 32;
    ctx.font = '600 18px -apple-system, BlinkMacSystemFont, "SF Pro Display", sans-serif';
    ctx.fillStyle = '#F5F5F7';
    ctx.fillText(ALGO_CAPTIONS[act].split('—')[0].trim(), rx, by + 40);
    ctx.font = '400 13.5px -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif';
    ctx.fillStyle = 'rgba(235,235,245,0.75)';
    ctx.fillText(ALGO_CAPTIONS[act].split('—')[1]?.trim() || '', rx, by + 68);
  }

  // -------------------------------------------------------------------------
  // Controls & Wiring
  // -------------------------------------------------------------------------
  function syncScanControls() {
    const active = (t.mode === 'downloading' || t.mode === 'scanning') && !t.scanPaused && !t.scanComplete && !t.detailOpen;
    scanPulseDot.classList.toggle('paused', !active);
    skyHudDotEl.classList.toggle('paused', !active);
    scanPauseBtn.textContent = t.scanPaused ? 'Resume' : 'Pause';
    scanSpeedBtn.textContent = `${t.scanSpeed}×`;
  }

  function syncPlayButton() {
    playLabel.textContent = t.playing ? '⏸ Pause' : '▶ Play';
  }

  scanPauseBtn.addEventListener('click', () => {
    t.scanPaused = !t.scanPaused;
    syncScanControls();
  });

  scanSpeedBtn.addEventListener('click', () => {
    t.scanSpeed = t.scanSpeed === 1 ? 3 : 1;
    syncScanControls();
  });

  scanRescanBtn.addEventListener('click', () => {
    closeCandidateDetailView(false);
    startCalmScan();
  });

  scanSyncBtn?.addEventListener('click', checkAndSyncNewStsciData);

  popoutCloseBtn.addEventListener('click', () => closeCandidateDetailView(true));
  popoutBackdrop.addEventListener('click', (e) => {
    if (e.target === popoutBackdrop) closeCandidateDetailView(true);
  });
  popoutContinueBtn.addEventListener('click', () => {
    if (!t.open && typeof t.detailOnOpenRegion === 'function') {
      const cb = t.detailOnOpenRegion;
      closeCandidateDetailView(false);
      cb();
      return;
    }
    closeCandidateDetailView(true);
  });
  popoutInspectBtn.addEventListener('click', () => {
    if (t.detailItem) openDeepInspect(t.detailItem);
  });

  detailCadenceModeBtn?.addEventListener('click', () => {
    if (!t.detailItem) return;
    t.detailShowAllExposures = !t.detailShowAllExposures;
    t.detailVisits = buildDetailSteps(t.detailItem, t.detailShowAllExposures);
    t.detailBaselineCache = computeDetailBaseline(t.detailItem, t.detailVisits);
    t.detailFrameIdx = 0;
    t.detailClockHours = 0;
    syncDetailCadenceModeBtn(t.detailItem);
    buildDetailFilmstrip(t.detailItem);
    renderDetailFrame(t.detailItem, 0, 0);
  });

  detailLoopToggleBtn.addEventListener('click', () => {
    t.detailPlaying = !t.detailPlaying;
    detailLoopToggleBtn.textContent = t.detailPlaying ? 'Pause loop' : 'Play loop';
  });

  playBtn.addEventListener('click', () => {
    t.playing = !t.playing;
    syncPlayButton();
  });

  replayBtn.addEventListener('click', () => {
    t.phase = 0;
    t.playing = true;
    syncPlayButton();
  });

  romanTabsEl.addEventListener('click', (e) => {
    const btn = e.target.closest('.roman-tab');
    if (btn && btn.dataset.view) setPixelTab(btn.dataset.view);
  });

  algoStepsEl.addEventListener('click', (e) => {
    const btn = e.target.closest('.algo-step');
    if (!btn) return;
    t.phase = Number(btn.dataset.act) * 0.2 + 0.02;
    t.algoAct = -1;
  });

  backBtn.addEventListener('click', close);
  closeBtn.addEventListener('click', close);
  window.addEventListener('resize', () => { if (t.open) resizeCanvas(); });

  async function openForRegion(regionId, cell) {
    stopAllAsync();
    t.prevCam = { ...getCamera() };
    t.tile = cell;
    t.contextLabel = regionId === 'lmc' ? 'Large Magellanic Cloud' : 'The heart of the Milky Way';
    t.open = true;
    t.detailOpen = false;
    t.detailItem = null;
    popoutBackdrop.hidden = true;
    t.scanPaused = false;
    t.scanComplete = false;
    t.scanSpeed = 1;
    if (cell) tileBgImg.src = `/api/tile-image/${cell.sampleCol}/${cell.sampleRow}`;
    stageEl.classList.add('photo-focus');
    view.hidden = false;
    requestAnimationFrame(() => {
      document.body.classList.add('theater-mode');
      resizeCanvas();
      startLoop();
    });
    await loadAndStartRomanScan(regionId);
  }

  function stopAllAsync() {
    clearInterval(t.dlTimer);
    t.dlTimer = null;
    if (syncSse) { syncSse.close(); syncSse = null; }
    stopBlink();
  }

  function stopBlink() {
    if (t.blinkTimer) { clearInterval(t.blinkTimer); t.blinkTimer = null; }
  }

  return {
    openForTile,
    openForRegion,
    openStandaloneDetail,
    close,
    isOpen,
    isDetailOpen: () => t.detailOpen,
    closeDetail: () => closeCandidateDetailView(true),
  };
}
