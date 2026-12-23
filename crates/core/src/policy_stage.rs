//! The "Repo policies" stage of a run: for each watched repo, get a [`Verdict`], from the
//! cache if nothing changed, otherwise by fetching the policy files and classifying them.
//!
//! Flow (HLD §4 data flow, with one deviation recorded in `docs/lld/policy-stack.md`):
//! 1. **List** the root, `.github/` and `docs/` folders of every repo (one aliased request per
//!    20 repos). The listing carries each file's git blob ID (`oid`) for free.
//! 2. **Fingerprint** = rules fingerprint + sorted `path:oid`. If it matches the cached row and
//!    the row is under 7 days old, reuse the verdict: no file text is fetched at all.
//! 3. Otherwise **fetch** only those files' text, **classify**, and store the verdict.
//!
//! Failure never throws a verdict away: when a refresh fails, the old cached verdict is shown
//! marked stale; with no cache the repo is shown as unverified. The section is then marked
//! incomplete, which makes the run exit with code 1.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};

use crate::github::{
    BlobRequest, Budget, Client, GithubError, RepoTree, TreeEntry, dynamic::group_by_repo,
    is_valid_repo,
};
use crate::policy::{PolicyFile, Rules, Verdict, classify, is_policy_file_name, rules::fnv1a_hex};
use crate::store::Store;

/// A cached verdict older than this is re-fetched even if no file changed (HLD: "refreshed
/// after at most 7 days"). It also bounds how long a bad classification can live.
pub const MAX_AGE: Duration = Duration::days(7);

/// Files above this are not fetched (a 5 MB CONTRIBUTING.md is not a policy statement).
const MAX_FILE_BYTES: u64 = 1_000_000;
/// Only this much of each file is classified.
const MAX_TEXT_BYTES: usize = 65_536;

#[derive(Debug, Clone, PartialEq)]
pub struct PolicyRow {
    pub repo: String,
    pub verdict: Verdict,
    /// When this verdict was computed (not necessarily this run).
    pub checked_at: DateTime<Utc>,
    /// `true` = the refresh failed and this is an older cached verdict.
    pub stale: bool,
    /// Why there is no real verdict: the repo could not be read. The verdict is `Unknown`.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct PolicyOutcome {
    pub rows: Vec<PolicyRow>,
    /// Set when a rate limit, network error or budget stop cut the stage short.
    pub stopped: Option<GithubError>,
    pub warnings: Vec<String>,
}

impl PolicyOutcome {
    /// Repos whose verdict is current or at least a real (if stale) classification.
    pub fn verified(&self) -> usize {
        self.rows.iter().filter(|r| r.error.is_none()).count()
    }

    pub fn is_complete(&self) -> bool {
        self.stopped.is_none() && self.rows.iter().all(|r| r.error.is_none() && !r.stale)
    }
}

fn unverified(repo: &str, now: DateTime<Utc>, why: String) -> PolicyRow {
    PolicyRow {
        repo: repo.to_string(),
        verdict: Verdict::unverified(),
        checked_at: now,
        stale: false,
        error: Some(why),
    }
}

/// The policy files of a repo worth fetching, sorted by path.
fn wanted(tree: &RepoTree) -> Vec<&TreeEntry> {
    let mut files: Vec<&TreeEntry> = tree
        .entries
        .iter()
        .filter(|e| is_policy_file_name(&e.name))
        .filter(|e| e.size.is_none_or(|s| s <= MAX_FILE_BYTES))
        .collect();
    files.sort_by_key(|e| e.path());
    files
}

fn fingerprint(rules: &Rules, files: &[&TreeEntry]) -> String {
    let mut input = rules.fingerprint().to_string();
    for f in files {
        input.push('\n');
        input.push_str(&f.path());
        input.push(':');
        input.push_str(&f.oid);
    }
    fnv1a_hex(&input)
}

fn truncate(mut text: String) -> String {
    if text.len() > MAX_TEXT_BYTES {
        let mut cut = MAX_TEXT_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    text
}

pub async fn policies_for(
    client: &Client,
    store: &Store,
    rules: &Rules,
    repos: &[String],
    budget: &mut Budget,
    now: DateTime<Utc>,
) -> Result<PolicyOutcome, GithubError> {
    let mut out = PolicyOutcome::default();
    let repos: Vec<String> = repos
        .iter()
        .filter(|r| is_valid_repo(r))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if repos.is_empty() {
        return Ok(out);
    }

    let cached_for = |repo: &str, out: &mut PolicyOutcome| match store.policy_get(repo) {
        Ok(c) => c,
        Err(e) => {
            out.warnings.push(format!("cache error: {e}"));
            None
        }
    };

    // 1. list the folders
    let listing = client.policy_trees(&repos, budget).await?;
    out.stopped = listing.stopped;
    let trees = listing.items;

    // Repos the listing never reached (stopped early): fall back to the cache.
    for repo in &repos {
        if !trees.iter().any(|t| &t.repo == repo) {
            let why = out
                .stopped
                .as_ref()
                .map(GithubError::short_reason)
                .unwrap_or_else(|| "not checked".to_string());
            match cached_for(repo, &mut out) {
                Some(c) => out.rows.push(PolicyRow {
                    repo: repo.clone(),
                    verdict: c.verdict,
                    checked_at: c.fetched_at,
                    stale: true,
                    error: None,
                }),
                None => out
                    .rows
                    .push(unverified(repo, now, format!("not checked: {why}"))),
            }
        }
    }

    // 2. fingerprint and look in the cache
    struct Miss<'a> {
        repo: &'a str,
        files: Vec<&'a TreeEntry>,
        fingerprint: String,
    }
    let mut misses: Vec<Miss> = Vec::new();
    for tree in &trees {
        if !tree.found {
            out.rows.push(unverified(
                &tree.repo,
                now,
                "GitHub could not find this repo (private, renamed or deleted?)".to_string(),
            ));
            continue;
        }
        let files = wanted(tree);
        let fp = fingerprint(rules, &files);
        match cached_for(&tree.repo, &mut out) {
            Some(c) if c.fingerprint == fp && now - c.fetched_at <= MAX_AGE => {
                out.rows.push(PolicyRow {
                    repo: tree.repo.clone(),
                    verdict: c.verdict,
                    checked_at: c.fetched_at,
                    stale: false,
                    error: None,
                });
            }
            _ => misses.push(Miss {
                repo: &tree.repo,
                files,
                fingerprint: fp,
            }),
        }
    }

    // 3. fetch only what changed
    let wanted_blobs: Vec<BlobRequest> = group_by_repo(
        misses
            .iter()
            .flat_map(|m| {
                m.files.iter().map(|f| BlobRequest {
                    repo: m.repo.to_string(),
                    oid: f.oid.clone(),
                })
            })
            .collect(),
    );
    let mut texts = Vec::new();
    if !wanted_blobs.is_empty() {
        let fetched = client.policy_blobs(&wanted_blobs, budget).await?;
        texts = fetched.items;
        if out.stopped.is_none() {
            out.stopped = fetched.stopped;
        }
    }

    for miss in misses {
        let mut policy_files = Vec::new();
        let mut complete = true;
        for f in &miss.files {
            match texts.iter().find(|t| t.repo == miss.repo && t.oid == f.oid) {
                Some(t) => policy_files.push(PolicyFile {
                    path: f.path(),
                    url: format!("https://github.com/{}/blob/HEAD/{}", miss.repo, f.path()),
                    oid: f.oid.clone(),
                    text: truncate(t.text.clone()),
                }),
                None => complete = false,
            }
        }
        if !complete {
            // A file's text did not arrive: do not classify on partial evidence.
            match cached_for(miss.repo, &mut out) {
                Some(c) => out.rows.push(PolicyRow {
                    repo: miss.repo.to_string(),
                    verdict: c.verdict,
                    checked_at: c.fetched_at,
                    stale: true,
                    error: None,
                }),
                None => out.rows.push(unverified(
                    miss.repo,
                    now,
                    "could not read this repo's contribution files".to_string(),
                )),
            }
            continue;
        }
        let verdict = classify(&policy_files, rules);
        if let Err(e) = store.policy_put(miss.repo, &verdict, &miss.fingerprint, now) {
            out.warnings.push(format!("cache error: {e}"));
        }
        out.rows.push(PolicyRow {
            repo: miss.repo.to_string(),
            verdict,
            checked_at: now,
            stale: false,
            error: None,
        });
    }

    out.rows.sort_by(|a, b| {
        (a.verdict.level.report_rank(), &a.repo).cmp(&(b.verdict.level.report_rank(), &b.repo))
    });
    Ok(out)
}
