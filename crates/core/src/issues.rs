//! Issue finder rules (PRD R3): which open issues are really free to pick up.
//!
//! Pure functions over an [`IssueSnapshot`]: no network, no clock (the caller passes `now`).
//! Fetching is `github`'s job and sequencing is `issues_stage`'s.
//!
//! The filters lean toward **excluding**. Wrongly hiding a free issue costs one missed
//! recommendation; wrongly recommending a taken one wastes the user's work and annoys a
//! maintainer, which is the exact problem this tool exists to prevent (PROBLEMS.md).

use chrono::{DateTime, Duration, Utc};

use crate::policy::rules::ClaimRule;

/// A claim younger than this excludes the issue (HLD §4 `issues`).
pub const CLAIM_WINDOW: Duration = Duration::days(30);

/// Where a candidate came from (LLD issue-finder D1/D2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A repo where the user already has merged PRs.
    MergedRepo,
    /// A `good first issue` / `help wanted` search for one of the user's languages.
    LabelSearch { language: String },
}

impl Source {
    pub fn describe(&self) -> String {
        match self {
            Source::MergedRepo => "you have merged PRs here".to_string(),
            Source::LabelSearch { language } => format!("new {language} starter issue"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IssueComment {
    /// `None` = deleted account ("ghost").
    pub author: Option<String>,
    pub is_bot: bool,
    /// OWNER, MEMBER or COLLABORATOR on the repo.
    pub by_maintainer: bool,
    pub at: DateTime<Utc>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IssueSnapshot {
    pub repo: String,
    pub number: u32,
    pub title: String,
    pub url: String,
    pub created_at: DateTime<Utc>,
    pub author: Option<String>,
    pub opened_by_maintainer: bool,
    /// Opened by a bot account (GraphQL `Bot`, or a login ending in `[bot]`).
    pub opened_by_bot: bool,
    pub assignees: u32,
    pub labels: Vec<String>,
    pub locked: bool,
    /// The most recent comments (up to 20), oldest first.
    pub comments: Vec<IssueComment>,
    /// Open PRs linked by the Development sidebar, a connected event or a cross-reference.
    pub linked_open_prs: u32,
    pub language: Option<String>,
    /// Last push to the repo (any branch).
    pub repo_pushed_at: Option<DateTime<Utc>>,
    pub repo_stars: u32,
    /// SPDX id of the repo's licence ("NOASSERTION" = a licence file GitHub can't classify);
    /// `None` = no licence file.
    pub repo_license: Option<String>,
    pub source: Source,
}

/// Why an issue is not recommended.
#[derive(Debug, Clone, PartialEq)]
pub enum Exclusion {
    Assigned,
    LinkedOpenPr(u32),
    Claimed {
        by: String,
        days_ago: i64,
    },
    ClaimedByYou,
    Locked,
    /// Opened by a bot. Yang et al. (2026): of 515 bot-created good first issues in one
    /// project, 65.8% were closed as not planned and 98.8% never got a linked PR (vs 24.4%
    /// and 74.8% for other issues in the same repos). LLD issue-finder §10.
    OpenedByBot,
    /// A label says the task is meant for an AI agent ("agent", "copilot", "autofixer"...).
    /// Yang et al. (2026) list agent-targeted tasks and tasks pre-assigned to @copilot among
    /// the ways coding agents crowd humans out of good first issues. LLD issue-finder §10.
    ForAgents(String),
}

impl Exclusion {
    /// Short key for counting exclusions in the report footer.
    pub fn kind(&self) -> &'static str {
        match self {
            Exclusion::Assigned => "assigned",
            Exclusion::LinkedOpenPr(_) => "linked open PR",
            Exclusion::Claimed { .. } => "claimed",
            Exclusion::ClaimedByYou => "claimed by you",
            Exclusion::Locked => "locked",
            Exclusion::OpenedByBot => "opened by a bot",
            Exclusion::ForAgents(_) => "meant for AI agents",
        }
    }
}

/// Whole words in a label that mark a task as aimed at AI agents. Deliberately not "ai" or
/// "llm" alone: "area: ai" is a feature area, not an invitation to an agent.
const AGENT_WORDS: &[&str] = &[
    "agent",
    "agents",
    "agentic",
    "copilot",
    "codex",
    "claude",
    "devin",
    "autofixer",
    "autofix",
    "ai generated",
    "ai task",
    "llm task",
    "for ai",
    "vibe",
];

/// `true` for labels like "level: agent-100", "agent/architect", "autofixer: follow-up".
pub fn is_agent_label(label: &str) -> bool {
    let norm = label
        .to_ascii_lowercase()
        .replace(|c: char| !c.is_ascii_alphanumeric(), " ");
    let padded = format!(
        " {} ",
        norm.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    AGENT_WORDS
        .iter()
        .any(|w| padded.contains(&format!(" {w} ")))
}

/// A claim older than [`CLAIM_WINDOW`]: not an exclusion, but worth showing.
#[derive(Debug, Clone, PartialEq)]
pub struct StaleClaim {
    pub by: String,
    pub days_ago: i64,
}

/// The newest claim comment, if any: (who, when). Bots and deleted accounts don't claim.
fn latest_claim<'a>(
    issue: &'a IssueSnapshot,
    claims: &[ClaimRule],
) -> Option<(&'a str, DateTime<Utc>)> {
    issue
        .comments
        .iter()
        .rev()
        .filter(|c| !c.is_bot)
        .find_map(|c| {
            let who = c.author.as_deref()?;
            claims
                .iter()
                .any(|rule| rule.pattern.is_match(&c.body))
                .then_some((who, c.at))
        })
}

/// `None` = the issue can be recommended.
pub fn exclusion(
    issue: &IssueSnapshot,
    me: &str,
    claims: &[ClaimRule],
    now: DateTime<Utc>,
) -> Option<Exclusion> {
    if issue.assignees > 0 {
        return Some(Exclusion::Assigned);
    }
    if issue.linked_open_prs > 0 {
        return Some(Exclusion::LinkedOpenPr(issue.linked_open_prs));
    }
    if issue.locked {
        return Some(Exclusion::Locked);
    }
    if issue.opened_by_bot {
        return Some(Exclusion::OpenedByBot);
    }
    if let Some(label) = issue.labels.iter().find(|l| is_agent_label(l)) {
        return Some(Exclusion::ForAgents(label.clone()));
    }
    if let Some((who, at)) = latest_claim(issue, claims) {
        if who.eq_ignore_ascii_case(me) {
            return Some(Exclusion::ClaimedByYou);
        }
        if now - at < CLAIM_WINDOW {
            return Some(Exclusion::Claimed {
                by: who.to_string(),
                days_ago: (now - at).num_days().max(0),
            });
        }
    }
    None
}

/// A claim too old to exclude the issue. Shown on the row so the user can ask first.
pub fn stale_claim(
    issue: &IssueSnapshot,
    claims: &[ClaimRule],
    now: DateTime<Utc>,
) -> Option<StaleClaim> {
    let (who, at) = latest_claim(issue, claims)?;
    (now - at >= CLAIM_WINDOW).then(|| StaleClaim {
        by: who.to_string(),
        days_ago: (now - at).num_days(),
    })
}

/// The last time a maintainer touched this issue: opened it or commented on it.
pub fn maintainer_last_touch(issue: &IssueSnapshot) -> Option<DateTime<Utc>> {
    let commented = issue
        .comments
        .iter()
        .filter(|c| c.by_maintainer && !c.is_bot)
        .map(|c| c.at)
        .max();
    let opened = issue.opened_by_maintainer.then_some(issue.created_at);
    commented.max(opened)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Rules;
    use chrono::TimeZone;

    fn t(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, 12, 0, 0).unwrap()
    }

    fn now() -> DateTime<Utc> {
        t(24)
    }

    fn issue() -> IssueSnapshot {
        IssueSnapshot {
            repo: "acme/widgets".into(),
            number: 7,
            title: "Crash on empty input".into(),
            url: "https://github.com/acme/widgets/issues/7".into(),
            created_at: t(20),
            author: Some("reporter".into()),
            opened_by_maintainer: false,
            opened_by_bot: false,
            assignees: 0,
            labels: vec!["good first issue".into()],
            locked: false,
            comments: vec![],
            linked_open_prs: 0,
            language: Some("Rust".into()),
            repo_pushed_at: Some(t(23)),
            repo_stars: 100,
            repo_license: Some("MIT".into()),
            source: Source::MergedRepo,
        }
    }

    fn comment(who: &str, body: &str, at: DateTime<Utc>) -> IssueComment {
        IssueComment {
            author: Some(who.into()),
            is_bot: false,
            by_maintainer: false,
            at,
            body: body.into(),
        }
    }

    fn check(i: &IssueSnapshot) -> Option<Exclusion> {
        exclusion(i, "me", Rules::bundled().claims(), now())
    }

    #[test]
    fn a_plain_open_issue_is_free() {
        assert_eq!(check(&issue()), None);
    }

    #[test]
    fn an_assignee_excludes_it() {
        let mut i = issue();
        i.assignees = 1;
        assert_eq!(check(&i), Some(Exclusion::Assigned));
    }

    #[test]
    fn a_linked_open_pr_excludes_it() {
        let mut i = issue();
        i.linked_open_prs = 2;
        assert_eq!(check(&i), Some(Exclusion::LinkedOpenPr(2)));
    }

    #[test]
    fn a_locked_issue_is_excluded() {
        let mut i = issue();
        i.locked = true;
        assert_eq!(check(&i), Some(Exclusion::Locked));
    }

    #[test]
    fn an_issue_opened_by_a_bot_is_excluded() {
        // turso-github-handyman[bot] and hivecommons-hive[bot] issues topped the v0.3.0 list.
        let mut i = issue();
        i.opened_by_bot = true;
        assert_eq!(check(&i), Some(Exclusion::OpenedByBot));
        assert_eq!(Exclusion::OpenedByBot.kind(), "opened by a bot");
    }

    #[test]
    fn issues_labelled_for_ai_agents_are_excluded() {
        // Real labels from the v0.3.0 and v0.3.1 live runs.
        for label in [
            "level: agent-100",
            "agent/architect",
            "autofixer: follow-up",
            "Copilot",
        ] {
            assert!(is_agent_label(label), "{label}");
        }
        for label in [
            "area: ai",
            "LLM",
            "management",
            "reagent",
            "good first issue",
        ] {
            assert!(!is_agent_label(label), "{label}");
        }
        let mut i = issue();
        i.labels.push("level: agent-100".into());
        assert_eq!(
            check(&i),
            Some(Exclusion::ForAgents("level: agent-100".into()))
        );
    }

    #[test]
    fn a_recent_claim_excludes_it_and_names_the_claimant() {
        let mut i = issue();
        i.comments = vec![comment("speedy", "Hi, can I work on this?", t(22))];
        assert_eq!(
            check(&i),
            Some(Exclusion::Claimed {
                by: "speedy".into(),
                days_ago: 2
            })
        );
    }

    #[test]
    fn the_30_day_window_is_exact() {
        let claims = Rules::bundled();
        let mut i = issue();
        let just_inside = now() - CLAIM_WINDOW + Duration::minutes(1);
        i.comments = vec![comment("speedy", "I'll take this", just_inside)];
        assert!(matches!(
            exclusion(&i, "me", claims.claims(), now()),
            Some(Exclusion::Claimed { .. })
        ));
        i.comments = vec![comment("speedy", "I'll take this", now() - CLAIM_WINDOW)];
        assert_eq!(exclusion(&i, "me", claims.claims(), now()), None);
        assert_eq!(
            stale_claim(&i, claims.claims(), now()),
            Some(StaleClaim {
                by: "speedy".into(),
                days_ago: 30
            })
        );
    }

    #[test]
    fn a_bot_saying_assign_does_not_claim() {
        let mut i = issue();
        let mut c = comment("helper[bot]", "/assign", t(23));
        c.is_bot = true;
        i.comments = vec![c];
        assert_eq!(check(&i), None);
    }

    #[test]
    fn my_own_claim_is_reported_as_mine() {
        let mut i = issue();
        i.comments = vec![comment("Me", "I'd like to work on this", t(23))];
        assert_eq!(check(&i), Some(Exclusion::ClaimedByYou));
    }

    #[test]
    fn ordinary_discussion_is_not_a_claim() {
        let mut i = issue();
        i.comments = vec![
            comment("a", "I can reproduce this on Linux.", t(21)),
            comment("b", "Thanks, we will look into it.", t(22)),
        ];
        assert_eq!(check(&i), None);
    }

    #[test]
    fn the_newest_claim_wins_over_an_older_stale_one() {
        let mut i = issue();
        i.comments = vec![
            comment("old", "I'll take this", t(1) - Duration::days(60)),
            comment("new", "can I take this?", t(23)),
        ];
        assert!(matches!(check(&i), Some(Exclusion::Claimed { by, .. }) if by == "new"));
    }

    #[test]
    fn maintainer_touch_is_the_latest_maintainer_comment_or_their_opening() {
        let mut i = issue();
        assert_eq!(maintainer_last_touch(&i), None);
        i.opened_by_maintainer = true;
        assert_eq!(maintainer_last_touch(&i), Some(t(20)));
        let mut c = comment("lead", "Good first issue, go ahead.", t(22));
        c.by_maintainer = true;
        i.comments = vec![c];
        assert_eq!(maintainer_last_touch(&i), Some(t(22)));
    }
}
