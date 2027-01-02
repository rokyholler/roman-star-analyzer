pub mod archive;
pub mod batch;
pub mod blob;
pub mod catalog;
pub mod claims;
pub mod cloud;
pub mod confidence;
pub mod config;
pub mod cutout;
pub mod detect;
pub mod detrend;
pub mod epsf;
pub mod imgdb;
pub mod instrument;
pub mod io;
pub mod lookup;
pub mod planet;
pub mod rawcache;
pub mod registry;
pub mod share;
pub mod stats;
pub mod submit;
pub mod timeseries;
pub mod transients;
pub mod tsdb;

use config::{MosaicGeometry, Preset, TileBounds};
use detect::{detect_stars_rgb, detect_stars_rgb_full, detect_stars_rgb_with_analytics, Scratch};
use io::jpeg::TjDecompressor;
use io::tiles::{list_available_tiles, TileCoord, TileReader};
use stats::{
    DetectedStarDot, MacroGridScan, MacroStarDot, MacroTileCell, MosaicAnalytics, RunSummary,
    TileRecord, WorkerAgg,
};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Barrier, Mutex};
use std::thread;
use std::time::Instant;

const BATCH_SIZE: usize = 8;

/// Runs an end-to-end multi-threaded star count over a DeepZoom JPEG tile directory.
///
/// If `collect_records` is `true`, returns every per-tile `TileRecord` alongside
/// the aggregated `RunSummary` (useful for CSV/JSON heatmap export).
pub fn run_tile_mosaic(
    dir: &Path,
    preset: Preset,
    threads: usize,
    limit: usize,
    collect_records: bool,
    collect_analytics: bool,
) -> std::io::Result<(RunSummary, Vec<TileRecord>)> {
    let geom = MosaicGeometry::load_near(dir);
    let tiles = list_available_tiles(dir, &geom, limit);
    if tiles.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("No DeepZoom JPEG tiles found in {}", dir.display()),
        ));
    }

    let n_threads = threads.max(1).min(tiles.len());
    let cols = geom.cols();
    let cursor = AtomicUsize::new(0);
    let barrier = Barrier::new(n_threads + 1);

    let mut total = WorkerAgg::default();
    let elapsed_secs = thread::scope(|s| {
        let handles: Vec<_> = (0..n_threads)
            .map(|_| {
                s.spawn(|| {
                    let mut dec = TjDecompressor::new();
                    let mut reader = TileReader::new(dir);
                    let mut rgb_buf = vec![0u8; 264 * 264 * 3];
                    let mut scratch = Scratch::new();
                    let mut agg = WorkerAgg::default();

                    barrier.wait();

                    loop {
                        let start = cursor.fetch_add(BATCH_SIZE, Ordering::Relaxed);
                        if start >= tiles.len() {
                            break;
                        }
                        let end = (start + BATCH_SIZE).min(tiles.len());
                        for tc in &tiles[start..end] {
                            if let Ok(jpg) = reader.read(tc) {
                                if let Some((w, h)) = dec.decode_rgb(jpg, &mut rgb_buf) {
                                    let bounds = TileBounds::from_tile(tc.col, tc.row, w, h, &geom);
                                    let res = if collect_analytics {
                                        detect_stars_rgb_with_analytics(
                                            &rgb_buf[..w * h * 3],
                                            bounds,
                                            preset,
                                            &mut scratch,
                                            Some(&mut agg),
                                        )
                                    } else {
                                        detect_stars_rgb(
                                            &rgb_buf[..w * h * 3],
                                            bounds,
                                            preset,
                                            &mut scratch,
                                        )
                                    };
                                    agg.tiles_processed += 1;
                                    agg.total_stars += res.count;
                                    agg.total_bright += res.bright;
                                    agg.blue += res.blue;
                                    agg.white += res.white;
                                    agg.warm += res.warm;
                                    agg.red += res.red;
                                    agg.peak_tile = agg.peak_tile.max(res.count);
                                    agg.checksum +=
                                        res.count as u128 * (tc.row * cols + tc.col + 1) as u128;
                                    if collect_records || collect_analytics {
                                        agg.records.push(TileRecord {
                                            col: tc.col,
                                            row: tc.row,
                                            count: res.count,
                                            bright: res.bright,
                                            blue: res.blue,
                                            white: res.white,
                                            warm: res.warm,
                                            red: res.red,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    agg
                })
            })
            .collect();

        barrier.wait();
        let t0 = Instant::now();
        for h in handles {
            total.merge(h.join().expect("worker panicked"));
        }
        t0.elapsed().as_secs_f64()
    });

    let records = std::mem::take(&mut total.records);
    let analytics = if collect_analytics {
        Some(build_mosaic_analytics(&total, &records))
    } else {
        None
    };
    let summary = build_summary(
        "e2e",
        &geom.id,
        n_threads,
        preset,
        tiles.len(),
        elapsed_secs,
        &total,
        analytics,
    );
    Ok((summary, if collect_records { records } else { Vec::new() }))
}

struct DecodedTile {
    rgb: Vec<u8>,
    bounds: TileBounds,
    col: usize,
    row: usize,
}

/// Pre-decodes tiles into RAM and benchmarks pure multi-threaded star-detection
/// compute throughput (`repeats` full passes over `tiles`).
pub fn run_kernel_benchmark(
    dir: &Path,
    preset: Preset,
    threads: usize,
    limit: usize,
    repeats: usize,
) -> std::io::Result<RunSummary> {
    let geom = MosaicGeometry::load_near(dir);
    let tiles = list_available_tiles(dir, &geom, limit);
    if tiles.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("No DeepZoom JPEG tiles found in {}", dir.display()),
        ));
    }

    let n_threads = threads.max(1).min(tiles.len());
    let repeats = repeats.max(1);
    let cols = geom.cols();

    // Decode all target tiles in parallel before starting the compute timer.
    let decoded = decode_tiles_parallel(dir, &geom, &tiles, n_threads);

    let total_work = decoded.len() * repeats;
    let cursor = AtomicUsize::new(0);
    let barrier = Barrier::new(n_threads + 1);
    let mut total = WorkerAgg::default();

    let elapsed_secs = thread::scope(|s| {
        let handles: Vec<_> = (0..n_threads)
            .map(|_| {
                s.spawn(|| {
                    let mut scratch = Scratch::new();
                    let mut agg = WorkerAgg::default();
                    barrier.wait();

                    loop {
                        let start = cursor.fetch_add(BATCH_SIZE, Ordering::Relaxed);
                        if start >= total_work {
                            break;
                        }
                        let end = (start + BATCH_SIZE).min(total_work);
                        for work_i in start..end {
                            let rep = work_i / decoded.len();
                            let dt = &decoded[work_i - rep * decoded.len()];
                            let res = detect_stars_rgb(&dt.rgb, dt.bounds, preset, &mut scratch);
                            agg.tiles_processed += 1;
                            if rep == 0 {
                                agg.total_stars += res.count;
                                agg.total_bright += res.bright;
                                agg.blue += res.blue;
                                agg.white += res.white;
                                agg.warm += res.warm;
                                agg.red += res.red;
                                agg.peak_tile = agg.peak_tile.max(res.count);
                                agg.checksum +=
                                    res.count as u128 * (dt.row * cols + dt.col + 1) as u128;
                            }
                        }
                    }
                    agg
                })
            })
            .collect();

        barrier.wait();
        let t0 = Instant::now();
        for h in handles {
            total.merge(h.join().expect("worker panicked"));
        }
        t0.elapsed().as_secs_f64()
    });

    Ok(build_summary(
        "kernel",
        &geom.id,
        n_threads,
        preset,
        tiles.len(),
        elapsed_secs,
        &total,
        None,
    ))
}

fn decode_tiles_parallel(
    dir: &Path,
    geom: &MosaicGeometry,
    tiles: &[TileCoord],
    n_threads: usize,
) -> Vec<DecodedTile> {
    let cursor = AtomicUsize::new(0);
    let chunks: Vec<Vec<(usize, DecodedTile)>> = thread::scope(|s| {
        let handles: Vec<_> = (0..n_threads)
            .map(|_| {
                s.spawn(|| {
                    let mut dec = TjDecompressor::new();
                    let mut reader = TileReader::new(dir);
                    let mut local = Vec::new();
                    loop {
                        let start = cursor.fetch_add(16, Ordering::Relaxed);
                        if start >= tiles.len() {
                            break;
                        }
                        let end = (start + 16).min(tiles.len());
                        for (idx, tc) in tiles[start..end].iter().enumerate() {
                            if let Ok(jpg) = reader.read(tc) {
                                let mut rgb = Vec::new();
                                if let Some((w, h)) = dec.decode_rgb(jpg, &mut rgb) {
                                    rgb.truncate(w * h * 3);
                                    let bounds = TileBounds::from_tile(tc.col, tc.row, w, h, geom);
                                    local.push((
                                        start + idx,
                                        DecodedTile {
                                            rgb,
                                            bounds,
                                            col: tc.col,
                                            row: tc.row,
                                        },
                                    ));
                                }
                            }
                        }
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("decoder panicked"))
            .collect()
    });

    let mut ordered: Vec<(usize, DecodedTile)> = chunks.into_iter().flatten().collect();
    ordered.sort_unstable_by_key(|(idx, _)| *idx);
    ordered.into_iter().map(|(_, dt)| dt).collect()
}

fn build_mosaic_analytics(total: &WorkerAgg, records: &[TileRecord]) -> MosaicAnalytics {
    let mut empty_tiles = 0u64;
    let mut non_empty: Vec<u64> = Vec::with_capacity(records.len());
    let mut top: Vec<(usize, usize, u64)> = Vec::new();

    for r in records {
        if r.count == 0 {
            empty_tiles += 1;
        } else {
            non_empty.push(r.count);
            top.push((r.col, r.row, r.count));
        }
    }
    top.sort_unstable_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)).then(a.0.cmp(&b.0)));
    top.truncate(10);
    non_empty.sort_unstable();

    let pct = |p: usize| -> u64 {
        if non_empty.is_empty() {
            0
        } else {
            let idx = (non_empty.len() - 1) * p / 100;
            non_empty[idx]
        }
    };

    MosaicAnalytics {
        peak_luminance_hist: total.peak_luminance_hist,
        color_index_hist: total.color_index_hist,
        cmd_grid_8x8: total.cmd_grid_8x8,
        empty_tiles,
        non_empty_median_per_tile: pct(50),
        non_empty_p90_per_tile: pct(90),
        non_empty_p99_per_tile: pct(99),
        top_dense_tiles: top,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_summary(
    mode: &str,
    mosaic: &str,
    threads: usize,
    preset: Preset,
    unique_tiles: usize,
    elapsed_secs: f64,
    total: &WorkerAgg,
    analytics: Option<MosaicAnalytics>,
) -> RunSummary {
    let elapsed_ms = (elapsed_secs * 1000.0 * 100.0).round() / 100.0;
    let tiles_per_sec = if elapsed_secs > 0.0 {
        (total.tiles_processed as f64 / elapsed_secs).round() as u64
    } else {
        0
    };
    let avg_per_tile = if unique_tiles > 0 {
        ((total.total_stars as f64 / unique_tiles as f64) * 100.0).round() / 100.0
    } else {
        0.0
    };
    RunSummary {
        engine: "roman-star-analyzer".to_string(),
        mode: mode.to_string(),
        mosaic: mosaic.to_string(),
        threads,
        sensitivity: preset.name.to_string(),
        unique_tiles,
        tiles_processed: total.tiles_processed,
        elapsed_ms,
        tiles_per_sec,
        total_stars: total.total_stars,
        total_bright: total.total_bright,
        total_faint: total.total_stars.saturating_sub(total.total_bright),
        avg_per_tile,
        peak_tile: total.peak_tile,
        colors: [total.blue, total.white, total.warm, total.red],
        checksum: total.checksum.to_string(),
        analytics,
    }
}

#[derive(Default)]
struct CellWorkerAcc {
    l17_tiles: u64,
    stars: u64,
    bright: u64,
    colors: [u64; 4],
    best_sample_score: u64,
    sample_col: usize,
    sample_row: usize,
    dots: Vec<(f32, f32, f32, u8)>, // (u, v, strength, color)
}

/// Scans a DeepZoom mosaic grouped into a `grid_cols × grid_rows` visual macro-tile grid
/// at full multi-threaded Rust speed, invoking `on_cell` as each macro-tile completes.
pub fn run_tile_mosaic_grid<F>(
    dir: &Path,
    preset: Preset,
    threads: usize,
    grid_cols: usize,
    grid_rows: usize,
    mut on_cell: F,
) -> std::io::Result<MacroGridScan>
where
    F: FnMut(&MacroTileCell),
{
    let geom = MosaicGeometry::load_near(dir);
    let tiles = list_available_tiles(dir, &geom, 0);
    if tiles.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("No DeepZoom JPEG tiles found in {}", dir.display()),
        ));
    }

    let gcols = grid_cols.max(1);
    let grows = grid_rows.max(1);
    let total_cells = gcols * grows;
    let l17_cols = geom.cols().max(1);
    let l17_rows = geom.rows().max(1);

    // Partition L17 tiles into visual macro-cells in row-major sweep order.
    let mut cell_tiles: Vec<Vec<TileCoord>> = (0..total_cells).map(|_| Vec::new()).collect();
    for tc in tiles {
        let gx = ((tc.col * gcols) / l17_cols).min(gcols - 1);
        let gy = ((tc.row * grows) / l17_rows).min(grows - 1);
        cell_tiles[gy * gcols + gx].push(tc);
    }

    let n_threads = threads.max(1);
    let cell_cursors: Vec<AtomicUsize> = (0..total_cells).map(|_| AtomicUsize::new(0)).collect();
    let cell_partials: Mutex<Vec<CellWorkerAcc>> = Mutex::new(Vec::with_capacity(n_threads));
    let start_barrier = Barrier::new(n_threads + 1);
    let done_barrier = Barrier::new(n_threads + 1);

    let inv_w = 1.0f32 / (geom.width.max(1) as f32);
    let inv_h = 1.0f32 / (geom.height.max(1) as f32);
    let tile_step = geom.tile_size as f32;

    let mut completed_cells = Vec::with_capacity(total_cells);
    let mut grand_l17 = 0u64;
    let mut grand_stars = 0u64;
    let mut grand_bright = 0u64;
    let mut grand_colors = [0u64; 4];

    let elapsed_secs = thread::scope(|s| {
        for _ in 0..n_threads {
            s.spawn(|| {
                let mut dec = TjDecompressor::new();
                let mut reader = TileReader::new(dir);
                let mut rgb_buf = vec![0u8; 264 * 264 * 3];
                let mut scratch = Scratch::new();
                let mut tile_dots: Vec<DetectedStarDot> = Vec::with_capacity(4);

                for cell_idx in 0..total_cells {
                    start_barrier.wait();
                    let list = &cell_tiles[cell_idx];
                    let mut acc = CellWorkerAcc::default();
                    if !list.is_empty() {
                        acc.sample_col = list[0].col;
                        acc.sample_row = list[0].row;
                    }

                    loop {
                        let start = cell_cursors[cell_idx].fetch_add(4, Ordering::Relaxed);
                        if start >= list.len() {
                            break;
                        }
                        let end = (start + 4).min(list.len());
                        for tc in &list[start..end] {
                            if let Ok(jpg) = reader.read(tc) {
                                if let Some((w, h)) = dec.decode_rgb(jpg, &mut rgb_buf) {
                                    let bounds = TileBounds::from_tile(tc.col, tc.row, w, h, &geom);
                                    tile_dots.clear();
                                    let res = detect_stars_rgb_full(
                                        &rgb_buf[..w * h * 3],
                                        bounds,
                                        preset,
                                        &mut scratch,
                                        None,
                                        Some((&mut tile_dots, 3)),
                                    );
                                    acc.l17_tiles += 1;
                                    acc.stars += res.count;
                                    acc.bright += res.bright;
                                    acc.colors[0] += res.blue;
                                    acc.colors[1] += res.white;
                                    acc.colors[2] += res.warm;
                                    acc.colors[3] += res.red;

                                    let sample_score = res.bright * 4 + res.count;
                                    if sample_score > acc.best_sample_score {
                                        acc.best_sample_score = sample_score;
                                        acc.sample_col = tc.col;
                                        acc.sample_row = tc.row;
                                    }

                                    let base_x =
                                        tc.col as f32 * tile_step - bounds.trim_left as f32;
                                    let base_y = tc.row as f32 * tile_step - bounds.trim_top as f32;
                                    for d in &tile_dots {
                                        let u = ((base_x + d.x as f32) * inv_w).clamp(0.0, 1.0);
                                        let v = ((base_y + d.y as f32) * inv_h).clamp(0.0, 1.0);
                                        acc.dots.push((u, v, d.strength, d.color));
                                    }
                                }
                            }
                        }
                    }

                    if acc.dots.len() > 32 {
                        acc.dots.sort_unstable_by(|a, b| b.2.total_cmp(&a.2));
                        acc.dots.truncate(32);
                    }
                    cell_partials.lock().unwrap().push(acc);
                    done_barrier.wait();
                }
            });
        }

        let t0 = Instant::now();
        for cell_idx in 0..total_cells {
            start_barrier.wait();
            done_barrier.wait();

            let partials: Vec<CellWorkerAcc> = {
                let mut guard = cell_partials.lock().unwrap();
                std::mem::take(&mut *guard)
            };

            let mut l17_tiles = 0u64;
            let mut stars = 0u64;
            let mut bright = 0u64;
            let mut colors = [0u64; 4];
            let mut best_score = 0u64;
            let mut sample_col = (cell_idx % gcols) * l17_cols / gcols;
            let mut sample_row = (cell_idx / gcols) * l17_rows / grows;
            let mut all_dots: Vec<(f32, f32, f32, u8)> = Vec::new();

            for p in partials {
                l17_tiles += p.l17_tiles;
                stars += p.stars;
                bright += p.bright;
                for c in 0..4 {
                    colors[c] += p.colors[c];
                }
                if p.best_sample_score > best_score {
                    best_score = p.best_sample_score;
                    sample_col = p.sample_col;
                    sample_row = p.sample_row;
                }
                all_dots.extend(p.dots);
            }

            all_dots.sort_unstable_by(|a, b| b.2.total_cmp(&a.2));
            // Keep top 22 visually distinct brightest stars inside this macro-tile.
            let mut top_stars: Vec<MacroStarDot> = Vec::with_capacity(22);
            let max_str = all_dots.first().map(|d| d.2).unwrap_or(1.0).max(1.0);
            let min_sep2 = (0.0045f32).powi(2);
            for (u, v, strength, c) in all_dots {
                if top_stars.len() >= 22 {
                    break;
                }
                let too_close = top_stars.iter().any(|ex| {
                    let du = ex.u - u;
                    let dv = ex.v - v;
                    du * du + dv * dv < min_sep2
                });
                if too_close {
                    continue;
                }
                top_stars.push(MacroStarDot {
                    u: (u * 10_000.0).round() / 10_000.0,
                    v: (v * 10_000.0).round() / 10_000.0,
                    r: ((strength / max_str).clamp(0.2, 1.0) * 100.0).round() / 100.0,
                    c,
                });
            }

            let cell = MacroTileCell {
                gx: cell_idx % gcols,
                gy: cell_idx / gcols,
                index: cell_idx,
                total_cells,
                l17_tiles,
                stars,
                bright,
                colors,
                sample_col,
                sample_row,
                top_stars,
            };

            grand_l17 += l17_tiles;
            grand_stars += stars;
            grand_bright += bright;
            for c in 0..4 {
                grand_colors[c] += colors[c];
            }

            on_cell(&cell);
            completed_cells.push(cell);
        }
        t0.elapsed().as_secs_f64()
    });

    let elapsed_ms = (elapsed_secs * 1000.0 * 100.0).round() / 100.0;
    let tiles_per_sec = if elapsed_secs > 0.0 {
        (grand_l17 as f64 / elapsed_secs).round() as u64
    } else {
        0
    };

    Ok(MacroGridScan {
        mosaic: geom.id,
        sensitivity: preset.name.to_string(),
        width: geom.width,
        height: geom.height,
        l17_cols,
        l17_rows,
        l17_total_tiles: grand_l17,
        grid_cols: gcols,
        grid_rows: grows,
        elapsed_ms,
        tiles_per_sec,
        total_stars: grand_stars,
        total_bright: grand_bright,
        colors: grand_colors,
        cells: completed_cells,
    })
}
