//! `contrib-baton [run]`: wire the pieces together and map the outcome to an exit code (LLD §9).
//! No logic of its own beyond wiring (S-10): the rules are in `contrib-baton-core`.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use chrono::{Local, Utc};
use contrib_baton_core::RunConfig;
use contrib_baton_core::github::DEFAULT_ENDPOINT;
use contrib_baton_core::issues_stage::IssueConfig;
use contrib_baton_core::policy::{Level, Rules};
use contrib_baton_core::report_model::{ReportModel, SectionStatus};
use contrib_baton_core::score::Weights;
use contrib_baton_core::stack::StackOverride;
use url::Url;

use crate::args::Args;
use crate::{config, paths, render, token};

pub async fn run(args: &Args) -> Result<ExitCode> {
    let env = |key: &str| std::env::var(key).ok();

    let paths = paths::resolve(args.config.as_deref(), &env).map_err(anyhow::Error::msg)?;
    let loaded = config::load(&paths.config_file)?;
    for warning in &loaded.warnings {
        eprintln!("warning: {warning}");
    }

    // Checked before the token: a bad weight is a config error (exit 2) either way.
    let issues = issue_config(&loaded.config).map_err(anyhow::Error::msg)?;

    // Precedence: command-line flag > config file > default.
    let run_args = args.run_args();
    let login = run_args.login.or(loaded.config.github.login);
    let out = run_args
        .out
        .or(loaded.config.report.out)
        .unwrap_or_else(|| PathBuf::from("report.html"));

    let rules = load_rules(&paths.rules_file)?;

    // `[watch] repos` that are not `owner/name` are dropped with a warning, not sent to GitHub.
    let mut watch = Vec::new();
    for repo in loaded.config.watch.repos {
        if contrib_baton_core::github::is_valid_repo(&repo) {
            watch.push(repo);
        } else {
            eprintln!("warning: ignoring `{repo}` in [watch] repos: expected owner/name");
        }
    }
    let stack_override = StackOverride {
        languages: loaded.config.stack.languages,
        areas: loaded.config.stack.areas,
    };

    let (token, source) = token::resolve(&env).await.map_err(anyhow::Error::msg)?;
    tracing::debug!(source = source.describe(), "token found");

    // The URL override exists for tests and for GitHub Enterprise Server later.
    let endpoint = env("CONTRIB_BATON_API_URL").unwrap_or_else(|| DEFAULT_ENDPOINT.to_string());
    let endpoint = Url::parse(&endpoint).context("CONTRIB_BATON_API_URL is not a valid URL")?;

    let report = contrib_baton_core::run(RunConfig {
        token,
        login,
        db_path: paths.cache_db,
        endpoint,
        now: Utc::now(),
        watch,
        stack_override,
        rules,
        issues,
    })
    .await?;

    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    if let Some(reason) = incomplete_reason(&report) {
        eprintln!("warning: the report is incomplete: {reason}");
    }

    let html =
        render::render(&report, *Local::now().offset()).context("could not render the report")?;
    render::write_atomically(&out, &html)
        .with_context(|| format!("cannot write the report to {}", out.display()))?;

    println!("{}", summary(&report, &out));
    Ok(if report.is_complete() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// `[issues]` + `[score]` with defaults filled in. Bad weights are a config error (exit 2):
/// a silently ignored weight would make the ranking mean something other than it says.
fn issue_config(config: &crate::config::Config) -> Result<IssueConfig, String> {
    let d = IssueConfig::default();
    let s = &config.score;
    let weights = Weights {
        task_fit: s.task_fit.unwrap_or(d.weights.task_fit),
        freshness: s.freshness.unwrap_or(d.weights.freshness),
        maintainer_activity: s
            .maintainer_activity
            .unwrap_or(d.weights.maintainer_activity),
        review_speed: s.review_speed.unwrap_or(d.weights.review_speed),
        outside_merge_rate: s.outside_merge_rate.unwrap_or(d.weights.outside_merge_rate),
    };
    weights.validate()?;
    let max = config.issues.max.unwrap_or(d.max);
    if max == 0 || max > 100 {
        return Err(format!("[issues] max must be between 1 and 100, got {max}"));
    }
    Ok(IssueConfig {
        enabled: config.issues.enabled.unwrap_or(d.enabled),
        show_banned: config.issues.show_banned.unwrap_or(d.show_banned),
        max,
        min_stars: config.issues.min_stars.unwrap_or(d.min_stars),
        weights,
    })
}

/// The bundled rules, with `rules.toml` from the config folder merged over them if it exists.
/// A broken local file is a hard error (exit 2) that names the file and line: silently falling
/// back to the bundled rules would hide the very override the user is trying to apply.
fn load_rules(path: &std::path::Path) -> Result<Rules> {
    match std::fs::read_to_string(path) {
        Ok(text) => Rules::load(Some((&path.display().to_string(), &text)))
            .map_err(|e| anyhow::anyhow!("invalid rules file: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Rules::bundled()),
        Err(e) => Err(anyhow::anyhow!("cannot read {}: {e}", path.display())),
    }
}

/// The first incomplete section's reason, for the stderr warning.
fn incomplete_reason(report: &ReportModel) -> Option<String> {
    report.sections.iter().find_map(|s| match &s.status {
        SectionStatus::Complete => None,
        SectionStatus::Incomplete { reason, .. } => Some(format!("{}: {reason}", s.kind.title())),
    })
}

/// `wrote report.html — 3 your turn, 7 their turn, 0 unknown (17 GraphQL points)`
fn summary(report: &ReportModel, out: &std::path::Path) -> String {
    let overdue = report.over_72h_count();
    let tail = if overdue > 0 {
        format!("; {overdue} waiting on you for over 72h")
    } else {
        String::new()
    };
    format!(
        "wrote {} — {} your turn, {} their turn, {} unknown{} ({} GraphQL points){tail}{}",
        out.display(),
        report.your_turn.len(),
        report.their_turn.len(),
        report.unknown.len(),
        report
            .claim_now
            .as_ref()
            .map(|c| format!(", {} to claim", c.rows.len()))
            .unwrap_or_default(),
        report.graphql_cost,
        policy_summary(report),
    )
}

/// `; 5 repos: 1 ban, 2 restrict, 1 unknown` (levels with no repos are left out).
fn policy_summary(report: &ReportModel) -> String {
    if report.policies.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = [
        Level::Ban,
        Level::Restrict,
        Level::Unknown,
        Level::Disclose,
        Level::Permit,
    ]
    .into_iter()
    .filter_map(|level| {
        let n = report
            .policies
            .iter()
            .filter(|p| p.verdict.level == level)
            .count();
        (n > 0).then(|| format!("{n} {}", level.as_str()))
    })
    .collect();
    format!("; {} repos: {}", report.policies.len(), parts.join(", "))
}
