# Roman Star Analyzer

[![CI](https://github.com/kkollsga/roman-star-analyzer/actions/workflows/ci.yml/badge.svg)](https://github.com/kkollsga/roman-star-analyzer/actions/workflows/ci.yml)
[![Verify Contributions](https://github.com/kkollsga/roman-star-analyzer/actions/workflows/verify-contribution.yml/badge.svg)](https://github.com/kkollsga/roman-star-analyzer/actions/workflows/verify-contribution.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Explore the Milky Way and hunt for real exoplanets, asteroids, stellar flares, and supernovae in public NASA Nancy Grace Roman Space Telescope data — right from your laptop.**

`roman-star-analyzer` is a fast, scientifically vetted Rust + WebGL2 toolkit built for **citizen scientists, astronomy hobbyists, and researchers** who want to get in on the action with NASA's Roman Space Telescope public archive (`s3://stpubdata/roman/public/`).

- **Zero-clutter Interactive Milky Way Explorer (Node.js only — zero build needed!):** Launch directly from a fresh clone with **126 community-scanned Roman sectors (`1,260,000` tracked stars — `100%` of the 108-sector Galactic Bulge + 18-sector LMC commissioning benchmark)** bundled in `contributions/`, fly across astrometrically matched Galactic Center landmarks in 60 FPS WebGL2, and switch to **Planet Discovery Mode** to inspect Roman light curves, difference images, and Ensemble QC controls.
- **7-Group Multi-Channel Discovery Engine:** Streams real 207–330 MB Roman L2 `.asdf` commissioning exposures directly from STScI S3, compresses them into calibrated `RCE3` (`roman-l2-v4-mjy-rce3` / `roman-l2-v5`) + `RCTD1` transient shards (`MJy/sr`, `r15/r25/r35` apertures + 2D empirical PSF + 4-basis catalog-star DIA + scalar-scaled `RCTD1` transient extraction), deletes temporary raw downloads via RAII guards, and supports optional external catalog enrichment against **ESA Gaia DR3**, **AAVSO VSX**, **2MASS IR**, a local **TNS** cache, optional **NASA JPL Small-Body Identification**, and the **NASA Exoplanet Archive**.
- **Safe Opt-In Progress Sharing & Auto-Updating Inventory:** Plan, run (resumable), and share verified 5+ sector batches via Pull Request — verified automatically against NASA's STScI S3 files by zero-trust GitHub Actions CI — while your local Explorer stays in sync automatically via HTTP `ETag`.

---

## Live Discovery Overview & Video Showcase

> **Live Survey Coverage** *(tracked in [`inventory/community_inventory.json`](inventory/community_inventory.json) · updated automatically after every verified PR)*:
> **126 sectors** (`108/108` Galactic Bulge = **100%** · `18/18` LMC started at `35/579` curated epochs each) · **1,260,000 stars analyzed** (`4,410 / 14,202` curated commissioning epochs; fresh ingests default to uncapped SNR extraction + `DATA + DUMO` + uncapped discovery retention) · **4 contributors** (`justinjhendrick`, `kkollsga`, `rokyholler`, `thaumoscientific`)

Click any preview card below to watch the Full-HD MP4 video (hosted on [GitHub Releases `showcase-media-v1`](https://github.com/kkollsga/roman-star-analyzer/releases/tag/showcase-media-v1) so `git clone` stays fast):

<table>
  <tr>
    <td align="center" width="50%">
      <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/00_explorer_scan_experience.mp4">
        <img src="docs/media/poster_00_explorer.jpg" alt="Milky Way Explorer Walkthrough" width="420" />
      </a><br />
      <strong>▶ <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/00_explorer_scan_experience.mp4">Interactive Milky Way Explorer Tour (HD Video)</a></strong><br />
      <sub>Live Roman Starlight Theater · Ensemble QC · HIGH vs LOW Discovery Database</sub>
    </td>
    <td align="center" width="50%">
      <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/01_HIGH_asteroid_gbtds_f1_wfi05_track1.mp4">
        <img src="docs/media/poster_01_asteroid.jpg" alt="Confirmed Asteroid (28949) 2000 WV100" width="420" />
      </a><br />
      <strong>▶ <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/01_HIGH_asteroid_gbtds_f1_wfi05_track1.mp4">Confirmed Asteroid: (28949) 2000 WV100 (HD Video)</a></strong><br />
      <sub><code>HIGH</code> · Outer Main-Belt (~15 km) · Matched to <strong>0.183″ (1.6 px)</strong> via NASA JPL Roman <code>-211</code> · Non-NEO Safe</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/02_HIGH_flare_gbtds_f2_wfi17_star9634.mp4">
        <img src="docs/media/poster_02_flare.jpg" alt="35-Epoch Stellar Flare gbtds_f2_wfi17 Star 9634" width="420" />
      </a><br />
      <strong>▶ <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/02_HIGH_flare_gbtds_f2_wfi17_star9634.mp4">35-Epoch Stellar Flare · Bulge Field 2 (HD Video)</a></strong><br />
      <sub><code>HIGH</code> · <code>gbtds_f2_wfi17</code> Star #9634 · FRED Flare <code>Δχ² = 394.7</code> (+12.6σ) · QC Flat ±0.38%</sub>
    </td>
    <td align="center" width="50%">
      <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/07_HIGH_binary_gbtds_f3_wfi05_star2131.mp4">
        <img src="docs/media/poster_07_binary.jpg" alt="35-Epoch Eclipsing Binary gbtds_f3_wfi05 Star 2131" width="420" />
      </a><br />
      <strong>▶ <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/07_HIGH_binary_gbtds_f3_wfi05_star2131.mp4">35-Epoch Eclipsing Binary · Bulge Field 3 (HD Video)</a></strong><br />
      <sub><code>HIGH</code> · <code>gbtds_f3_wfi05</code> Star #2131 · Deep Multi-Exposure Eclipse</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/04_HIGH_variable_gbtds_f1_wfi03_star6424.mp4">
        <img src="docs/media/poster_04_variable.jpg" alt="28-Epoch Pulsating Variable gbtds_f1_wfi03 Star 6424" width="420" />
      </a><br />
      <strong>▶ <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/04_HIGH_variable_gbtds_f1_wfi03_star6424.mp4">Pulsating Variable Star · Bulge Field 1 (HD Video)</a></strong><br />
      <sub><code>HIGH</code> · <code>gbtds_f1_wfi03</code> Star #6424 · Smooth Periodic Pulsation (28 clean exposures)</sub>
    </td>
    <td align="center" width="50%">
      <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/09_LOW_transit_lmc_1018_wfi08_star1528.mp4">
        <img src="docs/media/poster_09_transit.jpg" alt="Watchlist Transit Candidate lmc_1018_wfi08 Star 1528" width="420" />
      </a><br />
      <strong>▶ <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/09_LOW_transit_lmc_1018_wfi08_star1528.mp4">Transit Watchlist Candidate · LMC (HD Video)</a></strong><br />
      <sub><code>LOW CONF</code> (needs ≥ 16 epochs) · <code>lmc_1018_wfi08</code> Star #1528 · Also see <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/10_LOW_microlensing_gbtds_f3_wfi06_star8762.mp4">Microlensing Watchlist Video</a> &amp; <a href="https://github.com/kkollsga/roman-star-analyzer/releases/download/showcase-media-v1/06_HIGH_unexplained_gbtds_f2_wfi15_star6722.mp4">Unexplained Signal Video</a></sub>
    </td>
  </tr>
</table>

### 7 Discovery Groups, Confidence Tiers & Algorithm Documentation
To keep the scientific ledger honest, every signal is classified into one of **7 discovery groups** under our **`det-v10-empirical-noise-vetting`** detector (building on `det-v9-visit-baseline-eb-morphology` with empirical quiet-star uncertainty calibration, positive-flare comparison-star correlation vetoes, explicit per-channel `psfEvidence`/`diaEvidence` states, 25-star MAD-clipped cross-visit zeropoint gating, adaptive periodic refinement + spectral window alias power, Gaia DR3-style geometric EB fitting, `SNR²`-weighted tangent-plane mover refitting, and read-only real-cadence `benchmark-archive` evaluation; the committed 126-sector `inventory/community_inventory.json` is rebuilt offline on `det-v10-empirical-noise-vetting`) and separated into **3 confidence tiers** (`HIGH`, `MEDIUM`, `LOW`). The current public STScI commissioning datasets span **5.0–5.4 hours** (Galactic Bulge, 108 sectors) and **21.2 hours** (LMC, 18 sectors), so this inventory is a ranked commissioning-data candidate catalog rather than a confirmed discovery survey.

Read the full **[Algorithms & Methodology Guide](docs/algorithms/README.md)** (inspired by ASD-STE100 Simplified Technical English, paired with exact code thresholds and references for professional QC):

| Discovery Group | Evidence Types | Methodology & References |
|---|---|---|
| **1. Exoplanets & Microlensing** | BLS transits, Paczyński / uniform-disk FSPL microlensing | [Planets & Lenses Guide](docs/algorithms/planets-and-lenses.md) |
| **2. Solar System Movers** | `RCTD1` linear track linking, cross-chip stitching & optional JPL SB Identification | [Asteroids & Movers Guide](docs/algorithms/asteroids-and-movers.md) |
| **3. Explosions & New Sources** | Blank-sky & extended-host stationary transients, forced photometry & TNS | [Supernovae & Transients Guide](docs/algorithms/supernovae-and-transients.md) |
| **4. Stellar Flares** | Fast-rise exponential-decay (FRED) with unbounded systematic veto | [Stellar Flares Guide](docs/algorithms/stellar-flares.md) |
| **5. Eclipsing Binaries** | Clock-time Voronoi visit baseline & partial-edge morphology (`det-v9`) | [Eclipsing Binaries Guide](docs/algorithms/eclipsing-binaries.md) |
| **6. Pulsating & Rotating Variables** | Uneven-cadence periodograms + Gaia DR3 / VSX astrometric match | [Variable Stars Guide](docs/algorithms/variable-stars.md) |
| **7. Unexplained Signals** | Vetted non-periodic brightenings & anomalies (`MEDIUM` / `LOW` triage) | [Unexplained Signals Guide](docs/algorithms/unexplained-signals.md) |

---

## Choose Your Quick Start

### Path 1: Browse the Interactive Milky Way & Planet Explorer (30 Seconds, Node.js 18+ only)
No Rust build and no `npm install` required — pure zero-dependency Node.js + WebGL2 backed by all committed verified Roman sectors in [`contributions/`](contributions/):

```bash
git clone https://github.com/kkollsga/roman-star-analyzer.git
cd roman-star-analyzer
node web/server.mjs --presaved
```
Open **[http://127.0.0.1:4173](http://127.0.0.1:4173)** in your browser! (Runtime discovery state is saved in gitignored `out/discoveries_db.json`, keeping your working tree clean.)

### Path 2: Inspect a Real Roman Star Dossier Offline (Rust CLI)
Install **Rust** (`rustup.rs`), `libturbojpeg`, and `curl`:

```bash
# macOS
brew install jpeg-turbo node

# Ubuntu / Debian
sudo apt-get install -y libturbojpeg0-dev nodejs curl

# Build native release binary
RUSTFLAGS="-C target-cpu=native" cargo build --release
```

Run an immediate **zero-network** lookup against the verified community archives already in `contributions/` (automatically discovered recursively):

```bash
./target/release/roman-star-analyzer lookup \
  --archives contributions \
  --offline \
  --html out/star_dossier.html \
  "#1"
```

### Path 3: Citizen-Science Planet Hunting & Batch PR Sharing
Use the built-in `sectors` and `batch` workflow — no manual S3 URL hunting or shell loops required:

```bash
# 1. Sync latest community inventory & inspect both unstarted sectors AND remaining epoch passes
./target/release/roman-star-analyzer sync-inventory
./target/release/roman-star-analyzer sectors --incomplete --table

# 2. Plan a resumable batch (picks unstarted sectors first, then automatically infills partial
#    sectors with their next 7 unscanned exposures; pass --deepen to target partial sectors directly)
./target/release/roman-star-analyzer batch plan \
  --count 5 \
  --epochs 7 \
  --out out/batch_plan.json

# 3. Stream, extract RCE3, run offline planet/variability analysis, & auto-delete raw .asdf frames
#    (a 5-sector x 7-epoch batch streams ~7.5 GB transiently; peak disk usage stays ~1 frame,
#     and it is safe to interrupt and continue anytime with --resume!)
./target/release/roman-star-analyzer batch run --plan out/batch_plan.json --resume

# 4. Export sanitized, privacy-stripped shards into contributions/<sector>/<handle>/
#    and run zero-network batch policy preflight checks
./target/release/roman-star-analyzer batch export \
  --plan out/batch_plan.json \
  --contributor your_handle

# 5. Open ONE batched Pull Request on GitHub
git checkout -b share/your_handle-batch1
git add contributions/
git commit -m "Contribute 5 verified Roman sectors (your_handle)"
```

---

## What You Can Do Inside the Web Explorer
1. **★ Star Count Mode:** Pan and zoom across the Milky Way (`+`/`-`, `0` reset, `F` fullscreen), click processed tiles for star-count & color breakdowns, and open **100 Famous Milky Way Stars** to fly to Antares, Sirius, S2, and more.
2. **✦ Planet Discovery Mode:** Toggle **Planet Discovery** at top-center to dim unscanned sectors and highlight Roman multi-epoch fields.
   - Click a surveyed tile (or choose **Scan Random Unscanned Tiles** for `1`, `5`, `15`, or `25` tiles with real measured ETA) to run native Rust photometry and inspect every detected variable star or planet candidate with looping isolated star timelines, real F146 light curves (`±1σ` error bars + quiet comparison stars), and centroid vetting.
   - Click **Check NASA S3 for New Exposures** anytime to incrementally fetch only brand-new Roman observations as NASA releases more cadence.
   - Open the **Discovery Ledger** to track every confirmed re-detection, candidate, and known variable system — including what your machine found and when.
3. **Automatic Community Inventory Sync:** When the app starts (and every 15 minutes in the background, or via **Milky Way Menu → Sync Community Inventory**), it checks GitHub's [`inventory/community_inventory.json`](inventory/community_inventory.json) using lightweight HTTP `ETag` caching (`0` wasted bandwidth when unchanged) and automatically updates newly verified community sectors on your map.

---

## Zero-Trust Community Verification (Anti-Fake-Planet Architecture)

Because all raw Roman `.asdf` exposures live on NASA/STScI's public, immutable S3 bucket (`https://stpubdata.s3.amazonaws.com/roman/public/`), **nobody can fake a planet discovery**:
1. **Strict Origin Allowlist:** Contribution shards ONLY accept official `https://stpubdata.s3.amazonaws.com/roman/public/...asdf` URLs (local files, custom URLs, and symlinks are hard-rejected).
2. **Privacy by Default:** `export-shard` (and `batch export`) strips all local file paths, hostnames, usernames, and raw `.asdf` files, stages into a sibling temp directory, validates the staged shard via `RomanArchive::validate()`, and refuses to overwrite populated/overlapping directories unless `--force` is explicitly passed.
3. **Minimum Batch Policy & Fail-Fast CI:** PRs must include at least **`5` distinct sectors** (or **`≥ 10%`** of remaining open sectors near the end of a survey, whichever is smaller) and **`≥ 6` aligned exposures** per sector, and must NOT include `verification.json` or touch `inventory/community_inventory.json`. `verify-batch` validates all policy, digest, allowlist, size (`≤ 128 MiB` total / `≤ 25 MiB` per file), and offline reanalysis checks **before** touching STScI S3.
4. **Deterministic NASA S3 Replay & Trusted Receipt Minting:** GitHub Actions builds our pinned `main`-branch Rust binary, checks `profile_digest` (`roman-l2-v4-mjy-rce3`), and replays real exposures directly from STScI S3 (**100% bit-exact full-epoch replay** whenever any planet candidate or confirmed exoplanet is claimed). After merge, trusted post-merge CI (`.github/workflows/mint-inventory.yml`) mints snapshot-bound `verification.json` receipts and updates [`inventory/community_inventory.json`](inventory/community_inventory.json).
5. **Zero-Redownload Algorithm Upgrades:** Whenever detection/vetting algorithms advance (`DETECTION_ALGORITHM_VERSION = "det-v10-empirical-noise-vetting"`), trusted CI automatically runs `reanalyze-inventory` completely offline across all verified `RCE3` shards (**0 bytes downloaded from NASA**).
6. **Automatic Storage Cleanup:** Every downloaded `~207 MB` raw `.asdf` frame is protected by RAII `Drop` guards and immediately deleted once its epoch is extracted into `RCE3`. Any interrupted runs can be swept recursively with `cleanup --roots out/ --roots contributions/`.

---

## Scientific Integrity & Verified Benchmarks

We hold our pipeline to strict research honesty:
- **No fabricated planets:** Unvetted single-lens brightenings, isolated spikes, eclipsing binaries, correlated chip-wide systematics (`EPOCH_SYSTEMATIC`), diluted blended binaries (`BLENDED_BINARY`), and known Gaia/VSX variables are never promoted to planet candidates. Positional proximity (`≤ 3"`) to a NASA Exoplanet Archive host is labeled `KNOWN_PLANET_HOST_NEARBY`, never a confirmed recovery.
- **Exact `0.00%` null test:** Six copies of a real 259 MB Roman WFI01 F146 calibrated exposure produce `0.00%` RMS, `0` false variables, and `1.0000` zeropoint across all five modes (`r15`, `r25`, `r35`, `psf`, `dia`).
- **Sub-milliarcsecond WCS (`< 0.01 mas`):** Full L2 `gwcs` 5th-order distortion + DVA + Tweakreg `tp_affine` and L3 FITS TAN match official STScI ASDF footprints to `< 0.01 mas`.
- **Calibrated `RCE3` profile versioning (`roman-l2-v4-mjy-rce3`):** Locks canonical `10,000`-star per-chip extraction + 4-basis Alard-Lupton/Bramich matched-kernel DIA so independent contributors produce bit-identical `catalog_digest`s and deterministic cross-architecture (`ARM64` ↔ `x86_64`) STScI S3 replay (`verify --replay`).

| Dataset | Scope | Measured Result | Speed / Compression |
|---|---|---|---|
| **Community Verified Fleet (`contributions/`)** | `25` sectors (`16` Bulge + `9` LMC), `175` STScI exposures, `250,000` stars | `81` known systems re-detected, `9` vetted candidates, **100% bit-exact cross-arch S3 replay** | `~4.65 MB/sector` (`~116 MB` total vs `~36 GB` raw) |
| **Roman Program `1054` L2 `F146` (`gbtds_f1_wfi01`)** | 16 epochs, `10,000` stars (`3.50 GB` raw) | **`1.22%`** quiet `r25` RMS (`0.94%` matched-kernel DIA), `9` known OGLE/VSX systems re-detected, `0` false planet claims | **`~450×`** compressed `RCE3` archive; `50 ms` offline `reanalyze` |
| **Roman Program `1018` L2 `F146` (`lmc_1018_wfi01_21h`)** | 20 epochs, `8,000` stars (`4.15 GB` raw) | **`0.74%`** (`7.4 mmag`) quiet `r25` RMS, `12/12` Gaia DR3 proper motions matched | `60 ms` offline `reanalyze` |
| **Roman Program `1054` Full L3 `F146` Mosaic** | `193 / 193` skycells (`57.76 GB` raw) | **`37,032,590` stars**, `90–95%` recall vs. STScI L4 Parquet | **`125.5 s`** Rust compute (`62.5×` smaller `RCC1`) |
| **Milky Way DeepZoom Mosaic** | `160,782` tiles (`256 × 256`) | **`69,123,334` stars** (`balanced`), bit-exact parity | **`42,858 tiles/s`** kernel, **`18.69 s`** E2E |

---

## CLI Command Reference

### Time-Series Archiving, Planet Hunting & Lookup
| Command | Purpose |
|---|---|
| `ingest-l2` | Stream Roman L2 `.asdf` exposures from STScI S3 into a calibrated `RCE3` archive (`roman-l2-v4-mjy-rce3`) |
| `ingest-field` | Multi-detector ingestion grouped across all 18 Roman WFI chips (`wfi01`..`wfi18`) |
| `reanalyze` | Offline differential zeropointing, Ofir 128-bin BLS transit search, Paczyński microlensing, & Proof Packets (`--aperture r25\|r15\|r35\|psf\|dia`) |
| `crossmatch` | Batch cross-match candidates against ESA Gaia DR3 (with proper motion), 2MASS, AAVSO VSX, & NASA Exoplanet Archive |
| `lookup` | Instant recursive lookup by Gaia DR3 ID, OGLE/VSX name, `RSA J...`, `2MASS J...`, `(RA, Dec)`, or `#star_id` with optional `--html` interactive dossier (includes looping isolated star pixel timeline when stamps are archived) |
| `export-submission` | Guardrailed scientific report exporter for NASA ExoFOP / RNAAS (`--track exoplanet`) and AAVSO VSX (`--track variable`); enforces `>= 72h` baseline, `>= 3` distinct transits (or `>= 5σ` planetary microlensing anomaly), centroid stability, non-variable check, and STScI replay receipt before writing a submission bundle |
| `catalog-build` / `catalog-pack` | Build canonical `.rcc1`/`.json` star catalogs or migrate existing `catalog.json` archives to spatial `catalog.rcc1` |
| `db-pack` | Compact into `< 1 ms` seekable `catalog.rcc1` + snapshot-bound `timeseries.rcts1` + separate `RCI1` tiled native image DB |
| `validate` / `verify` | Structural SHA-256 verification and live STScI S3 deterministic replay (`--replay <k>`) |
| `merge` | Commutative, idempotent merge of verified shards with conflict quarantine |
| `status` | Human-readable or JSON archive inventory & digest report |

### Citizen-Science Batch Workflow, Sharing & Inventory Sync
| Command | Purpose |
|---|---|
| `sectors` | List canonical Roman survey sectors (`1054` Bulge & `1018` LMC) and filter `--open` targets against `inventory/community_inventory.json` |
| `batch plan\|run\|export` | End-to-end resumable multi-sector contributor workflow: discover open sectors, stream/extract with RAII cleanup, export & policy-verify PR batches (`batch run --raw-cache <DIR>` keeps the downloaded exposures for later runs) |
| `sync-inventory` | Fetch latest `inventory/community_inventory.json` from GitHub via ETag conditional GET |
| `export-shard` | Export a sanitized, privacy-stripped Contribution Shard (`--force` required to overwrite an existing shard) |
| `verify-contribution` | Zero-trust single-shard verifier (origin allowlist, size caps, profile check, offline reanalysis, STScI S3 replay; 100% replay on planet claims) |
| `verify-batch` | Fail-fast batched PR gate enforcing minimum sectors / open-sector fraction, minimum epochs/sector, untrusted receipt rejection, & S3 replay |
| `reanalyze-inventory` | Re-run offline planet/variability detection across all verified `RCE3` shards (`0` NASA bytes downloaded) and update `detectionVersion` |
| `cleanup` | Recursively sweep orphaned `_stream_tmp_*` / `tmp_ingest_*` / `tmp_verify_*` download staging remnants |
| `build-inventory` | Rebuild `inventory/community_inventory.json` from verified sector directories (transparently reporting any skipped shards) |

### Single-Frame ASDF & DeepZoom Mosaic Tools
| Command | Purpose |
|---|---|
| `inspect-asdf` / `count-asdf` | Inspect Roman `.asdf` headers/WCS or run 2-pass PSF-subtraction photometry with `(RA, Dec)` & AB mags |
| `compare-catalog` / `benchmark-official` / `completeness` | Benchmark single frames or entire `RCC1` directories against official STScI L4 `*_cat.parquet` catalogs & run artificial-star recovery |
| `count-tiles` / `scan-grid` / `benchmark` | High-speed SIMD DeepZoom JPEG mosaic star counting |

### Reusable Cloud Batch Pipeline (`cloud plan|run|gcp-*`)
Single-source-of-truth cloud orchestration using the exact same Rust binary (`Cargo.lock`), declarative work plans (`cloud_plan.json`), GCS binary caching by commit SHA, zero-SSH GCS progress telemetry, hard auto-shutdown safety caps, and automatic VM self-deletion on completion:

```bash
# 1. Build a resumable work plan with exact STScI S3 exposure lists & cost/time estimate
#    Presets: lmc-wfi04-proof | lmc-nov29-all18 | lmc-full-all18 | ngc6811 | m13 | gbtds | custom
./target/release/roman-star-analyzer cloud plan \
  --preset lmc-full-all18 --aperture psf --out out/lmc_full_plan.json

# Or any future Roman science drop via custom S3 prefix:
./target/release/roman-star-analyzer cloud plan \
  --preset custom --s3-prefix roman/public/<prog>/L2/ --filter F146 --region-id <name> --out out/custom_plan.json

# 2. Launch a zero-SSH us-east4 VM ($0 S3 ingress, auto-deletes when done; add --dry-run to preview)
./target/release/roman-star-analyzer cloud gcp-launch \
  --plan out/lmc_full_plan.json --project <gcp-project> --zone us-east4-a --machine-type n2-standard-32 --max-hours 6

# 3. Monitor live progress & fetch exported thin shards + cross-visit links (zero SSH)
./target/release/roman-star-analyzer cloud gcp-status --project <gcp-project> --run-id <run-id> --vm <vm-name>
./target/release/roman-star-analyzer cloud gcp-fetch  --project <gcp-project> --run-id <run-id> --out out/cloud_runs/<run-id>
```

See [docs/ARCHIVE_FORMAT.md](docs/ARCHIVE_FORMAT.md) for the binary specification (`RCE3`, `RCC1`, `RCTS1`, `RCI1`).

---

## Running the Test Suite

```bash
# Rust formatting, lints, and locked unit/integration tests
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

# Web Explorer syntax checks & Node.js test suite (zero npm deps)
node --check web/server.mjs web/public/app.js web/public/theater.js
node --test web/server.test.mjs
```

---

## Data Attribution & License

Public Nancy Grace Roman Space Telescope commissioning and science data products are hosted by the Mikulski Archive for Space Telescopes (MAST) at STScI (`s3://stpubdata/roman/public/`).

Released under the [MIT License](LICENSE).
