//! Sectors already in flight in the community repo's open pull requests.
//!
//! `batch plan` skips these so two contributors never download and scan the same detector at the
//! same time (see issue #32). A sector counts as in flight when an open pull request, draft or
//! not, either names it in its title / description or changes files under
//! `contributions/<sector_id>/`. A *draft* pull request that lists sector IDs is therefore enough
//! to claim them before the scan is finished, and [`claim_sectors`] opens one through the GitHub
//! CLI. Drafts that nobody touched for [`CLAIM_EXPIRY_DAYS`] no longer count, so an abandoned
//! claim cannot block a sector forever.

use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::process::Command;

/// Open pull requests of the community repo (GitHub REST API, no token required).
pub const DEFAULT_OPEN_PULLS_URL: &str =
    "https://api.github.com/repos/kkollsga/roman-star-analyzer/pulls";

const PER_PAGE: usize = 100;
/// GitHub never lists more than 3,000 changed files per pull request.
const MAX_FILE_PAGES: usize = 30;
const MAX_PULL_PAGES: usize = 10;

/// Repository that claims are opened against.
pub const COMMUNITY_REPO: &str = "kkollsga/roman-star-analyzer";
/// A draft pull request without any activity for this long is treated as abandoned.
pub const CLAIM_EXPIRY_DAYS: u64 = 7;

/// Sector ID -> number of the open pull request that is already working on it.
pub type InFlightSectors = BTreeMap<String, u64>;

#[derive(Debug, Clone, Deserialize)]
struct PullRequest {
    number: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    updated_at: Option<String>,
}

impl PullRequest {
    fn is_abandoned_draft(&self, now_unix: f64) -> bool {
        self.draft
            && self
                .updated_at
                .as_deref()
                .and_then(crate::cutout::parse_iso_seconds)
                .is_some_and(|t| now_unix - t > (CLAIM_EXPIRY_DAYS * 86_400) as f64)
    }
}

#[derive(Debug, Clone, Deserialize)]
struct PullRequestFile {
    filename: String,
}

/// Legacy LMC shards used a `_21h` suffix for the same detector.
fn canonical_sector_id(id: &str) -> &str {
    id.strip_suffix("_21h").unwrap_or(id)
}

/// Finds every known sector ID written out in free text. IDs must match as whole words, so
/// `lmc_1018_wfi01` is not found inside `lmc_1018_wfi012`.
pub fn sector_ids_in_text(text: &str, known: &BTreeSet<String>) -> BTreeSet<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map(|word| word.trim_matches('_').to_ascii_lowercase())
        .map(|word| canonical_sector_id(&word).to_string())
        .filter(|word| known.contains(word))
        .collect()
}

/// Extracts the sector ID from a `contributions/<sector_id>/<handle>/...` path.
pub fn sector_id_in_path(path: &str, known: &BTreeSet<String>) -> Option<String> {
    let sector = path.strip_prefix("contributions/")?.split('/').next()?;
    let sector = canonical_sector_id(sector);
    known.contains(sector).then(|| sector.to_string())
}

/// Lists the sectors covered by open pull requests; where several cover the same sector, the one
/// opened first counts. `now_unix` decides which drafts are abandoned. `get` performs one GET request and returns the
/// response body, which keeps this testable offline.
pub fn in_flight_sectors_with<F>(
    pulls_url: &str,
    known: &BTreeSet<String>,
    now_unix: f64,
    mut get: F,
) -> io::Result<InFlightSectors>
where
    F: FnMut(&str) -> io::Result<Vec<u8>>,
{
    fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> io::Result<Vec<T>> {
        serde_json::from_slice(body).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unexpected GitHub response: {e}"),
            )
        })
    }

    let mut pulls: Vec<PullRequest> = Vec::new();
    for page in 1..=MAX_PULL_PAGES {
        let batch: Vec<PullRequest> = parse(&get(&format!(
            "{pulls_url}?state=open&per_page={PER_PAGE}&page={page}"
        ))?)?;
        let last = batch.len() < PER_PAGE;
        pulls.extend(batch);
        if last {
            break;
        }
    }

    let mut in_flight = InFlightSectors::new();
    for pr in pulls {
        if pr.is_abandoned_draft(now_unix) {
            continue;
        }
        let text = format!(
            "{}\n{}",
            pr.title.as_deref().unwrap_or_default(),
            pr.body.as_deref().unwrap_or_default()
        );
        let mut sectors = sector_ids_in_text(&text, known);
        // Only spend extra requests on pull requests that do not say what they cover:
        // unauthenticated GitHub API access is limited to 60 requests per hour.
        if sectors.is_empty() {
            for page in 1..=MAX_FILE_PAGES {
                let files: Vec<PullRequestFile> = parse(&get(&format!(
                    "{pulls_url}/{}/files?per_page={PER_PAGE}&page={page}",
                    pr.number
                ))?)?;
                let last = files.len() < PER_PAGE;
                sectors.extend(
                    files
                        .iter()
                        .filter_map(|f| sector_id_in_path(&f.filename, known)),
                );
                if last {
                    break;
                }
            }
        }
        for sector in sectors {
            in_flight
                .entry(sector)
                .and_modify(|first| *first = pr.number.min(*first))
                .or_insert(pr.number);
        }
    }
    Ok(in_flight)
}

/// Lists the sectors covered by open pull requests at `pulls_url` using `curl`.
pub fn fetch_in_flight_sectors(
    pulls_url: &str,
    known: &BTreeSet<String>,
) -> io::Result<InFlightSectors> {
    if !pulls_url.starts_with("https://") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Open pull request URL must use https://",
        ));
    }
    in_flight_sectors_with(pulls_url, known, unix_now(), |url| {
        let out = Command::new("curl")
            .args(["-fsSL", "--max-time", "15"])
            .args(["-H", "Accept: application/vnd.github+json"])
            .args(["-H", "User-Agent: roman-star-analyzer"])
            .arg(url)
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "GitHub request failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(out.stdout)
    })
}

fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// One GitHub REST call: method, path and optional JSON body.
pub type ApiCall<'a> =
    dyn FnMut(&str, &str, Option<&serde_json::Value>) -> io::Result<Vec<u8>> + 'a;

/// Outcome of [`claim_sectors`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// Draft pull request holding the claim, or `None` when every sector was already taken.
    pub url: Option<String>,
    /// Branch to push the finished shards to (`<owner>/<repo>`, `<branch>`).
    pub branch: (String, String),
    /// Sectors that someone else claimed first, with their pull request number.
    pub lost: InFlightSectors,
}

fn claim_text(sectors: &BTreeSet<String>) -> (String, String) {
    let title = match sectors.len() {
        1 => format!("Claim {}", sectors.iter().next().unwrap()),
        n => format!("Claim {n} sectors"),
    };
    let list: String = sectors.iter().map(|s| format!("- `{s}`\n")).collect();
    let body = format!(
        "I am scanning these sectors now:\n\n{list}\nOpened by `batch plan`, which skips them for \
         everyone else while this is open. The finished shards will be pushed here. Without \
         activity the claim expires after {CLAIM_EXPIRY_DAYS} days.\n"
    );
    (title, body)
}

/// Claims `sectors` by opening a draft pull request from an empty commit on the user's fork.
///
/// Two people can plan at the same moment, so the open pull requests are read again afterwards:
/// whoever opened first keeps a sector, and it is dropped from the later claim.
pub fn claim_sectors_with(
    sectors: &BTreeSet<String>,
    known: &BTreeSet<String>,
    branch: &str,
    api: &mut ApiCall,
) -> io::Result<Claim> {
    fn field(body: &[u8], pointer: &str) -> io::Result<String> {
        serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| {
                let v = v.pointer(pointer)?;
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("GitHub response has no {pointer}"),
                )
            })
    }

    let login = field(&api("GET", "user", None)?, "/login")?;
    let owner = COMMUNITY_REPO.split('/').next().unwrap_or_default();
    // Creating a fork that already exists returns the existing one.
    let fork = if login.eq_ignore_ascii_case(owner) {
        COMMUNITY_REPO.to_string()
    } else {
        let path = format!("repos/{COMMUNITY_REPO}/forks");
        field(&api("POST", &path, Some(&json!({})))?, "/full_name")?
    };

    // An empty commit on top of the fork's own main: a pull request needs at least one commit.
    let head = api("GET", &format!("repos/{fork}/commits/main"), None)?;
    let (parent, tree) = (field(&head, "/sha")?, field(&head, "/commit/tree/sha")?);
    let (title, body) = claim_text(sectors);
    let commit = json!({"message": title, "tree": tree, "parents": [parent]});
    let commit = api("POST", &format!("repos/{fork}/git/commits"), Some(&commit))?;
    let new_ref = json!({"ref": format!("refs/heads/{branch}"), "sha": field(&commit, "/sha")?});
    api("POST", &format!("repos/{fork}/git/refs"), Some(&new_ref))?;
    let pr = json!({
        "title": title, "body": body, "head": format!("{login}:{branch}"), "base": "main",
        "draft": true,
    });
    let pr = api("POST", &format!("repos/{COMMUNITY_REPO}/pulls"), Some(&pr))?;
    let url = field(&pr, "/html_url")?;
    let number: u64 = field(&pr, "/number")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid pull request number"))?;

    let pulls = format!("repos/{COMMUNITY_REPO}/pulls");
    let open = in_flight_sectors_with(&pulls, known, unix_now(), |path| api("GET", path, None))?;
    let lost: InFlightSectors = open
        .into_iter()
        .filter(|(sector, first)| sectors.contains(sector) && *first < number)
        .collect();
    let kept: BTreeSet<String> = sectors
        .iter()
        .filter(|s| !lost.contains_key(*s))
        .cloned()
        .collect();
    if !lost.is_empty() {
        let (title, body) = claim_text(&kept);
        let update = if kept.is_empty() {
            json!({"state": "closed"})
        } else {
            json!({"title": title, "body": body})
        };
        api("PATCH", &format!("{pulls}/{number}"), Some(&update))?;
    }
    Ok(Claim {
        url: (!kept.is_empty()).then_some(url),
        branch: (fork, branch.to_string()),
        lost,
    })
}

/// True when the GitHub CLI is installed and signed in.
pub fn can_claim() -> bool {
    Command::new("gh")
        .args(["auth", "status", "--hostname", "github.com"])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Claims `sectors` using the GitHub CLI (`gh`) and the account signed in there.
pub fn claim_sectors(sectors: &BTreeSet<String>, known: &BTreeSet<String>) -> io::Result<Claim> {
    use std::io::Write;
    use std::process::Stdio;

    let branch = format!("claim/{}", unix_now() as u64);
    let mut api = |method: &str, path: &str, body: Option<&serde_json::Value>| {
        let mut cmd = Command::new("gh");
        cmd.args(["api", "--hostname", "github.com", "-X", method, path]);
        if body.is_some() {
            cmd.args(["--input", "-"]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let (Some(mut stdin), Some(body)) = (child.stdin.take(), body) {
            stdin.write_all(body.to_string().as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "GitHub {method} {path} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(out.stdout)
    };
    claim_sectors_with(sectors, known, &branch, &mut api)
}
