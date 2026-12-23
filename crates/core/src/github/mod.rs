//! GitHub access: typed GraphQL queries over a single, read-only HTTP path.
//!
//! The read-only guarantee (HLD §6, LLD §7.2) is structural:
//! * [`client::Client`] has exactly one function that touches the network, and it is private.
//! * That function is generic over `GraphQLQuery`, and every `.graphql` document in
//!   `crates/core/graphql/` is a `query`, never a `mutation` (a test enforces this).
//! * [`Token`] is the one place a secret is wrapped, so redaction happens in one place.

mod client;
mod queries;

use std::fmt;

use chrono::{DateTime, Utc};

pub use client::{Client, DEFAULT_ENDPOINT};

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
    /// Only a rejected token stops the whole run (exit 2). Everything else just marks the
    /// affected report section incomplete (HLD §3, LLD §9).
    pub fn is_fatal(&self) -> bool {
        matches!(self, GithubError::Unauthorized | GithubError::InvalidToken)
    }
}
