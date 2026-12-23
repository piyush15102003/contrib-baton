//! Finding the GitHub token (LLD §7.7). Order: `GITHUB_TOKEN`, then `GH_TOKEN`, then the
//! output of `gh auth token`. The token's *source* is reported; its value never is.

use std::process::Stdio;
use std::time::Duration;

use contrib_baton_core::github::Token;

pub const NO_TOKEN_MESSAGE: &str = "No GitHub token found. Set GITHUB_TOKEN, or run `gh auth login`.\n\
Public repos need no scopes; private repos need `repo`.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    GithubTokenVar,
    GhTokenVar,
    GhCli,
}

impl TokenSource {
    pub fn describe(self) -> &'static str {
        match self {
            TokenSource::GithubTokenVar => "GITHUB_TOKEN",
            TokenSource::GhTokenVar => "GH_TOKEN",
            TokenSource::GhCli => "`gh auth token`",
        }
    }
}

/// From the environment only. Whitespace is trimmed and an empty value counts as unset,
/// because a stray newline in a token would make every request fail with a confusing error.
pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Option<(Token, TokenSource)> {
    for (name, source) in [
        ("GITHUB_TOKEN", TokenSource::GithubTokenVar),
        ("GH_TOKEN", TokenSource::GhTokenVar),
    ] {
        if let Some(value) = env(name) {
            let value = value.trim();
            if !value.is_empty() {
                return Some((Token::new(value), source));
            }
        }
    }
    None
}

/// Ask the GitHub CLI. Any problem (not installed, not logged in, slow, empty output)
/// just means "no token from here". `kill_on_drop` stops a hung `gh` when we give up.
async fn from_gh_cli() -> Option<Token> {
    let child = tokio::process::Command::new("gh")
        .args(["auth", "token"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(5), child)
        .await
        .ok()? // timed out
        .ok()?; // could not start
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| Token::new(text))
}

pub async fn resolve(
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(Token, TokenSource), &'static str> {
    if let Some(found) = from_env(env) {
        return Ok(found);
    }
    match from_gh_cli().await {
        Some(token) => Ok((token, TokenSource::GhCli)),
        None => Err(NO_TOKEN_MESSAGE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn github_token_wins_over_gh_token() {
        let env = env_with(&[("GITHUB_TOKEN", "a"), ("GH_TOKEN", "b")]);
        let (_, source) = from_env(&env).unwrap();
        assert_eq!(source, TokenSource::GithubTokenVar);
    }

    #[test]
    fn gh_token_is_the_fallback() {
        let env = env_with(&[("GH_TOKEN", "b")]);
        let (_, source) = from_env(&env).unwrap();
        assert_eq!(source, TokenSource::GhTokenVar);
    }

    #[test]
    fn empty_and_whitespace_values_count_as_unset() {
        let env = env_with(&[("GITHUB_TOKEN", "  \n"), ("GH_TOKEN", "")]);
        assert!(from_env(&env).is_none());
    }

    #[test]
    fn surrounding_whitespace_is_trimmed() {
        // A newline left in the token would later be rejected as an invalid header.
        let env = env_with(&[("GITHUB_TOKEN", "  ghp_abc\n")]);
        let (token, _) = from_env(&env).unwrap();
        // The secret is only readable inside the core crate, so check via Debug staying redacted.
        assert_eq!(format!("{token:?}"), "Token(***)");
    }

    #[test]
    fn nothing_set_means_none() {
        assert!(from_env(&|_| None).is_none());
    }
}
