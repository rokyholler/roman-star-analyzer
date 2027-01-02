use clap::{Parser, Subcommand};
use roman_star_analyzer::archive::{merge_archives, ApertureChoice, ArchiveStar, RomanArchive};
use roman_star_analyzer::catalog::{
    encode_rcc1, pack_json_catalog_file, RccReader, RCC1_DEFAULT_BLOCK_STARS,
};
use roman_star_analyzer::config::Preset;
use roman_star_analyzer::detect::{detect_stars_linear, run_completeness_test, LinearDetectConfig};
use roman_star_analyzer::imgdb::pack_asdf_to_rci1;
use roman_star_analyzer::io::asdf::{inspect_asdf, load_science_image};
use roman_star_analyzer::io::parquet_cat::load_parquet_catalog;
use roman_star_analyzer::lookup::{lookup_object, render_dossier_html, LookupConfig};
use roman_star_analyzer::registry::{crossmatch_archive, write_registry_csv, CrossmatchConfig};
use roman_star_analyzer::stats::{write_linear_stars_csv, write_tiles_csv, LinearFrameSummary};
use roman_star_analyzer::timeseries::{
    build_canonical_catalog, ingest_l2_series, reanalyze_archive, verify_archive_with_replay,
    IngestConfig, ReanalyzeConfig,
};
use roman_star_analyzer::tsdb::pack_archive_to_rcts1;
use roman_star_analyzer::{run_kernel_benchmark, run_tile_mosaic, run_tile_mosaic_grid};
use serde::Serialize;
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "roman-star-analyzer",
    version,
    about = "High-performance star counting & photometric analysis for Roman Space Telescope mosaics and ASDF science frames"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Count & color-classify stars across a DeepZoom JPEG tile mosaic
    CountTiles {
        /// Directory containing DeepZoom tiles (sharded `r000/0_0.jpg` or flat `0_0.jpg`)
        #[arg(long)]
        dir: PathBuf,

        /// Sensitivity preset: conservative, balanced, or deep
        #[arg(long, default_value = "balanced")]
        sensitivity: String,

        /// Worker threads (defaults to all available CPU cores)
        #[arg(long)]
        threads: Option<usize>,

        /// Maximum number of tiles to process (0 = all)
        #[arg(long, default_value_t = 0)]
        limit: usize,

        /// Include luminosity histogram, 2D CMD grid, percentiles, and top-dense tiles in JSON
        #[arg(long, default_value_t = true)]
        analytics: bool,

        /// Optional path to write per-tile counts & color breakdown as CSV
        #[arg(long)]
        export_csv: Option<PathBuf>,

        /// Optional path to write the run summary as pretty JSON
        #[arg(long)]
        export_json: Option<PathBuf>,
    },

    /// Stream or export a visual macro-tile grid scan (with top brightest star coordinates per cell) at full native Rust speed
    ScanGrid {
        /// Directory containing DeepZoom tiles (sharded `r000/0_0.jpg` or flat `0_0.jpg`)
        #[arg(long)]
        dir: PathBuf,

        /// Sensitivity preset: conservative, balanced, or deep
        #[arg(long, default_value = "balanced")]
        sensitivity: String,

        /// Worker threads (defaults to all available CPU cores)
        #[arg(long)]
        threads: Option<usize>,

        /// Number of visual macro-tile columns across the panorama
        #[arg(long, default_value_t = 20)]
        grid_cols: usize,

        /// Number of visual macro-tile rows across the panorama
        #[arg(long, default_value_t = 22)]
        grid_rows: usize,

        /// Stream each completed macro-tile immediately as compact NDJSON to stdout
        #[arg(long, default_value_t = false)]
        stream: bool,

        /// Optional path to save the complete pre-saved macro-grid scan JSON
        #[arg(long)]
        export_json: Option<PathBuf>,
    },

    /// Benchmark pure star-detection compute throughput (pre-decoded in RAM) or E2E throughput
    Benchmark {
        /// Directory containing DeepZoom JPEG tiles
        #[arg(long)]
        dir: PathBuf,

        /// Mode: `kernel` (RAM-only compute) or `e2e` (I/O + JPEG decode + detect)
        #[arg(long, default_value = "kernel")]
        mode: String,

        /// Sensitivity preset: conservative, balanced, or deep
        #[arg(long, default_value = "balanced")]
        sensitivity: String,

        /// Worker threads (defaults to all available CPU cores)
        #[arg(long)]
        threads: Option<usize>,

        /// Number of unique tiles to load (0 = all)
        #[arg(long, default_value_t = 2000)]
        limit: usize,

        /// Repeats per tile in `kernel` mode
        #[arg(long, default_value_t = 4)]
        repeats: usize,
    },

    /// Inspect metadata, WCS, filter, and binary blocks of a Roman Space Telescope ASDF science file
    InspectAsdf {
        /// Path to a Roman `.asdf` file (L2 calibrated detector or L3 sky-cell coadd)
        path: PathBuf,
    },

    /// Run linear float32 PSF-photometry & iterative deblending on a Roman L2/L3 ASDF science frame
    CountAsdf {
        /// Path to a Roman `.asdf` file
        path: PathBuf,

        /// Detection threshold in per-pixel matched-filter sigma
        #[arg(long, default_value_t = 5.0)]
        k_sigma: f32,

        /// Number of PSF-subtraction deblending passes (1 = single pass, 2 = subtract & re-detect)
        #[arg(long, default_value_t = 2)]
        deblend_passes: usize,

        /// Optional CSV path to export the full detected star catalog (x, y, RA, Dec, AB mag, SNR, morphology)
        #[arg(long)]
        export_csv: Option<PathBuf>,

        /// Optional `RCC1` spatially indexed binary catalog path to export all detected stars (~38 B/star)
        #[arg(long)]
        export_rcc1: Option<PathBuf>,
    },

    /// Cross-match our linear ASDF PSF-photometry detector against an official STScI L4 `_cat.parquet` catalog
    CompareCatalog {
        /// Path to the Roman `.asdf` science image
        #[arg(long)]
        asdf: PathBuf,

        /// Path to the matching official STScI L4 `_cat.parquet` catalog
        #[arg(long)]
        catalog: PathBuf,

        /// Detection threshold in matched-filter sigma
        #[arg(long, default_value_t = 5.0)]
        k_sigma: f32,

        /// Number of PSF-subtraction deblending passes
        #[arg(long, default_value_t = 2)]
        deblend_passes: usize,

        /// Cross-match radius in pixels
        #[arg(long, default_value_t = 2.0)]
        match_radius: f64,
    },

    /// Batch-benchmark a directory of `RCC1` catalogs against official STScI L4 `*_cat.parquet` catalogs
    /// across all CPU cores (computes exact recall, precision, F1, astrometric mas offset, and size ratio)
    BenchmarkOfficial {
        /// Directory containing our `.rcc1` binary catalogs
        #[arg(long)]
        rcc1_dir: PathBuf,

        /// Directory containing matching official STScI L4 `*_cat.parquet` catalogs
        #[arg(long)]
        official_dir: PathBuf,

        /// Primary cross-match radius in pixels (default: 2.0 px = 0.22")
        #[arg(long, default_value_t = 2.0)]
        match_radius: f64,

        /// Optional JSON file path to save the complete per-tile + aggregate benchmark report
        #[arg(long)]
        export_json: Option<PathBuf>,
    },

    /// Run an artificial-star completeness & photometric accuracy test on a Roman ASDF science frame
    Completeness {
        /// Path to the Roman `.asdf` science image
        path: PathBuf,

        /// Detection threshold in matched-filter sigma
        #[arg(long, default_value_t = 5.0)]
        k_sigma: f32,

        /// Number of PSF-subtraction deblending passes
        #[arg(long, default_value_t = 2)]
        deblend_passes: usize,

        /// Artificial stars injected per magnitude bin
        #[arg(long, default_value_t = 250)]
        stars_per_bin: usize,
    },

    /// Build a canonical, SHA-256-fingerprinted catalog (`.rcc1` binary or `.json`) from a reference L2 `.asdf` frame
    /// so independent contributors can extract mergeable disjoint epoch slices
    CatalogBuild {
        /// Reference Roman L2 `.asdf` URL or local path
        source: String,

        /// Output path for the canonical catalog (`.rcc1` for spatial binary, `.json` for legacy JSON)
        #[arg(long)]
        out: PathBuf,

        /// Maximum number of stars to include in the canonical catalog (0 = uncapped, all detected stars)
        #[arg(long, default_value_t = 0)]
        max_stars: usize,
    },

    /// Pack a `catalog.json` (either inside an existing archive or a standalone file) into
    /// a spatially indexed, byte-transposed LZ4 binary `catalog.rcc1` (~10-14x smaller, <1 ms cone search)
    CatalogPack {
        /// Existing archive directory containing `catalog.json` to migrate in-place to `catalog.rcc1`
        #[arg(long)]
        archive: Option<PathBuf>,

        /// Standalone `catalog.json` file to pack (used with `--out`)
        #[arg(long)]
        input: Option<PathBuf>,

        /// Output `.rcc1` path (used with `--input`)
        #[arg(long)]
        out: Option<PathBuf>,

        /// Keep the original `catalog.json` alongside `catalog.rcc1` when migrating an archive
        #[arg(long, default_value_t = false)]
        keep_json: bool,
    },

    /// Compact an archive into the lookup-optimized two-database layout:
    /// 1) `catalog.rcc1` + star-major delta-vs-base `timeseries.rcts1` (<1 ms single-star seek), and
    /// 2) optional separate `RCI1` tiled native `0.11"/px` image database for Original | Extracted | Residual views
    DbPack {
        /// Archive directory to compact
        #[arg(long)]
        archive: PathBuf,

        /// Separate directory for the `RCI1` tiled high-res image database (defaults to `<archive>/../roman_images`)
        #[arg(long)]
        image_db: Option<PathBuf>,

        /// Also pack the reference raw Roman `.asdf` frame into `<image_db>/<master_obs_id>.rci1`
        #[arg(long, default_value_t = false)]
        with_image: bool,

        /// Pack streaming star-major `timeseries.rcts2` (PSF + DIA + exact precision, no 0.6% error floor)
        #[arg(long, default_value_t = false)]
        rcts2: bool,
    },

    /// Incrementally stream Roman L2 `.asdf` exposures into a calibrated v4 condensed archive
    /// (`manifest.json` + SHA-256 `RCE3` LZ4 shards), skipping already-processed obs IDs
    IngestL2 {
        /// Condensed archive directory (also accepts `--out`)
        #[arg(long, alias = "out")]
        archive: PathBuf,

        /// Optional path to an official canonical `catalog.json` (enables cross-contributor merging)
        #[arg(long)]
        catalog: Option<PathBuf>,

        /// Maximum number of stars tracked if initializing a new master catalog
        /// (`0` = uncapped SNR-thresholded extraction, default; pass `10000` to match legacy 10k shards)
        #[arg(long, default_value_t = roman_star_analyzer::archive::UNCAPPED_MAX_STARS)]
        max_stars: usize,

        /// Photometry mode for initial analysis (`r25` recommended default, or `r15`, `r35`, `psf`, `dia`)
        #[arg(long, default_value = "r25")]
        aperture: String,

        /// Maximum number of top variable/transit/lens Proof Packets to save (0 = uncapped, retain all eligible discoveries)
        #[arg(long, default_value_t = roman_star_analyzer::timeseries::UNCAPPED_TOP_CANDIDATES)]
        top_candidates: usize,

        /// Archive `15x15` float16 postage-stamp cubes for every star (~1.7-4.2 MB/epoch)
        #[arg(long, default_value_t = false)]
        stamps: bool,

        /// Keep downloaded raw `.asdf` files in `<archive>/raw/` instead of discarding
        #[arg(long, default_value_t = false)]
        keep_raw: bool,

        /// Disable NASA's `roman.dumo` ramp-jump compensation plane (default: enabled for ramp-jump-free flux)
        #[arg(long, default_value_t = false)]
        no_dumo: bool,

        /// Compatibility flag (no-op; `roman.dumo` is enabled by default unless `--no-dumo` is passed)
        #[arg(long, default_value_t = false, hide = true)]
        dumo: bool,

        /// Spool aligned frames to bounded RAII scratch tiles to attach local advisory forced
        /// photometry across ALL epochs (including non-detections) to `analysis/new_sources.json`
        #[arg(long, default_value_t = false)]
        forced_new_sources: bool,

        /// Skip running offline analysis after ingestion (useful for shard-extraction workers)
        #[arg(long, default_value_t = false)]
        no_analyze: bool,

        /// List of S3 URLs or local `.asdf` paths to ingest (duplicates already in manifest are skipped)
        #[arg(required = true)]
        sources: Vec<String>,
    },

    /// Multi-detector Roman field ingestion: automatically groups L2 `.asdf` exposures across all 18 WFI
    /// detectors (`wfi01`..`wfi18`), extracts uncapped star catalogs with PSF + DIA photometry, and tracks field completeness
    IngestField {
        /// Output parent directory where per-detector archives (`<out>/wfi01`..`wfi18`) will be created/updated
        #[arg(long, alias = "out")]
        dir: PathBuf,

        /// Maximum stars per detector (0 = uncapped, extract all detected stars on each WFI chip)
        #[arg(long, default_value_t = 0)]
        max_stars: usize,

        /// Photometry mode (`r25` recommended default, or `r15`, `r35`, `psf`, `dia`)
        #[arg(long, default_value = "r25")]
        aperture: String,

        /// Disable NASA's `roman.dumo` ramp-jump compensation plane (default: enabled)
        #[arg(long, default_value_t = false)]
        no_dumo: bool,

        /// Compatibility flag (no-op; `roman.dumo` is enabled by default unless `--no-dumo` is passed)
        #[arg(long, default_value_t = false, hide = true)]
        dumo: bool,

        /// List of multi-detector Roman L2 `.asdf` S3 URLs or local paths (auto-grouped by `_wfiNN_`)
        #[arg(required = true)]
        sources: Vec<String>,
    },

    /// Inspect a condensed Roman L2 archive: list every processed exposure, digests, and compression
    Status {
        /// Path to a condensed archive directory created by `ingest-l2`
        #[arg(long)]
        archive: PathBuf,

        /// Print a compact human-readable table instead of JSON
        #[arg(long, default_value_t = false)]
        table: bool,
    },

    /// Structurally and cryptographically validate an untrusted condensed archive (zero network)
    Validate {
        /// Path to a condensed archive directory
        #[arg(long)]
        archive: PathBuf,
    },

    /// Authenticate a contributed archive via structural validation + independent STScI S3 replay
    Verify {
        /// Path to a condensed archive directory
        #[arg(long)]
        archive: PathBuf,

        /// Number of deterministically challenged exposures to re-download and replay from STScI S3
        #[arg(long, default_value_t = 1)]
        replay: usize,

        /// Write a snapshot-bound `verification.json` receipt into the archive after live replay passes
        #[arg(long, default_value_t = false)]
        write_receipt: bool,
    },

    /// Deterministically merge multiple verified v2 archive shards sharing a canonical catalog
    Merge {
        /// Target merged archive directory
        #[arg(long)]
        into: PathBuf,

        /// Source archive shard directories to merge
        #[arg(required = true)]
        sources: Vec<PathBuf>,
    },

    /// Re-run zeropointing, variability vetting, weighted BLS transit & blended Paczyński fitting,
    /// and Proof Packet generation completely offline from a condensed archive (zero S3 fetches)
    Reanalyze {
        /// Path to a condensed archive directory created by `ingest-l2`
        #[arg(long)]
        archive: PathBuf,

        /// Photometry mode to analyze (`r25` recommended default, or `r15`, `r35`, `psf`, `dia`)
        #[arg(long, default_value = "r25")]
        aperture: String,

        /// Maximum number of top variable/transit/lens Proof Packets to save (0 = uncapped, retain all eligible discoveries)
        #[arg(long, default_value_t = roman_star_analyzer::timeseries::UNCAPPED_TOP_CANDIDATES)]
        top_candidates: usize,

        /// Minimum reduced chi-squared variability threshold
        #[arg(long, default_value_t = 4.0)]
        min_chi2: f32,

        /// Systematic photometric noise floor in percent (default: 0.6%)
        #[arg(long, default_value_t = 0.6)]
        sys_floor_pct: f32,

        /// Export flat `analysis/lightcurves.csv` (opt-in to avoid large CSV writes on big archives)
        #[arg(long, default_value_t = false)]
        export_csv: bool,

        /// Enable Phase 2 spatial zeropoint + sub-pixel decorrelation + 2-mode constrained SysRem
        #[arg(long, default_value_t = false)]
        detrend: bool,
    },

    /// Cross-match Proof Packet candidates against ESA Gaia DR3 TAP and AAVSO VSX (via VizieR)
    /// to generate a citable, shareable `analysis/candidate_registry.json`
    Crossmatch {
        /// Path to a condensed archive directory containing `analysis/proof_packets.json`
        #[arg(long)]
        archive: PathBuf,

        /// Search cone radius in arcseconds for Gaia DR3 matching (default: 2.0")
        #[arg(long, default_value_t = 2.0)]
        radius_arcsec: f64,

        /// Maximum number of top Proof Packet candidates to cross-match
        #[arg(long, default_value_t = 25)]
        limit: usize,

        /// Skip querying ESA Gaia DR3 TAP
        #[arg(long, default_value_t = false)]
        skip_gaia: bool,

        /// Skip querying AAVSO VSX via VizieR
        #[arg(long, default_value_t = false)]
        skip_vsx: bool,

        /// Skip querying 2MASS IR (`II/246/out`) for optical dropouts
        #[arg(long, default_value_t = false)]
        skip_2mass: bool,

        /// Skip querying NASA Exoplanet Archive (`pscomppars`) for confirmed exoplanet re-detections
        #[arg(long, default_value_t = false)]
        skip_exoplanets: bool,

        /// Print a compact human-readable table instead of JSON
        #[arg(long, default_value_t = false)]
        table: bool,

        /// Optional path to also export the candidate registry as a flat CSV
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },

    /// Look up any star by official ID (Gaia DR3, OGLE/VSX, 2MASS), candidate ID (`RSA J...`),
    /// coordinates (`RA Dec` or J2000), or local `#star_id`, extracting all archived light curves,
    /// 3D coordinates, and an optional standalone interactive HTML dossier
    Lookup {
        /// Archive directory or parent folder containing multiple sector archives
        #[arg(long, required = true)]
        archives: Vec<PathBuf>,

        /// Query string: Gaia DR3 ID, OGLE/VSX name, `RSA J...`, `2MASS J...`, `RA Dec`, or `#star_id`
        query: String,

        /// Cone-search radius in arcseconds (default: 2.0")
        #[arg(long, default_value_t = 2.0)]
        radius_arcsec: f64,

        /// Photometry mode for planet/variability analysis (`r15`, `r25`, `r35`, `psf`, or `dia`)
        #[arg(long, default_value = "r25")]
        aperture: String,

        /// Strict offline mode (disable live external ID resolution)
        #[arg(long, default_value_t = false)]
        offline: bool,

        /// Enrich the matched star with live Gaia DR3 / 2MASS / VSX metadata if not in local registry
        #[arg(long, default_value_t = false)]
        enrich: bool,

        /// Skip fetching live multi-survey RGB sky cutouts (CDS HiPS2FITS) when generating `--html`
        #[arg(long, default_value_t = false)]
        no_cutouts: bool,

        /// Extract razor-sharp native `0.11"/px` Roman cutout directly from the archive's raw L2 `.asdf` frame
        #[arg(long, default_value_t = false)]
        roman_cutout: bool,

        /// Synthesize a true 3-filter native `0.11"/px` Roman RGB composite from 3 raw `.asdf` frames (`BLUE GREEN RED` paths or S3 URLs)
        #[arg(long, num_args = 3, value_names = ["BLUE_ASDF", "GREEN_ASDF", "RED_ASDF"])]
        roman_rgb: Option<Vec<String>>,

        /// Separate `RCI1` tiled image database directory (auto-checks `<archive>/../roman_images` too)
        #[arg(long)]
        image_db: Option<PathBuf>,

        /// Optional path to write a standalone interactive HTML dossier
        #[arg(long)]
        html: Option<PathBuf>,

        /// Optional path to write the complete dossier JSON
        #[arg(long)]
        export_json: Option<PathBuf>,
    },

    /// Export a strictly sanitized, privacy-stripped Contribution Shard for optional GitHub PR sharing
    ExportShard {
        /// Verified local calibrated RCE3 archive directory to share
        #[arg(long)]
        archive: PathBuf,

        /// Output directory for the sanitized contribution shard (e.g. `contributions/<sector>/<handle>`)
        #[arg(long)]
        out: PathBuf,

        /// Public contributor handle (1-24 ASCII letters, digits, `_`, or `-`)
        #[arg(long, default_value = "anonymous")]
        contributor: String,

        /// Sector identifier (defaults to archive directory name)
        #[arg(long)]
        sector_id: Option<String>,

        /// Region identifier (inferred from sector ID when omitted: `lmc` for `lmc_*`, else `milky-way-heart`)
        #[arg(long)]
        region_id: Option<String>,

        /// Optional Milky Way grid X coordinate (0-19)
        #[arg(long)]
        tile_gx: Option<u32>,

        /// Optional Milky Way grid Y coordinate (0-21)
        #[arg(long)]
        tile_gy: Option<u32>,

        /// Allow overwriting an existing exported shard directory
        #[arg(long, default_value_t = false)]
        force: bool,

        /// Export a thin shard (manifest + contribution.json + sanitized analysis/* only, skipping
        /// binary epochs/ and catalog.rcc1; used for uncapped cloud and archival runs)
        #[arg(long, default_value_t = false)]
        thin: bool,
    },

    /// Zero-trust verifier for untrusted community contribution shards (used in GitHub Actions CI).
    /// Enforces STScI S3 allowlist, size bounds, canonical profile digest, and deterministic S3 replay
    /// (automatically forcing 100% full-epoch replay if any planet candidate is claimed!).
    VerifyContribution {
        /// Contribution shard directory to verify
        #[arg(long)]
        shard: PathBuf,

        /// Number of deterministically challenged epochs to replay from NASA STScI S3 (default: 1; planet claims force 100%!)
        #[arg(long, default_value_t = 1)]
        replay: usize,

        /// Write a snapshot-bound `verification.json` receipt into the shard after live S3 replay passes
        #[arg(long, default_value_t = false)]
        write_receipt: bool,
    },

    /// Verify a full batched community PR (enforces minimum sector count / open-sector fraction,
    /// minimum aligned exposures per sector, untrusted receipt rejection, and STScI S3 replay)
    VerifyBatch {
        /// One or more contribution shard directories included in the PR batch
        #[arg(long, required = true)]
        shards: Vec<PathBuf>,

        /// Number of deterministically challenged epochs to replay per shard from STScI S3 (planet claims force 100%)
        #[arg(long, default_value_t = 1)]
        replay: usize,

        /// Minimum distinct sectors required per PR batch (default: 5)
        #[arg(long, default_value_t = roman_star_analyzer::share::DEFAULT_MIN_BATCH_SECTORS)]
        min_sectors: usize,

        /// Minimum fraction of currently open sectors required (effective min = min(min_sectors, ceil(open * frac)))
        #[arg(long, default_value_t = roman_star_analyzer::share::DEFAULT_MIN_OPEN_FRACTION)]
        min_open_fraction: f64,

        /// Number of currently open/unscanned sectors in the active survey target (optional)
        #[arg(long)]
        open_sectors: Option<usize>,

        /// Minimum aligned Roman exposures required per contributed sector (default: 6)
        #[arg(long, default_value_t = roman_star_analyzer::share::DEFAULT_MIN_EPOCHS_PER_SECTOR)]
        min_epochs: usize,

        /// Allow pre-existing `verification.json` inside shards (default: false on untrusted PRs)
        #[arg(long, default_value_t = false)]
        allow_receipts: bool,
    },

    /// Re-run offline planet/variability detection across all verified RCE3 archives (0 NASA bytes
    /// downloaded!), clean up scratch temp files, and rebuild `inventory/community_inventory.json`
    /// stamped with the current `DETECTION_ALGORITHM_VERSION`
    ReanalyzeInventory {
        /// One or more root folders to scan for verified archives (`contributions/`, `out/v3_sectors/`, etc.)
        #[arg(long, required = true)]
        roots: Vec<PathBuf>,

        /// Output path for `community_inventory.json`
        #[arg(long, default_value = "inventory/community_inventory.json")]
        out: PathBuf,
    },

    /// Sweep orphaned `_stream_tmp_*` / `tmp_ingest_*` / `tmp_verify_*` staging directories and
    /// stray raw download fragments from one or more archive roots
    Cleanup {
        /// One or more archive directories or parent folders to sweep
        #[arg(long, required = true)]
        roots: Vec<PathBuf>,
    },

    /// Build canonical `inventory/community_inventory.json` from verified archives and contributions
    BuildInventory {
        /// One or more root folders to scan for verified archives (`contributions/`, `out/v3_sectors/`, etc.)
        #[arg(long, required = true)]
        roots: Vec<PathBuf>,

        /// Output path for `community_inventory.json`
        #[arg(long, default_value = "inventory/community_inventory.json")]
        out: PathBuf,
    },

    /// Automatically sync local community inventory from GitHub using ETag conditional GET
    SyncInventory {
        /// HTTPS URL of `community_inventory.json`
        #[arg(long, default_value = roman_star_analyzer::share::DEFAULT_COMMUNITY_INVENTORY_URL)]
        url: String,

        /// Local cached path to update (defaults to gitignored runtime cache under `out/`)
        #[arg(long, default_value = "out/community_inventory_cache.json")]
        out: PathBuf,
    },

    /// List canonical Roman public survey sectors and show which are verified vs. open to scan
    Sectors {
        /// Path to community inventory JSON (defaults to the newer of `out/community_inventory_cache.json` and `inventory/community_inventory.json`)
        #[arg(long)]
        inventory: Option<PathBuf>,

        /// Show only open (unstarted, 0-epoch) sectors ready for first-pass scanning
        #[arg(long, default_value_t = false)]
        open: bool,

        /// Show all incomplete sectors (both unstarted 0-epoch and partial sectors with remaining exposures)
        #[arg(long, default_value_t = false)]
        incomplete: bool,

        /// Show priority follow-up sectors (P1 active candidates, P2 unexplained dimming, P3 ruled-out review)
        #[arg(long, default_value_t = false)]
        priority: bool,

        /// Filter `--priority` to a specific max tier: 1 (active candidates), 2 (+ unexplained), or 3 (+ ruled-out review)
        #[arg(long)]
        priority_level: Option<u8>,

        /// Optional NASA Roman program filter (`1054` for Galactic Bulge, `1018` for LMC)
        #[arg(long)]
        program: Option<String>,

        /// Print a compact human-readable table instead of JSON
        #[arg(long, default_value_t = false)]
        table: bool,
    },

    /// Citizen-science batch workflow: plan, run (resumable), and export multi-sector PR batches
    Batch {
        #[command(subcommand)]
        action: BatchAction,
    },

    /// Guardrailed scientific submission exporter for NASA ExoFOP / RNAAS / AAVSO VSX.
    /// Evaluates strict baseline, repeating-transit / caustic-anomaly, centroid, variable-star,
    /// and STScI replay provenance guardrails, refusing export if any check fails.
    ExportSubmission {
        /// Archive directory or parent folder (recursively discovers `contributions/<sector>/<handle>/`)
        #[arg(long, required = true)]
        archives: Vec<PathBuf>,

        /// Target query: Gaia DR3 ID, candidate ID (`RSA J...`), `RA Dec`, or `#star_id`
        query: String,

        /// Submission track: `exoplanet` (NASA ExoFOP/RNAAS, default) or `variable` (AAVSO VSX)
        #[arg(long, default_value = "exoplanet")]
        track: String,

        /// Photometry mode (`r25` recommended default, or `r15`, `r35`, `psf`, `dia`)
        #[arg(long, default_value = "r25")]
        aperture: String,

        /// Output directory for the submission bundle (`submission_packet.json`, `light_curve.csv`, `REPORT.md`, `dossier.html`). Omit to run a dry-run guardrail audit only.
        #[arg(long)]
        out: Option<PathBuf>,

        /// Enrich with live Gaia DR3 / 2MASS / VSX cross-matches before evaluating guardrails (default: strict offline)
        #[arg(long, default_value_t = false)]
        enrich: bool,

        /// Allow exporting from archives without a snapshot-bound `verification.json` receipt (for local dry-runs only)
        #[arg(long, default_value_t = false)]
        allow_unverified: bool,

        /// Allow overwriting an existing submission bundle directory (refuses directories with unrelated files)
        #[arg(long, default_value_t = false)]
        force: bool,
    },

    /// Pack a verified shard's binary catalog & epochs into a GitHub Release `RCAB1` bundle (`*.rcab.gz`)
    /// and optionally strip the offloaded binaries from Git while writing `blob_ref.json`.
    PackReleaseBlob {
        /// Path to the verified contribution shard directory (e.g. `contributions/gbtds_f1_wfi03/kkollsga`)
        #[arg(long)]
        shard: PathBuf,

        /// Output directory where `<sector>__<handle>__<snap12>.rcab.gz` will be written
        #[arg(long, default_value = "out/release_blobs")]
        out_dir: PathBuf,

        /// GitHub Release tag hosting binary archive assets
        #[arg(long, default_value = roman_star_analyzer::blob::DEFAULT_RELEASE_TAG)]
        tag: String,

        /// Write `blob_ref.json` into `--shard` and remove the offloaded binary `catalog.rcc1`/`epochs/` from disk
        #[arg(long, default_value_t = false)]
        strip: bool,
    },

    /// Download and SHA-256-verify a thin shard's binary archive from GitHub Releases into a local gitignored cache
    Hydrate {
        /// Path to a thin contribution shard directory containing `blob_ref.json`
        #[arg(long)]
        shard: PathBuf,

        /// Local gitignored cache directory (default: `out/blob_cache`)
        #[arg(long, default_value = "out/blob_cache")]
        cache_dir: PathBuf,
    },

    /// Backfill missing per-epoch isolated 15x15 Roman pixel stamps (`analysis/candidate_stamps.json`)
    /// for all proof_packets stars (+ optional candidate buffer) without changing archive digests or attribution
    BackfillStamps {
        /// Path to a contribution shard or local archive directory
        #[arg(long)]
        archive: PathBuf,

        /// Local gitignored cache directory for hydrating thin shards (default: `out/blob_cache`)
        #[arg(long, default_value = "out/blob_cache")]
        cache_dir: PathBuf,

        /// Extra top qualifying variable candidates from `all_candidates.json` to also stamp (default: 0)
        #[arg(long, default_value_t = 0)]
        buffer: usize,

        /// Maximum evenly-spaced epochs to stamp per chip (0 = all accepted epochs; always includes
        /// exact event min/max frames on planet/lens, flare, and outburst discoveries)
        #[arg(long, default_value_t = 0)]
        max_epochs: usize,

        /// Write gzipped `candidate_stamps.json.gz` (automatic when `proof_packets.json.gz` exists)
        #[arg(long, default_value_t = false)]
        gzip: bool,
    },

    /// Extract zoomed real Roman F146 base star maps + cycling native-resolution asteroid pixel
    /// patches (`analysis/mover_movies.json`) for moving Solar System objects in `movers.json`
    BackfillMoverMovies {
        /// Path to a contribution shard or local archive directory
        #[arg(long)]
        archive: PathBuf,
    },

    /// Extract a sub-pixel-aligned, native-resolution (`0.11"/px`) multi-timestamp cutout cube
    /// + optional multi-band Lupton IR RGB composite centered on a sky target (e.g. Sagittarius A*)
    ExtractTarget {
        /// Display name of the sky target (e.g. "Sagittarius A*")
        #[arg(long)]
        name: String,

        /// Short astronomical subtitle
        #[arg(long, default_value = "Galactic Center Supermassive Black Hole")]
        subtitle: String,

        /// Target ICRS Right Ascension in degrees (e.g. 266.416837 for Sgr A*)
        #[arg(long, allow_hyphen_values = true)]
        ra: f64,

        /// Target ICRS Declination in degrees (e.g. -29.007811 for Sgr A*)
        #[arg(long, allow_hyphen_values = true)]
        dec: f64,

        /// Native output cutout size in pixels at 0.11"/px (default: 512 = 56.3" FOV)
        #[arg(long, default_value_t = 512)]
        size: usize,

        /// JSON file with `{"primary": [...], "red": [...], "blue": [...]}` ASDF URLs/paths
        #[arg(long)]
        sources_json: PathBuf,

        /// Output directory for high-resolution PNG frames, RGB composite, and `target_timelapse.json`
        #[arg(long)]
        out: PathBuf,

        /// Scratch cache directory for downloading raw `.asdf` files
        #[arg(long, default_value = "out/target_asdf_cache")]
        cache_dir: PathBuf,

        /// Delete each downloaded raw `.asdf` immediately after extracting its native cutout
        #[arg(long, default_value_t = false)]
        cleanup_downloads: bool,
    },

    /// Scan full 4088x4088 Roman exposures for real moving Solar System objects (asteroids, Trojans, KBOs)
    FindMoving {
        /// JSON file containing an array of ASDF URLs or local paths (one per visit)
        #[arg(long)]
        sources_json: PathBuf,

        /// Scratch cache directory for downloading raw `.asdf` files
        #[arg(long, default_value = "out/moving_asdf_cache")]
        cache_dir: PathBuf,

        /// Minimum distinct visits required to confirm a linear moving track (default: 5)
        #[arg(long, default_value_t = 5)]
        min_frames: usize,

        /// Minimum angular speed in pixels/hour (default: 4.0 px/h = 0.44"/h)
        #[arg(long, default_value_t = 4.0)]
        min_speed_px_hr: f64,

        /// Maximum angular speed in pixels/hour (default: 550.0 px/h = 60.5"/h)
        #[arg(long, default_value_t = 550.0)]
        max_speed_px_hr: f64,

        /// Optional output JSON file for the detected moving-object tracks
        #[arg(long)]
        out_json: Option<PathBuf>,

        /// Optional output MPC ADES PSV file (Roman observatory code 289) for tracks with >= 5 detections
        #[arg(long)]
        ades_out: Option<PathBuf>,
    },

    /// Run a calibrated synthetic injection-recovery benchmark for shallow transits & finite-source microlensing
    BenchmarkRecovery {
        /// Number of synthetic trials per grid cell (default: 8)
        #[arg(long, default_value_t = 8)]
        trials: usize,

        /// Deterministic PRNG seed
        #[arg(long, default_value_t = 42)]
        seed: u64,
    },

    /// Run an end-to-end, read-only real-cadence injection-recovery & empirical null-control
    /// benchmark directly on an archived Roman RCE3 sector (zero rescan)
    BenchmarkArchive {
        /// Path to an existing Roman archive directory (or thin shard hydrated automatically)
        #[arg(long)]
        archive: PathBuf,

        /// Photometry aperture (r15, r25, r35, psf, dia)
        #[arg(long, default_value = "r25")]
        aperture: String,

        /// Number of real-cadence injection trials per class (default: 12)
        #[arg(long, default_value_t = 12)]
        trials: usize,

        /// Deterministic PRNG seed
        #[arg(long, default_value_t = 2026)]
        seed: u64,

        /// Optional output JSON file path
        #[arg(long)]
        out_json: Option<PathBuf>,
    },

    /// Link constant-velocity Solar System movers offline directly from archived `transients/*.rctd1.lz4`
    LinkMovers {
        /// Archive directory containing `manifest.json` and `transients/*.rctd1.lz4`
        #[arg(long)]
        archive: PathBuf,

        /// Minimum distinct exposures required to confirm a track (default: 5)
        #[arg(long, default_value_t = 5)]
        min_frames: usize,

        /// Minimum angular speed in px/hr (default: 0.5 px/hr)
        #[arg(long, default_value_t = 0.5)]
        min_speed_px_hr: f64,

        /// Maximum angular speed in px/hr (default: 1600.0 px/hr)
        #[arg(long, default_value_t = 1600.0)]
        max_speed_px_hr: f64,

        /// Write `analysis/movers.json` and `analysis/movers.ades.psv` inside the archive
        #[arg(long, default_value_t = true)]
        write_outputs: bool,

        /// Query NASA JPL Small-Body Identification (`sb_ident.api`, verified geocentric ICRF `xobs`) for each track
        #[arg(long, default_value_t = false)]
        enrich_jpl: bool,
    },

    /// Detect stationary new-source explosions, novae, and extragalactic transients offline from `RCTD1`
    FindTransients {
        /// Archive directory containing `manifest.json` and `transients/*.rctd1.lz4`
        #[arg(long)]
        archive: PathBuf,

        /// Minimum consecutive/multi-epoch detections at the same stationary position (default: 3)
        #[arg(long, default_value_t = 3)]
        min_detections: usize,

        /// Write `analysis/new_sources.json` inside the archive
        #[arg(long, default_value_t = true)]
        write_outputs: bool,
    },

    /// Cross-match two or more visit archives on the sky across any Roman filters (`F087..F213`)
    /// to find multi-week supernovae, novae, and multi-band brightness jumps
    LinkVisits {
        /// Earlier baseline visit archive directory
        #[arg(long)]
        archive_a: PathBuf,

        /// Later visit archive directory
        #[arg(long)]
        archive_b: PathBuf,

        /// Additional visit archive directories for N-visit multi-band linking (`--extra-archive <dir>`)
        #[arg(long = "extra-archive")]
        extra_archives: Vec<PathBuf>,

        /// Optional JSON output path (e.g. `out/sky_links/lmc_crossvisit.json`)
        #[arg(long)]
        out_json: Option<PathBuf>,
    },

    /// Reusable, single-source-of-truth cloud work-plan & zero-SSH GCP orchestration
    Cloud {
        #[command(subcommand)]
        action: CloudAction,
    },

    /// Inspect or validate a structured telescope/instrument profile JSON (`instruments/*.json`)
    Instrument {
        /// Optional path to a custom instrument JSON file (defaults to embedded `instruments/roman-wfi.json`)
        #[arg(long)]
        file: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CloudAction {
    /// Build a declarative, resumable cloud work plan (`cloud_plan.json`) with exact S3 URLs & cost estimates
    Plan {
        /// Preset (`lmc-wfi04-proof`, `lmc-nov29-all18`, `lmc-full-all18`, `ngc6811`, `m13`, `gbtds`, `custom`)
        #[arg(long, default_value = "lmc-full-all18")]
        preset: String,

        /// Optional explicit plan identifier
        #[arg(long)]
        plan_id: Option<String>,

        /// Public contributor handle stamped into exported shards
        #[arg(long, default_value = "kkollsga")]
        contributor: String,

        /// Photometry mode (`psf` recommended for crowded LMC/Bulge fields, or `r25`, `r15`, `r35`, `dia`)
        #[arg(long, default_value = "psf")]
        aperture: String,

        /// Maximum stars per detector (`0` = uncapped SNR-thresholded extraction, default)
        #[arg(long, default_value_t = 0)]
        max_stars: usize,

        /// Disable NASA's `roman.dumo` ramp-jump compensation plane (default: enabled)
        #[arg(long, default_value_t = false)]
        no_dumo: bool,

        /// Maximum Proof Packets per detector (`0` = uncapped, retain all eligible discoveries)
        #[arg(long, default_value_t = 0)]
        top_candidates: usize,

        /// Exposures per resumable `ingest-l2` chunk (default: 32)
        #[arg(long, default_value_t = roman_star_analyzer::cloud::DEFAULT_CHUNK_SIZE)]
        chunk_size: usize,

        /// Maximum exposures per target (`0` = ALL available on STScI S3, default)
        #[arg(long, default_value_t = 0)]
        max_epochs: usize,

        /// Optional detector subset (repeatable or comma-separated, e.g. `--detectors wfi04,wfi05`)
        #[arg(long)]
        detectors: Vec<String>,

        /// Disable automatic cross-visit linking (`link-visits`) across paired visits
        #[arg(long, default_value_t = false)]
        no_link_visits: bool,

        /// Disable SpatialZeropointPlane + 4-mode early-pass SysRem + 2D sub-pixel detrending (default: enabled)
        #[arg(long, default_value_t = false)]
        no_detrend: bool,

        /// Custom S3 prefix under `roman/...` (required when `--preset custom`)
        #[arg(long)]
        s3_prefix: Option<String>,

        /// Custom Roman program ID (used with `--preset custom`)
        #[arg(long)]
        program_id: Option<String>,

        /// Custom sky region ID (used with `--preset custom`)
        #[arg(long)]
        region_id: Option<String>,

        /// Custom optical filter (used with `--preset custom`, default `F146`)
        #[arg(long)]
        filter: Option<String>,

        /// Output path for the work plan JSON
        #[arg(long, default_value = "out/cloud_plan.json")]
        out: PathBuf,
    },

    /// Execute a `cloud_plan.json` locally or inside any cloud VM with parallel workers & live telemetry
    Run {
        /// Path to `cloud_plan.json`
        #[arg(long)]
        plan: PathBuf,

        /// Local working directory for archives, exports, logs, and `progress.json`
        #[arg(long, default_value = "out/cloud_work")]
        work_dir: PathBuf,

        /// Parallel detector workers (`0` = auto-tuned from CPU cores)
        #[arg(long, default_value_t = 0)]
        workers: usize,

        /// Resume from existing archives & skip targets already marked done
        #[arg(long, default_value_t = true)]
        resume: bool,

        /// Optional `gs://<bucket>/runs/<run_id>` URI for live progress & shard uploads
        #[arg(long)]
        gcs_run_uri: Option<String>,

        /// Upload compressed full binary archive tarballs (`*.tar.gz`) to GCS alongside thin shards
        #[arg(long, default_value_t = false)]
        upload_binary_archives: bool,

        /// Prune local `epochs/` after GCS upload (only when `link_visits` is false)
        #[arg(long, default_value_t = false)]
        prune_local_epochs: bool,

        /// Optional explicit run ID
        #[arg(long)]
        run_id: Option<String>,
    },

    /// Launch a zero-SSH, auto-deleting GCP Compute Engine VM (`us-east4`) executing a `cloud_plan.json`
    GcpLaunch {
        /// Path to `cloud_plan.json`
        #[arg(long)]
        plan: PathBuf,

        /// GCP project ID (e.g. `roman-star-analyzer-2027`)
        #[arg(long)]
        project: String,

        /// GCP zone (default `us-east4-a`, adjacent to NASA STScI S3 `us-east-1`, $0 ingress)
        #[arg(long, default_value = roman_star_analyzer::cloud::DEFAULT_GCP_ZONE)]
        zone: String,

        /// GCP machine type (default `n2-standard-32`, 32 vCPU / 128 GB RAM)
        #[arg(long, default_value = roman_star_analyzer::cloud::DEFAULT_GCP_MACHINE_TYPE)]
        machine_type: String,

        /// Boot disk size in GB (default: 200)
        #[arg(long, default_value_t = roman_star_analyzer::cloud::DEFAULT_GCP_DISK_GB)]
        disk_gb: u32,

        /// Boot disk type (`pd-balanced`, `pd-standard`, or `pd-ssd`; use `pd-standard` for large multi-VM fleets)
        #[arg(long, default_value = roman_star_analyzer::cloud::DEFAULT_GCP_DISK_TYPE)]
        disk_type: String,

        /// Parallel detector workers inside the VM (`0` = auto-tuned from vCPUs)
        #[arg(long, default_value_t = 0)]
        workers: usize,

        /// Hard safety auto-shutdown limit in hours (`1..=24`, default: 6)
        #[arg(long, default_value_t = roman_star_analyzer::cloud::DEFAULT_MAX_HOURS)]
        max_hours: u32,

        /// Use Spot provisioning (~65% cheaper when project has `PREEMPTIBLE_CPUS` quota)
        #[arg(long, default_value_t = false)]
        spot: bool,

        /// Keep VM stopped instead of auto-deleting upon completion
        #[arg(long, default_value_t = false)]
        no_auto_delete: bool,

        /// Skip uploading full binary archive tarballs to GCS (upload thin shards & reports only)
        #[arg(long, default_value_t = false)]
        thin_only: bool,

        /// Prune local `epochs/` after GCS upload (when `link_visits` is false)
        #[arg(long, default_value_t = false)]
        prune_local_epochs: bool,

        /// Git repository URL built inside the VM (binary is cached by exact commit SHA in GCS)
        #[arg(long, default_value = roman_star_analyzer::cloud::DEFAULT_REPO_URL)]
        repo_url: String,

        /// Git branch, tag, or commit SHA to build/cache (default: `main`)
        #[arg(long, default_value = "main")]
        git_ref: String,

        /// Optional regional GCS bucket name (default `<project>-roman-cloud`)
        #[arg(long)]
        bucket: Option<String>,

        /// Optional explicit run ID
        #[arg(long)]
        run_id: Option<String>,

        /// Optional explicit VM instance name
        #[arg(long)]
        vm_name: Option<String>,

        /// Print the launch plan & cost estimate without creating any cloud resources
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },

    /// Check live GCS `progress.json` & VM status for a GCP cloud run (zero SSH)
    GcpStatus {
        #[arg(long)]
        project: String,
        #[arg(long, default_value = roman_star_analyzer::cloud::DEFAULT_GCP_ZONE)]
        zone: String,
        #[arg(long)]
        run_id: String,
        #[arg(long)]
        vm: Option<String>,
        #[arg(long)]
        bucket: Option<String>,
    },

    /// Download finished thin shards, cross-visit links, and reports from GCS to local disk
    GcpFetch {
        #[arg(long)]
        project: String,
        #[arg(long)]
        run_id: String,
        #[arg(long, default_value = "out/cloud_runs")]
        out: PathBuf,
        #[arg(long)]
        bucket: Option<String>,
        /// Also download full compressed binary archive tarballs (`archives/*.tar.gz`)
        #[arg(long, default_value_t = false)]
        include_archives: bool,
    },

    /// Split a `cloud_plan.json` into N balanced multi-VM fleet shard plans (keeping paired visits together)
    FleetSplit {
        /// Input `cloud_plan.json`
        #[arg(long)]
        plan: PathBuf,

        /// Number of parallel VM shards (e.g. `12`)
        #[arg(long)]
        shards: usize,

        /// Output directory for `shard_01.json .. shard_N.json` and `fleet_manifest.json`
        #[arg(long, default_value = "out/cloud_fleet")]
        out_dir: PathBuf,
    },

    /// Immediately delete a GCP worker VM (manual kill switch)
    GcpDestroy {
        #[arg(long)]
        project: String,
        #[arg(long, default_value = roman_star_analyzer::cloud::DEFAULT_GCP_ZONE)]
        zone: String,
        #[arg(long)]
        vm: String,
    },
}

#[derive(Subcommand)]
enum BatchAction {
    /// Discover open survey sectors, resolve STScI S3 exposure URLs, and save a resumable batch plan
    Plan {
        /// Path to community inventory JSON (defaults to the newer of `out/community_inventory_cache.json` and `inventory/community_inventory.json`)
        #[arg(long)]
        inventory: Option<PathBuf>,

        /// Number of open sectors to include in the batch (default: 5)
        #[arg(long, default_value_t = roman_star_analyzer::share::DEFAULT_MIN_BATCH_SECTORS)]
        count: usize,

        /// Number of exposures per sector (minimum 6; default: 7)
        #[arg(long, default_value_t = 7)]
        epochs: usize,

        /// Optional NASA Roman program filter (`1054` or `1018`)
        #[arg(long)]
        program: Option<String>,

        /// Include partial sectors for multi-pass infill deepening (prioritizes planet-candidate sectors first!)
        #[arg(long, default_value_t = false)]
        deepen: bool,

        /// Plan ONLY Priority 1 follow-up passes (active planet candidates still in the running)
        #[arg(long, default_value_t = false)]
        candidates_only: bool,

        /// Restrict planning to priority tiers <= N (1 = active candidates, 2 = + unexplained dimming, 3 = + ruled-out review)
        #[arg(long)]
        max_priority: Option<u8>,

        /// Allow repeat/consensus scans even when the community network is already up to date (à jour) with all released Roman data
        #[arg(long, default_value_t = false)]
        allow_repeat: bool,

        /// Skip automatic pre-plan inventory sync and open pull request check (fully offline)
        #[arg(long, default_value_t = false)]
        no_sync: bool,

        /// Also plan sectors that are already covered by someone's open pull request
        #[arg(long, default_value_t = false)]
        ignore_open_prs: bool,

        /// Claim the planned sectors right away with a draft pull request, so nobody else is handed
        /// them (needs the GitHub CLI `gh`). Without this flag you are asked, if `gh` is signed in
        #[arg(long, default_value_t = false, conflicts_with_all = ["no_claim", "no_sync", "ignore_open_prs"])]
        claim: bool,

        /// Neither claim the planned sectors nor ask about it
        #[arg(long, default_value_t = false)]
        no_claim: bool,

        /// Local working directory where temporary sector archives will be ingested
        #[arg(long, default_value = "out/batch_work")]
        work_dir: PathBuf,

        /// Output path for the resumable batch plan JSON
        #[arg(long, default_value = "out/batch_plan.json")]
        out: PathBuf,
    },

    /// Run ingestion + offline planet analysis for each sector in a batch plan (supports `--resume`)
    Run {
        /// Path to the batch plan JSON generated by `batch plan`
        #[arg(long, default_value = "out/batch_plan.json")]
        plan: PathBuf,

        /// Skip sectors already marked completed in the batch plan
        #[arg(long, default_value_t = false)]
        resume: bool,

        /// Spool aligned frames to bounded RAII scratch tiles to attach local advisory forced
        /// photometry across ALL epochs to `analysis/new_sources.json`
        #[arg(long, default_value_t = false)]
        forced_new_sources: bool,

        /// Keep downloaded exposures in this directory (~207 MB each) and reuse them in later runs
        #[arg(long)]
        raw_cache: Option<PathBuf>,
    },

    /// Sanitize & export all completed sectors in a batch plan into `contributions/<sector>/<handle>/`
    Export {
        /// Path to the completed batch plan JSON
        #[arg(long, default_value = "out/batch_plan.json")]
        plan: PathBuf,

        /// Public contributor handle (1-24 ASCII letters, digits, `_`, or `-`)
        #[arg(long)]
        contributor: String,

        /// Root contributions directory (default: `contributions`)
        #[arg(long, default_value = "contributions")]
        out_root: PathBuf,

        /// Allow overwriting existing exported shards
        #[arg(long, default_value_t = false)]
        force: bool,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CatalogComparison {
    filter: Option<String>,
    width: usize,
    height: usize,
    has_err_plane: bool,
    has_wcs: bool,
    k_sigma: f32,
    deblend_passes: usize,
    match_radius_px: f64,
    detect_ms: f64,
    psf_stars_used: usize,
    psf_fwhm_px: f32,
    official_catalog_rows: usize,
    official_with_xy: usize,
    official_x_col: Option<String>,
    official_y_col: Option<String>,
    detected_stars: usize,
    pass1_stars: usize,
    deblended_pass2_stars: usize,
    matched_stars: usize,
    precision_pct: f64,
    recall_pct: f64,
    f1_pct: f64,
    median_offset_px: f64,
}

fn default_threads(opt: Option<usize>) -> usize {
    opt.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    })
}

/// Asks whether to claim the planned sectors. Never asks in scripts or when `gh` is not signed in.
fn confirm_claim(plan: &roman_star_analyzer::batch::BatchPlan) -> bool {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() || !roman_star_analyzer::claims::can_claim() {
        eprintln!(
            "[claim] These sectors are not claimed, so others can be handed them too. Re-run with `--claim` (needs `gh auth login`)."
        );
        return false;
    }
    eprint!(
        "[claim] Open a draft pull request so nobody else scans these {} sector(s)? [Y/n] ",
        plan.tasks.len()
    );
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .is_ok_and(|n| {
            n > 0
                && matches!(
                    answer.trim().to_ascii_lowercase().as_str(),
                    "" | "y" | "yes"
                )
        })
}

/// Claims every sector in `plan` and removes the ones that someone else claimed first.
fn claim_plan(
    plan: &mut roman_star_analyzer::batch::BatchPlan,
    plan_path: &std::path::Path,
    known: &std::collections::BTreeSet<String>,
) -> std::io::Result<()> {
    let sectors = plan.tasks.iter().map(|t| t.sector_id.clone()).collect();
    let claim = roman_star_analyzer::claims::claim_sectors(&sectors, known)?;
    for (sector, pr) in &claim.lost {
        eprintln!(
            "[claim] {sector} was claimed first in pull request #{pr}; removed from this plan"
        );
    }
    if !claim.lost.is_empty() {
        plan.tasks
            .retain(|t| !claim.lost.contains_key(&t.sector_id));
        std::fs::write(
            plan_path,
            serde_json::to_vec_pretty(plan).map_err(std::io::Error::other)?,
        )?;
    }
    let Some(url) = claim.url else {
        return Err(std::io::Error::other(
            "someone else claimed all of these sectors first; run `batch plan` again",
        ));
    };
    let (repo, branch) = claim.branch;
    eprintln!("[claim] Claimed in {url}");
    eprintln!("[claim] When you are done, push your shards to branch '{branch}' of {repo} and mark it ready for review");
    Ok(())
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::CountTiles {
            dir,
            sensitivity,
            threads,
            limit,
            analytics,
            export_csv,
            export_json,
        } => {
            let preset = Preset::from_name(&sensitivity);
            let n_threads = default_threads(threads);
            let collect = export_csv.is_some();

            let (summary, mut records) = run_tile_mosaic(
                &dir, preset, n_threads, limit, collect, analytics,
            )
            .unwrap_or_else(|e| {
                eprintln!("Error: {e}");
                std::process::exit(1);
            });

            if let Some(csv_path) = export_csv {
                if let Err(e) = write_tiles_csv(&csv_path, &mut records) {
                    eprintln!("Failed to write CSV {}: {e}", csv_path.display());
                    std::process::exit(1);
                }
            }
            if let Some(json_path) = export_json {
                let pretty = serde_json::to_string_pretty(&summary).unwrap();
                if let Err(e) = std::fs::write(&json_path, pretty) {
                    eprintln!("Failed to write JSON {}: {e}", json_path.display());
                    std::process::exit(1);
                }
            }

            println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        }

        Commands::ScanGrid {
            dir,
            sensitivity,
            threads,
            grid_cols,
            grid_rows,
            stream,
            export_json,
        } => {
            let preset = Preset::from_name(&sensitivity);
            let n_threads = default_threads(threads);
            let stdout = std::io::stdout();

            let scan =
                run_tile_mosaic_grid(&dir, preset, n_threads, grid_cols, grid_rows, |cell| {
                    if stream {
                        let mut out = stdout.lock();
                        if let Ok(line) = serde_json::to_string(cell) {
                            let _ = writeln!(out, "{line}");
                            let _ = out.flush();
                        }
                    }
                })
                .unwrap_or_else(|e| {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                });

            if let Some(json_path) = export_json {
                if let Some(parent) = json_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let json = serde_json::to_string(&scan).unwrap();
                if let Err(e) = std::fs::write(&json_path, json) {
                    eprintln!("Failed to write grid JSON {}: {e}", json_path.display());
                    std::process::exit(1);
                }
            }

            if stream {
                let mut out = stdout.lock();
                let done_evt = serde_json::json!({
                    "type": "complete",
                    "mosaic": scan.mosaic,
                    "elapsedMs": scan.elapsed_ms,
                    "tilesPerSec": scan.tiles_per_sec,
                    "l17TotalTiles": scan.l17_total_tiles,
                    "totalStars": scan.total_stars,
                    "totalBright": scan.total_bright,
                    "colors": scan.colors,
                });
                let _ = writeln!(out, "{done_evt}");
                let _ = out.flush();
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "mosaic": scan.mosaic,
                        "grid": format!("{}x{}", scan.grid_cols, scan.grid_rows),
                        "cells": scan.cells.len(),
                        "l17TotalTiles": scan.l17_total_tiles,
                        "totalStars": scan.total_stars,
                        "totalBright": scan.total_bright,
                        "colors": scan.colors,
                        "elapsedMs": scan.elapsed_ms,
                        "tilesPerSec": scan.tiles_per_sec,
                    }))
                    .unwrap()
                );
            }
        }

        Commands::Benchmark {
            dir,
            mode,
            sensitivity,
            threads,
            limit,
            repeats,
        } => {
            let preset = Preset::from_name(&sensitivity);
            let n_threads = default_threads(threads);

            let summary = if mode == "e2e" {
                run_tile_mosaic(&dir, preset, n_threads, limit, false, false)
                    .map(|(s, _)| s)
                    .unwrap_or_else(|e| {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    })
            } else {
                run_kernel_benchmark(&dir, preset, n_threads, limit, repeats).unwrap_or_else(|e| {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                })
            };

            println!("{}", serde_json::to_string(&summary).unwrap());
        }

        Commands::InspectAsdf { path } => match inspect_asdf(&path) {
            Ok(meta) => println!("{}", serde_json::to_string_pretty(&meta).unwrap()),
            Err(e) => {
                eprintln!("Failed to inspect {}: {e}", path.display());
                std::process::exit(1);
            }
        },

        Commands::CountAsdf {
            path,
            k_sigma,
            deblend_passes,
            export_csv,
            export_rcc1,
        } => {
            let t0 = Instant::now();
            let img = load_science_image(&path).unwrap_or_else(|e| {
                eprintln!("Failed to load ASDF {}: {e}", path.display());
                std::process::exit(1);
            });

            let cfg = LinearDetectConfig {
                k_sigma,
                deblend_passes: deblend_passes.max(1),
                ..Default::default()
            };
            // Mask fatal DQ pixels (bits 0..=1: DO_NOT_USE / SATURATED) via weight plane on L2 exposures!
            let dq_weight: Option<Vec<f32>> = img.dq.as_ref().map(|dq| {
                dq.iter()
                    .enumerate()
                    .map(|(i, &bits)| {
                        let base_w = img.weight.as_ref().map(|w| w[i]).unwrap_or(1.0);
                        if (bits & 0x0000_0003) != 0 {
                            0.0
                        } else {
                            base_w
                        }
                    })
                    .collect()
            });
            let eff_weight = dq_weight.as_deref().or(img.weight.as_deref());
            let out = detect_stars_linear(
                &img.data,
                img.err.as_deref(),
                eff_weight,
                img.wcs.as_ref(),
                img.width,
                img.height,
                cfg,
            );
            let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;

            if let Some(csv_path) = export_csv {
                if let Err(e) = write_linear_stars_csv(&csv_path, &out.stars) {
                    eprintln!("Failed to write star catalog {}: {e}", csv_path.display());
                    std::process::exit(1);
                }
            }
            if let Some(rcc_path) = export_rcc1 {
                let archive_stars: Vec<ArchiveStar> = out
                    .stars
                    .iter()
                    .enumerate()
                    .map(|(id, s)| ArchiveStar {
                        id,
                        x_ref: s.x,
                        y_ref: s.y,
                        ra_deg: s.ra_deg,
                        dec_deg: s.dec_deg,
                        ref_flux_r15: s.aperture_flux,
                        ref_flux_r25: s.aperture_flux,
                        ref_flux_r35: s.aperture_flux,
                        ref_snr: s.snr,
                        fwhm_px: s.fwhm_px,
                        sharpness: s.sharpness,
                        roundness: s.roundness,
                        psf_chi2: s.psf_chi2,
                        is_extended: s.is_extended,
                    })
                    .collect();
                match encode_rcc1(&archive_stars, RCC1_DEFAULT_BLOCK_STARS) {
                    Ok((bytes, _)) => {
                        if let Some(parent) = rcc_path.parent() {
                            if !parent.as_os_str().is_empty() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                        }
                        if let Err(e) = std::fs::write(&rcc_path, bytes) {
                            eprintln!("Failed to write RCC1 {}: {e}", rcc_path.display());
                            std::process::exit(1);
                        }
                    }
                    Err(e) => {
                        eprintln!("Failed to encode RCC1: {e}");
                        std::process::exit(1);
                    }
                }
            }

            let pass1_stars = out.stars.iter().filter(|s| s.detection_pass == 1).count();
            let deblended_pass2_stars = out.stars.iter().filter(|s| s.detection_pass >= 2).count();
            let extended_sources = out.stars.iter().filter(|s| s.is_extended).count();
            let median_snr = if out.stars.is_empty() {
                0.0
            } else {
                out.stars[out.stars.len() / 2].snr
            };
            let max_snr = out.stars.first().map(|s| s.snr).unwrap_or(0.0);
            let mut mags: Vec<f32> = out.stars.iter().filter_map(|s| s.ab_mag).collect();
            mags.sort_by(|a, b| a.total_cmp(b));
            let median_ab_mag = mags
                .get(mags.len() / 2)
                .map(|&v| (v * 100.0).round() / 100.0);
            let brightest_ab_mag = mags.first().map(|&v| (v * 100.0).round() / 100.0);
            let total_aperture_flux: f64 = out.stars.iter().map(|s| s.aperture_flux as f64).sum();

            let summary = LinearFrameSummary {
                path: path.display().to_string(),
                width: img.width,
                height: img.height,
                filter: img.filter,
                has_err_plane: img.err.is_some(),
                has_weight_plane: img.weight.is_some(),
                has_wcs: img.wcs.is_some(),
                k_sigma,
                deblend_passes: cfg.deblend_passes,
                elapsed_ms,
                valid_pixels: out.valid_pixels,
                psf_stars_used: out.psf_stars_used,
                psf_fwhm_px: (out.psf_fwhm_px * 100.0).round() / 100.0,
                total_stars: out.stars.len(),
                pass1_stars,
                deblended_pass2_stars,
                extended_sources,
                median_snr: (median_snr * 100.0).round() / 100.0,
                max_snr: (max_snr * 100.0).round() / 100.0,
                median_ab_mag,
                brightest_ab_mag,
                total_aperture_flux: (total_aperture_flux * 100.0).round() / 100.0,
                luminosity_function: out.luminosity_function,
            };
            println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        }

        Commands::CompareCatalog {
            asdf,
            catalog,
            k_sigma,
            deblend_passes,
            match_radius,
        } => {
            let img = load_science_image(&asdf).unwrap_or_else(|e| {
                eprintln!("Failed to load ASDF {}: {e}", asdf.display());
                std::process::exit(1);
            });
            let (cat_summary, cat_stars) = load_parquet_catalog(&catalog).unwrap_or_else(|e| {
                eprintln!("Failed to load Parquet {}: {e}", catalog.display());
                std::process::exit(1);
            });

            let cfg = LinearDetectConfig {
                k_sigma,
                deblend_passes: deblend_passes.max(1),
                ..Default::default()
            };
            let t0 = Instant::now();
            let out = detect_stars_linear(
                &img.data,
                img.err.as_deref(),
                img.weight.as_deref(),
                img.wcs.as_ref(),
                img.width,
                img.height,
                cfg,
            );
            let detect_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;

            let cell = 8usize;
            let gcols = img.width.div_ceil(cell) + 1;
            let grows = img.height.div_ceil(cell) + 1;
            let mut grid: Vec<Vec<usize>> = vec![Vec::new(); gcols * grows];
            for (ci, cs) in cat_stars.iter().enumerate() {
                if cs.x >= 0.0 && cs.y >= 0.0 {
                    let gx = ((cs.x as usize) / cell).min(gcols - 1);
                    let gy = ((cs.y as usize) / cell).min(grows - 1);
                    grid[gy * gcols + gx].push(ci);
                }
            }

            let r2 = match_radius * match_radius;
            let mut cat_used = vec![false; cat_stars.len()];
            let mut offsets = Vec::new();

            for d in &out.stars {
                let gx = (d.x.max(0.0) as usize / cell).min(gcols - 1);
                let gy = (d.y.max(0.0) as usize / cell).min(grows - 1);
                let mut best: Option<(usize, f64)> = None;

                for ny in gy.saturating_sub(1)..=(gy + 1).min(grows - 1) {
                    for nx in gx.saturating_sub(1)..=(gx + 1).min(gcols - 1) {
                        for &ci in &grid[ny * gcols + nx] {
                            if cat_used[ci] {
                                continue;
                            }
                            let dd_x = cat_stars[ci].x - d.x;
                            let dd_y = cat_stars[ci].y - d.y;
                            let dist2 = dd_x * dd_x + dd_y * dd_y;
                            if dist2 <= r2 && best.is_none_or(|(_, b)| dist2 < b) {
                                best = Some((ci, dist2));
                            }
                        }
                    }
                }
                if let Some((ci, dist2)) = best {
                    cat_used[ci] = true;
                    offsets.push(dist2.sqrt());
                }
            }

            offsets.sort_by(|a, b| a.total_cmp(b));
            let matched = offsets.len();
            let precision = if out.stars.is_empty() {
                0.0
            } else {
                100.0 * matched as f64 / out.stars.len() as f64
            };
            let recall = if cat_stars.is_empty() {
                0.0
            } else {
                100.0 * matched as f64 / cat_stars.len() as f64
            };
            let f1 = if precision + recall > 0.0 {
                2.0 * precision * recall / (precision + recall)
            } else {
                0.0
            };
            let median_offset = offsets.get(offsets.len() / 2).copied().unwrap_or(0.0);
            let pass1_stars = out.stars.iter().filter(|s| s.detection_pass == 1).count();
            let deblended_pass2_stars = out.stars.iter().filter(|s| s.detection_pass >= 2).count();

            let report = CatalogComparison {
                filter: img.filter,
                width: img.width,
                height: img.height,
                has_err_plane: img.err.is_some(),
                has_wcs: img.wcs.is_some(),
                k_sigma,
                deblend_passes: cfg.deblend_passes,
                match_radius_px: match_radius,
                detect_ms,
                psf_stars_used: out.psf_stars_used,
                psf_fwhm_px: (out.psf_fwhm_px * 100.0).round() / 100.0,
                official_catalog_rows: cat_summary.total_rows,
                official_with_xy: cat_summary.stars_with_xy,
                official_x_col: cat_summary.x_column,
                official_y_col: cat_summary.y_column,
                detected_stars: out.stars.len(),
                pass1_stars,
                deblended_pass2_stars,
                matched_stars: matched,
                precision_pct: (precision * 100.0).round() / 100.0,
                recall_pct: (recall * 100.0).round() / 100.0,
                f1_pct: (f1 * 100.0).round() / 100.0,
                median_offset_px: (median_offset * 1000.0).round() / 1000.0,
            };
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        }

        Commands::BenchmarkOfficial {
            rcc1_dir,
            official_dir,
            match_radius,
            export_json,
        } => {
            let t0 = Instant::now();
            let mut pairs: Vec<(String, PathBuf, PathBuf)> = Vec::new();
            let rd = std::fs::read_dir(&rcc1_dir).unwrap_or_else(|e| {
                eprintln!("Cannot read {}: {e}", rcc1_dir.display());
                std::process::exit(1);
            });
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("rcc1") {
                    continue;
                }
                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                let pq1 = official_dir.join(format!("{stem}_f146_cat.parquet"));
                let pq2 = official_dir.join(format!("{stem}_cat.parquet"));
                let pq_path = if pq1.exists() {
                    pq1
                } else if pq2.exists() {
                    pq2
                } else {
                    continue;
                };
                pairs.push((stem.to_string(), p, pq_path));
            }
            pairs.sort_by(|a, b| a.0.cmp(&b.0));

            let n_threads = default_threads(None).min(pairs.len().max(1));
            let chunk_size = pairs.len().div_ceil(n_threads);
            let mut tile_reports: Vec<serde_json::Value> = Vec::with_capacity(pairs.len());

            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in pairs.chunks(chunk_size.max(1)) {
                    handles.push(scope.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for (tile_id, rcc_p, pq_p) in chunk {
                            let rcc_bytes = std::fs::metadata(rcc_p).map(|m| m.len()).unwrap_or(0);
                            let pq_bytes = std::fs::metadata(pq_p).map(|m| m.len()).unwrap_or(0);
                            let mut rdr = match RccReader::open(rcc_p) {
                                Ok(r) => r,
                                Err(_) => continue,
                            };
                            let mut det = match rdr.load_all() {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            let (pq_sum, cat) = match load_parquet_catalog(pq_p) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            // Sort detections brightest-first for deterministic 1-to-1 matching
                            det.sort_by(|a, b| b.ref_snr.total_cmp(&a.ref_snr));

                            let max_xy = cat
                                .iter()
                                .map(|s| s.x.max(s.y))
                                .fold(5000.0f64, f64::max)
                                .ceil() as usize
                                + 8;
                            let cell = 8usize;
                            let gcols = max_xy.div_ceil(cell) + 1;
                            let grows = gcols;
                            let mut grid: Vec<Vec<usize>> = vec![Vec::new(); gcols * grows];
                            for (ci, cs) in cat.iter().enumerate() {
                                if cs.x >= 0.0 && cs.y >= 0.0 {
                                    let gx = ((cs.x as usize) / cell).min(gcols - 1);
                                    let gy = ((cs.y as usize) / cell).min(grows - 1);
                                    grid[gy * gcols + gx].push(ci);
                                }
                            }

                            let r2 = match_radius * match_radius;
                            let mut cat_used = vec![false; cat.len()];
                            let mut offsets_px = Vec::with_capacity(cat.len().min(det.len()));
                            let mut offsets_mas = Vec::new();
                            let mut matched_1px = 0usize;

                            for d in &det {
                                if d.x_ref < 0.0 || d.y_ref < 0.0 {
                                    continue;
                                }
                                let gx = ((d.x_ref as usize) / cell).min(gcols - 1);
                                let gy = ((d.y_ref as usize) / cell).min(grows - 1);
                                let mut best: Option<(usize, f64)> = None;
                                for ny in gy.saturating_sub(1)..=(gy + 1).min(grows - 1) {
                                    for nx in gx.saturating_sub(1)..=(gx + 1).min(gcols - 1) {
                                        for &ci in &grid[ny * gcols + nx] {
                                            if cat_used[ci] {
                                                continue;
                                            }
                                            let dx = cat[ci].x - d.x_ref;
                                            let dy = cat[ci].y - d.y_ref;
                                            let dist2 = dx * dx + dy * dy;
                                            if dist2 <= r2 && best.is_none_or(|(_, b)| dist2 < b) {
                                                best = Some((ci, dist2));
                                            }
                                        }
                                    }
                                }
                                if let Some((ci, dist2)) = best {
                                    cat_used[ci] = true;
                                    let dist = dist2.sqrt();
                                    if dist <= 1.0 {
                                        matched_1px += 1;
                                    }
                                    offsets_px.push(dist);
                                    if let (Some(ra1), Some(dec1), Some(ra2), Some(dec2)) =
                                        (d.ra_deg, d.dec_deg, cat[ci].ra_deg, cat[ci].dec_deg)
                                    {
                                        let sep_as =
                                            roman_star_analyzer::registry::angular_sep_arcsec(
                                                ra1, dec1, ra2, dec2,
                                            );
                                        offsets_mas.push(sep_as * 1000.0);
                                    }
                                }
                            }

                            offsets_px.sort_by(|a, b| a.total_cmp(b));
                            offsets_mas.sort_by(|a, b| a.total_cmp(b));
                            let matched = offsets_px.len();
                            let med_px = offsets_px.get(matched / 2).copied().unwrap_or(0.0);
                            let med_mas = offsets_mas
                                .get(offsets_mas.len() / 2)
                                .copied()
                                .unwrap_or(0.0);
                            let official_ext =
                                cat.iter().filter(|s| s.is_extended == Some(true)).count();
                            let det_ext = det.iter().filter(|s| s.is_extended).count();
                            let recall = if cat.is_empty() {
                                0.0
                            } else {
                                100.0 * matched as f64 / cat.len() as f64
                            };
                            let recall_1px = if cat.is_empty() {
                                0.0
                            } else {
                                100.0 * matched_1px as f64 / cat.len() as f64
                            };
                            let precision = if det.is_empty() {
                                0.0
                            } else {
                                100.0 * matched as f64 / det.len() as f64
                            };

                            local.push(serde_json::json!({
                                "tileId": tile_id,
                                "officialRows": pq_sum.total_rows,
                                "officialWithXy": cat.len(),
                                "officialExtended": official_ext,
                                "detectedStars": det.len(),
                                "detectedExtended": det_ext,
                                "matched2px": matched,
                                "matched1px": matched_1px,
                                "recall2pxPct": (recall * 100.0).round() / 100.0,
                                "recall1pxPct": (recall_1px * 100.0).round() / 100.0,
                                "precision2pxPct": (precision * 100.0).round() / 100.0,
                                "medianOffsetPx": (med_px * 1000.0).round() / 1000.0,
                                "medianOffsetMas": (med_mas * 10.0).round() / 10.0,
                                "rcc1Bytes": rcc_bytes,
                                "parquetBytes": pq_bytes,
                            }));
                        }
                        local
                    }));
                }
                for h in handles {
                    if let Ok(mut v) = h.join() {
                        tile_reports.append(&mut v);
                    }
                }
            });

            tile_reports.sort_by(|a, b| {
                a["tileId"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["tileId"].as_str().unwrap_or(""))
            });

            let sum_u64 = |k: &str| -> u64 {
                tile_reports
                    .iter()
                    .map(|r| r[k].as_u64().unwrap_or(0))
                    .sum()
            };
            let tot_off_rows = sum_u64("officialRows");
            let tot_off_xy = sum_u64("officialWithXy");
            let tot_off_ext = sum_u64("officialExtended");
            let tot_det = sum_u64("detectedStars");
            let tot_det_ext = sum_u64("detectedExtended");
            let tot_m2 = sum_u64("matched2px");
            let tot_m1 = sum_u64("matched1px");
            let tot_rcc = sum_u64("rcc1Bytes");
            let tot_pq = sum_u64("parquetBytes");

            let mut med_pxs: Vec<f64> = tile_reports
                .iter()
                .filter_map(|r| r["medianOffsetPx"].as_f64())
                .collect();
            med_pxs.sort_by(|a, b| a.total_cmp(b));
            let mut med_mass: Vec<f64> = tile_reports
                .iter()
                .filter_map(|r| r["medianOffsetMas"].as_f64())
                .filter(|&v| v > 0.0)
                .collect();
            med_mass.sort_by(|a, b| a.total_cmp(b));

            let recall_2px = 100.0 * tot_m2 as f64 / tot_off_xy.max(1) as f64;
            let recall_1px = 100.0 * tot_m1 as f64 / tot_off_xy.max(1) as f64;
            let precision_2px = 100.0 * tot_m2 as f64 / tot_det.max(1) as f64;
            let f1_2px = if recall_2px + precision_2px > 0.0 {
                2.0 * recall_2px * precision_2px / (recall_2px + precision_2px)
            } else {
                0.0
            };

            let summary = serde_json::json!({
                "tilesCompared": tile_reports.len(),
                "matchRadiusPx": match_radius,
                "elapsedSec": (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0,
                "officialTotalRows": tot_off_rows,
                "officialWithXy": tot_off_xy,
                "officialExtended": tot_off_ext,
                "ourDetectedStars": tot_det,
                "ourExtended": tot_det_ext,
                "countRatioPct": ((100.0 * tot_det as f64 / tot_off_xy.max(1) as f64) * 100.0).round() / 100.0,
                "matched2px": tot_m2,
                "matched1px": tot_m1,
                "recall2pxPct": (recall_2px * 100.0).round() / 100.0,
                "recall1pxPct": (recall_1px * 100.0).round() / 100.0,
                "precision2pxPct": (precision_2px * 100.0).round() / 100.0,
                "f1_2pxPct": (f1_2px * 100.0).round() / 100.0,
                "medianTileOffsetPx": med_pxs.get(med_pxs.len() / 2).copied().unwrap_or(0.0),
                "medianTileOffsetMas": med_mass.get(med_mass.len() / 2).copied().unwrap_or(0.0),
                "ourRcc1BytesTotal": tot_rcc,
                "officialParquetBytesTotal": tot_pq,
                "ourBytesPerStar": ((tot_rcc as f64 / tot_det.max(1) as f64) * 100.0).round() / 100.0,
                "officialBytesPerStar": ((tot_pq as f64 / tot_off_rows.max(1) as f64) * 100.0).round() / 100.0,
                "tiles": tile_reports,
            });

            if let Some(out_p) = export_json {
                let _ = std::fs::write(&out_p, serde_json::to_string_pretty(&summary).unwrap());
            }
            let mut printed = summary;
            if let Some(obj) = printed.as_object_mut() {
                obj.remove("tiles");
            }
            println!("{}", serde_json::to_string_pretty(&printed).unwrap());
        }

        Commands::Completeness {
            path,
            k_sigma,
            deblend_passes,
            stars_per_bin,
        } => {
            let img = load_science_image(&path).unwrap_or_else(|e| {
                eprintln!("Failed to load ASDF {}: {e}", path.display());
                std::process::exit(1);
            });
            let cfg = LinearDetectConfig {
                k_sigma,
                deblend_passes: deblend_passes.max(1),
                ..Default::default()
            };
            let bins = run_completeness_test(
                &img.data,
                img.err.as_deref(),
                img.weight.as_deref(),
                img.wcs.as_ref(),
                img.width,
                img.height,
                cfg,
                stars_per_bin.max(10),
            );
            println!("{}", serde_json::to_string_pretty(&bins).unwrap());
        }

        Commands::CatalogBuild {
            source,
            out,
            max_stars,
        } => {
            let report = build_canonical_catalog(&source, &out, max_stars).unwrap_or_else(|e| {
                eprintln!("Catalog build failed: {e}");
                std::process::exit(1);
            });
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        }

        Commands::CatalogPack {
            archive,
            input,
            out,
            keep_json,
        } => {
            let report = if let Some(arc_dir) = archive {
                let arc = RomanArchive::open_existing(&arc_dir).unwrap_or_else(|e| {
                    eprintln!("Failed to open archive: {e}");
                    std::process::exit(1);
                });
                arc.pack_catalog_to_rcc1(keep_json).unwrap_or_else(|e| {
                    eprintln!("Catalog pack failed: {e}");
                    std::process::exit(1);
                })
            } else if let (Some(inp), Some(out_p)) = (input, out) {
                pack_json_catalog_file(&inp, &out_p).unwrap_or_else(|e| {
                    eprintln!("Catalog pack failed: {e}");
                    std::process::exit(1);
                })
            } else {
                eprintln!("Specify either `--archive <dir>` or both `--input <catalog.json> --out <catalog.rcc1>`");
                std::process::exit(1);
            };
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        }

        Commands::DbPack {
            archive,
            image_db,
            with_image,
            rcts2,
        } => {
            let arc = RomanArchive::open_existing(&archive).unwrap_or_else(|e| {
                eprintln!("Failed to open archive: {e}");
                std::process::exit(1);
            });
            let cat_report = if archive.join("catalog.json").exists()
                && !archive.join("catalog.rcc1").exists()
            {
                Some(arc.pack_catalog_to_rcc1(false).unwrap_or_else(|e| {
                    eprintln!("Catalog pack failed: {e}");
                    std::process::exit(1);
                }))
            } else {
                None
            };
            let ts_report = if rcts2 {
                roman_star_analyzer::tsdb::pack_archive_to_rcts2_streaming(
                    &arc,
                    roman_star_analyzer::tsdb::RCTS2_DEFAULT_BLOCK_STARS,
                )
                .unwrap_or_else(|e| {
                    eprintln!("Time-series RCTS2 streaming pack failed: {e}");
                    std::process::exit(1);
                })
            } else {
                pack_archive_to_rcts1(&arc).unwrap_or_else(|e| {
                    eprintln!("Time-series RCTS1 pack failed: {e}");
                    std::process::exit(1);
                })
            };
            let img_report = if with_image {
                let manifest = arc.load_manifest().unwrap_or_else(|e| {
                    eprintln!("Failed to load manifest: {e}");
                    std::process::exit(1);
                });
                let ref_ep = manifest.epochs.first().unwrap_or_else(|| {
                    eprintln!("Archive has no epochs to pack reference image from");
                    std::process::exit(1);
                });
                let db_dir = image_db.unwrap_or_else(|| {
                    archive
                        .parent()
                        .unwrap_or(archive.as_path())
                        .join("roman_images")
                });
                let out_rci = db_dir.join(format!("{}.rci1", manifest.master_obs_id));
                let cache_dir = archive.join("raw");
                Some(
                    pack_asdf_to_rci1(
                        &ref_ep.source_uri,
                        &manifest.master_obs_id,
                        &cache_dir,
                        &out_rci,
                    )
                    .unwrap_or_else(|e| {
                        eprintln!("Image RCI1 pack failed: {e}");
                        std::process::exit(1);
                    }),
                )
            } else {
                None
            };
            let combined = serde_json::json!({
                "catalog": cat_report,
                "timeseries": ts_report,
                "imageDb": img_report,
            });
            println!("{}", serde_json::to_string_pretty(&combined).unwrap());
        }

        Commands::IngestL2 {
            archive,
            catalog,
            max_stars,
            aperture,
            top_candidates,
            stamps,
            keep_raw,
            no_dumo,
            dumo: _,
            forced_new_sources,
            no_analyze,
            sources,
        } => {
            let ap = ApertureChoice::from_name(&aperture).unwrap_or_else(|| {
                eprintln!("Unknown aperture '{aperture}' (use r15, r25, r35, psf, or dia)");
                std::process::exit(1);
            });
            let cfg = IngestConfig {
                max_stars,
                canonical_catalog: catalog,
                store_stamps: stamps,
                keep_raw,
                raw_cache_dir: None,
                use_dumo: !no_dumo,
                forced_new_sources,
                run_analysis: !no_analyze,
                reanalyze: ReanalyzeConfig {
                    aperture: ap,
                    top_candidates,
                    ..Default::default()
                },
            };
            let (summary_opt, _packets, newly, skipped) =
                ingest_l2_series(&sources, &archive, &cfg).unwrap_or_else(|e| {
                    eprintln!("L2 ingest failed: {e}");
                    std::process::exit(1);
                });
            if let Some(summary) = summary_opt {
                println!("{}", serde_json::to_string_pretty(&summary).unwrap());
            } else {
                let arc = RomanArchive::open_existing(&archive).unwrap();
                let mut status = arc.status_report().unwrap();
                eprintln!(
                    "Ingested {newly} new epoch(s), skipped {skipped} duplicate(s) (analysis deferred)."
                );
                status.epochs.clear();
                println!("{}", serde_json::to_string_pretty(&status).unwrap());
            }
        }

        Commands::IngestField {
            dir,
            max_stars,
            aperture,
            no_dumo,
            dumo: _,
            sources,
        } => {
            let ap = ApertureChoice::from_name(&aperture).unwrap_or_else(|| {
                eprintln!("Unknown photometry mode '{aperture}' (use psf, dia, r15, r25, or r35)");
                std::process::exit(1);
            });
            let mut by_det: std::collections::BTreeMap<String, Vec<String>> =
                std::collections::BTreeMap::new();
            for s in sources {
                let lower = s.to_ascii_lowercase();
                let det = (1..=18)
                    .map(|i| format!("wfi{i:02}"))
                    .find(|tag| lower.contains(tag))
                    .unwrap_or_else(|| "wfi01".to_string());
                by_det.entry(det).or_default().push(s);
            }
            let _ = std::fs::create_dir_all(&dir);
            let mut summaries = Vec::new();
            for (det, det_sources) in &by_det {
                let arc_dir = dir.join(det);
                let cfg = IngestConfig {
                    max_stars,
                    use_dumo: !no_dumo,
                    run_analysis: true,
                    reanalyze: ReanalyzeConfig {
                        aperture: ap,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                match ingest_l2_series(det_sources, &arc_dir, &cfg) {
                    Ok((sum_opt, _, newly, skipped)) => {
                        summaries.push(serde_json::json!({
                            "detector": det,
                            "archiveDir": arc_dir.display().to_string(),
                            "newlyIngested": newly,
                            "skippedDuplicate": skipped,
                            "summary": sum_opt,
                        }));
                    }
                    Err(e) => {
                        eprintln!("Detector {det} ingest failed: {e}");
                        std::process::exit(1);
                    }
                }
            }
            let field_report = serde_json::json!({
                "fieldDir": dir.display().to_string(),
                "detectorsCovered": by_det.len(),
                "detectorsTotal": 18,
                "maxStarsPerDetector": max_stars,
                "photometryMode": ap.as_str(),
                "detectors": summaries,
            });
            let _ = std::fs::write(
                dir.join("field_manifest.json"),
                serde_json::to_string_pretty(&field_report).unwrap(),
            );
            println!("{}", serde_json::to_string_pretty(&field_report).unwrap());
        }

        Commands::Status { archive, table } => {
            let arc = RomanArchive::open_existing(&archive).unwrap_or_else(|e| {
                eprintln!("Failed to open archive: {e}");
                std::process::exit(1);
            });
            let report = arc.status_report().unwrap_or_else(|e| {
                eprintln!("Failed to read archive status: {e}");
                std::process::exit(1);
            });
            if table {
                println!(
                    "Archive: {} (schema v{}, extractor v{})",
                    report.archive_dir, report.schema_version, report.extractor_version
                );
                println!(
                    "Filter: {} | Detector: {} | Stars: {} | Epochs: {}/{} accepted | Span: {:.2}h ({:.2}d) | Stamps: {}",
                    report.filter.as_deref().unwrap_or("unknown"),
                    report.detector.as_deref().unwrap_or("unknown"),
                    report.master_stars_count,
                    report.epochs_alignment_accepted,
                    report.epochs_ingested,
                    report.time_span_hours,
                    report.time_span_days,
                    if report.stamps_archived {
                        "yes (15x15 f16)"
                    } else {
                        "no"
                    }
                );
                println!(
                    "Digests: catalog={}.. snapshot={}..",
                    report.catalog_digest.chars().take(12).collect::<String>(),
                    report.snapshot_digest.chars().take(12).collect::<String>()
                );
                println!(
                    "Storage: {:.2} GB raw -> {:.2} MB archived ({:.1}x compression)\n",
                    report.raw_bytes_ingested_total as f64 / 1e9,
                    report.archive_bytes_total as f64 / 1e6,
                    report.compression_ratio
                );
                println!(
                    "{:<4} {:<44} {:<20} {:>7} {:>8} {:>7} {:>4}",
                    "#", "obs_id", "start_time", "t(h)", "rms(px)", "zp_r25", "ok"
                );
                for (i, ep) in report.epochs.iter().enumerate() {
                    let ts_short: String = ep.start_time.chars().take(19).collect();
                    println!(
                        "{:<4} {:<44} {:<20} {:>7.2} {:>8.3} {:>7.4} {:>4}",
                        i,
                        ep.obs_id,
                        ts_short,
                        ep.hours_since_start,
                        ep.align_rms_px,
                        ep.zeropoint_r25_est,
                        if ep.alignment_accepted { "yes" } else { "NO" }
                    );
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            }
        }

        Commands::Validate { archive } => {
            let arc = RomanArchive::open_existing(&archive).unwrap_or_else(|e| {
                eprintln!("Failed to open archive: {e}");
                std::process::exit(1);
            });
            let report = arc.validate().unwrap_or_else(|e| {
                eprintln!("Validation error: {e}");
                std::process::exit(1);
            });
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            if !report.valid {
                std::process::exit(2);
            }
        }

        Commands::Verify {
            archive,
            replay,
            write_receipt,
        } => {
            let arc = RomanArchive::open_existing(&archive).unwrap_or_else(|e| {
                eprintln!("Failed to open archive: {e}");
                std::process::exit(1);
            });
            let report = verify_archive_with_replay(&arc, replay).unwrap_or_else(|e| {
                eprintln!("Verification failed: {e}");
                std::process::exit(1);
            });
            if write_receipt
                && report.structural_valid
                && report.replay_passed
                && report.epochs_replayed > 0
            {
                let manifest = arc.load_manifest().unwrap_or_else(|e| {
                    eprintln!("Failed to load manifest: {e}");
                    std::process::exit(1);
                });
                let sid = archive
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("sector")
                    .to_string();
                let all_exact = !report.replays.is_empty()
                    && report.replays.iter().all(|r| r.exact_payload_match);
                let trust_tier = if all_exact && report.epochs_replayed == manifest.epochs.len() {
                    "full_replay_verified"
                } else {
                    "ci_replay_verified"
                }
                .to_string();
                let now = roman_star_analyzer::share::utc_iso_now();
                let first_verified = roman_star_analyzer::share::preserve_first_verified_at(
                    &archive,
                    &sid,
                    "roman-core",
                    &now,
                );
                let receipt = roman_star_analyzer::share::VerificationReceipt {
                    schema_version: 1,
                    sector_id: sid,
                    contributor: "roman-core".to_string(),
                    profile_digest: manifest.profile_digest,
                    catalog_digest: manifest.catalog_digest,
                    snapshot_digest: manifest.snapshot_digest,
                    trust_tier,
                    epochs_replayed: report.epochs_replayed,
                    all_exact_payload_match: all_exact,
                    replay_passed: true,
                    first_verified_at: Some(first_verified),
                    verified_at: now,
                };
                if let Err(e) = std::fs::write(
                    archive.join("verification.json"),
                    serde_json::to_vec_pretty(&receipt).unwrap(),
                ) {
                    eprintln!("Failed to write verification.json: {e}");
                    std::process::exit(1);
                }
            }
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            if !report.structural_valid || !report.replay_passed {
                std::process::exit(2);
            }
        }

        Commands::Merge { into, sources } => {
            let report = merge_archives(&into, &sources).unwrap_or_else(|e| {
                eprintln!("Merge failed: {e}");
                std::process::exit(1);
            });
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            if report.epochs_conflicted > 0 {
                eprintln!(
                    "WARNING: {} conflicting epoch payload(s) quarantined in {}/conflicts/",
                    report.epochs_conflicted,
                    into.display()
                );
            }
        }

        Commands::Reanalyze {
            archive,
            aperture,
            top_candidates,
            min_chi2,
            sys_floor_pct,
            export_csv,
            detrend,
        } => {
            let ap = ApertureChoice::from_name(&aperture).unwrap_or_else(|| {
                eprintln!("Unknown aperture '{aperture}' (use r15, r25, r35, psf, or dia)");
                std::process::exit(1);
            });
            let arc = RomanArchive::open_existing(&archive).unwrap_or_else(|e| {
                eprintln!("Failed to open archive: {e}");
                std::process::exit(1);
            });
            let cfg = ReanalyzeConfig {
                aperture: ap,
                top_candidates,
                min_chi2_red: min_chi2,
                sys_floor_frac: (sys_floor_pct / 100.0).max(0.0005),
                export_csv,
                write_outputs: true,
                force_include_star_id: None,
                detrend,
            };
            let (summary, _packets) = reanalyze_archive(&arc, &cfg).unwrap_or_else(|e| {
                eprintln!("Reanalysis failed: {e}");
                std::process::exit(1);
            });
            println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        }

        Commands::Crossmatch {
            archive,
            radius_arcsec,
            limit,
            skip_gaia,
            skip_vsx,
            skip_2mass,
            skip_exoplanets,
            table,
            export_csv,
        } => {
            let arc = RomanArchive::open_existing(&archive).unwrap_or_else(|e| {
                eprintln!("Failed to open archive: {e}");
                std::process::exit(1);
            });
            let cfg = CrossmatchConfig {
                radius_arcsec: radius_arcsec.max(0.1),
                limit: limit.max(1),
                query_gaia: !skip_gaia,
                query_vsx: !skip_vsx,
                query_2mass: !skip_2mass,
                query_nasa_exoplanets: !skip_exoplanets,
                ..CrossmatchConfig::default()
            };
            let reg = crossmatch_archive(&arc, &cfg).unwrap_or_else(|e| {
                eprintln!("Crossmatch failed: {e}");
                std::process::exit(1);
            });

            if let Some(csv_path) = export_csv {
                if let Err(e) = write_registry_csv(&csv_path, &reg) {
                    eprintln!("Failed to write CSV {}: {e}", csv_path.display());
                    std::process::exit(1);
                }
            }

            if table {
                println!(
                    "Candidate Registry: {} | Filter: {} | Detector: {}",
                    reg.archive_dir,
                    reg.filter.as_deref().unwrap_or("unknown"),
                    reg.detector.as_deref().unwrap_or("unknown"),
                );
                println!(
                    "Snapshot: {}.. | Gaia: {} | Checked: {} | Gaia: {} | Confirmed Exoplanets: {} | Known Var: {} | Novel: {}\n",
                    reg.snapshot_digest.chars().take(12).collect::<String>(),
                    reg.gaia_provider,
                    reg.total_checked,
                    reg.gaia_matched,
                    reg.confirmed_exoplanets,
                    reg.known_variables,
                    reg.novel_candidates,
                );
                println!(
                    "{:<6} {:<26} {:<15} {:<16} {:<22} {:<20} {:>6} {:>6} vsx",
                    "star", "J2000", "class", "novelty", "host_type", "gaia_dr3_id", "sep\"", "G"
                );
                for e in &reg.entries {
                    let (gid, gsep, gmag) = match &e.gaia_dr3 {
                        Some(g) => (
                            g.source_id.as_str(),
                            format!("{:.2}\"", g.sep_arcsec),
                            g.g_mag
                                .map(|m| format!("{m:.2}"))
                                .unwrap_or_else(|| "-".into()),
                        ),
                        None => ("-", "-".into(), "-".into()),
                    };
                    let vsx_str = match &e.vsx {
                        Some(v) => match v.period_days {
                            Some(p) => format!("{} ({}, P={:.4}d)", v.name, v.var_type, p),
                            None => format!("{} ({})", v.name, v.var_type),
                        },
                        None => "-".to_string(),
                    };
                    let host_short: String = e.host_classification.chars().take(21).collect();
                    println!(
                        "{:<6} {:<26} {:<15} {:<16} {:<22} {:<20} {:>6} {:>6} {}",
                        e.star_id,
                        e.j2000_coord,
                        e.classification,
                        e.novelty_status,
                        host_short,
                        gid,
                        gsep,
                        gmag,
                        vsx_str,
                    );
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&reg).unwrap());
            }
        }

        Commands::Lookup {
            archives,
            query,
            radius_arcsec,
            aperture,
            offline,
            enrich,
            no_cutouts,
            roman_cutout,
            roman_rgb,
            image_db,
            html,
            export_json,
        } => {
            let ap = ApertureChoice::from_name(&aperture).unwrap_or_else(|| {
                eprintln!("Unknown aperture '{aperture}' (use r15, r25, r35, psf, or dia)");
                std::process::exit(1);
            });
            let roman_rgb_sources = roman_rgb.and_then(|v| {
                if v.len() == 3 {
                    Some([v[0].clone(), v[1].clone(), v[2].clone()])
                } else {
                    None
                }
            });
            let cfg = LookupConfig {
                radius_arcsec: radius_arcsec.max(0.1),
                aperture: ap,
                allow_online_resolve: !offline,
                enrich_online: enrich && !offline,
                fetch_rgb_cutouts: html.is_some() && !offline && !no_cutouts,
                roman_native_cutout: roman_cutout,
                roman_rgb_sources,
                image_db_dir: image_db,
            };
            let dossier = lookup_object(&archives, &query, &cfg).unwrap_or_else(|e| {
                eprintln!("Lookup failed: {e}");
                std::process::exit(1);
            });

            if let Some(html_path) = html {
                if let Some(parent) = html_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                let html_str = render_dossier_html(&dossier);
                if let Err(e) = std::fs::write(&html_path, html_str) {
                    eprintln!("Failed to write HTML dossier {}: {e}", html_path.display());
                    std::process::exit(1);
                }
            }
            if let Some(json_path) = export_json {
                if let Some(parent) = json_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                let json_str = serde_json::to_string_pretty(&dossier).unwrap();
                if let Err(e) = std::fs::write(&json_path, json_str) {
                    eprintln!("Failed to write JSON dossier {}: {e}", json_path.display());
                    std::process::exit(1);
                }
            }

            println!("{}", serde_json::to_string_pretty(&dossier).unwrap());
        }

        Commands::ExportShard {
            archive,
            out,
            contributor,
            sector_id,
            region_id,
            tile_gx,
            tile_gy,
            force,
            thin,
        } => {
            let sid = sector_id.unwrap_or_else(|| {
                archive
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("sector")
                    .to_string()
            });
            let rid = region_id.unwrap_or_else(|| {
                if sid.starts_with("lmc_") {
                    "lmc".to_string()
                } else {
                    "milky-way-heart".to_string()
                }
            });
            let meta = if thin {
                roman_star_analyzer::share::export_contribution_shard_thin_with_options(
                    &archive,
                    &out,
                    &contributor,
                    &sid,
                    &rid,
                    tile_gx,
                    tile_gy,
                    force,
                )
            } else {
                roman_star_analyzer::share::export_contribution_shard_with_options(
                    &archive,
                    &out,
                    &contributor,
                    &sid,
                    &rid,
                    tile_gx,
                    tile_gy,
                    force,
                )
            }
            .unwrap_or_else(|e| {
                eprintln!("Export shard failed: {e}");
                std::process::exit(1);
            });
            println!("{}", serde_json::to_string_pretty(&meta).unwrap());
        }

        Commands::VerifyContribution {
            shard,
            replay,
            write_receipt,
        } => {
            let rep = roman_star_analyzer::share::verify_contribution_shard(&shard, replay)
                .unwrap_or_else(|e| {
                    eprintln!("Contribution verification failed: {e}");
                    std::process::exit(1);
                });
            if write_receipt && rep.passed && rep.epochs_replayed > 0 {
                let _ = roman_star_analyzer::share::write_verification_receipt_from_report(
                    &shard, &rep,
                )
                .unwrap_or_else(|e| {
                    eprintln!("Failed to write verification receipt: {e}");
                    std::process::exit(1);
                });
            }
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            if !rep.passed {
                std::process::exit(2);
            }
        }

        Commands::VerifyBatch {
            shards,
            replay,
            min_sectors,
            min_open_fraction,
            open_sectors,
            min_epochs,
            allow_receipts,
        } => {
            let policy = roman_star_analyzer::share::BatchPolicy {
                min_sectors,
                min_open_fraction,
                open_sectors,
                min_epochs_per_sector: min_epochs,
                forbid_untrusted_receipts: !allow_receipts,
            };
            let rep =
                roman_star_analyzer::share::verify_contribution_batch(&shards, replay, &policy)
                    .unwrap_or_else(|e| {
                        eprintln!("Batch verification failed: {e}");
                        std::process::exit(1);
                    });
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            if !rep.passed {
                std::process::exit(2);
            }
        }

        Commands::ReanalyzeInventory { roots, out } => {
            let rep = roman_star_analyzer::share::reanalyze_inventory_shards(&roots, &out)
                .unwrap_or_else(|e| {
                    eprintln!("Reanalyze inventory failed: {e}");
                    std::process::exit(1);
                });
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
        }

        Commands::Cleanup { roots } => {
            let mut freed_total = 0u64;
            let mut dirs_checked = 0usize;
            let mut stack: Vec<PathBuf> = roots
                .into_iter()
                .filter(|r| {
                    !roman_star_analyzer::timeseries::path_has_symlink_component(r)
                        && std::fs::symlink_metadata(r)
                            .map(|m| !m.file_type().is_symlink() && m.is_dir())
                            .unwrap_or(false)
                })
                .collect();
            while let Some(dir) = stack.pop() {
                freed_total +=
                    roman_star_analyzer::timeseries::cleanup_archive_scratch(&dir).unwrap_or(0);
                dirs_checked += 1;
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for e in rd.flatten() {
                        let p = e.path();
                        let Ok(md) = std::fs::symlink_metadata(&p) else {
                            continue;
                        };
                        if md.file_type().is_symlink() || !md.is_dir() {
                            continue;
                        }
                        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                        if name.starts_with('.') || name == "target" || name == "node_modules" {
                            continue;
                        }
                        stack.push(p);
                    }
                }
            }
            println!(
                "{}",
                serde_json::json!({
                    "dirsChecked": dirs_checked,
                    "bytesFreed": freed_total,
                    "mbFreed": ((freed_total as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
                })
            );
        }

        Commands::BuildInventory { roots, out } => {
            let inv = roman_star_analyzer::share::build_community_inventory(&roots, &out)
                .unwrap_or_else(|e| {
                    eprintln!("Build inventory failed: {e}");
                    std::process::exit(1);
                });
            println!("{}", serde_json::to_string_pretty(&inv).unwrap());
        }

        Commands::SyncInventory { url, out } => {
            let rep = roman_star_analyzer::share::sync_community_inventory(&url, &out)
                .unwrap_or_else(|e| {
                    eprintln!("Sync inventory failed: {e}");
                    std::process::exit(1);
                });
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
        }

        Commands::Sectors {
            inventory,
            open,
            incomplete,
            priority,
            priority_level,
            program,
            table,
        } => {
            let inv_path = inventory
                .unwrap_or_else(roman_star_analyzer::batch::resolve_default_inventory_path);
            let want_prio = priority || priority_level.is_some();
            let mut rep = roman_star_analyzer::batch::list_survey_sectors_filtered(
                &inv_path,
                open && !want_prio,
                incomplete || want_prio,
                program.as_deref(),
            )
            .unwrap_or_else(|e| {
                eprintln!("Sectors listing failed: {e}");
                std::process::exit(1);
            });
            if want_prio {
                let max_lvl = priority_level.unwrap_or(3).clamp(1, 3);
                rep.sectors
                    .retain(|s| s.priority_level >= 1 && s.priority_level <= max_lvl);
                rep.sectors.sort_by(|a, b| {
                    a.priority_level
                        .cmp(&b.priority_level)
                        .then(b.planet_candidates.cmp(&a.planet_candidates))
                        .then(b.unexplained_signals.cmp(&a.unexplained_signals))
                        .then(b.ruled_out_signals.cmp(&a.ruled_out_signals))
                        .then(a.verified_epochs.cmp(&b.verified_epochs))
                        .then(a.sector_id.cmp(&b.sector_id))
                });
            }
            if table {
                println!(
                    "Roman Public Survey Progress: {}/{} sectors started ({} complete, {} partial, {} open · Priority Queue: P1={} active, P2={} unexplained, P3={} ruled-out review; min PR batch: {})",
                    rep.verified_sectors,
                    rep.total_sectors,
                    rep.complete_sectors,
                    rep.partial_sectors,
                    rep.open_sectors,
                    rep.priority_followup_sectors,
                    rep.priority_p2_unexplained_sectors,
                    rep.priority_p3_ruled_out_sectors,
                    rep.recommended_min_batch
                );
                println!(
                    "Epoch Depth: {} / {} available exposures analyzed ({:.2}% · {} epochs / {} passes of 7 remaining)",
                    rep.verified_epochs_total,
                    rep.available_epochs_total,
                    rep.epoch_coverage_pct,
                    rep.remaining_epochs_total,
                    rep.remaining_passes_7ep_total
                );
                println!(
                    "{:<18} {:<6} {:<15} {:<5} {:>8} {:>3} {:>3} {:>3}  {:<22} CONTRIBUTORS (pioneer first)",
                    "SECTOR", "PROG", "REGION", "DET", "EPOCHS", "P1", "P2", "P3", "PRIORITY"
                );
                for s in &rep.sectors {
                    let ep_str = format!("{}/{}", s.verified_epochs, s.available_epochs);
                    println!(
                        "{:<18} {:<6} {:<15} {:<5} {:>8} {:>3} {:>3} {:>3}  {:<22} {}",
                        s.sector_id,
                        s.program_id,
                        s.region_id,
                        s.detector,
                        ep_str,
                        s.planet_candidates,
                        s.unexplained_signals,
                        s.ruled_out_signals,
                        s.priority,
                        if s.contributors.is_empty() {
                            "-".to_string()
                        } else {
                            s.contributors.join(",")
                        }
                    );
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            }
        }

        Commands::Batch { action } => match action {
            BatchAction::Plan {
                inventory,
                count,
                epochs,
                program,
                deepen,
                candidates_only,
                max_priority,
                allow_repeat,
                no_sync,
                ignore_open_prs,
                claim,
                no_claim,
                work_dir,
                out,
            } => {
                // Step 1: Automatically fetch the latest community inventory from the repo before
                // planning (when no explicit `--inventory` path was given and `--no-sync` is false)
                // so contributors avoid double-scanning sectors that were recently merged!
                if inventory.is_none() && !no_sync {
                    let cache_path = PathBuf::from("out/community_inventory_cache.json");
                    match roman_star_analyzer::share::sync_community_inventory(
                        roman_star_analyzer::share::DEFAULT_COMMUNITY_INVENTORY_URL,
                        &cache_path,
                    ) {
                        Ok(srep) => {
                            eprintln!(
                                "[sync] Community inventory synced ({}): {} verified sectors",
                                srep.status, srep.total_sectors
                            );
                        }
                        Err(e) => {
                            eprintln!(
                                "[sync] WARN: Could not refresh remote inventory ({e}); falling back to local inventory"
                            );
                        }
                    }
                }
                let inv_path = inventory
                    .unwrap_or_else(roman_star_analyzer::batch::resolve_default_inventory_path);
                let eff_max_p = max_priority.or(if candidates_only { Some(1) } else { None });
                // Step 2: Leave out sectors that someone already has in an open pull request.
                let mut in_flight = roman_star_analyzer::claims::InFlightSectors::new();
                let known: std::collections::BTreeSet<String> =
                    roman_star_analyzer::batch::canonical_survey_sectors(None)
                        .into_iter()
                        .map(|s| s.sector_id)
                        .collect();
                if !no_sync && !ignore_open_prs {
                    match roman_star_analyzer::claims::fetch_in_flight_sectors(
                        roman_star_analyzer::claims::DEFAULT_OPEN_PULLS_URL,
                        &known,
                    ) {
                        Ok(found) => {
                            eprintln!(
                                "[plan] {} sector(s) already in open pull requests",
                                found.len()
                            );
                            in_flight = found;
                        }
                        Err(e) => {
                            eprintln!(
                                "[plan] WARN: Could not check open pull requests ({e}); sectors in this plan may already be in flight"
                            );
                        }
                    }
                }
                let mut plan = roman_star_analyzer::batch::plan_contributor_batch_excluding(
                    &inv_path,
                    &out,
                    &work_dir,
                    count,
                    epochs,
                    program.as_deref(),
                    deepen || eff_max_p.is_some(),
                    eff_max_p,
                    allow_repeat,
                    &in_flight,
                    None,
                )
                .unwrap_or_else(|e| {
                    eprintln!("Batch plan failed: {e}");
                    std::process::exit(1);
                });
                // Step 3: Claim the sectors before hours of downloads start, not when they are done.
                if claim || (!no_claim && !no_sync && !ignore_open_prs && confirm_claim(&plan)) {
                    if let Err(e) = claim_plan(&mut plan, &out, &known) {
                        eprintln!("[claim] The plan was written, but not claimed: {e}");
                        std::process::exit(1);
                    }
                }
                println!("{}", serde_json::to_string_pretty(&plan).unwrap());
            }
            BatchAction::Run {
                plan,
                resume,
                forced_new_sources,
                raw_cache,
            } => {
                let rep = roman_star_analyzer::batch::run_contributor_batch_with_raw_cache(
                    &plan,
                    resume,
                    forced_new_sources,
                    raw_cache.as_deref(),
                )
                .unwrap_or_else(|e| {
                    eprintln!("Batch run failed: {e}");
                    std::process::exit(1);
                });
                println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                if rep.failed > 0 {
                    std::process::exit(2);
                }
            }
            BatchAction::Export {
                plan,
                contributor,
                out_root,
                force,
            } => {
                let rep = roman_star_analyzer::batch::export_contributor_batch(
                    &plan,
                    &contributor,
                    &out_root,
                    force,
                )
                .unwrap_or_else(|e| {
                    eprintln!("Batch export failed: {e}");
                    std::process::exit(1);
                });
                println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                if !rep.offline_policy_report.passed {
                    std::process::exit(2);
                }
            }
        },

        Commands::ExportSubmission {
            archives,
            query,
            track,
            aperture,
            out,
            enrich,
            allow_unverified,
            force,
        } => {
            let sub_track = roman_star_analyzer::submit::SubmissionTrack::from_name(&track)
                .unwrap_or_else(|| {
                    eprintln!("Unknown submission track '{track}' (use 'exoplanet' or 'variable')");
                    std::process::exit(1);
                });
            let ap = ApertureChoice::from_name(&aperture).unwrap_or_else(|| {
                eprintln!("Unknown aperture '{aperture}' (use r15, r25, r35, psf, or dia)");
                std::process::exit(1);
            });
            let cfg = roman_star_analyzer::submit::SubmissionConfig {
                track: sub_track,
                lookup: LookupConfig {
                    aperture: ap,
                    allow_online_resolve: enrich,
                    enrich_online: enrich,
                    fetch_rgb_cutouts: false,
                    ..Default::default()
                },
                require_verified_receipt: !allow_unverified,
                force,
            };
            let rep = roman_star_analyzer::submit::export_submission_bundle(
                &archives,
                &query,
                out.as_deref(),
                &cfg,
            )
            .unwrap_or_else(|e| {
                eprintln!("Export submission failed: {e}");
                std::process::exit(1);
            });
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            if !rep.eligible {
                std::process::exit(2);
            }
        }

        Commands::PackReleaseBlob {
            shard,
            out_dir,
            tag,
            strip,
        } => {
            let meta: roman_star_analyzer::share::ContributionMetadata = serde_json::from_slice(
                &std::fs::read(shard.join("contribution.json")).unwrap_or_else(|e| {
                    eprintln!(
                        "Failed to read contribution.json in '{}': {e}",
                        shard.display()
                    );
                    std::process::exit(1);
                }),
            )
            .unwrap_or_else(|e| {
                eprintln!("Invalid contribution.json: {e}");
                std::process::exit(1);
            });
            let (blob_path, blob_ref) = roman_star_analyzer::blob::pack_shard_blob(
                &shard,
                &out_dir,
                &meta.sector_id,
                &meta.contributor,
                &tag,
            )
            .unwrap_or_else(|e| {
                eprintln!("pack-release-blob failed: {e}");
                std::process::exit(1);
            });
            let bytes_freed = if strip {
                roman_star_analyzer::blob::write_blob_ref_and_strip_binaries(&shard, &blob_ref)
                    .unwrap_or_else(|e| {
                        eprintln!("Failed to strip binaries after packing: {e}");
                        std::process::exit(1);
                    })
            } else {
                0
            };
            println!(
                "{}",
                serde_json::json!({
                    "blobPath": blob_path.display().to_string(),
                    "bytesFreedFromGit": bytes_freed,
                    "blobRef": blob_ref,
                })
            );
        }

        Commands::Hydrate { shard, cache_dir } => {
            let cached =
                roman_star_analyzer::blob::hydrate_shard_to_cache(&shard, &cache_dir, true)
                    .unwrap_or_else(|e| {
                        eprintln!("hydrate failed: {e}");
                        std::process::exit(1);
                    });
            println!(
                "{}",
                serde_json::json!({
                    "shard": shard.display().to_string(),
                    "hydratedPath": cached.display().to_string(),
                })
            );
        }

        Commands::BackfillStamps {
            archive,
            cache_dir,
            buffer,
            max_epochs,
            gzip,
        } => {
            let rep = roman_star_analyzer::timeseries::backfill_candidate_stamps_with_options(
                &archive, &cache_dir, buffer, max_epochs, gzip,
            )
            .unwrap_or_else(|e| {
                eprintln!("backfill-stamps failed: {e}");
                std::process::exit(1);
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&rep).unwrap_or_else(|_| "{}".to_string())
            );
        }

        Commands::BackfillMoverMovies { archive } => {
            let n = roman_star_analyzer::timeseries::backfill_mover_movies(&archive)
                .unwrap_or_else(|e| {
                    eprintln!("backfill-mover-movies failed: {e}");
                    std::process::exit(1);
                });
            println!(
                "{}",
                serde_json::json!({ "archive": archive.display().to_string(), "moviesWritten": n })
            );
        }

        Commands::ExtractTarget {
            name,
            subtitle,
            ra,
            dec,
            size,
            sources_json,
            out,
            cache_dir,
            cleanup_downloads,
        } => {
            #[derive(serde::Deserialize)]
            struct TargetSources {
                primary: Vec<String>,
                #[serde(default)]
                red: Vec<String>,
                #[serde(default)]
                blue: Vec<String>,
            }
            let src: TargetSources =
                serde_json::from_slice(&std::fs::read(&sources_json).unwrap_or_else(|e| {
                    eprintln!("Failed to read {}: {e}", sources_json.display());
                    std::process::exit(1);
                }))
                .unwrap_or_else(|e| {
                    eprintln!("Invalid sources JSON {}: {e}", sources_json.display());
                    std::process::exit(1);
                });

            let manifest = roman_star_analyzer::cutout::extract_target_timelapse(
                &name,
                &subtitle,
                ra,
                dec,
                size,
                &src.primary,
                &src.red,
                &src.blue,
                &out,
                &cache_dir,
                cleanup_downloads,
            )
            .unwrap_or_else(|e| {
                eprintln!("extract-target failed: {e}");
                std::process::exit(1);
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&manifest).unwrap_or_default()
            );
        }

        Commands::FindMoving {
            sources_json,
            cache_dir,
            min_frames,
            min_speed_px_hr,
            max_speed_px_hr,
            out_json,
            ades_out,
        } => {
            let sources: Vec<String> =
                serde_json::from_slice(&std::fs::read(&sources_json).unwrap_or_else(|e| {
                    eprintln!("Failed to read {}: {e}", sources_json.display());
                    std::process::exit(1);
                }))
                .unwrap_or_else(|e| {
                    eprintln!("Invalid sources JSON {}: {e}", sources_json.display());
                    std::process::exit(1);
                });
            let report = roman_star_analyzer::cutout::find_moving_objects(
                &sources,
                &cache_dir,
                min_frames,
                min_speed_px_hr,
                max_speed_px_hr,
            )
            .unwrap_or_else(|e| {
                eprintln!("find-moving failed: {e}");
                std::process::exit(1);
            });
            let json = serde_json::to_string_pretty(&report).unwrap_or_default();
            if let Some(p) = out_json {
                if let Some(par) = p.parent() {
                    if !par.as_os_str().is_empty() {
                        if let Err(e) = std::fs::create_dir_all(par) {
                            eprintln!("Failed to create directory {}: {e}", par.display());
                            std::process::exit(1);
                        }
                    }
                }
                if let Err(e) = std::fs::write(&p, &json) {
                    eprintln!("Failed to write JSON {}: {e}", p.display());
                    std::process::exit(1);
                }
            }
            if let Some(ades_path) = ades_out {
                if let Some(par) = ades_path.parent() {
                    if !par.as_os_str().is_empty() {
                        if let Err(e) = std::fs::create_dir_all(par) {
                            eprintln!("Failed to create directory {}: {e}", par.display());
                            std::process::exit(1);
                        }
                    }
                }
                let psv = roman_star_analyzer::cutout::export_tracks_ades_psv(&report);
                if let Err(e) = std::fs::write(&ades_path, psv) {
                    eprintln!("Failed to write ADES PSV {}: {e}", ades_path.display());
                    std::process::exit(1);
                }
            }
            println!("{json}");
        }

        Commands::BenchmarkRecovery { trials, seed } => {
            let report =
                roman_star_analyzer::planet::run_synthetic_recovery_suite(trials.max(1), seed);
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        }

        Commands::BenchmarkArchive {
            archive,
            aperture,
            trials,
            seed,
            out_json,
        } => {
            let ap = roman_star_analyzer::archive::ApertureChoice::from_name(&aperture)
                .unwrap_or_else(|| {
                    eprintln!("Invalid --aperture '{aperture}' (expected r15, r25, r35, psf, dia)");
                    std::process::exit(2);
                });
            let archive_canon = std::fs::canonicalize(&archive).unwrap_or_else(|e| {
                eprintln!("Failed to resolve archive path {}: {e}", archive.display());
                std::process::exit(2);
            });
            if let Some(ref out_p) = out_json {
                // Strictly refuse writing `--out-json` inside, symlinked into, or hard-linked to
                // any file inside `--archive`.
                #[cfg(unix)]
                fn dir_contains_inode(dir: &std::path::Path, dev: u64, ino: u64) -> bool {
                    use std::os::unix::fs::MetadataExt;
                    let Ok(rd) = std::fs::read_dir(dir) else {
                        return false;
                    };
                    for ent in rd.flatten() {
                        let p = ent.path();
                        if let Ok(m) = std::fs::symlink_metadata(&p) {
                            if m.dev() == dev && m.ino() == ino {
                                return true;
                            }
                            if m.is_dir() && dir_contains_inode(&p, dev, ino) {
                                return true;
                            }
                        }
                    }
                    false
                }
                if let Ok(meta) = std::fs::symlink_metadata(out_p) {
                    if meta.file_type().is_symlink() {
                        eprintln!(
                            "Refusing to write --out-json through symlink {}",
                            out_p.display()
                        );
                        std::process::exit(2);
                    }
                    if let Ok(target_canon) = std::fs::canonicalize(out_p) {
                        if target_canon.starts_with(&archive_canon) {
                            eprintln!(
                                "Refusing to write --out-json inside input archive directory: {}",
                                out_p.display()
                            );
                            std::process::exit(2);
                        }
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        if dir_contains_inode(&archive_canon, meta.dev(), meta.ino()) {
                            eprintln!(
                                "Refusing to write --out-json to path hard-linked into input archive: {}",
                                out_p.display()
                            );
                            std::process::exit(2);
                        }
                    }
                }
                let out_abs = if out_p.is_absolute() {
                    out_p.clone()
                } else {
                    std::env::current_dir()
                        .unwrap_or_else(|_| std::path::PathBuf::from("."))
                        .join(out_p)
                };
                let mut ancestor = out_abs.parent();
                while let Some(anc) = ancestor {
                    if anc.exists() {
                        if let Ok(anc_canon) = std::fs::canonicalize(anc) {
                            if anc_canon.starts_with(&archive_canon) {
                                eprintln!(
                                    "Refusing to write --out-json inside input archive directory: {}",
                                    out_p.display()
                                );
                                std::process::exit(2);
                            }
                        }
                        break;
                    }
                    ancestor = anc.parent();
                }
            }
            let mut disposable_cache: Option<std::path::PathBuf> = None;
            let hydrated_path = if roman_star_analyzer::blob::is_thin_shard(&archive) {
                // Never hydrate into a path overlapping `--archive` (e.g. when CWD is inside the shard).
                let existing_default = std::path::Path::new("out/blob_cache");
                let reusable_cache = existing_default
                    .exists()
                    .then(|| std::fs::canonicalize(existing_default).ok())
                    .flatten()
                    .filter(|c| !c.starts_with(&archive_canon) && !archive_canon.starts_with(c));
                let cache_dir = if let Some(c) = reusable_cache {
                    c
                } else {
                    let uniq = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let tmp_cache = std::env::temp_dir().join(format!(
                        "roman_bench_cache_{}_{}",
                        std::process::id(),
                        uniq
                    ));
                    disposable_cache = Some(tmp_cache.clone());
                    tmp_cache
                };
                match roman_star_analyzer::blob::hydrate_shard_to_cache(&archive, &cache_dir, true)
                {
                    Ok(p) => p,
                    Err(e) => {
                        if let Some(ref dc) = disposable_cache {
                            let _ = std::fs::remove_dir_all(dc);
                        }
                        eprintln!("Failed to hydrate thin shard {}: {e}", archive.display());
                        std::process::exit(1);
                    }
                }
            } else {
                archive.clone()
            };
            let arc = roman_star_analyzer::archive::RomanArchive::open_existing(&hydrated_path)
                .unwrap_or_else(|e| {
                    if let Some(ref dc) = disposable_cache {
                        let _ = std::fs::remove_dir_all(dc);
                    }
                    eprintln!("Failed to open archive {}: {e}", hydrated_path.display());
                    std::process::exit(1);
                });
            let bcfg = roman_star_analyzer::timeseries::ArchiveBenchmarkConfig {
                aperture: ap,
                trials: trials.max(1),
                seed,
                ..Default::default()
            };
            let report = roman_star_analyzer::timeseries::benchmark_archive_recovery(&arc, &bcfg);
            if let Some(ref dc) = disposable_cache {
                let _ = std::fs::remove_dir_all(dc);
            }
            let report = report.unwrap_or_else(|e| {
                eprintln!("benchmark-archive failed: {e}");
                std::process::exit(1);
            });
            let json = serde_json::to_string_pretty(&report).unwrap_or_default();
            if let Some(out_p) = out_json {
                // Write atomically via a fresh sibling temp file + rename so an existing inode can
                // never be truncated in-place even under concurrent hard-link creation.
                let parent = out_p
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."));
                let uniq = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let tmp_out = parent.join(format!(
                    ".roman_bench_out_{}_{}.tmp",
                    std::process::id(),
                    uniq
                ));
                if let Err(e) =
                    std::fs::write(&tmp_out, &json).and_then(|()| std::fs::rename(&tmp_out, &out_p))
                {
                    let _ = std::fs::remove_file(&tmp_out);
                    eprintln!("Failed to write {}: {e}", out_p.display());
                    std::process::exit(1);
                }
            }
            println!("{json}");
        }

        Commands::LinkMovers {
            archive,
            min_frames,
            min_speed_px_hr,
            max_speed_px_hr,
            write_outputs,
            enrich_jpl,
        } => {
            let arc = roman_star_analyzer::archive::RomanArchive::open_existing(&archive)
                .unwrap_or_else(|e| {
                    eprintln!("Failed to open archive {}: {e}", archive.display());
                    std::process::exit(1);
                });
            let (report, _mask) = roman_star_analyzer::transients::link_movers_from_archive(
                &arc,
                min_frames,
                min_speed_px_hr,
                max_speed_px_hr,
                write_outputs,
            )
            .unwrap_or_else(|e| {
                eprintln!("link-movers failed: {e}");
                std::process::exit(1);
            });
            if enrich_jpl {
                let manifest = arc.load_manifest().unwrap_or_else(|e| {
                    eprintln!("Failed to load archive manifest for JPL enrichment: {e}");
                    std::process::exit(1);
                });
                let mut matches = Vec::new();
                for tr in &report.tracks {
                    if let Some(mid_pt) = tr.points.get(tr.points.len() / 2) {
                        if mid_pt.ra_deg.abs() > 1e-6 || mid_pt.dec_deg.abs() > 1e-6 {
                            let ep_opt = manifest.epochs.iter().find(|e| e.obs_id == mid_pt.obs_id);
                            let Some(pos_km) = ep_opt.and_then(|e| e.spacecraft_pos_km) else {
                                matches.push(serde_json::json!({
                                    "trackId": tr.track_id,
                                    "jplStatus": "UNAVAILABLE_NO_EPHEMERIS",
                                    "jplMatch": serde_json::Value::Null,
                                    "jplError": "Epoch lacks verified roman-l2-v5 geocentric ICRF spacecraft position vector required for JPL sb_ident.api xobs query",
                                }));
                                continue;
                            };
                            let frame = ep_opt.and_then(|e| e.ephemeris_reference_frame.as_deref());
                            if let Err(reason) =
                                roman_star_analyzer::registry::validate_jpl_geocentric_ephemeris(
                                    frame, pos_km,
                                )
                            {
                                matches.push(serde_json::json!({
                                    "trackId": tr.track_id,
                                    "jplStatus": "UNAVAILABLE_UNVERIFIED_EPHEMERIS",
                                    "jplMatch": serde_json::Value::Null,
                                    "jplError": reason,
                                }));
                                continue;
                            }
                            let vel_kms = ep_opt.and_then(|e| e.spacecraft_vel_kms);
                            match roman_star_analyzer::registry::query_jpl_sbident_l2(
                                mid_pt.ra_deg,
                                mid_pt.dec_deg,
                                &mid_pt.start_time,
                                2.0,
                                pos_km,
                                vel_kms,
                            ) {
                                Ok(Some(hit)) => matches.push(serde_json::json!({
                                    "trackId": tr.track_id,
                                    "jplStatus": "MATCHED",
                                    "jplMatch": hit,
                                    "jplError": serde_json::Value::Null,
                                })),
                                Ok(None) => matches.push(serde_json::json!({
                                    "trackId": tr.track_id,
                                    "jplStatus": "NO_MATCH",
                                    "jplMatch": serde_json::Value::Null,
                                    "jplError": serde_json::Value::Null,
                                })),
                                Err(err) => matches.push(serde_json::json!({
                                    "trackId": tr.track_id,
                                    "jplStatus": "ERROR",
                                    "jplMatch": serde_json::Value::Null,
                                    "jplError": err.to_string(),
                                })),
                            }
                        }
                    }
                }
                let out = serde_json::json!({
                    "report": report,
                    "jplMatches": matches,
                });
                println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            }
        }

        Commands::FindTransients {
            archive,
            min_detections,
            write_outputs,
        } => {
            let arc = roman_star_analyzer::archive::RomanArchive::open_existing(&archive)
                .unwrap_or_else(|e| {
                    eprintln!("Failed to open archive {}: {e}", archive.display());
                    std::process::exit(1);
                });
            let mask = roman_star_analyzer::transients::link_movers_from_archive(
                &arc, 5, 0.5, 1600.0, false,
            )
            .map(|(_, m)| m)
            .unwrap_or_default();
            let report = roman_star_analyzer::transients::find_new_source_transients(
                &arc,
                Some(&mask),
                min_detections,
                write_outputs,
            )
            .unwrap_or_else(|e| {
                eprintln!("find-transients failed: {e}");
                std::process::exit(1);
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        }

        Commands::LinkVisits {
            archive_a,
            archive_b,
            extra_archives,
            out_json,
        } => {
            let mut all_dirs = Vec::with_capacity(2 + extra_archives.len());
            all_dirs.push(archive_a);
            all_dirs.push(archive_b);
            all_dirs.extend(extra_archives);
            let report = roman_star_analyzer::transients::link_visits_cross_match(
                &all_dirs,
                out_json.as_deref(),
            )
            .unwrap_or_else(|e| {
                eprintln!("link-visits failed: {e}");
                std::process::exit(1);
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        }

        Commands::Cloud { action } => match action {
            CloudAction::Plan {
                preset,
                plan_id,
                contributor,
                aperture,
                max_stars,
                no_dumo,
                top_candidates,
                chunk_size,
                max_epochs,
                detectors,
                no_link_visits,
                no_detrend,
                s3_prefix,
                program_id,
                region_id,
                filter,
                out,
            } => {
                let opts = roman_star_analyzer::cloud::CloudPlanOptions {
                    preset,
                    plan_id,
                    contributor,
                    aperture,
                    max_stars,
                    use_dumo: !no_dumo,
                    top_candidates,
                    chunk_size,
                    max_epochs,
                    detectors,
                    link_visits: !no_link_visits,
                    detrend: !no_detrend,
                    custom_s3_prefix: s3_prefix,
                    custom_program_id: program_id,
                    custom_region_id: region_id,
                    custom_filter: filter,
                };
                let plan =
                    roman_star_analyzer::cloud::build_cloud_work_plan(&opts).unwrap_or_else(|e| {
                        eprintln!("cloud plan failed: {e}");
                        std::process::exit(1);
                    });
                if let Some(parent) = out.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let json = serde_json::to_string_pretty(&plan).unwrap_or_default();
                if let Err(e) = std::fs::write(&out, &json) {
                    eprintln!("Failed to write {}: {e}", out.display());
                    std::process::exit(1);
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "planPath": out.display().to_string(),
                        "planId": plan.plan_id,
                        "preset": plan.preset,
                        "aperture": plan.aperture,
                        "maxStars": plan.max_stars,
                        "useDumo": plan.use_dumo,
                        "targets": plan.targets.len(),
                        "estimate": plan.estimate,
                    }))
                    .unwrap_or_default()
                );
            }

            CloudAction::Run {
                plan,
                work_dir,
                workers,
                resume,
                gcs_run_uri,
                upload_binary_archives,
                prune_local_epochs,
                run_id,
            } => {
                let loaded = roman_star_analyzer::cloud::load_cloud_work_plan(&plan)
                    .unwrap_or_else(|e| {
                        eprintln!("Failed to load cloud plan {}: {e}", plan.display());
                        std::process::exit(1);
                    });
                let opts = roman_star_analyzer::cloud::CloudRunOptions {
                    work_dir,
                    workers,
                    resume,
                    gcs_run_uri,
                    upload_binary_archives,
                    prune_local_epochs,
                    run_id,
                };
                let prog = roman_star_analyzer::cloud::run_cloud_work_plan(&loaded, &opts)
                    .unwrap_or_else(|e| {
                        eprintln!("cloud run failed: {e}");
                        std::process::exit(1);
                    });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&prog).unwrap_or_default()
                );
                if prog.targets_failed > 0 {
                    std::process::exit(1);
                }
            }

            CloudAction::GcpLaunch {
                plan,
                project,
                zone,
                machine_type,
                disk_gb,
                disk_type,
                workers,
                max_hours,
                spot,
                no_auto_delete,
                thin_only,
                prune_local_epochs,
                repo_url,
                git_ref,
                bucket,
                run_id,
                vm_name,
                dry_run,
            } => {
                let opts = roman_star_analyzer::cloud::GcpLaunchOptions {
                    project,
                    zone,
                    machine_type,
                    disk_gb,
                    disk_type,
                    workers,
                    max_hours,
                    spot,
                    auto_delete: !no_auto_delete,
                    upload_binary_archives: !thin_only,
                    prune_local_epochs,
                    repo_url,
                    git_ref,
                    bucket,
                    run_id,
                    vm_name,
                    dry_run,
                };
                let summary = roman_star_analyzer::cloud::launch_gcp_cloud_run(&plan, &opts)
                    .unwrap_or_else(|e| {
                        eprintln!("cloud gcp-launch failed: {e}");
                        std::process::exit(1);
                    });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&summary).unwrap_or_default()
                );
            }

            CloudAction::GcpStatus {
                project,
                zone,
                run_id,
                vm,
                bucket,
            } => {
                let status = roman_star_analyzer::cloud::check_gcp_cloud_status(
                    &project,
                    &zone,
                    &run_id,
                    vm.as_deref(),
                    bucket.as_deref(),
                )
                .unwrap_or_else(|e| {
                    eprintln!("cloud gcp-status failed: {e}");
                    std::process::exit(1);
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status).unwrap_or_default()
                );
            }

            CloudAction::GcpFetch {
                project,
                run_id,
                out,
                bucket,
                include_archives,
            } => {
                let dir = roman_star_analyzer::cloud::fetch_gcp_cloud_run(
                    &project,
                    &run_id,
                    &out,
                    bucket.as_deref(),
                    include_archives,
                )
                .unwrap_or_else(|e| {
                    eprintln!("cloud gcp-fetch failed: {e}");
                    std::process::exit(1);
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "fetchedDir": dir.display().to_string(),
                        "runId": run_id,
                    }))
                    .unwrap_or_default()
                );
            }

            CloudAction::FleetSplit {
                plan,
                shards,
                out_dir,
            } => {
                let loaded = roman_star_analyzer::cloud::load_cloud_work_plan(&plan)
                    .unwrap_or_else(|e| {
                        eprintln!("Failed to load cloud plan {}: {e}", plan.display());
                        std::process::exit(1);
                    });
                let parts = roman_star_analyzer::cloud::split_work_plan_for_fleet(&loaded, shards);
                if let Err(e) = std::fs::create_dir_all(&out_dir) {
                    eprintln!("Failed to create {}: {e}", out_dir.display());
                    std::process::exit(1);
                }
                let mut manifest_shards = Vec::new();
                for (i, sub) in parts.iter().enumerate() {
                    let fname = format!("shard_{:02}.json", i + 1);
                    let path = out_dir.join(&fname);
                    let json = serde_json::to_string_pretty(sub).unwrap_or_default();
                    if let Err(e) = std::fs::write(&path, &json) {
                        eprintln!("Failed to write {}: {e}", path.display());
                        std::process::exit(1);
                    }
                    manifest_shards.push(serde_json::json!({
                        "shardIndex": i + 1,
                        "planId": sub.plan_id,
                        "planPath": path.display().to_string(),
                        "targets": sub.targets.len(),
                        "totalExposures": sub.estimate.total_exposures,
                        "estimatedDownloadGb": sub.estimate.estimated_download_gb,
                    }));
                }
                let manifest = serde_json::json!({
                    "parentPlanId": loaded.plan_id,
                    "preset": loaded.preset,
                    "shards": manifest_shards,
                });
                let _ = std::fs::write(
                    out_dir.join("fleet_manifest.json"),
                    serde_json::to_string_pretty(&manifest).unwrap_or_default(),
                );
                println!(
                    "{}",
                    serde_json::to_string_pretty(&manifest).unwrap_or_default()
                );
            }

            CloudAction::GcpDestroy { project, zone, vm } => {
                roman_star_analyzer::cloud::destroy_gcp_cloud_vm(&project, &zone, &vm)
                    .unwrap_or_else(|e| {
                        eprintln!("cloud gcp-destroy failed: {e}");
                        std::process::exit(1);
                    });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "deletedVm": vm,
                        "zone": zone,
                        "project": project,
                    }))
                    .unwrap_or_default()
                );
            }
        },

        Commands::Instrument { file } => {
            let prof = match file {
                Some(path) => roman_star_analyzer::instrument::InstrumentProfile::load(&path)
                    .unwrap_or_else(|e| {
                        eprintln!("Failed to load instrument profile {}: {e}", path.display());
                        std::process::exit(1);
                    }),
                None => roman_star_analyzer::instrument::InstrumentProfile::roman_wfi().clone(),
            };
            let out = serde_json::json!({
                "valid": true,
                "digest": prof.digest(),
                "computedPixelAreaSr": prof.computed_pixel_area_sr(),
                "profile": prof,
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        }
    }
}
