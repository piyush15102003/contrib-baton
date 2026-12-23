//! GraphQL response -> domain types (LLD §3, §4.1, §7.1).
//!
//! This is the only file that knows both the generated GraphQL shapes and `model`. Its rule:
//! **when something is missing, unparseable, or might be hidden by a fetch window, set
//! `partial` instead of choosing a default.** A `partial` PR becomes `Turn::Unknown`, which
//! the report shows. A silent default could turn into a wrong "their turn", which is exactly
//! the dropped turn this tool exists to prevent.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use graphql_client::PathFragment;

use super::queries::search_open_prs as search;
use super::queries::suite_starts;
use crate::model::{
    Actor, CheckSuite, Comment, Conclusion, HeadCommit, ItemKey, Mergeable, PrSnapshot, Review,
    ReviewDecision, ReviewState, SuiteStatus, ThreadTail,
};

/// The comment windows (`comments(last: 10)`, `reviews(last: 10)`). If every entry in a full
/// window is a bot, an older human comment may be hidden behind them.
const COMMENT_WINDOW: usize = 10;
/// `latestOpinionatedReviews(first: 20)`.
const REVIEWER_WINDOW: i64 = 20;

/// One page of converted PRs.
#[derive(Debug, Default)]
pub struct Page {
    pub prs: Vec<PrSnapshot>,
    /// Nodes GitHub returned as `null` (usually with an error such as a SAML-protected org).
    /// We cannot tell which PR they were, so the run reports them rather than hiding them.
    pub unreadable: u32,
}

pub fn convert_page(
    nodes: Vec<Option<search::SearchOpenPrsSearchNodes>>,
    errors: &[graphql_client::Error],
) -> Page {
    let affected = errors_by_node(errors);
    let mut page = Page::default();
    for (index, node) in nodes.into_iter().enumerate() {
        match node {
            None => page.unreadable += 1,
            Some(search::SearchOpenPrsSearchNodes::PullRequest(pr)) => {
                page.prs.push(convert_pr(pr, affected.get(&index).cloned()));
            }
            // The query asks for `is:pr`, so anything else is unexpected. Ignore it.
            Some(_) => {}
        }
    }
    page
}

/// Which `search.nodes[i]` each GraphQL error belongs to, with what failed.
/// A path like `["search","nodes",3,"mergeable"]` becomes `3 -> "mergeable"`.
fn errors_by_node(errors: &[graphql_client::Error]) -> HashMap<usize, String> {
    let mut map = HashMap::new();
    for error in errors {
        let Some(path) = &error.path else { continue };
        let mut parts = path.iter();
        let (Some(PathFragment::Key(a)), Some(PathFragment::Key(b)), Some(PathFragment::Index(i))) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if a != "search" || b != "nodes" {
            continue;
        }
        let rest: Vec<String> = parts
            .map(|p| match p {
                PathFragment::Key(k) => k.clone(),
                PathFragment::Index(n) => n.to_string(),
            })
            .collect();
        let what = if rest.is_empty() {
            error.message.clone()
        } else {
            format!("{} ({})", rest.join("."), error.message)
        };
        if let Ok(i) = usize::try_from(*i) {
            map.entry(i).or_insert(what);
        }
    }
    map
}

// ---- small helpers shared by the conversions below ---------------------------------------

/// Gives the four generated `Author` structs (identical shape, different names) one interface.
trait AuthorLike {
    fn login(&self) -> &str;
    fn is_bot_type(&self) -> bool;
}

macro_rules! author_like {
    ($author:ident, $on:ident) => {
        impl AuthorLike for search::$author {
            fn login(&self) -> &str {
                &self.login
            }
            fn is_bot_type(&self) -> bool {
                matches!(self.on, search::$on::Bot)
            }
        }
    };
}
author_like!(
    SearchOpenPrsSearchNodesOnPullRequestCommentsNodesAuthor,
    SearchOpenPrsSearchNodesOnPullRequestCommentsNodesAuthorOn
);
author_like!(
    SearchOpenPrsSearchNodesOnPullRequestReviewsNodesAuthor,
    SearchOpenPrsSearchNodesOnPullRequestReviewsNodesAuthorOn
);
author_like!(
    SearchOpenPrsSearchNodesOnPullRequestLatestOpinionatedReviewsNodesAuthor,
    SearchOpenPrsSearchNodesOnPullRequestLatestOpinionatedReviewsNodesAuthorOn
);
author_like!(
    SearchOpenPrsSearchNodesOnPullRequestReviewThreadsNodesCommentsNodesAuthor,
    SearchOpenPrsSearchNodesOnPullRequestReviewThreadsNodesCommentsNodesAuthorOn
);

/// A deleted account comes back as `null`. GitHub itself shows these as "ghost".
fn actor<A: AuthorLike>(author: &Option<A>) -> Actor {
    match author {
        Some(a) => Actor {
            login: a.login().to_string(),
            is_bot: a.is_bot_type() || a.login().ends_with("[bot]"),
        },
        None => Actor::person("ghost"),
    }
}

/// Collects why a PR is only partly known. Empty = fully known.
#[derive(Default)]
struct Problems(Vec<String>);

impl Problems {
    fn add(&mut self, reason: impl Into<String>) {
        self.0.push(reason.into());
    }

    fn into_partial(self) -> Option<String> {
        (!self.0.is_empty()).then(|| self.0.join("; "))
    }

    /// A required timestamp. On failure records the problem and returns a placeholder; the
    /// PR is `partial` anyway, so the placeholder is never used to decide a turn.
    fn time(&mut self, field: &str, raw: &str) -> DateTime<Utc> {
        match parse_time(raw) {
            Some(t) => t,
            None => {
                self.add(format!("unreadable time in {field}"));
                DateTime::UNIX_EPOCH
            }
        }
    }

    /// An optional timestamp (`submittedAt` is null for a pending review).
    fn opt_time(&mut self, field: &str, raw: &Option<String>) -> Option<DateTime<Utc>> {
        raw.as_deref().and_then(|s| match parse_time(s) {
            Some(t) => Some(t),
            None => {
                self.add(format!("unreadable time in {field}"));
                None
            }
        })
    }
}

fn parse_time(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// `Option<Vec<Option<T>>>` is how GraphQL lists come back. Flatten the layers of "maybe".
fn flat<T>(nodes: Option<Vec<Option<T>>>) -> Vec<T> {
    nodes.unwrap_or_default().into_iter().flatten().collect()
}

macro_rules! conclusion_fn {
    ($name:ident, $module:ident) => {
        pub(super) fn $name(c: &$module::CheckConclusionState) -> Option<Conclusion> {
            use $module::CheckConclusionState as C;
            match c {
                C::ACTION_REQUIRED => Some(Conclusion::ActionRequired),
                C::CANCELLED => Some(Conclusion::Cancelled),
                C::FAILURE => Some(Conclusion::Failure),
                C::NEUTRAL => Some(Conclusion::Neutral),
                C::SKIPPED => Some(Conclusion::Skipped),
                C::STALE => Some(Conclusion::Stale),
                C::STARTUP_FAILURE => Some(Conclusion::StartupFailure),
                C::SUCCESS => Some(Conclusion::Success),
                C::TIMED_OUT => Some(Conclusion::TimedOut),
                // A value GitHub added after this build: not a failure we know of.
                C::Other(_) => None,
            }
        }
    };
}
conclusion_fn!(conclusion_from_search, search);
conclusion_fn!(conclusion_from_suite_starts, suite_starts);

fn review_state(s: &search::PullRequestReviewState) -> ReviewState {
    use search::PullRequestReviewState as S;
    match s {
        S::APPROVED => ReviewState::Approved,
        S::CHANGES_REQUESTED => ReviewState::ChangesRequested,
        S::COMMENTED => ReviewState::Commented,
        S::DISMISSED => ReviewState::Dismissed,
        // PENDING, or a state added later: ignored, which is how a pending review is treated.
        S::PENDING | S::Other(_) => ReviewState::Pending,
    }
}

fn suite_status(s: &search::CheckStatusState) -> SuiteStatus {
    use search::CheckStatusState as S;
    match s {
        S::COMPLETED => SuiteStatus::Completed,
        S::IN_PROGRESS => SuiteStatus::InProgress,
        S::PENDING => SuiteStatus::Pending,
        S::QUEUED => SuiteStatus::Queued,
        S::REQUESTED => SuiteStatus::Requested,
        S::WAITING => SuiteStatus::Waiting,
        S::Other(_) => SuiteStatus::Other,
    }
}

// ---- one pull request -------------------------------------------------------------------

fn convert_pr(
    pr: search::SearchOpenPrsSearchNodesOnPullRequest,
    error_field: Option<String>,
) -> PrSnapshot {
    let mut problems = Problems::default();
    if let Some(field) = error_field {
        problems.add(format!("GitHub error on {field}"));
    }

    let created_at = problems.time("createdAt", &pr.created_at);
    let updated_at = problems.time("updatedAt", &pr.updated_at);

    let number = u32::try_from(pr.number).unwrap_or_else(|_| {
        problems.add("PR number out of range");
        0
    });
    let key = ItemKey::github(pr.repository.name_with_owner, number);

    let mergeable = match pr.mergeable {
        search::MergeableState::CONFLICTING => Mergeable::Conflicting,
        search::MergeableState::MERGEABLE => Mergeable::Mergeable,
        search::MergeableState::UNKNOWN | search::MergeableState::Other(_) => Mergeable::Unknown,
    };

    let review_decision = pr.review_decision.and_then(|d| {
        use search::PullRequestReviewDecision as D;
        match d {
            D::APPROVED => Some(ReviewDecision::Approved),
            D::CHANGES_REQUESTED => Some(ReviewDecision::ChangesRequested),
            D::REVIEW_REQUIRED => Some(ReviewDecision::ReviewRequired),
            D::Other(_) => None,
        }
    });

    // Latest opinionated review per reviewer. If more than 20 people reviewed, an old
    // CHANGES_REQUESTED could be outside the window.
    let opinionated = match pr.latest_opinionated_reviews {
        None => {
            problems.add("latestOpinionatedReviews missing");
            Vec::new()
        }
        Some(conn) => {
            if conn.total_count > REVIEWER_WINDOW {
                problems.add("more than 20 reviewers");
            }
            flat(conn.nodes)
                .into_iter()
                .map(|n| Review {
                    author: actor(&n.author),
                    state: review_state(&n.state),
                    submitted_at: problems.opt_time("review.submittedAt", &n.submitted_at),
                })
                .collect()
        }
    };

    let commented: Vec<Review> = match pr.reviews {
        None => {
            problems.add("reviews missing");
            Vec::new()
        }
        Some(conn) => flat(conn.nodes)
            .into_iter()
            .map(|n| Review {
                author: actor(&n.author),
                state: ReviewState::Commented,
                submitted_at: problems.opt_time("review.submittedAt", &n.submitted_at),
            })
            .collect(),
    };

    let threads_total = pr.review_threads.total_count;
    let threads: Vec<ThreadTail> = flat(pr.review_threads.nodes)
        .into_iter()
        .filter_map(|thread| {
            // Only the last comment of each thread was requested (cost).
            let last = flat(thread.comments.nodes).into_iter().next_back()?;
            Some(ThreadTail {
                resolved: thread.is_resolved,
                last_author: actor(&last.author),
                last_at: problems.time("thread.createdAt", &last.created_at),
            })
        })
        .collect();
    let threads_truncated = threads_total > threads.len() as i64;

    let comments: Vec<Comment> = flat(pr.comments.nodes)
        .into_iter()
        .map(|c| Comment {
            author: actor(&c.author),
            created_at: problems.time("comment.createdAt", &c.created_at),
        })
        .collect();

    // A full window made only of bots might be hiding an older human comment.
    let full_of_bots =
        |authors: &[&Actor]| authors.len() >= COMMENT_WINDOW && authors.iter().all(|a| a.is_bot);
    let comment_authors: Vec<&Actor> = comments.iter().map(|c| &c.author).collect();
    let review_authors: Vec<&Actor> = commented.iter().map(|r| &r.author).collect();
    if full_of_bots(&comment_authors) || full_of_bots(&review_authors) {
        problems.add("comment window full of bots");
    }

    let head = flat(pr.commits.nodes).into_iter().next_back().map(|node| {
        let commit = node.commit;
        let suites_conn = commit.check_suites;
        let (suite_total, suite_nodes) = match suites_conn {
            Some(c) => (c.total_count, flat(c.nodes)),
            None => {
                problems.add("checkSuites missing");
                (0, Vec::new())
            }
        };
        if suite_total > suite_nodes.len() as i64 {
            // Cannot tell whether a failing or waiting suite is among the ones not fetched.
            problems.add("more check suites than were fetched");
        }
        let suites = suite_nodes
            .into_iter()
            .map(|s| CheckSuite {
                name: s
                    .workflow_run
                    .map(|w| w.workflow.name)
                    .or_else(|| s.app.map(|a| a.slug))
                    .unwrap_or_else(|| "unknown".to_string()),
                id: s.id,
                status: suite_status(&s.status),
                conclusion: s.conclusion.as_ref().and_then(conclusion_from_search),
                created_at: problems.time("checkSuite.createdAt", &s.created_at),
                updated_at: problems.time("checkSuite.updatedAt", &s.updated_at),
            })
            .collect();
        HeadCommit {
            oid: commit.oid,
            committed_date: problems.time("committedDate", &commit.committed_date),
            suites,
        }
    });
    if head.is_none() {
        problems.add("head commit missing");
    }

    PrSnapshot {
        key,
        title: pr.title,
        url: pr.url,
        is_draft: pr.is_draft,
        created_at,
        updated_at,
        mergeable,
        review_decision,
        opinionated,
        commented,
        threads,
        threads_truncated,
        comments,
        head,
        partial: problems.into_partial(),
    }
}
