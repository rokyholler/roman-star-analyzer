use roman_star_analyzer::batch::{canonical_survey_sectors, plan_contributor_batch_excluding};
use roman_star_analyzer::claims::{
    claim_sectors_with, fetch_in_flight_sectors, in_flight_sectors_with, sector_id_in_path,
    sector_ids_in_text, InFlightSectors,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;

const PULLS: &str = "https://api.github.com/repos/o/r/pulls";
/// 2027-01-10T00:00:00Z
const NOW: f64 = 1_799_539_200.0;

fn known() -> BTreeSet<String> {
    canonical_survey_sectors(None)
        .into_iter()
        .map(|s| s.sector_id)
        .collect()
}

#[test]
fn sector_ids_match_whole_words_and_legacy_names_only() {
    let text = "Deepen `lmc_1018_wfi03`, GBTDS_F2_WFI11 and lmc_1018_wfi04_21h. \
                Not lmc_1018_wfi012, lmc_1018_wfi99 or wfi05.";
    let found: Vec<String> = sector_ids_in_text(text, &known()).into_iter().collect();
    assert_eq!(
        found,
        ["gbtds_f2_wfi11", "lmc_1018_wfi03", "lmc_1018_wfi04"]
    );

    let path = |p: &str| sector_id_in_path(p, &known());
    assert_eq!(
        path("contributions/lmc_1018_wfi07_21h/alice/manifest.json").as_deref(),
        Some("lmc_1018_wfi07")
    );
    assert_eq!(path("contributions/unknown/alice/manifest.json"), None);
    assert_eq!(path("src/lmc_1018_wfi07/mod.rs"), None);
}

#[test]
fn open_pull_requests_are_read_from_text_first_and_changed_files_second() {
    // #7 is a draft claim without files, #8 only says what it covers through its changed files
    // (spread over two pages), #9 is a code change, and #10 has no description at all.
    let mut first_page = vec![r#"{"filename":"README.md"}"#.to_string(); 99];
    first_page.push(r#"{"filename":"contributions/gbtds_f1_wfi02/bob/manifest.json"}"#.into());
    let responses: BTreeMap<String, String> = [
        (
            format!("{PULLS}?state=open&per_page=100&page=1"),
            r#"[{"number":7,"title":"Claim","body":"Starting lmc_1018_wfi03","draft":true},
                {"number":8,"title":"Contribute 2 sectors","body":"Verified."},
                {"number":9,"title":"Fix typo","body":"lmc docs"},
                {"number":10,"title":"Deepen lmc_1018_wfi03 and lmc_1018_wfi04","body":null}]"#
                .to_string(),
        ),
        (
            format!("{PULLS}/8/files?per_page=100&page=1"),
            format!("[{}]", first_page.join(",")),
        ),
        (
            format!("{PULLS}/8/files?per_page=100&page=2"),
            r#"[{"filename":"contributions/gbtds_f1_wfi03/bob/manifest.json"}]"#.to_string(),
        ),
        (
            format!("{PULLS}/9/files?per_page=100&page=1"),
            r#"[{"filename":"docs/typo.md"}]"#.to_string(),
        ),
    ]
    .into();

    let mut requested = Vec::new();
    let found = in_flight_sectors_with(PULLS, &known(), NOW, |url| {
        requested.push(url.to_string());
        responses
            .get(url)
            .map(|body| body.clone().into_bytes())
            .ok_or_else(|| io::Error::other(format!("unexpected request {url}")))
    })
    .unwrap();

    let expected: InFlightSectors = [
        ("gbtds_f1_wfi02".to_string(), 8),
        ("gbtds_f1_wfi03".to_string(), 8),
        ("lmc_1018_wfi03".to_string(), 7),
        ("lmc_1018_wfi04".to_string(), 10),
    ]
    .into();
    assert_eq!(found, expected);
    assert_eq!(requested.len(), responses.len(), "no wasted API requests");
}

#[test]
fn unexpected_responses_and_insecure_urls_are_errors() {
    let rate_limited = in_flight_sectors_with(PULLS, &known(), NOW, |_| {
        Ok(br#"{"message":"API rate limit exceeded"}"#.to_vec())
    });
    assert!(rate_limited.is_err());
    assert!(fetch_in_flight_sectors("http://api.github.com/x", &known()).is_err());
}

#[test]
fn planner_skips_sectors_in_open_pull_requests() {
    let root = PathBuf::from(format!("/tmp/roman_claims_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    let mut preloaded: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for spec in canonical_survey_sectors(Some("1054")) {
        let wfi = spec.sector_id.rsplit('_').next().unwrap().to_string();
        let keys = preloaded.entry(spec.s3_prefix.clone()).or_default();
        for pass in ["002", "003"] {
            for visit in 1..=30u32 {
                keys.push(format!(
                    "roman/public/1054/L2/r0105402002001{pass}{visit:03}_0001_{wfi}_f146_cal.asdf"
                ));
            }
        }
    }
    for keys in preloaded.values_mut() {
        keys.sort();
        keys.dedup();
    }

    let plan = |count: usize, in_flight: &InFlightSectors| {
        plan_contributor_batch_excluding(
            &root.join("missing_inventory.json"),
            &root.join("plan.json"),
            &root.join("work"),
            count,
            7,
            Some("1054"),
            false,
            None,
            false,
            in_flight,
            Some(&preloaded),
        )
    };
    let ids = |p: roman_star_analyzer::batch::BatchPlan| -> Vec<String> {
        p.tasks.into_iter().map(|t| t.sector_id).collect()
    };

    let free = ids(plan(3, &InFlightSectors::new()).unwrap());
    assert_eq!(free.len(), 3);

    // The batch is filled up with the next sectors instead of coming back shorter.
    let taken: InFlightSectors = free[..2].iter().map(|s| (s.clone(), 42)).collect();
    let next = ids(plan(3, &taken).unwrap());
    assert_eq!(next.len(), 3);
    assert!(next.iter().all(|s| !taken.contains_key(s)));
    assert_eq!(next[0], free[2]);

    // Everything taken: say so instead of claiming that there is no data.
    let all: InFlightSectors = canonical_survey_sectors(Some("1054"))
        .into_iter()
        .map(|s| (s.sector_id, 42))
        .collect();
    let err = plan(3, &all).unwrap_err().to_string();
    assert!(err.contains("open pull request"), "{err}");
    assert!(err.contains("--ignore-open-prs"), "{err}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn abandoned_drafts_expire_but_real_pull_requests_do_not() {
    let pulls = r#"[
        {"number":1,"title":"Claim lmc_1018_wfi01","draft":true,"updated_at":"2027-01-02T00:00:00Z"},
        {"number":2,"title":"Claim lmc_1018_wfi02","draft":true,"updated_at":"2027-01-04T00:00:00Z"},
        {"number":3,"title":"Deepen lmc_1018_wfi03","draft":false,"updated_at":"2026-12-01T00:00:00Z"},
        {"number":9,"title":"Claim lmc_1018_wfi02","draft":true,"updated_at":"2027-01-09T00:00:00Z"}]"#;
    let found = in_flight_sectors_with(PULLS, &known(), NOW, |_| Ok(pulls.into())).unwrap();
    let expected: InFlightSectors = [
        ("lmc_1018_wfi02".to_string(), 2),
        ("lmc_1018_wfi03".to_string(), 3),
    ]
    .into();
    assert_eq!(found, expected);
}

/// Claims two sectors against a pretend GitHub where `others` is already open, and returns the
/// outcome together with every change that was sent.
fn claim_against(others: &str) -> (roman_star_analyzer::claims::Claim, Vec<(String, Value)>) {
    let sectors: BTreeSet<String> = ["lmc_1018_wfi01", "lmc_1018_wfi02"]
        .map(String::from)
        .into();
    let mut sent = Vec::new();
    let claim = claim_sectors_with(&sectors, &known(), "claim/1", &mut |method: &str,
                                                                        path: &str,
                                                                        body: Option<
        &Value,
    >| {
        if let Some(body) = body {
            sent.push((format!("{method} {path}"), body.clone()));
        }
        let reply = match (method, path) {
            ("GET", "user") => r#"{"login":"alice"}"#.to_string(),
            ("POST", p) if p.ends_with("/forks") => r#"{"full_name":"alice/fork"}"#.into(),
            ("GET", "repos/alice/fork/commits/main") => {
                r#"{"sha":"aaa","commit":{"tree":{"sha":"ttt"}}}"#.into()
            }
            ("POST", "repos/alice/fork/git/commits") => r#"{"sha":"ccc"}"#.into(),
            ("POST", "repos/alice/fork/git/refs") => "{}".into(),
            ("POST", p) if p.ends_with("/pulls") => {
                r#"{"number":50,"html_url":"https://github.com/pr/50"}"#.into()
            }
            ("GET", p) if p.contains("/pulls?state=open") => format!(
                r#"[{{"number":50,"title":"Claim 2 sectors","draft":true,
                         "body":"`lmc_1018_wfi01` `lmc_1018_wfi02`"}}{others}]"#
            ),
            ("PATCH", p) if p.ends_with("/pulls/50") => "{}".into(),
            other => return Err(io::Error::other(format!("unexpected call {other:?}"))),
        };
        Ok(reply.into_bytes())
    })
    .unwrap();
    (claim, sent)
}

#[test]
fn claiming_opens_a_draft_that_other_planners_recognise() {
    // A later claim (#51) of the same sector does not matter.
    let (claim, sent) = claim_against(r#",{"number":51,"title":"Claim lmc_1018_wfi01"}"#);
    assert_eq!(claim.url.as_deref(), Some("https://github.com/pr/50"));
    assert_eq!(claim.branch, ("alice/fork".into(), "claim/1".into()));
    assert!(claim.lost.is_empty());

    let commit = &sent[1].1;
    assert_eq!(commit["tree"], "ttt", "the commit must not change any file");
    assert_eq!(commit["parents"][0], "aaa");
    assert_eq!(sent[2].1["ref"], "refs/heads/claim/1");
    let pr = &sent[3].1;
    assert_eq!(pr["draft"], true);
    assert_eq!(pr["head"], "alice:claim/1");
    let found = sector_ids_in_text(pr["body"].as_str().unwrap(), &known());
    assert_eq!(found.len(), 2);
    assert_eq!(sent.len(), 4, "nothing to correct afterwards");
}

#[test]
fn sectors_claimed_first_by_someone_else_are_given_up() {
    let (claim, sent) = claim_against(r#",{"number":49,"title":"Claim lmc_1018_wfi02"}"#);
    assert!(claim.url.is_some());
    assert_eq!(claim.lost, [("lmc_1018_wfi02".to_string(), 49)].into());
    let (call, update) = sent.last().unwrap();
    assert!(call.starts_with("PATCH"));
    let left = sector_ids_in_text(update["body"].as_str().unwrap(), &known());
    assert_eq!(left, ["lmc_1018_wfi01".to_string()].into());

    let both = r#",{"number":49,"title":"Claim lmc_1018_wfi01 lmc_1018_wfi02"}"#;
    let (claim, sent) = claim_against(both);
    assert_eq!((claim.url, claim.lost.len()), (None, 2));
    assert_eq!(sent.last().unwrap().1["state"], "closed");
}
