//! GitHub access: typed GraphQL queries over a single, read-only HTTP path.
//!
//! The read-only guarantee (HLD §6, LLD §7.2) is structural:
//! * [`client::Client`] has exactly one function that touches the network, and it is private.
//! * That function is generic over `GraphQLQuery`, and every `.graphql` document in
//!   `crates/core/graphql/` is a `query`, never a `mutation` (a test enforces this).
//! * [`Token`] is the one place a secret is wrapped, so redaction happens in one place.

mod budget;
mod client;
mod convert;
pub mod dynamic;
mod issue_convert;
mod queries;

use std::fmt;

use chrono::{DateTime, Utc};

pub use budget::Budget;
pub use client::{Client, DEFAULT_ENDPOINT};
pub use dynamic::{BlobRequest, BlobText, RepoTree, TreeEntry, is_valid_repo};

use crate::model::{Conclusion, PrSnapshot};

/// A GitHub token. Its `Debug` and `Display` never print the secret, so a stray
/// `{:?}` in a log line or error message cannot leak it.
pub struct Token(String);

impl Token {
    pub fn new(secret: impl Into<String>) -> Token {
        Token(secret.into())
    }

    /// The only way to read the secret. Crate-private: only the HTTP code needs it.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(***)")
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(***)")
    }
}

/// What GitHub says about our API budget, from the `rateLimit` block every query asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitInfo {
    /// Points this query cost.
    pub cost: u32,
    /// Points left in the current window.
    pub remaining: u32,
    pub limit: u32,
    pub resets_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerInfo {
    pub login: String,
    pub rate_limit: RateLimitInfo,
}

#[derive(Debug, thiserror::Error)]
pub enum GithubError {
    #[error("GitHub rejected the token (401). Check it hasn't expired.")]
    Unauthorized,
    #[error(
        "the token contains characters that cannot be sent in an HTTP header (a stray newline or space?)"
    )]
    InvalidToken,
    #[error("GitHub rate limit reached{}", reset_suffix(.resets_at))]
    RateLimited { resets_at: Option<DateTime<Utc>> },
    #[error("stopped to stay inside the API budget ({remaining} points left){}", reset_suffix(.resets_at))]
    BudgetExhausted {
        remaining: u32,
        resets_at: Option<DateTime<Utc>>,
    },
    #[error("`{0}` is not a valid GitHub login")]
    InvalidLogin(String),
    #[error("GitHub returned HTTP {status}")]
    Http { status: u16 },
    #[error("GitHub reported a GraphQL error: {}", .messages.join("; "))]
    Graphql { messages: Vec<String> },
    #[error("could not reach GitHub: {0}")]
    Transport(String),
    #[error("unexpected response from GitHub: {0}")]
    BadResponse(String),
}

fn reset_suffix(resets_at: &Option<DateTime<Utc>>) -> String {
    match resets_at {
        Some(t) => format!(", resets {}", t.format("%H:%M UTC")),
        None => String::new(),
    }
}

impl GithubError {
    /// The reason for a report banner. Unlike `Display` it leaves out any reset time: the
    /// report shows that separately, in the reader's local time.
    pub fn short_reason(&self) -> String {
        match self {
            GithubError::RateLimited { .. } => "rate limited".to_string(),
            GithubError::BudgetExhausted { .. } => {
                "stopped to stay inside the API budget".to_string()
            }
            other => other.to_string(),
        }
    }

    /// Only a rejected token stops the whole run (exit 2). Everything else just marks the
    /// affected report section incomplete (HLD §3, LLD §9).
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            GithubError::Unauthorized | GithubError::InvalidToken | GithubError::InvalidLogin(_)
        )
    }
}

/// GitHub logins are letters, digits and single hyphens, plus `[bot]` for apps. Checking
/// before building the search query stops a stray space or `author:` in a config value from
/// changing what we search for.
pub fn is_valid_login(login: &str) -> bool {
    let name = login.strip_suffix("[bot]").unwrap_or(login);
    !name.is_empty()
        && name.len() <= 39
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The result of listing a user's open PRs.
#[derive(Debug, Default)]
pub struct OpenPrs {
    pub prs: Vec<PrSnapshot>,
    /// GitHub's `issueCount` for the search (what exists, not what we fetched).
    pub total: u32,
    /// Why paging stopped early (rate limit, network, budget). `None` = everything fetched.
    pub stopped: Option<GithubError>,
    /// PRs GitHub returned as `null`, usually with an access error. We cannot tell which.
    pub unreadable: u32,
    pub warnings: Vec<String>,
}

/// A check suite we had recorded as waiting for approval, and what happened to it since.
/// Items fetched before a non-fatal failure, plus that failure. A rate limit on request 2
/// must not throw away request 1 (review finding F2, same rule as `OpenPrs`).
#[derive(Debug)]
pub struct Partial<T> {
    pub items: Vec<T>,
    pub stopped: Option<GithubError>,
}

impl<T> Default for Partial<T> {
    fn default() -> Self {
        Partial {
            items: Vec::new(),
            stopped: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteStart {
    pub id: String,
    pub conclusion: Option<Conclusion>,
    /// When the first run of the suite began; `None` if none has started.
    pub first_run_started_at: Option<DateTime<Utc>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    #[test]
    fn a_banner_reason_never_carries_a_utc_reset_time() {
        let reset = Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap();
        let limited = GithubError::RateLimited {
            resets_at: Some(reset),
        };
        assert!(limited.to_string().contains("10:00 UTC"));
        assert_eq!(limited.short_reason(), "rate limited");
        let budget = GithubError::BudgetExhausted {
            remaining: 3,
            resets_at: Some(reset),
        };
        assert!(!budget.short_reason().contains("UTC"));
        assert!(
            GithubError::Transport("down".into())
                .short_reason()
                .contains("down")
        );
    }

    #[test]
    fn logins_must_look_like_github_logins() {
        assert!(is_valid_login("octocat"));
        assert!(is_valid_login("piyush15102003"));
        assert!(is_valid_login("my-name"));
        assert!(is_valid_login("dependabot[bot]"));
        assert!(!is_valid_login(""));
        assert!(!is_valid_login("[bot]"));
        assert!(!is_valid_login("two words"));
        assert!(!is_valid_login("octocat author:other"));
        assert!(!is_valid_login("a\"b"));
        assert!(!is_valid_login(&"x".repeat(40)));
    }
}
