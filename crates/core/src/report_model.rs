//! What the report shows, as plain data (LLD §4.2). `run()` builds a [`ReportModel`] and the
//! CLI turns it into HTML. Keeping this separate means the report can be tested (and later
//! rendered some other way) without touching GitHub.

use chrono::{DateTime, Utc};

use crate::model::{ItemKey, Turn, YourReason};
use crate::policy_stage::PolicyRow;
use crate::stack::Stack;

/// How a PR compares with the previous run, from `seen_items`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// First time we see this PR (and it is not our very first run).
    New,
    /// Its turn state differs from last run.
    StateChanged,
    Same,
}

/// Approval waits we have observed in one repo. See the bias note on the type's uses: only
/// waits that outlast the gap between two runs are ever seen.
#[derive(Debug, Clone, PartialEq)]
pub struct ObservedWait {
    pub median_hours: f64,
    pub samples: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    YourTurn,
    TheirTurn,
    ClaimNow,
    RepoPolicies,
}

impl SectionKind {
    pub fn title(self) -> &'static str {
        match self {
            SectionKind::YourTurn => "Your turn",
            SectionKind::TheirTurn => "Their turn",
            SectionKind::ClaimNow => "Claim now",
            SectionKind::RepoPolicies => "Repo policies",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SectionStatus {
    Complete,
    /// Part of the data is missing. `fetched` of `total` PRs were read before it stopped.
    Incomplete {
        reason: String,
        resets_at: Option<DateTime<Utc>>,
        fetched: u32,
        total: u32,
    },
}

/// The "Claim now" section (PRD R3/R4): free issues, best score first.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClaimNow {
    pub rows: Vec<crate::issues_stage::Recommendation>,
    /// Candidates looked at, after deduplication.
    pub candidates: usize,
    /// Why candidates were dropped, by kind.
    pub excluded: std::collections::BTreeMap<&'static str, u32>,
    /// Free issues hidden because their repo bans AI-assisted contributions.
    pub hidden_banned: u32,
    /// Free issues below the cut-off (`[issues] max`).
    pub cut: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub kind: SectionKind,
    pub status: SectionStatus,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrRow {
    pub key: ItemKey,
    pub title: String,
    pub url: String,
    pub turn: Turn,
    /// `max(0, now - since)`, so clock skew cannot produce a negative wait.
    pub waiting_hours: f64,
    /// Your turn and waiting more than 72 hours (S-01).
    pub over_72h: bool,
    pub change: Change,
    /// Earliest head check suite stuck waiting for approval. Set on **any** row, whatever its
    /// turn: a PR with an open thread and CI in limbo still shows the limbo (review F1).
    pub ci_limbo_since: Option<DateTime<Utc>>,
    /// Only on rows with `ci_limbo_since`, and only with at least 5 samples.
    pub repo_ci_wait: Option<ObservedWait>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReportModel {
    pub generated_at: DateTime<Utc>,
    pub login: String,
    pub sections: Vec<Section>,
    /// Sorted by reason priority, then longest wait first.
    pub your_turn: Vec<PrRow>,
    /// Sorted longest wait first.
    pub their_turn: Vec<PrRow>,
    /// Shown last and never hidden: a PR we could not classify must stay visible (S-58).
    pub unknown: Vec<PrRow>,
    /// One row per watched repo, strictest first (ban, restrict, unknown, disclose, permit).
    pub policies: Vec<PolicyRow>,
    /// `None` when the stack could not be worked out (the reason is in `warnings`).
    pub stack: Option<Stack>,
    /// `None` when the issue finder is switched off (`[issues] enabled = false`).
    pub claim_now: Option<ClaimNow>,
    pub graphql_cost: u32,
    pub warnings: Vec<String>,
}

impl ReportModel {
    pub fn is_complete(&self) -> bool {
        self.sections
            .iter()
            .all(|s| s.status == SectionStatus::Complete)
    }

    pub fn over_72h_count(&self) -> usize {
        self.your_turn.iter().filter(|r| r.over_72h).count()
    }

    pub fn status_of(&self, kind: SectionKind) -> Option<&SectionStatus> {
        self.sections
            .iter()
            .find(|s| s.kind == kind)
            .map(|s| &s.status)
    }
}

impl PrRow {
    /// Sort key for the Your-turn list: the reason's priority, then longest wait first.
    pub fn your_turn_order(a: &PrRow, b: &PrRow) -> std::cmp::Ordering {
        let priority = |row: &PrRow| match &row.turn {
            Turn::YourTurn { reason, .. } => YourReason::priority(reason),
            _ => u8::MAX,
        };
        priority(a)
            .cmp(&priority(b))
            .then_with(|| b.waiting_hours.total_cmp(&a.waiting_hours))
    }

    pub fn longest_wait_first(a: &PrRow, b: &PrRow) -> std::cmp::Ordering {
        b.waiting_hours.total_cmp(&a.waiting_hours)
    }
}

/// "3d 4h", "5h" or "<1h". Whole hours only: this is a skim-the-list number, not a clock.
pub fn format_waiting(hours: f64) -> String {
    let total = hours.max(0.0).floor() as u64;
    if total < 1 {
        return "<1h".to_string();
    }
    let (days, rest) = (total / 24, total % 24);
    match (days, rest) {
        (0, h) => format!("{h}h"),
        (d, 0) => format!("{d}d"),
        (d, h) => format!("{d}d {h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_time_is_short_and_rounds_down() {
        assert_eq!(format_waiting(0.0), "<1h");
        assert_eq!(format_waiting(0.99), "<1h");
        assert_eq!(format_waiting(1.0), "1h");
        assert_eq!(format_waiting(23.9), "23h");
        assert_eq!(format_waiting(24.0), "1d");
        assert_eq!(format_waiting(76.0), "3d 4h");
        assert_eq!(
            format_waiting(-5.0),
            "<1h",
            "clock skew never shows a negative wait"
        );
    }
}
