//! Domain types (LLD §4.1).
//!
//! These are plain data. `github::convert` fills them from GraphQL responses and
//! `turns::classify` reads them. **No GraphQL type may appear in this file**: that is what
//! lets the classifier be tested from hand-written values, with no network or JSON.

use std::fmt;

use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Forge {
    GitHub,
}

/// Identifies one PR (or, later, issue). `Display` gives `github:owner/name#123`,
/// the stable key stored in `seen_items`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemKey {
    pub forge: Forge,
    /// `owner/name`
    pub repo: String,
    pub number: u32,
}

impl ItemKey {
    pub fn github(repo: impl Into<String>, number: u32) -> ItemKey {
        ItemKey {
            forge: Forge::GitHub,
            repo: repo.into(),
            number,
        }
    }
}

impl fmt::Display for ItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let forge = match self.forge {
            Forge::GitHub => "github",
        };
        write!(f, "{forge}:{}#{}", self.repo, self.number)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub login: String,
    pub is_bot: bool,
}

impl Actor {
    /// Build from GraphQL's `__typename` and `login`. A bot is either typed `Bot` or has a
    /// login ending in `[bot]` (some GitHub Apps are reported as `User`-like in old data).
    pub fn from_graphql(typename: &str, login: &str) -> Actor {
        Actor {
            login: login.to_string(),
            is_bot: typename == "Bot" || login.ends_with("[bot]"),
        }
    }

    pub fn person(login: &str) -> Actor {
        Actor {
            login: login.to_string(),
            is_bot: false,
        }
    }

    pub fn bot(login: &str) -> Actor {
        Actor {
            login: login.to_string(),
            is_bot: true,
        }
    }

    /// GitHub logins are case-insensitive.
    pub fn is(&self, login: &str) -> bool {
        self.login.eq_ignore_ascii_case(login)
    }
}

/// GitHub computes `mergeable` lazily, so `Unknown` is normal and is **not** a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mergeable {
    Mergeable,
    Conflicting,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub author: Actor,
    pub state: ReviewState,
    /// `None` for a pending (unsubmitted) review. Those are ignored.
    pub submitted_at: Option<DateTime<Utc>>,
}

/// Only the **last** comment of each review thread is fetched (query cost).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadTail {
    pub resolved: bool,
    pub last_author: Actor,
    pub last_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub author: Actor,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuiteStatus {
    Queued,
    InProgress,
    Completed,
    Waiting,
    Pending,
    Requested,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conclusion {
    ActionRequired,
    Cancelled,
    Failure,
    Neutral,
    Skipped,
    Stale,
    StartupFailure,
    Success,
    TimedOut,
}

impl Conclusion {
    /// `Cancelled` is deliberately **not** a failure: someone or something stopped the run.
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            Conclusion::Failure | Conclusion::TimedOut | Conclusion::StartupFailure
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSuite {
    /// GraphQL node ID, used to look the suite up again later.
    pub id: String,
    /// Workflow name, falling back to the app slug.
    pub name: String,
    pub status: SuiteStatus,
    pub conclusion: Option<Conclusion>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadCommit {
    pub oid: String,
    /// The **committer** date, so it moves on rebase and force-push. That is correct: a
    /// rebased branch is new work from the author's side.
    pub committed_date: DateTime<Utc>,
    pub suites: Vec<CheckSuite>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrSnapshot {
    pub key: ItemKey,
    pub title: String,
    pub url: String,
    pub is_draft: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub mergeable: Mergeable,
    pub review_decision: Option<ReviewDecision>,
    /// The latest APPROVED / CHANGES_REQUESTED / DISMISSED review **per reviewer**.
    pub opinionated: Vec<Review>,
    /// The last 10 COMMENTED reviews.
    pub commented: Vec<Review>,
    pub threads: Vec<ThreadTail>,
    /// More than 50 review threads exist; only the first 50 were seen.
    pub threads_truncated: bool,
    /// The last 10 issue comments.
    pub comments: Vec<Comment>,
    pub head: Option<HeadCommit>,
    /// Set when data is missing or a window may hide data. It forces `Turn::Unknown`:
    /// a guess here could read as "their turn" and silently drop a turn that is the user's.
    pub partial: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YourReason {
    Conflict,
    CiFailing {
        suites: Vec<String>,
    },
    ChangesRequested {
        by: String,
    },
    /// `truncated` = there are more than the 50 threads we looked at, so the real count is
    /// at least `count` (shown as "50+"). Added to the LLD's `{ count }` shape, see §4.1.
    UnresolvedThreads {
        count: u32,
        truncated: bool,
    },
    NewComment {
        by: String,
    },
    Draft,
}

impl YourReason {
    /// Report sort order: most blocking first (LLD §4.1: "the order here is the sort priority").
    pub fn priority(&self) -> u8 {
        match self {
            YourReason::Conflict => 0,
            YourReason::CiFailing { .. } => 1,
            YourReason::ChangesRequested { .. } => 2,
            YourReason::UnresolvedThreads { .. } => 3,
            YourReason::NewComment { .. } => 4,
            YourReason::Draft => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TheirReason {
    CiApproval,
    AwaitingMerge,
    ReReview,
    AwaitingReview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    YourTurn {
        reason: YourReason,
        since: DateTime<Utc>,
        /// `false` when GitHub gives no event time (a conflict has none, so `updated_at`
        /// stands in). The report shows "~".
        since_exact: bool,
    },
    TheirTurn {
        reason: TheirReason,
        since: DateTime<Utc>,
        since_exact: bool,
    },
    /// Data was missing. Never guessed into one of the other two.
    Unknown { missing: String },
}

impl Turn {
    pub fn since(&self) -> Option<DateTime<Utc>> {
        match self {
            Turn::YourTurn { since, .. } | Turn::TheirTurn { since, .. } => Some(*since),
            Turn::Unknown { .. } => None,
        }
    }

    pub fn since_exact(&self) -> bool {
        match self {
            Turn::YourTurn { since_exact, .. } | Turn::TheirTurn { since_exact, .. } => {
                *since_exact
            }
            Turn::Unknown { .. } => false,
        }
    }

    /// Short stable code stored in `seen_items.last_state`, so a later run can tell that
    /// a PR changed state. It deliberately ignores details like the reviewer's name.
    pub fn code(&self) -> &'static str {
        match self {
            Turn::YourTurn { reason, .. } => match reason {
                YourReason::Conflict => "your:conflict",
                YourReason::CiFailing { .. } => "your:ci_failing",
                YourReason::ChangesRequested { .. } => "your:changes_requested",
                YourReason::UnresolvedThreads { .. } => "your:unresolved_threads",
                YourReason::NewComment { .. } => "your:new_comment",
                YourReason::Draft => "your:draft",
            },
            Turn::TheirTurn { reason, .. } => match reason {
                TheirReason::CiApproval => "their:ci_approval",
                TheirReason::AwaitingMerge => "their:awaiting_merge",
                TheirReason::ReReview => "their:re_review",
                TheirReason::AwaitingReview => "their:awaiting_review",
            },
            Turn::Unknown { .. } => "unknown",
        }
    }

    /// The reason in plain words, e.g. "changes requested by alice".
    pub fn describe(&self) -> String {
        match self {
            Turn::YourTurn { reason, .. } => match reason {
                YourReason::Conflict => "merge conflict".to_string(),
                YourReason::CiFailing { suites } => format!("CI failing: {}", suites.join(", ")),
                YourReason::ChangesRequested { by } => format!("changes requested by {by}"),
                YourReason::UnresolvedThreads { count, truncated } => {
                    let plus = if *truncated { "+" } else { "" };
                    let noun = if *count == 1 && !truncated {
                        "thread"
                    } else {
                        "threads"
                    };
                    format!("{count}{plus} unresolved {noun}")
                }
                YourReason::NewComment { by } => format!("new comment from {by}"),
                YourReason::Draft => "still a draft".to_string(),
            },
            Turn::TheirTurn { reason, .. } => match reason {
                TheirReason::CiApproval => "CI waiting for a maintainer to approve".to_string(),
                TheirReason::AwaitingMerge => "approved, waiting for merge".to_string(),
                TheirReason::ReReview => "waiting for re-review".to_string(),
                TheirReason::AwaitingReview => "waiting for review".to_string(),
            },
            Turn::Unknown { missing } => format!("could not tell: {missing}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_key_displays_as_the_stored_key() {
        assert_eq!(
            ItemKey::github("apache/datafusion", 27837).to_string(),
            "github:apache/datafusion#27837"
        );
    }

    #[test]
    fn bots_are_detected_by_type_or_by_login_suffix() {
        assert!(Actor::from_graphql("Bot", "codecov").is_bot);
        assert!(Actor::from_graphql("User", "dependabot[bot]").is_bot);
        assert!(!Actor::from_graphql("User", "alice").is_bot);
    }

    #[test]
    fn logins_compare_case_insensitively() {
        assert!(Actor::person("Piyush15102003").is("piyush15102003"));
        assert!(!Actor::person("alice").is("bob"));
    }

    #[test]
    fn cancelled_is_not_a_failure_but_timed_out_is() {
        assert!(!Conclusion::Cancelled.is_failure());
        assert!(!Conclusion::ActionRequired.is_failure());
        assert!(Conclusion::TimedOut.is_failure());
        assert!(Conclusion::StartupFailure.is_failure());
    }

    #[test]
    fn describing_thread_counts_handles_plural_and_truncation() {
        let t = |count, truncated| Turn::YourTurn {
            reason: YourReason::UnresolvedThreads { count, truncated },
            since: DateTime::<Utc>::MIN_UTC,
            since_exact: true,
        };
        assert_eq!(t(1, false).describe(), "1 unresolved thread");
        assert_eq!(t(3, false).describe(), "3 unresolved threads");
        assert_eq!(t(50, true).describe(), "50+ unresolved threads");
    }
}
