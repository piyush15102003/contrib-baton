//! `ReportModel` -> one self-contained HTML file (LLD §7.8).
//!
//! The model is first turned into plain, already-formatted strings (the `*View` structs), and
//! the template only prints them. That keeps formatting rules testable in Rust, and means the
//! template has nothing to get wrong. askama escapes everything by default; `|safe` is
//! forbidden on report data (S-41) and a test fails if it appears in `templates/`.

use std::fs;
use std::io;
use std::path::Path;

use askama::Template;
use chrono::{DateTime, FixedOffset, Utc};
use contrib_baton_core::github::is_valid_repo;
use contrib_baton_core::issues_stage::{Recommendation, describe_exclusions};
use contrib_baton_core::model::Turn;
use contrib_baton_core::policy::Level;
use contrib_baton_core::policy_stage::PolicyRow;
use contrib_baton_core::report_model::{
    Change, ClaimNow, PrRow, ReportModel, SectionKind, SectionStatus, format_waiting,
};

/// Departure Mono (Helena Zhang, SIL OFL 1.1, see `assets/DepartureMono-OFL.txt`), embedded
/// as base64 so the report still fetches nothing (S-57). Only display text uses it.
const DISPLAY_FONT_B64: &str = include_str!("../assets/departure-mono.woff2.b64");

#[derive(Template)]
#[template(path = "report.html")]
struct ReportPage {
    font_b64: &'static str,
    login: String,
    generated: String,
    warnings: Vec<String>,
    sections: Vec<SectionView>,
    /// `None` when the issue finder is switched off.
    claim: Option<ClaimSectionView>,
    policy: PolicySectionView,
    stack_line: Option<String>,
    unknown: Vec<RowView>,
    cost: u32,
    /// The wait field: one bar per open PR on a log time axis (your turn and theirs).
    field: Vec<FieldBar>,
    ticks: Vec<AxisTick>,
    /// Screen-reader text for the wait field.
    field_summary: String,
    your_count: usize,
    their_count: usize,
    claim_count: usize,
    repo_count: usize,
}

/// One PR in the wait field. `left` is a CSS percentage we format ourselves from a number,
/// never text from GitHub.
struct FieldBar {
    left: String,
    mine: bool,
    over: bool,
    /// Tooltip: "acme/widgets#12 · 84 d · your turn".
    label: String,
}

struct AxisTick {
    left: String,
    label: &'static str,
    /// The 72-hour line gets a full-height rule.
    rule: bool,
}

/// Right edge of the wait field: waits longer than this sit at the edge.
const FIELD_MAX_HOURS: f64 = 24.0 * 120.0;

/// Log position of a wait on the field, 0..=100.
fn field_pos(hours: f64) -> f64 {
    ((1.0 + hours.max(0.0)).ln() / (1.0 + FIELD_MAX_HOURS).ln()).min(1.0) * 100.0
}

/// Big tabular wait: ("84", "d"), ("21", "h"), ("<1", "h").
fn wait_parts(hours: f64) -> (String, &'static str) {
    let h = hours.max(0.0);
    if h < 1.0 {
        ("<1".to_string(), "h")
    } else if h < 48.0 {
        (format!("{}", h.floor() as u64), "h")
    } else {
        (format!("{}", (h / 24.0).floor() as u64), "d")
    }
}

struct ClaimSectionView {
    banner: Option<String>,
    rows: Vec<ClaimView>,
    /// "Looked at 34 open issues; skipped 4 assigned, ..." (always present).
    summary: String,
}

struct ClaimView {
    repo_ref: String,
    link: Option<String>,
    title: String,
    level_label: &'static str,
    level_class: &'static str,
    /// `72` for a total of 0.72.
    score: String,
    /// "from 3 of 5 inputs", only when a term had no data.
    partial_note: Option<String>,
    terms: Vec<TermView>,
    meta: String,
    notes: Vec<String>,
}

struct TermView {
    name: &'static str,
    /// Bar height, 0..=100 (integer percent). 0 when there is no data.
    bar: u32,
    missing: bool,
    /// `0.92`, or `no data`.
    value: String,
    detail: String,
}

struct PolicySectionView {
    banner: Option<String>,
    rows: Vec<PolicyView>,
}

struct PolicyView {
    repo: String,
    /// `None` unless the repo name is a plain `owner/name`.
    repo_link: Option<String>,
    level_label: &'static str,
    /// One of a fixed set of CSS class names, never taken from GitHub data.
    level_class: &'static str,
    quote: Option<String>,
    source_name: Option<String>,
    source_link: Option<String>,
    rules: Vec<String>,
    note: Option<String>,
}

struct SectionView {
    title: &'static str,
    /// The inverted plate: only the section that is the user's own work.
    plate: bool,
    banner: Option<String>,
    empty_text: &'static str,
    rows: Vec<RowView>,
}

struct RowView {
    repo_ref: String,
    /// `None` unless the URL is plain https, so a malformed value can never become a
    /// `javascript:` link.
    link: Option<String>,
    title: String,
    reason: String,
    waiting: String,
    /// Big tabular wait number and unit ("84" + "d"); `approx` = the start time is a guess.
    wait_num: String,
    wait_unit: &'static str,
    approx: bool,
    change: Option<&'static str>,
    over_72h: bool,
    ci_badge: Option<String>,
    ci_wait_note: Option<String>,
}

/// Render the report. `offset` is the reader's local time zone, passed in so output is
/// reproducible in tests (production passes the machine's current offset).
pub fn render(model: &ReportModel, offset: FixedOffset) -> Result<String, askama::Error> {
    let local = |t: DateTime<Utc>| t.with_timezone(&offset);

    let sections = model
        .sections
        .iter()
        .filter(|s| matches!(s.kind, SectionKind::YourTurn | SectionKind::TheirTurn))
        .map(|section| {
            let (rows, empty_text) = match section.kind {
                SectionKind::YourTurn => (&model.your_turn, "Nothing waiting on you."),
                SectionKind::TheirTurn => (&model.their_turn, "Nothing waiting on others."),
                SectionKind::ClaimNow | SectionKind::RepoPolicies => {
                    unreachable!("filtered out above")
                }
            };
            SectionView {
                title: section.kind.title(),
                plate: section.kind == SectionKind::YourTurn,
                banner: banner(&section.status, "PRs", offset),
                empty_text,
                rows: rows
                    .iter()
                    .map(|r| row_view(r, model.generated_at))
                    .collect(),
            }
        })
        .collect();

    let mut field: Vec<FieldBar> = Vec::new();
    for (rows, mine) in [(&model.your_turn, true), (&model.their_turn, false)] {
        for r in rows.iter() {
            let (n, u) = wait_parts(r.waiting_hours);
            field.push(FieldBar {
                left: format!("{:.2}", field_pos(r.waiting_hours)),
                mine,
                over: r.over_72h,
                label: format!(
                    "{}#{} · {n} {u} · {}",
                    r.key.repo,
                    r.key.number,
                    if mine { "your turn" } else { "their turn" }
                ),
            });
        }
    }
    let ticks = [
        (1.0, "1h", false),
        (24.0, "1d", false),
        (72.0, "72h", true),
        (24.0 * 7.0, "1w", false),
        (24.0 * 30.0, "30d", false),
        (FIELD_MAX_HOURS, "120d+", false),
    ]
    .into_iter()
    .map(|(h, label, rule)| AxisTick {
        left: format!("{:.2}", field_pos(h)),
        label,
        rule,
    })
    .collect();
    let longest = model
        .your_turn
        .iter()
        .chain(model.their_turn.iter())
        .map(|r| r.waiting_hours)
        .fold(0.0_f64, f64::max);
    let (ln, lu) = wait_parts(longest);
    let field_summary = format!(
        "{} PRs waiting on you and {} waiting on others; the longest has waited {ln} {lu}.",
        model.your_turn.len(),
        model.their_turn.len()
    );

    ReportPage {
        font_b64: DISPLAY_FONT_B64.trim(),
        field,
        ticks,
        field_summary,
        your_count: model.your_turn.len(),
        their_count: model.their_turn.len(),
        claim_count: model.claim_now.as_ref().map(|c| c.rows.len()).unwrap_or(0),
        repo_count: model.policies.len(),
        login: model.login.clone(),
        generated: local(model.generated_at)
            .format("%Y-%m-%d %H:%M UTC%:z")
            .to_string()
            .replace("UTC+00:00", "UTC"),
        warnings: model.warnings.clone(),
        sections,
        claim: model.claim_now.as_ref().map(|c| ClaimSectionView {
            banner: model
                .status_of(SectionKind::ClaimNow)
                .and_then(|s| banner(s, "issues", offset)),
            rows: c.rows.iter().map(claim_view).collect(),
            summary: claim_summary(c),
        }),
        policy: PolicySectionView {
            banner: model
                .status_of(SectionKind::RepoPolicies)
                .and_then(|s| banner(s, "repos", offset)),
            rows: model
                .policies
                .iter()
                .map(|p| policy_view(p, offset))
                .collect(),
        },
        stack_line: model.stack.as_ref().and_then(stack_line),
        unknown: model
            .unknown
            .iter()
            .map(|r| row_view(r, model.generated_at))
            .collect(),
        cost: model.graphql_cost,
    }
    .render()
}

/// `Incomplete: fetched 100 of 143 PRs — rate limited, resets 14:20` (S-38).
fn banner(status: &SectionStatus, noun: &str, offset: FixedOffset) -> Option<String> {
    let SectionStatus::Incomplete {
        reason,
        resets_at,
        fetched,
        total,
    } = status
    else {
        return None;
    };
    let resets = resets_at
        .map(|t| format!(", resets {}", t.with_timezone(&offset).format("%H:%M")))
        .unwrap_or_default();
    Some(if total > fetched {
        format!("Incomplete: fetched {fetched} of {total} {noun} — {reason}{resets}")
    } else {
        format!("Incomplete: {reason}{resets}")
    })
}

fn row_view(row: &PrRow, generated_at: DateTime<Utc>) -> RowView {
    let waiting = match &row.turn {
        Turn::Unknown { .. } => "unknown".to_string(),
        turn => {
            let approx = if turn.since_exact() { "" } else { "~" };
            format!("{approx}{}", format_waiting(row.waiting_hours))
        }
    };
    let (wait_num, wait_unit) = wait_parts(row.waiting_hours);
    let approx = !matches!(row.turn, Turn::Unknown { .. }) && !row.turn.since_exact();
    RowView {
        wait_num,
        wait_unit,
        approx,
        repo_ref: format!("{}#{}", row.key.repo, row.key.number),
        link: row.url.starts_with("https://").then(|| row.url.clone()),
        title: row.title.clone(),
        reason: row.turn.describe(),
        waiting,
        change: match row.change {
            Change::New => Some("new"),
            Change::StateChanged => Some("changed"),
            Change::Same => None,
        },
        over_72h: row.over_72h,
        ci_badge: row.ci_limbo_since.map(|since| {
            let hours = ((generated_at - since).num_seconds() as f64 / 3600.0).max(0.0);
            format!("CI blocked {}", format_waiting(hours))
        }),
        // Worded as *observed* waits: only waits longer than the gap between runs are ever
        // seen, so "usually" would overstate (review finding F4).
        ci_wait_note: row.repo_ci_wait.as_ref().map(|w| {
            format!(
                "observed approval waits here: median {} (n={}; waits shorter than your run interval aren't seen)",
                format_waiting(w.median_hours),
                w.samples
            )
        }),
    }
}

fn policy_view(row: &PolicyRow, offset: FixedOffset) -> PolicyView {
    let v = &row.verdict;
    let (level_label, level_class) = match v.level {
        Level::Ban => ("BAN", "ban"),
        Level::Restrict => ("RESTRICT", "restrict"),
        Level::Disclose => ("DISCLOSE", "disclose"),
        Level::Permit => ("PERMIT", "permit"),
        Level::Unknown => ("UNKNOWN", "unknown"),
    };
    let note = if let Some(error) = &row.error {
        Some(format!(
            "Could not check: {error}. Read its CONTRIBUTING yourself."
        ))
    } else if row.stale {
        Some(format!(
            "Refreshing failed, so this is the verdict from {}.",
            row.checked_at.with_timezone(&offset).format("%Y-%m-%d")
        ))
    } else if v.level == Level::Unknown && v.quote.is_none() {
        let seen = if v.files.is_empty() {
            "any contribution file".to_string()
        } else {
            v.files
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        Some(format!(
            "No AI policy found in {seen}. Read CONTRIBUTING yourself before you contribute."
        ))
    } else if v.level == Level::Unknown {
        Some("AI is mentioned but no rule is stated. Read the file yourself.".to_string())
    } else {
        None
    };
    PolicyView {
        repo: row.repo.clone(),
        repo_link: is_valid_repo(&row.repo).then(|| format!("https://github.com/{}", row.repo)),
        level_label,
        level_class,
        quote: v.quote.clone(),
        source_name: v.source_path.clone(),
        source_link: v.source_url.clone().filter(|u| u.starts_with("https://")),
        rules: v.rules.clone(),
        note,
    }
}

fn claim_view(r: &Recommendation) -> ClaimView {
    let i = &r.issue;
    let (level_label, level_class) = match r.level() {
        Some(Level::Ban) => ("BAN", "ban"),
        Some(Level::Restrict) => ("RESTRICT", "restrict"),
        Some(Level::Disclose) => ("DISCLOSE", "disclose"),
        Some(Level::Permit) => ("PERMIT", "permit"),
        Some(Level::Unknown) => ("NO POLICY", "unknown"),
        None => ("NOT CHECKED", "unknown"),
    };
    let s = &r.score;
    let terms = s
        .terms()
        .into_iter()
        .map(|(name, t)| TermView {
            name,
            bar: t.value.map(|v| (v * 100.0).round() as u32).unwrap_or(0),
            missing: t.value.is_none(),
            value: t
                .value
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "no data".to_string()),
            // "no data (only 2 merged PRs seen)" -> value "no data", detail "(only 2 ...)".
            detail: t.detail.trim_start_matches("no data").trim().to_string(),
        })
        .collect();
    let mut notes = Vec::new();
    match r.level() {
        Some(Level::Ban) => notes.push(
            "This repo bans AI-assisted contributions (shown because show_banned = true)."
                .to_string(),
        ),
        Some(Level::Restrict) => notes.push(
            "This repo restricts AI-assisted contributions: read its policy first.".to_string(),
        ),
        Some(Level::Disclose) => {
            notes.push("This repo asks you to disclose AI assistance.".to_string())
        }
        None => notes.push(
            "The AI policy of this repo could not be checked. Read its CONTRIBUTING yourself."
                .to_string(),
        ),
        _ => {}
    }
    if let Some(c) = &r.stale_claim {
        notes.push(format!(
            "@{} said they would work on it {} days ago; ask before starting.",
            c.by, c.days_ago
        ));
    }
    let mut meta = vec![i.source.describe()];
    if !i.labels.is_empty() {
        meta.push(
            i.labels
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    ClaimView {
        repo_ref: format!("{}#{}", i.repo, i.number),
        link: i.url.starts_with("https://").then(|| i.url.clone()),
        title: i.title.clone(),
        level_label,
        level_class,
        score: format!("{:.0}", s.total * 100.0),
        partial_note: (s.used < contrib_baton_core::score::TERMS).then(|| {
            let missing = contrib_baton_core::score::TERMS - s.used;
            format!(
                "{missing} of {} signals unknown, counted as zero",
                contrib_baton_core::score::TERMS
            )
        }),
        terms,
        meta: meta.join(" · "),
        notes,
    }
}

/// `Looked at 34 open issues; skipped 4 assigned, 2 claimed; 3 hidden (repo bans AI); 9 more below the top 15.`
fn claim_summary(c: &ClaimNow) -> String {
    let mut parts = vec![format!(
        "Looked at {} open issue{}",
        c.candidates,
        if c.candidates == 1 { "" } else { "s" }
    )];
    if !c.excluded.is_empty() {
        parts.push(format!("skipped {}", describe_exclusions(&c.excluded)));
    }
    if c.hidden_banned > 0 {
        parts.push(format!(
            "{} hidden because the repo bans AI-assisted contributions ([issues] show_banned = true shows them)",
            c.hidden_banned
        ));
    }
    if c.cut > 0 {
        parts.push(format!("{} more below the cut-off ([issues] max)", c.cut));
    }
    format!("{}.", parts.join("; "))
}

/// `Your stack: Rust 45%, Java 30% · areas: database 40%` (top five of each).
fn stack_line(stack: &contrib_baton_core::stack::Stack) -> Option<String> {
    let list = |items: &[contrib_baton_core::stack::Weighted]| {
        items
            .iter()
            .take(5)
            .map(|w| format!("{} {:.0}%", w.name, w.share * 100.0))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (stack.languages.is_empty(), stack.areas.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("Your stack: {}", list(&stack.languages))),
        (true, false) => Some(format!("Your areas: {}", list(&stack.areas))),
        (false, false) => Some(format!(
            "Your stack: {} · areas: {}",
            list(&stack.languages),
            list(&stack.areas)
        )),
    }
}

/// Write `html` to `path` through a temporary file and a rename, so a crash or a full disk
/// can never leave half a report where the previous good one was.
pub fn write_atomically(path: &Path, html: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    fs::write(&tmp, html)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use contrib_baton_core::model::{ItemKey, TheirReason, YourReason};
    use contrib_baton_core::report_model::{ObservedWait, Section};

    fn t(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, hour, 0, 0).unwrap()
    }

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    fn row(n: u32, title: &str, turn: Turn, waiting_hours: f64) -> PrRow {
        PrRow {
            key: ItemKey::github("acme/widgets", n),
            title: title.to_string(),
            url: format!("https://github.com/acme/widgets/pull/{n}"),
            turn,
            waiting_hours,
            over_72h: false,
            change: Change::Same,
            ci_limbo_since: None,
            repo_ci_wait: None,
        }
    }

    fn your(reason: YourReason, since_exact: bool) -> Turn {
        Turn::YourTurn {
            reason,
            since: t(5, 0),
            since_exact,
        }
    }

    fn their(reason: TheirReason) -> Turn {
        Turn::TheirTurn {
            reason,
            since: t(5, 0),
            since_exact: true,
        }
    }

    fn model(your_turn: Vec<PrRow>, their_turn: Vec<PrRow>, unknown: Vec<PrRow>) -> ReportModel {
        let complete = |kind| Section {
            kind,
            status: SectionStatus::Complete,
        };
        ReportModel {
            generated_at: t(10, 12),
            login: "octocat".into(),
            sections: vec![
                complete(SectionKind::YourTurn),
                complete(SectionKind::TheirTurn),
                complete(SectionKind::RepoPolicies),
            ],
            your_turn,
            their_turn,
            unknown,
            policies: vec![],
            stack: None,
            claim_now: None,
            graphql_cost: 29,
            warnings: vec![],
        }
    }

    /// Only the body: the CSS is identical in every snapshot and would drown real changes.
    fn body(html: &str) -> String {
        html.split_once("<body>").expect("a <body>").1.to_string()
    }

    #[test]
    fn snapshot_empty_state() {
        let html = render(&model(vec![], vec![], vec![]), utc()).unwrap();
        insta::assert_snapshot!(body(&html));
    }

    #[test]
    fn snapshot_mixed_rows() {
        let mut overdue = row(
            1,
            "Add retry to the sync client",
            your(YourReason::ChangesRequested { by: "alice".into() }, true),
            120.0,
        );
        overdue.over_72h = true;
        overdue.change = Change::StateChanged;
        let conflict = row(2, "Bump serde", your(YourReason::Conflict, false), 30.0);
        let mut limbo = row(3, "Fix flaky test", their(TheirReason::CiApproval), 76.0);
        limbo.change = Change::New;
        limbo.ci_limbo_since = Some(t(7, 8));
        limbo.repo_ci_wait = Some(ObservedWait {
            median_hours: 18.0,
            samples: 6,
        });
        let waiting = row(4, "Docs typo", their(TheirReason::AwaitingReview), 0.5);

        let html = render(
            &model(vec![overdue, conflict], vec![limbo, waiting], vec![]),
            utc(),
        )
        .unwrap();
        insta::assert_snapshot!(body(&html));
    }

    #[test]
    fn snapshot_incomplete_banner_uses_the_readers_local_time() {
        let mut m = model(
            vec![],
            vec![row(
                1,
                "Only one fetched",
                their(TheirReason::AwaitingReview),
                5.0,
            )],
            vec![],
        );
        let incomplete = SectionStatus::Incomplete {
            reason: "rate limited".into(),
            resets_at: Some(t(10, 10)), // 10:00 UTC
            fetched: 100,
            total: 143,
        };
        m.sections = vec![
            Section {
                kind: SectionKind::YourTurn,
                status: incomplete.clone(),
            },
            Section {
                kind: SectionKind::TheirTurn,
                status: incomplete,
            },
        ];
        m.warnings = vec!["Private repos not included: token lacks scope `repo`".into()];
        let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap(); // UTC+05:30
        let html = render(&m, ist).unwrap();
        assert!(
            html.contains("resets 15:30"),
            "10:00 UTC is 15:30 at +05:30"
        );
        insta::assert_snapshot!(body(&html));
    }

    #[test]
    fn snapshot_unknown_rows_are_shown_last_with_their_reason() {
        let unknown = row(
            9,
            "Could not read this one",
            Turn::Unknown {
                missing: "mergeable (GitHub error)".into(),
            },
            0.0,
        );
        let html = render(&model(vec![], vec![], vec![unknown]), utc()).unwrap();
        insta::assert_snapshot!(body(&html));
    }

    #[test]
    fn titles_and_warnings_are_escaped_never_executed() {
        // S-41: everything from GitHub is untrusted text.
        let evil = row(
            1,
            "<script>alert(1)</script>",
            their(TheirReason::AwaitingReview),
            1.0,
        );
        let mut m = model(vec![], vec![evil], vec![]);
        m.warnings = vec!["<img src=x onerror=alert(2)>".into()];
        m.login = "\"><script>alert(3)</script>".into();

        let html = render(&m, utc()).unwrap();

        assert!(
            !html.contains("<script"),
            "no raw script tag may reach the page:\n{html}"
        );
        assert!(!html.contains("<img"), "{html}");
        // askama writes `<` and `>` as decimal entities.
        assert!(html.contains("&#60;script&#62;alert(1)&#60;/script&#62;"));
    }

    #[test]
    fn the_report_works_offline_nothing_is_fetched_when_it_opens() {
        // S-57: no scripts, no stylesheets, no images, no fonts from anywhere.
        let m = model(
            vec![row(1, "t", your(YourReason::Draft, true), 1.0)],
            vec![row(2, "t", their(TheirReason::AwaitingMerge), 1.0)],
            vec![],
        );
        let html = render(&m, utc()).unwrap();

        for forbidden in ["<script", "<link", "<img", "<iframe", "src=", "@import"] {
            assert!(!html.contains(forbidden), "found `{forbidden}`");
        }
        // The one `url(` is the embedded display font, inline as data: nothing to fetch.
        assert_eq!(html.matches("url(").count(), 1);
        assert!(html.contains("url(data:font/woff2;base64,"));
        // The only hrefs are the PR links.
        for href in html.split("href=\"").skip(1) {
            let target = href.split('"').next().unwrap();
            assert!(
                target.starts_with("https://github.com/acme/widgets/pull/"),
                "{target}"
            );
        }
    }

    #[test]
    fn a_url_that_is_not_https_is_never_made_a_link() {
        let mut bad = row(1, "t", their(TheirReason::AwaitingReview), 1.0);
        bad.url = "javascript:alert(1)".into();
        let html = render(&model(vec![], vec![bad], vec![]), utc()).unwrap();
        assert!(!html.contains("javascript:"), "{html}");
        assert!(!html.contains("href="));
    }

    #[test]
    fn the_run_interval_caveat_is_part_of_the_wait_note() {
        // Review finding F4: never phrased as "usually".
        let mut limbo = row(1, "t", their(TheirReason::CiApproval), 1.0);
        limbo.ci_limbo_since = Some(t(9, 12));
        limbo.repo_ci_wait = Some(ObservedWait {
            median_hours: 18.0,
            samples: 6,
        });
        let html = render(&model(vec![], vec![limbo], vec![]), utc()).unwrap();
        assert!(
            html.contains("observed approval waits here: median 18h (n=6; waits shorter than your run interval aren&#39;t seen)"),
            "{html}"
        );
        assert!(!html.contains("usually"));
    }

    #[test]
    fn an_approximate_since_time_shows_a_tilde() {
        let html = render(
            &model(
                vec![row(1, "t", your(YourReason::Conflict, false), 49.0)],
                vec![],
                vec![],
            ),
            utc(),
        )
        .unwrap();
        assert!(html.contains("waiting ~2d 1h"), "{html}");
    }

    #[test]
    fn writing_replaces_the_old_file_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.html");
        std::fs::write(&path, "old").unwrap();
        write_atomically(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert!(!dir.path().join("report.html.tmp").exists());
    }

    #[test]
    fn a_failed_write_keeps_the_old_report() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.html");
        std::fs::write(&path, "old").unwrap();
        // Make the rename target a directory: the rename must fail.
        let blocked = dir.path().join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_atomically(&blocked, "new").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        assert!(
            !dir.path().join("blocked.tmp").exists(),
            "temp file cleaned up on failure"
        );
    }

    // ---- Repo policies (Phase 2) ----------------------------------------------------------

    use contrib_baton_core::policy::Verdict;
    use contrib_baton_core::stack::{Stack, Weighted};

    fn policy(repo: &str, level: Level, quote: Option<&str>, rules: &[&str]) -> PolicyRow {
        PolicyRow {
            repo: repo.into(),
            verdict: Verdict {
                level,
                quote: quote.map(String::from),
                source_path: quote.map(|_| "CONTRIBUTING.md".to_string()),
                source_url: quote
                    .map(|_| format!("https://github.com/{repo}/blob/HEAD/CONTRIBUTING.md")),
                rules: rules.iter().map(|r| r.to_string()).collect(),
                files: vec!["CONTRIBUTING.md".into()],
            },
            checked_at: t(10, 12),
            stale: false,
            error: None,
        }
    }

    fn mixed_policies() -> Vec<PolicyRow> {
        let mut stale = policy(
            "o/stale",
            Level::Disclose,
            Some("Please say if you used AI."),
            &[],
        );
        stale.stale = true;
        stale.checked_at = t(3, 8);
        let mut broken = policy("o/gone", Level::Unknown, None, &[]);
        broken.verdict = Verdict::unverified();
        broken.error = Some("GitHub could not find this repo".into());
        let mut silent = policy("o/silent", Level::Unknown, None, &[]);
        silent.verdict.files = vec![
            "CONTRIBUTING.md".into(),
            ".github/PULL_REQUEST_TEMPLATE.md".into(),
        ];
        vec![
            policy(
                "o/banned",
                Level::Ban,
                Some("External contributors are not allowed to drive agents."),
                &[],
            ),
            policy(
                "o/strict",
                Level::Restrict,
                Some("You must understand every line you submit."),
                &[
                    "you must understand and be able to explain the change",
                    "no autonomous agents",
                ],
            ),
            silent,
            broken,
            stale,
            policy("o/open", Level::Permit, Some("We welcome AI use."), &[]),
        ]
    }

    #[test]
    fn snapshot_repo_policies() {
        let mut m = model(vec![], vec![], vec![]);
        m.policies = mixed_policies();
        m.stack = Some(Stack {
            languages: vec![
                Weighted {
                    name: "Rust".into(),
                    share: 0.6,
                },
                Weighted {
                    name: "Java".into(),
                    share: 0.4,
                },
            ],
            areas: vec![Weighted {
                name: "database".into(),
                share: 1.0,
            }],
        });
        insta::assert_snapshot!(body(&render(&m, utc()).unwrap()));
    }

    #[test]
    fn an_unknown_repo_says_to_read_contributing_yourself_and_names_what_was_read() {
        let mut m = model(vec![], vec![], vec![]);
        m.policies = vec![policy("o/silent", Level::Unknown, None, &[])];
        let html = render(&m, utc()).unwrap();
        assert!(
            html.contains("No AI policy found in CONTRIBUTING.md"),
            "{html}"
        );
        assert!(html.contains("Read CONTRIBUTING yourself"));
        assert!(html.contains("https://github.com/o/silent"));
    }

    #[test]
    fn a_quoted_policy_line_is_escaped_never_executed() {
        let mut m = model(vec![], vec![], vec![]);
        m.policies = vec![policy(
            "o/evil",
            Level::Ban,
            Some("<script>alert(1)</script> AI is banned"),
            &["<img src=x onerror=alert(2)>"],
        )];
        let html = render(&m, utc()).unwrap();
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("&#60;script&#62;"));
    }

    #[test]
    fn only_https_source_links_and_plain_repo_names_become_links() {
        let mut m = model(vec![], vec![], vec![]);
        let mut p = policy("o/r", Level::Ban, Some("AI is banned."), &[]);
        p.verdict.source_url = Some("javascript:alert(1)".into());
        let mut weird = policy("not a repo\"><script>", Level::Unknown, None, &[]);
        weird.verdict = Verdict::unverified();
        m.policies = vec![p, weird];
        let html = render(&m, utc()).unwrap();
        assert!(!html.contains("javascript:"), "{html}");
        assert!(!html.contains("<script"));
        for href in html.split("href=\"").skip(1) {
            let target = href.split('"').next().unwrap();
            assert!(target.starts_with("https://github.com/"), "{target}");
        }
    }

    #[test]
    fn the_policy_section_banner_counts_repos_not_prs() {
        let mut m = model(vec![], vec![], vec![]);
        m.sections[2].status = SectionStatus::Incomplete {
            reason: "rate limited".into(),
            resets_at: None,
            fetched: 3,
            total: 9,
        };
        let html = render(&m, utc()).unwrap();
        assert!(
            html.contains("Incomplete: fetched 3 of 9 repos — rate limited"),
            "{html}"
        );
    }

    #[test]
    fn with_no_repos_the_section_says_how_to_add_some() {
        let html = render(&model(vec![], vec![], vec![]), utc()).unwrap();
        assert!(
            html.contains("list repos under [watch] in config.toml"),
            "{html}"
        );
    }

    #[test]
    fn the_stack_line_shows_top_entries_as_percentages() {
        let stack = Stack {
            languages: vec![Weighted {
                name: "Rust".into(),
                share: 0.456,
            }],
            areas: vec![],
        };
        assert_eq!(stack_line(&stack).as_deref(), Some("Your stack: Rust 46%"));
        assert_eq!(stack_line(&Stack::default()), None);
    }

    // ---- Claim now ------------------------------------------------------------------------

    use contrib_baton_core::issues::{IssueSnapshot, Source, StaleClaim};
    use contrib_baton_core::issues_stage::Recommendation;
    use contrib_baton_core::report_model::ClaimNow;
    use contrib_baton_core::score::{RepoStats, Weights, score};

    fn issue(repo: &str, n: u32, title: &str, age_hours: i64) -> IssueSnapshot {
        IssueSnapshot {
            repo: repo.into(),
            number: n,
            title: title.into(),
            url: format!("https://github.com/{repo}/issues/{n}"),
            created_at: t(10, 12) - chrono::Duration::hours(age_hours),
            author: Some("reporter".into()),
            opened_by_maintainer: false,
            opened_by_bot: false,
            assignees: 0,
            labels: vec!["good first issue".into()],
            locked: false,
            comments: vec![],
            linked_open_prs: 0,
            language: Some("Rust".into()),
            repo_pushed_at: Some(t(9, 12)),
            repo_stars: 100,
            repo_license: Some("MIT".into()),
            source: Source::MergedRepo,
        }
    }

    fn rec(i: IssueSnapshot, stats: Option<RepoStats>, level: Option<Level>) -> Recommendation {
        Recommendation {
            score: score(&i, stats.as_ref(), &Weights::default(), t(10, 12)),
            policy: level.map(|l| policy(&i.repo, l, None, &[])),
            stale_claim: None,
            issue: i,
        }
    }

    fn with_claim(c: ClaimNow) -> ReportModel {
        let mut m = model(vec![], vec![], vec![]);
        m.sections.insert(
            2,
            Section {
                kind: SectionKind::ClaimNow,
                status: SectionStatus::Complete,
            },
        );
        m.claim_now = Some(c);
        m
    }

    #[test]
    fn snapshot_claim_now_rows_show_every_score_input() {
        let full = RepoStats {
            pushed_at: None,
            merged_hours: vec![20.0, 30.0, 40.0, 50.0],
            outside_merged: 6,
            outside_closed_unmerged: 2,
        };
        let mut stale = rec(
            issue("acme/db", 41, "Support LIMIT in subqueries", 100),
            None,
            None,
        );
        stale.stale_claim = Some(StaleClaim {
            by: "someone".into(),
            days_ago: 45,
        });
        stale.issue.source = Source::LabelSearch {
            language: "Rust".into(),
        };
        let c = ClaimNow {
            rows: vec![
                rec(
                    issue("acme/widgets", 7, "Crash on empty input", 3),
                    Some(full),
                    Some(Level::Permit),
                ),
                rec(
                    issue("acme/ai-rules", 9, "Typo in docs", 20),
                    None,
                    Some(Level::Restrict),
                ),
                stale,
            ],
            candidates: 34,
            excluded: [("assigned", 4u32), ("claimed", 2), ("linked open PR", 1)]
                .into_iter()
                .collect(),
            hidden_banned: 3,
            cut: 9,
        };
        let html = render(&with_claim(c), utc()).unwrap();
        let claim = html.find("Claim now").unwrap();
        assert!(html.find("Their turn").unwrap() < claim);
        assert!(claim < html.find("Repo policies").unwrap(), "section order");
        insta::assert_snapshot!(body(&html));
    }

    #[test]
    fn snapshot_claim_now_empty_and_incomplete() {
        let mut m = with_claim(ClaimNow {
            candidates: 0,
            ..Default::default()
        });
        m.sections[2].status = SectionStatus::Incomplete {
            reason: "rate limited".into(),
            resets_at: Some(t(10, 13)),
            fetched: 0,
            total: 0,
        };
        let html = render(&m, utc()).unwrap();
        assert!(html.contains("No free issues found right now."));
        assert!(html.contains("Incomplete: rate limited, resets 13:00"));
        insta::assert_snapshot!(body(&html));
    }

    #[test]
    fn claim_now_is_absent_when_switched_off() {
        let html = render(&model(vec![], vec![], vec![]), utc()).unwrap();
        assert!(!html.contains("Claim now"));
    }

    #[test]
    fn claim_rows_escape_titles_and_only_link_https() {
        let mut evil = issue("o/r", 1, "<script>alert(1)</script>", 1);
        evil.url = "javascript:alert(1)".into();
        evil.labels = vec!["<img src=x onerror=alert(2)>".into()];
        let html = render(
            &with_claim(ClaimNow {
                rows: vec![rec(evil, None, None)],
                candidates: 1,
                ..Default::default()
            }),
            utc(),
        )
        .unwrap();
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        assert!(html.contains("NOT CHECKED"));
        assert!(html.contains("no data"));
        assert!(
            html.contains("2 of 5 signals unknown, counted as zero"),
            "{html}"
        );
    }
}
