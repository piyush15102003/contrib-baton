//! One run, start to finish (LLD §7.6).
//!
//! This function only **sequences** things. Classification is in `turns`, persistence in
//! `store`, HTTP in `github`. If you find yourself adding a rule here, it belongs in one of those.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use url::Url;

use crate::github::{Budget, Client, GithubError, OpenPrs, Token};
use crate::issues_stage::{self, IssueConfig};
use crate::model::ItemKey;
use crate::model::{Conclusion, PrSnapshot, Turn};
use crate::policy::Rules;
use crate::policy_stage::{self, PolicyOutcome};
use crate::report_model::{ClaimNow, PrRow, ReportModel, Section, SectionKind, SectionStatus};
use crate::stack::{self, Stack, StackOverride};
use crate::store::{RunId, RunStatus, Store};
use crate::turns;

/// Hours after which a Your-turn PR is flagged (S-01).
const OVERDUE_HOURS: f64 = 72.0;

pub struct RunConfig {
    pub token: Token,
    /// `None` = ask GitHub who the token belongs to.
    pub login: Option<String>,
    pub db_path: PathBuf,
    pub endpoint: Url,
    /// "Now", passed in so tests are deterministic.
    pub now: DateTime<Utc>,
    /// Extra repos to report policies for, besides the repos of the open PRs (`[watch]`).
    pub watch: Vec<String>,
    /// `[stack]` from the config; lists given there replace the inferred ones.
    pub stack_override: StackOverride,
    /// The bundled policy rules, with the user's local `rules.toml` merged over them.
    pub rules: Rules,
    /// `[issues]` and `[score]` from the config (Claim now).
    pub issues: IssueConfig,
}

/// Problems that stop the run before a report can be built. Everything else (a rate limit,
/// a network error, a bad PR) produces a report with a banner instead.
#[derive(Debug, thiserror::Error)]
pub enum FatalError {
    /// A rejected or malformed token, or an invalid login.
    #[error("{0}")]
    Github(GithubError),
    #[error("Set github.login in config.toml or pass --login.")]
    LoginRequired,
}

/// Marks the run `failed` if the function is left before it finishes, whichever `return`
/// or `?` caused it (review finding F8). `disarm` once the run has really finished.
struct RunGuard<'a> {
    store: &'a Store,
    id: RunId,
    armed: bool,
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Nothing useful to do if this fails; the run is already failing.
            let _ = self
                .store
                .finish_run(self.id, RunStatus::Failed, 0, &[], Utc::now());
        }
    }
}

pub async fn run(cfg: RunConfig) -> Result<ReportModel, FatalError> {
    let now = cfg.now;
    let mut warnings: Vec<String> = Vec::new();

    let store = Store::open(&cfg.db_path);
    if let Some(note) = &store.recovery {
        warnings.push(note.clone());
    }
    let run_id = cache(&mut warnings, store.begin_run(now));
    let mut guard = run_id.map(|id| RunGuard {
        store: &store,
        id,
        armed: true,
    });

    let client = Client::new(cfg.token, cfg.endpoint).map_err(FatalError::Github)?;
    let mut budget = Budget::new();

    // --- who are we? ---------------------------------------------------------------------
    let mut fetch_error: Option<GithubError> = None;
    let login: Option<String> = match cfg.login {
        Some(login) => Some(login),
        None => match client.viewer().await {
            Ok(info) => {
                let r = &info.rate_limit;
                budget.record(r.cost, r.remaining, r.resets_at);
                // An app token has no human login to search for.
                if info.login.ends_with("[bot]") {
                    return Err(FatalError::LoginRequired);
                }
                Some(info.login)
            }
            Err(e) if e.is_fatal() => return Err(FatalError::Github(e)),
            // An Actions token cannot ask "who am I?": the query itself is refused.
            Err(GithubError::Graphql { .. }) => return Err(FatalError::LoginRequired),
            // Network down, rate limited, 5xx: no login, so nothing to search. The report
            // still gets written, with both sections marked incomplete.
            Err(e) => {
                fetch_error = Some(e);
                None
            }
        },
    };

    // --- fetch the user's open PRs --------------------------------------------------------
    let stage = std::time::Instant::now();
    let mut open = OpenPrs::default();
    if let Some(login) = &login {
        match client.open_prs(login, &mut budget).await {
            Ok(found) => open = found,
            Err(e) => return Err(FatalError::Github(e)),
        }
        if let Some(e) = open.stopped.take() {
            fetch_error = Some(e);
        }
    }
    warnings.append(&mut open.warnings);
    tracing::debug!(
        prs = open.prs.len(),
        ms = stage.elapsed().as_millis() as u64,
        "open PRs fetched"
    );

    // A classic token without `repo` silently misses private repos (review finding F5).
    // Checked after the first response so it also works when `--login` skipped `viewer`.
    if let Some(scopes) = client.token_scopes()
        && !scopes.split(',').any(|s| s.trim() == "repo")
    {
        warnings.push("Private repos not included: token lacks scope `repo`".to_string());
    }

    let fetched = open.prs.len() as u32;
    let status = incomplete_status(fetch_error.as_ref(), open.unreadable, fetched, open.total);
    if open.unreadable > 0 {
        warnings.push(format!(
            "{} PR(s) could not be read (GitHub returned errors for them)",
            open.unreadable
        ));
    }

    // --- classify -------------------------------------------------------------------------
    let me = login.clone().unwrap_or_default();
    let mut rows: Vec<PrRow> = open
        .prs
        .iter()
        .map(|pr| {
            let turn = turns::classify(pr, &me);
            PrRow {
                key: pr.key.clone(),
                title: pr.title.clone(),
                url: pr.url.clone(),
                waiting_hours: waiting_hours(&turn, now),
                over_72h: matches!(turn, Turn::YourTurn { .. })
                    && waiting_hours(&turn, now) > OVERDUE_HOURS,
                turn,
                change: crate::report_model::Change::Same,
                ci_limbo_since: turns::ci_limbo_since(pr),
                repo_ci_wait: None,
            }
        })
        .collect();

    // --- approval-wait samples (best effort, never marks a section incomplete) -------------
    if run_id.is_some() {
        let stage = std::time::Instant::now();
        sample_approvals(&client, &store, &open.prs, &mut budget, now, &mut warnings).await;
        tracing::debug!(
            ms = stage.elapsed().as_millis() as u64,
            "approval samples done"
        );
    }

    // --- change markers and repo medians ---------------------------------------------------
    if let Some(id) = run_id {
        let seen: Vec<_> = rows
            .iter()
            .map(|r| (r.key.clone(), r.turn.code().to_string()))
            .collect();
        if let Some(changes) = cache(&mut warnings, store.record_seen(id, &seen)) {
            for row in &mut rows {
                if let Some(change) = changes.get(&row.key) {
                    row.change = *change;
                }
            }
        }
    }
    for row in rows.iter_mut().filter(|r| r.ci_limbo_since.is_some()) {
        row.repo_ci_wait = cache(&mut warnings, store.approval_median(&row.key.repo)).flatten();
    }

    // --- assemble the report ---------------------------------------------------------------
    let (mut your_turn, mut their_turn, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
    for row in rows {
        match row.turn {
            Turn::YourTurn { .. } => your_turn.push(row),
            Turn::TheirTurn { .. } => their_turn.push(row),
            Turn::Unknown { .. } => unknown.push(row),
        }
    }
    your_turn.sort_by(PrRow::your_turn_order);
    their_turn.sort_by(PrRow::longest_wait_first);
    unknown.sort_by(PrRow::longest_wait_first);

    // --- repo policies: the repos of the open PRs, plus the `[watch]` list -----------------
    let watched: Vec<String> = open
        .prs
        .iter()
        .map(|pr| pr.key.repo.clone())
        .chain(cfg.watch.iter().cloned())
        .filter(|r| crate::github::is_valid_repo(r))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let stage = std::time::Instant::now();
    let policy =
        match policy_stage::policies_for(&client, &store, &cfg.rules, &watched, &mut budget, now)
            .await
        {
            Ok(outcome) => outcome,
            Err(e) => return Err(FatalError::Github(e)),
        };
    tracing::debug!(
        repos = watched.len(),
        ms = stage.elapsed().as_millis() as u64,
        "watched-repo policies done"
    );
    let policy_status = policy_status(&policy, watched.len() as u32);
    let PolicyOutcome {
        rows: policies,
        warnings: mut policy_warnings,
        ..
    } = policy;
    warnings.append(&mut policy_warnings);

    // --- stack (best effort: a missing stack never makes the report incomplete) -------------
    // Also fetched when `[stack]` overrides everything but the issue finder is on: its first
    // candidate source is the repos of the user's merged PRs (LLD issue-finder D3).
    let need_inputs = !cfg.stack_override.is_complete() || cfg.issues.enabled;
    let stage = std::time::Instant::now();
    let inputs: Option<stack::StackInputs> = match &login {
        Some(login) if need_inputs => match client.stack_inputs(login, &mut budget).await {
            Ok(inputs) => Some(inputs),
            Err(e) if e.is_fatal() => return Err(FatalError::Github(e)),
            Err(e) => {
                warnings.push(format!(
                    "could not work out your stack: {}",
                    e.short_reason()
                ));
                None
            }
        },
        _ => None,
    };
    let stack: Option<Stack> = match (&inputs, cfg.stack_override.is_complete()) {
        (_, true) => Some(stack::infer(
            &inputs.clone().unwrap_or_default(),
            &cfg.stack_override,
        )),
        (Some(i), false) => Some(stack::infer(i, &cfg.stack_override)),
        (None, false) => None,
    };

    tracing::debug!(ms = stage.elapsed().as_millis() as u64, "stack inputs done");

    // --- claim now: free issues, scored -------------------------------------------------------
    let mut claim_status = SectionStatus::Complete;
    let claim_now: Option<ClaimNow> = if !cfg.issues.enabled {
        None
    } else if let Some(login) = &login {
        let merged: Vec<String> = inputs
            .as_ref()
            .map(|i| i.merged.iter().map(|m| m.repo.clone()).collect())
            .unwrap_or_default();
        let languages: Vec<String> = stack
            .as_ref()
            .map(|s| s.languages.iter().map(|w| w.name.clone()).collect())
            .unwrap_or_default();
        let outcome = issues_stage::find(
            &client,
            &store,
            &cfg.rules,
            &cfg.issues,
            issues_stage::Inputs {
                login,
                merged_repos: &merged,
                languages: &languages,
                known_policies: &policies,
            },
            &mut budget,
            now,
        )
        .await
        .map_err(FatalError::Github)?;
        warnings.extend(outcome.warnings);
        if let Some(e) = &outcome.stopped {
            claim_status = SectionStatus::Incomplete {
                reason: e.short_reason(),
                resets_at: match e {
                    GithubError::RateLimited { resets_at } => *resets_at,
                    GithubError::BudgetExhausted { resets_at, .. } => *resets_at,
                    _ => None,
                },
                fetched: outcome.candidates as u32,
                total: outcome.candidates as u32,
            };
        }
        if let Some(id) = run_id {
            let seen: Vec<(ItemKey, String)> = outcome
                .rows
                .iter()
                .map(|r| {
                    (
                        ItemKey::github(&r.issue.repo, r.issue.number),
                        "free".to_string(),
                    )
                })
                .collect();
            cache(&mut warnings, store.record_seen_issues(id, &seen));
        }
        Some(ClaimNow {
            rows: outcome.rows,
            candidates: outcome.candidates,
            excluded: outcome.excluded,
            hidden_banned: outcome.hidden_banned,
            cut: outcome.cut,
        })
    } else {
        // No login (the viewer query failed): nothing to search for.
        claim_status = SectionStatus::Incomplete {
            reason: fetch_error
                .as_ref()
                .map(|e| e.short_reason())
                .unwrap_or_else(|| "no login".to_string()),
            resets_at: None,
            fetched: 0,
            total: 0,
        };
        Some(ClaimNow::default())
    };

    let sections = vec![
        Section {
            kind: SectionKind::YourTurn,
            status: status.clone(),
        },
        Section {
            kind: SectionKind::TheirTurn,
            status: status.clone(),
        },
        Section {
            kind: SectionKind::RepoPolicies,
            status: policy_status,
        },
    ];
    let mut sections = sections;
    if claim_now.is_some() {
        // Order: Your turn, Their turn, Claim now, Repo policies.
        sections.insert(
            2,
            Section {
                kind: SectionKind::ClaimNow,
                status: claim_status,
            },
        );
    }
    let incomplete_names: Vec<String> = sections
        .iter()
        .filter(|s| s.status != SectionStatus::Complete)
        .map(|s| s.kind.title().to_string())
        .collect();

    if let Some(g) = guard.as_mut() {
        let run_status = if incomplete_names.is_empty() {
            RunStatus::Complete
        } else {
            RunStatus::Partial
        };
        let finished = store.finish_run(
            g.id,
            run_status,
            budget.total_cost(),
            &incomplete_names,
            Utc::now(),
        );
        // Only now is the run really finished; until here a failure marked it `failed`.
        if cache(&mut warnings, finished).is_some() {
            g.armed = false;
        }
    }

    Ok(ReportModel {
        generated_at: now,
        login: login.unwrap_or_else(|| "unknown".to_string()),
        sections,
        your_turn,
        their_turn,
        unknown,
        policies,
        stack,
        claim_now,
        graphql_cost: budget.total_cost(),
        warnings,
    })
}

/// How the policy stage went, in the same terms as the PR sections' banner.
fn policy_status(outcome: &PolicyOutcome, total: u32) -> SectionStatus {
    if outcome.is_complete() {
        return SectionStatus::Complete;
    }
    let (reason, resets_at) = match &outcome.stopped {
        Some(e) => (
            e.short_reason(),
            match e {
                GithubError::RateLimited { resets_at } => *resets_at,
                GithubError::BudgetExhausted { resets_at, .. } => *resets_at,
                _ => None,
            },
        ),
        None => {
            let bad = outcome.rows.iter().filter(|r| r.error.is_some()).count();
            (format!("could not read {bad} repo(s)"), None)
        }
    };
    SectionStatus::Incomplete {
        reason,
        resets_at,
        fetched: outcome.verified() as u32,
        total: total.max(outcome.verified() as u32),
    }
}

/// Turn "how did fetching go?" into the status shown in the banner.
fn incomplete_status(
    error: Option<&GithubError>,
    unreadable: u32,
    fetched: u32,
    total: u32,
) -> SectionStatus {
    let resets_at = match error {
        Some(GithubError::RateLimited { resets_at }) => *resets_at,
        Some(GithubError::BudgetExhausted { resets_at, .. }) => *resets_at,
        _ => None,
    };
    match (error, unreadable) {
        (Some(e), _) => SectionStatus::Incomplete {
            reason: e.short_reason(),
            resets_at,
            fetched,
            total: total.max(fetched),
        },
        (None, 0) => SectionStatus::Complete,
        (None, n) => SectionStatus::Incomplete {
            reason: format!("GitHub returned errors for {n} PR(s)"),
            resets_at: None,
            fetched,
            total: total.max(fetched),
        },
    }
}

fn waiting_hours(turn: &Turn, now: DateTime<Utc>) -> f64 {
    turn.since()
        .map(|since| ((now - since).num_seconds() as f64 / 3600.0).max(0.0))
        .unwrap_or(0.0)
}

/// A cache failure is a warning, never a reason to stop (LLD S-19).
fn cache<T>(warnings: &mut Vec<String>, result: rusqlite::Result<T>) -> Option<T> {
    match result {
        Ok(v) => Some(v),
        Err(e) => {
            warnings.push(format!("cache error: {e}"));
            None
        }
    }
}

/// Record suites waiting for approval, then check whether earlier-recorded ones have since
/// been approved (a run started) and store how long they waited.
async fn sample_approvals(
    client: &Client,
    store: &Store,
    prs: &[PrSnapshot],
    budget: &mut Budget,
    now: DateTime<Utc>,
    warnings: &mut Vec<String>,
) {
    // Every PR, not just the ones that are their turn: limbo is hidden by precedence otherwise.
    let mut waiting_now: HashSet<&str> = HashSet::new();
    for pr in prs {
        for suite in pr.head.iter().flat_map(|h| &h.suites) {
            if suite.conclusion == Some(Conclusion::ActionRequired) {
                waiting_now.insert(suite.id.as_str());
                cache(
                    warnings,
                    store.upsert_pending(
                        &suite.id,
                        &pr.key.repo,
                        pr.key.number,
                        suite.created_at,
                        now,
                    ),
                );
            }
        }
    }

    // Suites recorded earlier that are no longer waiting in what we just fetched.
    let Some(pending) = cache(warnings, store.pending_approvals()) else {
        return;
    };
    let to_check: Vec<_> = pending
        .iter()
        .filter(|p| !waiting_now.contains(p.suite_id.as_str()))
        .collect();
    if to_check.is_empty() || budget.allow().is_err() {
        return;
    }
    let ids: Vec<String> = to_check.iter().map(|p| p.suite_id.clone()).collect();
    match client.suite_starts(&ids, budget).await {
        Ok(starts) => {
            for start in starts {
                if start.conclusion == Some(Conclusion::ActionRequired) {
                    continue; // still waiting
                }
                let Some(started) = start.first_run_started_at else {
                    continue; // no run has begun, so no approval to measure
                };
                if let Some(p) = to_check.iter().find(|p| p.suite_id == start.id) {
                    let hours = (started - p.started_at).num_seconds() as f64 / 3600.0;
                    cache(warnings, store.resolve_approval(&start.id, hours, now));
                }
            }
        }
        // Best effort: samples are a nicety, so a failure here is only logged.
        Err(e) => tracing::debug!(error = %e, "could not look up check-suite starts"),
    }
}
