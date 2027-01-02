//! Optional local cache of downloaded Level-2 `.asdf` exposures (`batch run --raw-cache <DIR>`).
//!
//! Reprocessing a sector with a newer extractor otherwise downloads every exposure again (about
//! 207 MB each). A cached file is only used when its size and SHA-256 still match what was
//! recorded at download time and STScI still serves the same version (`ETag`). Zero-trust
//! verification never reads this cache: it always replays from STScI.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// What is recorded next to each cached exposure, as `<file>.asdf.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawCacheEntry {
    pub source_uri: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub version_id: Option<String>,
}

/// Paths of a cached exposure and its record, or `None` when `source_uri` has no usable file name.
fn entry_paths(cache_dir: &Path, source_uri: &str) -> Option<(PathBuf, PathBuf)> {
    let name = source_uri.rsplit('/').next()?;
    let safe = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    safe.then(|| (cache_dir.join(name), cache_dir.join(format!("{name}.json"))))
}

fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Returns the cached copy of `source_uri` if it is intact and current. `remote_etag` asks the
/// server for its current `ETag`; `None` (offline) accepts the cached version.
pub fn lookup<F>(
    cache_dir: &Path,
    source_uri: &str,
    remote_etag: F,
) -> Option<(PathBuf, RawCacheEntry)>
where
    F: FnOnce() -> Option<String>,
{
    let (path, record) = entry_paths(cache_dir, source_uri)?;
    let entry: RawCacheEntry = serde_json::from_slice(&fs::read(record).ok()?).ok()?;
    if entry.source_uri != source_uri || fs::metadata(&path).ok()?.len() != entry.bytes {
        return None;
    }
    if let (Some(cached), Some(remote)) = (&entry.etag, remote_etag()) {
        if *cached != remote {
            return None;
        }
    }
    (sha256_of(&path).ok()? == entry.sha256).then_some((path, entry))
}

/// Moves a finished download into the cache and returns its new path. The record is written last,
/// so an interrupted store is never mistaken for a complete one.
pub fn store(cache_dir: &Path, downloaded: &Path, entry: &RawCacheEntry) -> io::Result<PathBuf> {
    let (path, record) = entry_paths(cache_dir, &entry.source_uri).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("No usable file name in '{}'", entry.source_uri),
        )
    })?;
    fs::create_dir_all(cache_dir)?;
    if record.exists() {
        fs::remove_file(&record)?;
    }
    if fs::rename(downloaded, &path).is_err() {
        // The cache is usually on another drive than the scratch directory.
        let part = path.with_extension(format!("part{}", std::process::id()));
        let moved = fs::copy(downloaded, &part).and_then(|_| fs::rename(&part, &path));
        if let Err(e) = moved {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        let _ = fs::remove_file(downloaded);
    }
    fs::write(
        record,
        serde_json::to_vec_pretty(entry).map_err(io::Error::other)?,
    )?;
    Ok(path)
}
