# Contributing to Roman Star Analyzer

Contributions are welcome in **two ways**:
1. **Citizen-Science Data Contributions:** Scan open NASA Roman Space Telescope sectors and submit verified `RCE3` shards via Pull Request.
2. **Code & Science Contributions:** Improve exoplanet transit/microlensing detrending, multi-band vetting, SIMD optimizations, and the WebGL2 Milky Way Explorer.

## Prerequisites

- **Rust** (stable toolchain, edition 2021+)
- **Node.js 18+** (for the WebGL2 Explorer and `node --test` suite — zero `npm install` needed)
- **`curl`** (used for STScI S3 streaming, VizieR/Gaia cross-matching, and ETag inventory sync)
- **`libturbojpeg`** (for DeepZoom JPEG mosaic decoding):
  - **macOS:** `brew install jpeg-turbo node`
  - **Ubuntu / Debian:** `sudo apt-get install -y libturbojpeg0-dev nodejs curl`
  - **Custom location:** set `TURBOJPEG_LIB_DIR=/path/to/lib`

---

## Path A: Contributing Verified Roman Sectors (Data PR)

Data PRs must ONLY add sanitized shard folders under `contributions/<sector_id>/<handle>/`. Never edit `inventory/community_inventory.json` or include `verification.json` — trusted post-merge CI mints receipts and updates the inventory automatically after zero-trust STScI S3 replay passes.

### Attribution Policy (First-Come-First-Served Pioneer + All Verified Contributors)

- **Permanent Pioneer Credit:** The first verified contributor to land a sector on `main` is permanently recorded as that sector's **Pioneer (first-to-scan)** using tamper-proof git history (`firstVerifiedAt`).
- **All Verified Contributors Preserved:** Deepening a sector with additional epochs or an uncapped catalog upgrades the active light curve without ever erasing earlier verified contributors — every verified contributor keeps their verified sector & epoch count in `contributorStats`.
- **First-Detector Discovery Attribution:** If a discovery was already present in an earlier verified scan of that sector, the original contributor retains `First detected by @pioneer` credit alongside `Deepened by @active`.
- **Avoiding Overlapping PRs:** Always run `sync-inventory` first, check [open Pull Requests](https://github.com/kkollsga/roman-star-analyzer/pulls) and [Issues](https://github.com/kkollsga/roman-star-analyzer/issues) for sectors already in flight, and drop a quick note in an Issue before launching a large batch. `batch plan` skips sectors that are in an open Pull Request automatically (`--ignore-open-prs` turns this off).
- **Claiming sectors:** `batch plan` offers to claim the sectors it picked by opening a **draft** Pull Request in your name (`--claim` does it without asking, e.g. in scripts). It needs the [GitHub CLI](https://cli.github.com), signed in with `gh auth login`. `batch plan` then skips those sectors for everyone else. When two people claim the same sector at once, the earlier Pull Request keeps it. Push your shards to the branch it names and mark the Pull Request ready; close it if you stop. A draft without activity expires after 7 days.

```bash
# 1. Sync inventory and list open sectors
./target/release/roman-star-analyzer sync-inventory
./target/release/roman-star-analyzer sectors --open --table

# 2. Plan & run a batch (min 5 distinct sectors or >=10% of open sectors, >=6 epochs/sector)
./target/release/roman-star-analyzer batch plan --count 5 --epochs 7 --out out/batch_plan.json
./target/release/roman-star-analyzer batch run --plan out/batch_plan.json --resume

# 3. Export sanitized shards & run local offline batch policy verification
./target/release/roman-star-analyzer batch export \
  --plan out/batch_plan.json \
  --contributor your_handle

# 4. Commit and open ONE batched Pull Request
git checkout -b share/your_handle-batch
git add contributions/
git commit -m "Contribute verified Roman sectors (your_handle)"
```

---

## Path B: Code & Algorithm Contributions

```bash
# Format check
cargo fmt --all -- --check

# Lint (CI denies all Clippy warnings)
cargo clippy --locked --all-targets -- -D warnings

# Run all Rust unit & integration tests (offline, zero network required)
cargo test --locked

# Syntax-check and test the Web Explorer (built-in Node test runner)
node --check web/server.mjs web/public/app.js web/public/theater.js
node --test web/server.test.mjs

# Build optimized native binary
RUSTFLAGS="-C target-cpu=native" cargo build --locked --release
```

## Design Guidelines

1. **Preserve offline re-analyzability:** Store calibrated raw observables cleanly in `src/archive.rs` (`RCE3` / `manifest.json`) so detection improvements (`DETECTION_ALGORITHM_VERSION`) can be replayed offline across the entire community fleet with `reanalyze-inventory` (0 NASA bytes re-downloaded).
2. **Respect canonical profile versioning:** Any change to per-epoch extraction physics or `CANONICAL_MAX_STARS` must bump `ExtractionProfile::algorithm_version` so incompatible shards are never silently mixed.
3. **Maintain parity on DeepZoom kernels:** Any optimization to `src/detect/` must preserve exact star counts, color counts, and checksums verified by `tests/parity.rs`.
4. **Keep tests self-contained:** Unit and integration tests (both Rust and Node.js) must run offline on synthetic or bundled data without requiring live network access or external `.asdf` downloads.
5. **Scientific honesty:** Never fabricate fallback counts or swallow reanalysis failures. Distinguish direct observables (e.g., transit depth $R_p/R_\star$, microlensing mass ratio $q$) from model-dependent estimates, and never promote unvetted signals, eclipsing binaries, or known Gaia/VSX variables to planet candidates.
