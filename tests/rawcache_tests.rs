use roman_star_analyzer::rawcache::{lookup, store, RawCacheEntry};
use std::fs;
use std::path::PathBuf;

const URI: &str = "https://stpubdata.s3.amazonaws.com/roman/public/1018/L2/r01_0001_wfi01_cal.asdf";
const SHA_OF_HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn entry(uri: &str) -> RawCacheEntry {
    RawCacheEntry {
        source_uri: uri.to_string(),
        bytes: 5,
        sha256: SHA_OF_HELLO.to_string(),
        etag: Some("v1".to_string()),
        version_id: None,
    }
}

fn setup(name: &str) -> (PathBuf, PathBuf) {
    let root = PathBuf::from(format!("/tmp/roman_rawcache_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let download = root.join("epoch_0000.asdf");
    fs::write(&download, b"hello").unwrap();
    (root.join("cache"), download)
}

#[test]
fn stored_exposures_are_reused_while_the_server_still_has_that_version() {
    let (cache, download) = setup("hit");
    assert!(lookup(&cache, URI, || None).is_none());

    let path = store(&cache, &download, &entry(URI)).unwrap();
    assert!(
        !download.exists(),
        "the scratch copy is moved, not duplicated"
    );
    for etag in [Some("v1".to_string()), None] {
        let (hit, recorded) = lookup(&cache, URI, || etag).unwrap();
        assert_eq!(hit, path);
        assert_eq!(recorded, entry(URI));
    }
    assert!(lookup(&cache, URI, || Some("v2".to_string())).is_none());

    // Same file name from a different place is a different exposure.
    let other = URI.replace("public", "other");
    assert!(lookup(&cache, &other, || None).is_none());
    let _ = fs::remove_dir_all(cache.parent().unwrap());
}

#[test]
fn damaged_or_half_written_exposures_are_not_used() {
    let (cache, download) = setup("damaged");
    let path = store(&cache, &download, &entry(URI)).unwrap();

    fs::write(&path, b"hellO").unwrap();
    assert!(lookup(&cache, URI, || None).is_none(), "changed content");
    fs::write(&path, b"hel").unwrap();
    assert!(lookup(&cache, URI, || None).is_none(), "truncated");

    fs::write(&path, b"hello").unwrap();
    assert!(lookup(&cache, URI, || None).is_some());
    fs::remove_file(cache.join("r01_0001_wfi01_cal.asdf.json")).unwrap();
    assert!(lookup(&cache, URI, || None).is_none(), "no record");
    let _ = fs::remove_dir_all(cache.parent().unwrap());
}

#[test]
fn unsafe_file_names_are_refused_and_the_download_is_left_in_place() {
    let (cache, download) = setup("unsafe");
    for uri in [
        "https://host/dir/",
        "https://host/..",
        "https://host/a b.asdf",
    ] {
        assert!(store(&cache, &download, &entry(uri)).is_err(), "{uri}");
        assert!(download.exists());
    }
    let _ = fs::remove_dir_all(cache.parent().unwrap());
}
