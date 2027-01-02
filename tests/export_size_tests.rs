use roman_star_analyzer::share::fit_analysis_to_limits;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// A shard with `n` Proof Packets of about 1 kB each, ranked strongest first, one stamp per star
/// plus one star without a packet, and 10 kB of photometry.
fn write_shard(name: &str, n: usize, transit_at: Option<usize>) -> PathBuf {
    let root = PathBuf::from(format!("/tmp/roman_fit_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("analysis")).unwrap();
    fs::create_dir_all(root.join("epochs")).unwrap();
    fs::write(root.join("epochs").join("ep.bin"), vec![7u8; 10_000]).unwrap();
    let packets: Vec<Value> = (0..n)
        .map(|i| {
            let class = if transit_at == Some(i) {
                "transit_candidate"
            } else {
                "eclipsing_binary"
            };
            json!({"starId": 100 + i, "classification": class, "futureField": "x".repeat(900)})
        })
        .collect();
    let stars: serde_json::Map<String, Value> = (0..=n)
        .map(|i| ((100 + i).to_string(), json!({"obs": vec![0.5; 100]})))
        .collect();
    let write = |f: &str, v: &Value| {
        fs::write(
            root.join("analysis").join(f),
            serde_json::to_vec(v).unwrap(),
        )
        .unwrap()
    };
    write("proof_packets.json", &Value::Array(packets));
    write(
        "candidate_stamps.json",
        &json!({"schemaVersion": 1, "stampSize": 15, "stars": stars}),
    );
    root
}

fn read(root: &Path, file: &str) -> Value {
    serde_json::from_slice(&fs::read(root.join("analysis").join(file)).unwrap()).unwrap()
}

fn size(root: &Path, file: &str) -> u64 {
    fs::metadata(root.join("analysis").join(file))
        .unwrap()
        .len()
}

#[test]
fn shards_within_the_limits_are_left_alone() {
    let root = write_shard("ok", 20, None);
    let before = fs::read(root.join("analysis/proof_packets.json")).unwrap();
    assert_eq!(
        fit_analysis_to_limits(&root, 1 << 20, 1 << 20).unwrap(),
        None
    );
    assert_eq!(
        fs::read(root.join("analysis/proof_packets.json")).unwrap(),
        before
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn weakest_packets_and_their_stamps_are_dropped_to_fit() {
    for (name, max_file, max_total) in [("file", 12_000, 1 << 20), ("total", 1 << 20, 30_000)] {
        let root = write_shard(name, 20, None);
        let (kept, total) = fit_analysis_to_limits(&root, max_file, max_total)
            .unwrap()
            .unwrap();
        assert_eq!(total, 20);
        assert!(kept > 5 && kept < 20, "kept {kept}");

        let packets = read(&root, "proof_packets.json");
        let ids: Vec<u64> = packets
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["starId"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, (100..100 + kept as u64).collect::<Vec<_>>());
        assert_eq!(packets[0]["futureField"].as_str().unwrap().len(), 900);

        let stamps = read(&root, "candidate_stamps.json");
        assert_eq!(stamps["stampSize"], 15);
        assert_eq!(stamps["stars"].as_object().unwrap().len(), kept);

        let (p, s) = (
            size(&root, "proof_packets.json"),
            size(&root, "candidate_stamps.json"),
        );
        assert!(p <= max_file && s <= max_file && p + s + 10_000 <= max_total);
        assert_eq!(
            fs::read(root.join("epochs/ep.bin")).unwrap(),
            vec![7u8; 10_000]
        );
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn planet_candidates_are_never_dropped() {
    let root = write_shard("planet", 20, Some(17));
    let before = size(&root, "proof_packets.json");
    // Would fit with about 10 packets, but the transit candidate is number 18.
    assert_eq!(
        fit_analysis_to_limits(&root, 12_000, 1 << 20).unwrap(),
        None
    );
    assert_eq!(size(&root, "proof_packets.json"), before);

    let (kept, _) = fit_analysis_to_limits(&root, before - 1_500, 1 << 20)
        .unwrap()
        .unwrap();
    assert_eq!(kept, 18);
    let _ = fs::remove_dir_all(&root);
}
