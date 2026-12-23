//! `contrib-baton doctor` (LLD §7.9): one line per check, exit 0 unless a check FAILS.
//! A warning (for example a missing `repo` scope) is shown but does not fail the run.

use std::process::ExitCode;

use anyhow::Result;
use chrono::{DateTime, Local};
use contrib_baton_core::github::{Client, DEFAULT_ENDPOINT, RateLimitInfo, ViewerInfo};
use contrib_baton_core::store::{RunSummary, Store};
use url::Url;

use crate::args::Args;
use crate::{config, paths, token};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Fail,
}

struct Line {
    name: &'static str,
    level: Option<Level>, // None = informational row (no status column)
    text: String,
}

impl Line {
    fn new(name: &'static str, level: Level, text: impl Into<String>) -> Line {
        Line {
            name,
            level: Some(level),
            text: text.into(),
        }
    }
}

pub async fn run(args: &Args) -> Result<ExitCode> {
    let env = |key: &str| std::env::var(key).ok();
    let mut lines: Vec<Line> = Vec::new();

    // --- paths and config -------------------------------------------------------------
    let paths = paths::resolve(args.config.as_deref(), &env).map_err(anyhow::Error::msg)?;
    let login_from_config = match config::load(&paths.config_file) {
        Ok(loaded) => {
            let state = if loaded.found {
                "found"
            } else {
                "not found, using defaults"
            };
            lines.push(Line::new(
                "config",
                Level::Ok,
                format!("{} ({state})", paths.config_file.display()),
            ));
            for warning in &loaded.warnings {
                lines.push(Line::new("config", Level::Warn, warning.clone()));
            }
            loaded.config.github.login
        }
        Err(e) => {
            lines.push(Line::new("config", Level::Fail, e.to_string()));
            None
        }
    };

    // --- token, login, rate limit -----------------------------------------------------
    // The URL override exists for tests and for GitHub Enterprise Server later.
    let endpoint = env("CONTRIB_BATON_API_URL").unwrap_or_else(|| DEFAULT_ENDPOINT.to_string());
    match token::resolve(&env).await {
        Err(message) => lines.push(Line::new("token", Level::Fail, message)),
        Ok((tok, source)) => {
            let client = Url::parse(&endpoint)
                .map_err(|e| format!("CONTRIB_BATON_API_URL is not a valid URL: {e}"))
                .and_then(|url| Client::new(tok, url).map_err(|e| e.to_string()));
            match client {
                Err(message) => lines.push(Line::new("token", Level::Fail, message)),
                Ok(client) => match client.viewer().await {
                    Err(e) => lines.push(Line::new(
                        "token",
                        Level::Fail,
                        format!("from {}: {e}", source.describe()),
                    )),
                    Ok(info) => {
                        lines.push(token_line(source.describe(), client.token_scopes()));
                        lines.push(login_line(&info, login_from_config.as_deref()));
                        lines.push(rate_line(&info.rate_limit));
                    }
                },
            }
        }
    }

    // --- cache ------------------------------------------------------------------------
    let store = Store::open(&paths.cache_db);
    lines.push(cache_line(&store, &paths.cache_db));
    if let Ok(runs) = store.last_runs(5)
        && !runs.is_empty()
    {
        lines.push(Line {
            name: "runs",
            level: None,
            text: runs.iter().map(run_text).collect::<Vec<_>>().join(" · "),
        });
    }

    print!("{}", render(&lines));
    let failed = lines.iter().any(|l| l.level == Some(Level::Fail));
    Ok(if failed {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn token_line(source: &str, scopes: Option<String>) -> Line {
    match scopes {
        None => Line::new(
            "token",
            Level::Ok,
            format!("from {source} (scopes: not reported by this token type)"),
        ),
        Some(s) if has_scope(&s, "repo") => {
            Line::new("token", Level::Ok, format!("from {source} (scopes: {s})"))
        }
        Some(s) => Line::new(
            "token",
            Level::Warn,
            format!(
                "from {source} (scopes: {}); private repos are skipped (missing scope: repo)",
                if s.is_empty() { "none" } else { s.as_str() }
            ),
        ),
    }
}

/// `X-OAuth-Scopes` is a comma-separated list like `repo, read:org`.
fn has_scope(scopes: &str, wanted: &str) -> bool {
    scopes.split(',').any(|s| s.trim() == wanted)
}

fn login_line(info: &ViewerInfo, configured: Option<&str>) -> Line {
    match configured {
        Some(c) if !c.eq_ignore_ascii_case(&info.login) => Line::new(
            "login",
            Level::Warn,
            format!(
                "{} (config says `{c}`; the token belongs to {})",
                info.login, info.login
            ),
        ),
        _ => Line::new("login", Level::Ok, info.login.clone()),
    }
}

fn rate_line(rate: &RateLimitInfo) -> Line {
    Line::new(
        "rate",
        Level::Ok,
        format!(
            "{} / {} points, resets {}",
            thousands(rate.remaining),
            thousands(rate.limit),
            rate.resets_at.with_timezone(&Local).format("%H:%M")
        ),
    )
}

fn cache_line(store: &Store, path: &std::path::Path) -> Line {
    let detail = match (store.schema_version(), store.run_count()) {
        (Ok(v), Ok(n)) => format!("schema v{v}, {n} runs"),
        _ => "could not read schema or run count".to_string(),
    };
    match &store.recovery {
        None => Line::new("cache", Level::Ok, format!("{} ({detail})", path.display())),
        Some(note) => Line::new(
            "cache",
            Level::Warn,
            format!("{} ({detail}); {note}", path.display()),
        ),
    }
}

fn run_text(run: &RunSummary) -> String {
    let when: DateTime<Local> = run.started_at.with_timezone(&Local);
    format!(
        "#{} {} {} {} pts",
        run.id,
        when.format("%Y-%m-%d %H:%M"),
        run.status.as_str(),
        run.graphql_cost
    )
}

/// `4983` -> `4,983`.
fn thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn render(lines: &[Line]) -> String {
    let mut out = String::new();
    for line in lines {
        let status = match line.level {
            Some(Level::Ok) => "ok  ",
            Some(Level::Warn) => "warn",
            Some(Level::Fail) => "FAIL",
            None => "    ",
        };
        out.push_str(&format!("{:<9}{} {}\n", line.name, status, line.text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_separators() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(4983), "4,983");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn scope_matching_is_exact_not_substring() {
        assert!(has_scope("repo, read:org", "repo"));
        assert!(has_scope("read:org,repo", "repo"));
        assert!(!has_scope("public_repo", "repo"));
        assert!(!has_scope("", "repo"));
    }

    #[test]
    fn token_without_repo_scope_warns_but_a_fine_grained_token_does_not() {
        assert_eq!(
            token_line("GITHUB_TOKEN", Some("read:org".into())).level,
            Some(Level::Warn)
        );
        assert_eq!(
            token_line("GITHUB_TOKEN", Some(String::new())).level,
            Some(Level::Warn)
        );
        assert_eq!(token_line("GITHUB_TOKEN", None).level, Some(Level::Ok));
        assert_eq!(
            token_line("GITHUB_TOKEN", Some("repo".into())).level,
            Some(Level::Ok)
        );
    }

    #[test]
    fn a_classic_token_with_no_scopes_says_none_not_blank() {
        let line = token_line("GH_TOKEN", Some(String::new()));
        assert!(line.text.contains("scopes: none"), "{}", line.text);
        assert!(line.text.contains("missing scope: repo"), "{}", line.text);
    }
}
