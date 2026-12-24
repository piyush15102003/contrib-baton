//! The "Claim now" stage of a run (PRD R3 + R4, LLD issue-finder).
//!
//! 1. **Search** for candidates: repos where the user has merged PRs, then a
//!    `good first issue` / `help wanted` search per top language. Deduplicated, capped at 60.
//! 2. **Exclude** issues that are assigned, have a linked open PR, carry a recent claim, or are
//!    locked (`issues::exclusion`).
//! 3. **Policy**: every surviving repo gets a verdict from the Phase 2 stage and cache. BAN
//!    repos are dropped unless `show_banned`.
//! 4. **Stats** (score inputs) per repo, from a 24 h cache or one aliased request per 20 repos.
//! 5. **Score**, sort, keep the top `max`.
//!
//! Like the other stages, a non-fatal failure keeps whatever was found and sets `stopped`,
//! which marks the section incomplete (exit code 1).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Duration, Utc};

use crate::github::{Budget, Client, GithubError, is_valid_login, is_valid_repo};
use crate::issues::{IssueSnapshot, Source, StaleClaim, exclusion, stale_claim};
use crate::policy::{Level, Rules};
use crate::policy_stage::{PolicyRow, policies_for};
use crate::score::{Breakdown, RepoStats, Weights, score};
use crate::store::Store;

/// Free candidates kept from repos with the user's merged PRs (LLD D10).
pub const MAX_FROM_MERGED: usize = 30;
/// Free candidates kept per language from the label search. Without a per-source cap the
/// global search (minutes-old issues from all of GitHub) crowds out the user's own repos.
pub const MAX_PER_LANGUAGE: usize = 10;
/// Repos whose stats are fetched (the ones with the freshest candidates).
pub const MAX_STATS_REPOS: usize = 30;
/// Merged-PR repos searched (the ones with the most merged PRs).
pub const MAX_MERGED_REPOS: usize = 10;
/// Languages searched with the label query.
pub const MAX_LANGUAGES: usize = 3;
/// Results per search request.
pub const PER_SEARCH: i64 = 25;
/// The label search only looks at issues opened in this window.
pub const LABEL_WINDOW: Duration = Duration::days(14);
/// Score inputs are re-fetched after this.
pub const STATS_MAX_AGE: Duration = Duration::hours(24);
/// GitHub rejects longer search strings.
pub const MAX_QUERY_CHARS: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub struct IssueConfig {
    pub enabled: bool,
    pub show_banned: bool,
    pub max: usize,
    /// Label-search candidates from repos with fewer stars are skipped (LLD D13).
    pub min_stars: u32,
    pub weights: Weights,
}

impl Default for IssueConfig {
    fn default() -> Self {
        IssueConfig {
            enabled: true,
            show_banned: false,
            max: 15,
            min_stars: 10,
            weights: Weights::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recommendation {
    pub issue: IssueSnapshot,
    pub score: Breakdown,
    /// `None` = the policy could not be checked (the row says so).
    pub policy: Option<PolicyRow>,
    pub stale_claim: Option<StaleClaim>,
}

impl Recommendation {
    pub fn level(&self) -> Option<Level> {
        self.policy
            .as_ref()
            .filter(|p| p.error.is_none())
            .map(|p| p.verdict.level)
    }
}

#[derive(Debug, Default)]
pub struct IssuesOutcome {
    pub rows: Vec<Recommendation>,
    /// How many candidates were looked at (after deduplication).
    pub candidates: usize,
    /// Why candidates were dropped, by kind ("assigned", "claimed", ...).
    pub excluded: BTreeMap<&'static str, u32>,
    /// Candidates dropped because their repo bans AI-assisted contributions.
    pub hidden_banned: u32,
    /// Free candidates that did not make the top `max`.
    pub cut: usize,
    pub stopped: Option<GithubError>,
    pub warnings: Vec<String>,
}

/// Search strings for source (a): `repo:` qualifiers packed into as few queries as fit.
pub fn merged_repo_queries(repos: &[String]) -> Vec<String> {
    const BASE: &str = "is:issue is:open no:assignee archived:false sort:created-desc";
    let mut out = Vec::new();
    let mut current = BASE.to_string();
    let mut in_current = 0;
    for repo in repos.iter().filter(|r| is_valid_repo(r)) {
        let part = format!(" repo:{repo}");
        if current.len() + part.len() > MAX_QUERY_CHARS && in_current > 0 {
            out.push(std::mem::replace(&mut current, BASE.to_string()));
            in_current = 0;
        }
        current.push_str(&part);
        in_current += 1;
    }
    if in_current > 0 {
        out.push(current);
    }
    out
}

/// Language names are spliced into a search string, so only plain names are allowed
/// (`C++`, `C#`, `Jupyter Notebook`, `Objective-C`); anything else is skipped.
pub fn is_safe_language(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '+' | '#' | '-' | '.' | '\''))
}

/// Search string for source (b).
pub fn label_query(language: &str, login: &str, now: DateTime<Utc>) -> Option<String> {
    if !is_safe_language(language) || !is_valid_login(login) {
        return None;
    }
    let since = (now - LABEL_WINDOW).format("%Y-%m-%d");
    Some(format!(
        "is:issue is:open no:assignee archived:false label:\"good first issue\",\"help wanted\" \
         language:\"{language}\" -user:{login} created:>={since} sort:created-desc"
    ))
}

/// Repos with the most merged PRs first, ties by name.
pub fn top_merged_repos(merged_repos: &[String], login: &str) -> Vec<String> {
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for r in merged_repos {
        // The user's own repos are "owned", not "merged elsewhere"; search excludes them too.
        if r.split('/')
            .next()
            .is_some_and(|o| o.eq_ignore_ascii_case(login))
        {
            continue;
        }
        *counts.entry(r.as_str()).or_default() += 1;
    }
    let mut v: Vec<(&str, u32)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    v.into_iter()
        .take(MAX_MERGED_REPOS)
        .map(|(r, _)| r.to_string())
        .collect()
}

pub struct Inputs<'a> {
    pub login: &'a str,
    /// Repo of every merged PR (one entry per PR), from `StackInputs`.
    pub merged_repos: &'a [String],
    /// Stack languages, most used first.
    pub languages: &'a [String],
    /// Verdicts already computed this run (watched repos), so they are not fetched twice.
    pub known_policies: &'a [PolicyRow],
}

#[allow(clippy::too_many_arguments)]
pub async fn find(
    client: &Client,
    store: &Store,
    rules: &Rules,
    cfg: &IssueConfig,
    input: Inputs<'_>,
    budget: &mut Budget,
    now: DateTime<Utc>,
) -> Result<IssuesOutcome, GithubError> {
    let mut out = IssuesOutcome::default();

    // 1. Candidates.
    let mut searches: Vec<(String, Source)> =
        merged_repo_queries(&top_merged_repos(input.merged_repos, input.login))
            .into_iter()
            .map(|q| (q, Source::MergedRepo))
            .collect();
    for language in input.languages.iter().take(MAX_LANGUAGES) {
        match label_query(language, input.login, now) {
            Some(q) => searches.push((
                q,
                Source::LabelSearch {
                    language: language.clone(),
                },
            )),
            None => out.warnings.push(format!(
                "skipped the issue search for language {language:?}"
            )),
        }
    }

    let started = std::time::Instant::now();
    let mut seen = BTreeSet::new();
    let mut candidates: Vec<IssueSnapshot> = Vec::new();
    for (query, source) in &searches {
        match client
            .search_issues(query, PER_SEARCH, source, budget, now)
            .await
        {
            Ok(found) => {
                for issue in found {
                    if seen.insert((issue.repo.to_ascii_lowercase(), issue.number)) {
                        candidates.push(issue);
                    }
                }
            }
            Err(e) if e.is_fatal() => return Err(e),
            Err(e) => {
                out.stopped = Some(e);
                break;
            }
        }
    }
    tracing::debug!(
        searches = searches.len(),
        candidates = candidates.len(),
        ms = started.elapsed().as_millis() as u64,
        "issue searches done"
    );
    out.candidates = candidates.len();

    // 2. Exclusions (pure, so on every candidate, before any cap), then per-source caps.
    candidates.sort_by_key(|i| std::cmp::Reverse(i.created_at));
    let mut free = Vec::new();
    let mut per_source: BTreeMap<String, usize> = BTreeMap::new();
    for issue in candidates {
        if let Some(why) = exclusion(&issue, input.login, rules.claims(), now) {
            *out.excluded.entry(why.kind()).or_default() += 1;
            continue;
        }
        let (key, cap) = match &issue.source {
            Source::MergedRepo => (String::new(), MAX_FROM_MERGED),
            Source::LabelSearch { language } => {
                if issue.repo_stars < cfg.min_stars {
                    *out.excluded.entry("small repo").or_default() += 1;
                    continue;
                }
                // goodfirstissue.dev only lists repos with "a valid open source license"
                // (LLD issue-finder §10). Without one you may not even be allowed to reuse
                // your own patch. Merged-PR repos are exempt: you already contribute there.
                if issue.repo_license.is_none() {
                    *out.excluded.entry("no licence").or_default() += 1;
                    continue;
                }
                (language.clone(), MAX_PER_LANGUAGE)
            }
        };
        let n = per_source.entry(key).or_default();
        if *n < cap {
            *n += 1;
            free.push(issue);
        } else {
            out.cut += 1;
        }
    }

    // 3. Policies: reuse this run's verdicts, fetch (or read from cache) the rest.
    let mut policy: HashMap<String, PolicyRow> = input
        .known_policies
        .iter()
        .map(|p| (p.repo.to_ascii_lowercase(), p.clone()))
        .collect();
    let missing: Vec<String> = free
        .iter()
        .map(|i| i.repo.clone())
        .filter(|r| !policy.contains_key(&r.to_ascii_lowercase()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // Always attempted, even after a search stopped: a cached BAN verdict must still hide its
    // repo (the policy stage falls back to stale cached verdicts on failure).
    if !missing.is_empty() {
        let started = std::time::Instant::now();
        let fetched = policies_for(client, store, rules, &missing, budget, now).await?;
        tracing::debug!(
            repos = missing.len(),
            ms = started.elapsed().as_millis() as u64,
            "candidate policies done"
        );
        out.warnings.extend(fetched.warnings);
        if let Some(e) = fetched.stopped {
            out.stopped.get_or_insert(e);
        }
        for row in fetched.rows {
            policy.insert(row.repo.to_ascii_lowercase(), row);
        }
    }
    let mut kept = Vec::new();
    for issue in free {
        let row = policy.get(&issue.repo.to_ascii_lowercase()).cloned();
        let banned = row
            .as_ref()
            .is_some_and(|p| p.error.is_none() && p.verdict.level == Level::Ban);
        if banned && !cfg.show_banned {
            out.hidden_banned += 1;
            continue;
        }
        kept.push((issue, row));
    }

    // 4. Score inputs, cached per repo.
    let mut stats: HashMap<String, RepoStats> = HashMap::new();
    let mut need = Vec::new();
    let mut repos_by_freshness: Vec<String> = Vec::new();
    for (issue, _) in &kept {
        // `kept` is already newest first, so first appearance = freshest candidate.
        if !repos_by_freshness.contains(&issue.repo) {
            repos_by_freshness.push(issue.repo.clone());
        }
    }
    repos_by_freshness.truncate(MAX_STATS_REPOS);
    for repo in &repos_by_freshness {
        match store.stats_get(repo) {
            Ok(Some((s, at))) if now - at < STATS_MAX_AGE => {
                stats.insert(repo.clone(), s);
            }
            Ok(_) => need.push(repo.clone()),
            Err(e) => {
                out.warnings.push(format!("cache: {e}"));
                need.push(repo.clone());
            }
        }
    }
    if !need.is_empty() {
        let started = std::time::Instant::now();
        let fetched = client.repo_stats(&need, budget).await?;
        tracing::debug!(
            repos = need.len(),
            ms = started.elapsed().as_millis() as u64,
            "repo stats done"
        );
        if let Some(e) = fetched.stopped {
            // D11: missing stats show as "no data" on the row; the section stays complete.
            out.warnings.push(format!(
                "could not fetch review statistics for some repos ({}); their scores use fewer inputs",
                e.short_reason()
            ));
        }
        for (repo, s) in fetched.items {
            if let Some(s) = s {
                if let Err(e) = store.stats_put(&repo, &s, now) {
                    out.warnings.push(format!("cache: {e}"));
                }
                stats.insert(repo, s);
            }
        }
    }

    // 5. Score and rank.
    let mut rows: Vec<Recommendation> = kept
        .into_iter()
        .map(|(issue, policy)| Recommendation {
            score: score(&issue, stats.get(&issue.repo), &cfg.weights, now),
            stale_claim: stale_claim(&issue, rules.claims(), now),
            issue,
            policy,
        })
        .collect();
    rows.sort_by(|a, b| {
        b.score
            .total
            .total_cmp(&a.score.total)
            .then(b.issue.created_at.cmp(&a.issue.created_at))
            .then(a.issue.repo.cmp(&b.issue.repo))
            .then(a.issue.number.cmp(&b.issue.number))
    });
    out.cut += rows.len().saturating_sub(cfg.max);
    rows.truncate(cfg.max);
    out.rows = rows;
    Ok(out)
}

/// For the exclusion footer: "4 assigned, 2 claimed, 1 linked open PR".
pub fn describe_exclusions(excluded: &BTreeMap<&'static str, u32>) -> String {
    excluded
        .iter()
        .map(|(k, n)| format!("{n} {k}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn merged_repo_queries_stay_under_githubs_limit_and_skip_bad_names() {
        let repos: Vec<String> = (0..10)
            .map(|i| format!("some-organisation-{i}/a-fairly-long-repository-name"))
            .chain(["bad name/x".to_string()])
            .collect();
        let qs = merged_repo_queries(&repos);
        assert!(qs.len() >= 2, "{qs:?}");
        for q in &qs {
            assert!(q.len() <= MAX_QUERY_CHARS, "{} chars: {q}", q.len());
            assert!(q.starts_with("is:issue is:open no:assignee"));
            assert!(!q.contains("bad name"));
        }
        let total: usize = qs.iter().map(|q| q.matches(" repo:").count()).sum();
        assert_eq!(total, 10);
        assert!(merged_repo_queries(&[]).is_empty());
    }

    #[test]
    fn label_query_quotes_the_language_and_refuses_odd_ones() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        let q = label_query("C++", "me", now).unwrap();
        assert!(q.contains("language:\"C++\""), "{q}");
        assert!(q.contains("created:>=2026-12-10"), "{q}");
        assert!(q.contains("-user:me"));
        assert!(label_query("Rust\" repo:evil/x", "me", now).is_none());
        assert!(label_query("Rust", "bad login", now).is_none());
        assert!(label_query("Jupyter Notebook", "me", now).is_some());
    }

    #[test]
    fn top_merged_repos_ranks_by_count_and_drops_own_repos() {
        let repos: Vec<String> = [
            "a/x", "b/y", "b/y", "me/mine", "me/mine", "me/mine", "c/z", "b/y",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(top_merged_repos(&repos, "Me"), vec!["b/y", "a/x", "c/z"]);
    }
}
