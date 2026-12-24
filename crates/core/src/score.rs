//! Winnability score (PRD R4): how likely is a PR for this issue to be reviewed and merged soon?
//!
//! `total = Σ wᵢ·termᵢ / Σ wᵢ` over **all five** terms. Every term is 0..1 and is kept next to
//! the total with a one-line explanation, so the report never shows a bare number
//! ("transparent scoring", PROBLEMS.md). The formulas and their sources are in LLD
//! issue-finder §5 and §10 (v0.3.1).
//!
//! What the evidence changed in v0.3.1 (sources in LLD issue-finder §10):
//! * **task fit** is new and carries the most weight. GitHub's own recommender ranks issues
//!   "primarily based on their confidence score" from the label (good-first-issue synonyms
//!   above documentation), "along with a penalty on issue age". Turzo et al. (TSE 2025,
//!   1,155 GitHub projects) found good-first-issue tasks had 5.57x the odds of a first patch
//!   being accepted in active projects, bug fixes helped in 7 of 8 datasets, and new features
//!   *lowered* the odds on GitHub.
//! * **freshness** is now a mild age penalty (half-life 7 days, weight 0.10) instead of the
//!   main term. In v0.3.0 it dominated: every candidate was hours old, so scores bunched at
//!   97–100 and the order was just "newest first".
//! * **a missing term counts as 0**, not as "left out". GitHub's recommender "aim[s] for
//!   extremely high precision at the cost of recall": better to miss a good issue than to
//!   show a doubtful one. In v0.3.0 a row with 2 of 4 inputs outranked rows with all 4.
//! * **maintainer activity** separates "someone from the project engaged on this issue" from
//!   "the repo had a push". Tan et al. (2023, 48,402 good first issues) found expert
//!   involvement raised newcomers' success by 71%; a push to the repo shows nothing about
//!   whether anyone will answer on this issue, so it is capped at half credit.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::issues::{IssueSnapshot, maintainer_last_touch};

/// Half-lives (LLD issue-finder §5). `0.5^(x / h)` is 1 at x = 0 and 0.5 at x = h.
const FRESHNESS_HALF_LIFE_HOURS: f64 = 7.0 * 24.0;
const ACTIVITY_HALF_LIFE_DAYS: f64 = 14.0;
const REVIEW_HALF_LIFE_DAYS: f64 = 7.0;
/// A repo push without anyone from the project on the issue earns at most this much.
const PUSH_ONLY_CAP: f64 = 0.5;
/// Fewer samples than this and a repo-level term says "no data".
pub const MIN_SAMPLES: usize = 3;
/// Number of score terms (shown as "from 3 of 5 inputs").
pub const TERMS: u8 = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct Weights {
    pub task_fit: f64,
    pub maintainer_activity: f64,
    pub review_speed: f64,
    pub outside_merge_rate: f64,
    pub freshness: f64,
}

impl Default for Weights {
    /// Task fit first (label confidence is GitHub's primary ranking signal), then whether
    /// anyone will respond and merge, with age as a small penalty. Sources: module docs.
    fn default() -> Self {
        Weights {
            task_fit: 0.30,
            maintainer_activity: 0.25,
            review_speed: 0.20,
            outside_merge_rate: 0.15,
            freshness: 0.10,
        }
    }
}

impl Weights {
    fn all(&self) -> [(&'static str, f64); 5] {
        [
            ("task_fit", self.task_fit),
            ("maintainer_activity", self.maintainer_activity),
            ("review_speed", self.review_speed),
            ("outside_merge_rate", self.outside_merge_rate),
            ("freshness", self.freshness),
        ]
    }

    /// Each weight >= 0 and finite, and at least one > 0.
    pub fn validate(&self) -> Result<(), String> {
        let all = self.all();
        for (name, w) in all {
            if !w.is_finite() || w < 0.0 {
                return Err(format!("[score] {name} must be a number >= 0, got {w}"));
            }
        }
        if all.iter().all(|(_, w)| *w == 0.0) {
            return Err("[score] at least one weight must be above 0".to_string());
        }
        Ok(())
    }
}

/// What a repo's recent closed PRs say about it. From `Client::repo_stats`, cached 24 h.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RepoStats {
    pub pushed_at: Option<DateTime<Utc>>,
    /// Hours from open to merge, for the merged **outsider** PRs in the sample. Maintainers
    /// merging their own PRs says nothing about how fast an outside PR gets reviewed.
    pub merged_hours: Vec<f64>,
    /// PRs by people outside the project (CONTRIBUTOR, FIRST_TIME_CONTRIBUTOR, NONE...).
    pub outside_merged: u32,
    pub outside_closed_unmerged: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Term {
    /// 0..=1, or `None` when there is no data (counted as 0 in the total).
    pub value: Option<f64>,
    pub weight: f64,
    /// Plain words: "opened 5h ago", "median merge 2.1 days (n=12)".
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Breakdown {
    pub task_fit: Term,
    pub maintainer_activity: Term,
    pub review_speed: Term,
    pub outside_merge_rate: Term,
    pub freshness: Term,
    /// 0..=1. Terms with no data count as 0.
    pub total: f64,
    /// How many of the [`TERMS`] terms had data.
    pub used: u8,
}

impl Breakdown {
    pub fn terms(&self) -> [(&'static str, &Term); 5] {
        [
            ("task fit", &self.task_fit),
            ("maintainer activity", &self.maintainer_activity),
            ("review speed", &self.review_speed),
            ("outside merge rate", &self.outside_merge_rate),
            ("freshness", &self.freshness),
        ]
    }
}

/// What kind of task the labels say this is, best first. The order comes from the sources in
/// the module docs; the numbers only have to respect that order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    /// "good first issue" and synonyms ("beginner", "easy", "E-easy", "low-hanging fruit"...).
    Starter,
    Bug,
    Docs,
    /// Only "help wanted": the maintainers want help, but say nothing about size.
    HelpWanted,
    /// No label that says what kind of task it is.
    Unlabelled,
    /// "feature", "enhancement": lowered acceptance odds on GitHub (Turzo et al.).
    Feature,
}

impl TaskKind {
    pub fn from_labels(labels: &[String]) -> TaskKind {
        let norm: Vec<String> = labels
            .iter()
            .map(|l| l.to_ascii_lowercase().replace(['-', '_', ':', '/'], " "))
            .collect();
        let has = |words: &[&str]| {
            norm.iter()
                .any(|l| words.iter().any(|w| contains_word(l, w)))
        };
        if has(&[
            "good first issue",
            "good first bug",
            "first timers only",
            "beginner",
            "beginner friendly",
            "easy",
            "e easy",
            "starter",
            "low hanging fruit",
            "newcomer",
        ]) {
            TaskKind::Starter
        } else if has(&["bug", "defect", "regression", "c bug"]) {
            TaskKind::Bug
        } else if has(&["documentation", "docs", "doc", "a docs", "c docs"]) {
            TaskKind::Docs
        } else if has(&["feature", "enhancement", "feature request", "c feature"]) {
            TaskKind::Feature
        } else if has(&["help wanted"]) {
            TaskKind::HelpWanted
        } else {
            TaskKind::Unlabelled
        }
    }

    fn value(self) -> f64 {
        match self {
            TaskKind::Starter => 1.0,
            TaskKind::Bug => 0.8,
            TaskKind::Docs => 0.6,
            TaskKind::HelpWanted => 0.5,
            TaskKind::Unlabelled => 0.4,
            TaskKind::Feature => 0.3,
        }
    }

    fn detail(self) -> &'static str {
        match self {
            TaskKind::Starter => "labelled as a starter task",
            TaskKind::Bug => "a bug fix",
            TaskKind::Docs => "a documentation task",
            TaskKind::HelpWanted => "help wanted, size not stated",
            TaskKind::Unlabelled => "no label says what kind of task",
            TaskKind::Feature => "a new feature (lower merge odds for outsiders)",
        }
    }
}

/// `label` contains `word` as whole words ("type bug" yes, "debugger" no).
fn contains_word(label: &str, word: &str) -> bool {
    label == word
        || label.starts_with(&format!("{word} "))
        || label.ends_with(&format!(" {word}"))
        || label.contains(&format!(" {word} "))
}

fn half_life(x: f64, h: f64) -> f64 {
    0.5_f64.powf(x.max(0.0) / h)
}

fn hours_between(earlier: DateTime<Utc>, later: DateTime<Utc>) -> f64 {
    (later - earlier).num_seconds() as f64 / 3600.0
}

fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let mid = v.len() / 2;
    Some(if v.len().is_multiple_of(2) {
        (v[mid - 1] + v[mid]) / 2.0
    } else {
        v[mid]
    })
}

fn ago(hours: f64) -> String {
    if hours < 48.0 {
        format!("{}h ago", hours.max(0.0).round() as i64)
    } else {
        format!("{}d ago", (hours / 24.0).round() as i64)
    }
}

fn no_data(weight: f64, why: String) -> Term {
    Term {
        value: None,
        weight,
        detail: why,
    }
}

pub fn score(
    issue: &IssueSnapshot,
    stats: Option<&RepoStats>,
    w: &Weights,
    now: DateTime<Utc>,
) -> Breakdown {
    // task fit: from the labels, always available.
    let kind = TaskKind::from_labels(&issue.labels);
    let task_fit = Term {
        value: Some(kind.value()),
        weight: w.task_fit,
        detail: kind.detail().to_string(),
    };

    // freshness: a mild age penalty, always available.
    let age = hours_between(issue.created_at, now);
    let freshness = Term {
        value: Some(half_life(age, FRESHNESS_HALF_LIFE_HOURS)),
        weight: w.freshness,
        detail: format!("opened {}", ago(age)),
    };

    // maintainer activity: full credit only for someone from the project on this issue.
    let pushed = issue.repo_pushed_at.or(stats.and_then(|s| s.pushed_at));
    let touch = maintainer_last_touch(issue);
    let maintainer_activity = match (touch, pushed) {
        (Some(at), _) => {
            let hours = hours_between(at, now);
            let what = if issue.opened_by_maintainer && touch == Some(issue.created_at) {
                "opened by the project"
            } else {
                "project member replied"
            };
            Term {
                value: Some(half_life(hours / 24.0, ACTIVITY_HALF_LIFE_DAYS)),
                weight: w.maintainer_activity,
                detail: format!("{what} {}", ago(hours)),
            }
        }
        (None, Some(at)) => {
            let hours = hours_between(at, now);
            Term {
                value: Some(PUSH_ONLY_CAP * half_life(hours / 24.0, ACTIVITY_HALF_LIFE_DAYS)),
                weight: w.maintainer_activity,
                detail: format!(
                    "nobody from the project on this issue yet; last push {}",
                    ago(hours)
                ),
            }
        }
        (None, None) => no_data(w.maintainer_activity, "no data".to_string()),
    };

    // review speed: median open-to-merge of recently merged outsider PRs.
    let review_speed = match stats.map(|s| &s.merged_hours) {
        Some(h) if h.len() >= MIN_SAMPLES => {
            let days = median(h).unwrap_or(0.0) / 24.0;
            Term {
                value: Some(half_life(days, REVIEW_HALF_LIFE_DAYS)),
                weight: w.review_speed,
                detail: format!("median outside PR merged in {days:.1} days (n={})", h.len()),
            }
        }
        Some(h) => no_data(
            w.review_speed,
            format!("no data: only {} merged outside PRs seen", h.len()),
        ),
        None => no_data(w.review_speed, "no data".to_string()),
    };

    // outside merge rate: of outsiders' closed PRs, how many were merged.
    let outside_merge_rate = match stats {
        Some(s) => {
            let n = s.outside_merged + s.outside_closed_unmerged;
            if n as usize >= MIN_SAMPLES {
                Term {
                    value: Some(f64::from(s.outside_merged) / f64::from(n)),
                    weight: w.outside_merge_rate,
                    detail: format!("{} of {n} outside PRs merged", s.outside_merged),
                }
            } else {
                no_data(
                    w.outside_merge_rate,
                    format!("no data: only {n} outside PRs seen"),
                )
            }
        }
        None => no_data(w.outside_merge_rate, "no data".to_string()),
    };

    let terms = [
        &task_fit,
        &maintainer_activity,
        &review_speed,
        &outside_merge_rate,
        &freshness,
    ];
    let weights: f64 = terms.iter().map(|t| t.weight).sum();
    let sum: f64 = terms
        .iter()
        .map(|t| t.value.unwrap_or(0.0) * t.weight)
        .sum();
    let used = terms.iter().filter(|t| t.value.is_some()).count() as u8;
    let total = if weights > 0.0 { sum / weights } else { 0.0 };

    Breakdown {
        task_fit,
        maintainer_activity,
        review_speed,
        outside_merge_rate,
        freshness,
        total,
        used,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issues::{IssueComment, Source};
    use chrono::{Duration, TimeZone};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap()
    }

    fn issue(age_hours: i64) -> IssueSnapshot {
        IssueSnapshot {
            repo: "acme/widgets".into(),
            number: 1,
            title: "t".into(),
            url: "https://github.com/acme/widgets/issues/1".into(),
            created_at: now() - Duration::hours(age_hours),
            author: None,
            opened_by_maintainer: false,
            opened_by_bot: false,
            assignees: 0,
            labels: vec![],
            locked: false,
            comments: vec![],
            linked_open_prs: 0,
            language: None,
            repo_pushed_at: None,
            repo_stars: 100,
            repo_license: Some("MIT".into()),
            source: Source::MergedRepo,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn labels(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn freshness_is_a_mild_penalty_halving_weekly() {
        let w = Weights::default();
        let f = |h| score(&issue(h), None, &w, now()).freshness.value.unwrap();
        assert!(close(f(0), 1.0));
        assert!(close(f(168), 0.5));
        assert!(f(6) > 0.97, "hours-old issues are all about equal");
    }

    #[test]
    fn task_kinds_follow_the_research_order() {
        use TaskKind::*;
        assert_eq!(
            TaskKind::from_labels(&labels(&["good first issue"])),
            Starter
        );
        assert_eq!(
            TaskKind::from_labels(&labels(&["E-easy", "C-bug"])),
            Starter
        );
        assert_eq!(TaskKind::from_labels(&labels(&["type: bug"])), Bug);
        assert_eq!(
            TaskKind::from_labels(&labels(&["kind/bug", "help wanted"])),
            Bug
        );
        assert_eq!(TaskKind::from_labels(&labels(&["documentation"])), Docs);
        assert_eq!(TaskKind::from_labels(&labels(&["help wanted"])), HelpWanted);
        assert_eq!(
            TaskKind::from_labels(&labels(&["help wanted", "enhancement"])),
            Feature
        );
        assert_eq!(
            TaskKind::from_labels(&labels(&["debugger", "area: web"])),
            Unlabelled
        );
        let order = [Starter, Bug, Docs, HelpWanted, Unlabelled, Feature];
        for pair in order.windows(2) {
            assert!(pair[0].value() > pair[1].value(), "{pair:?}");
        }
    }

    #[test]
    fn missing_terms_count_as_zero_so_partial_rows_cannot_win() {
        // v0.3.0 bug: a row with 2 of 4 inputs outranked a row with all 4.
        let w = Weights::default();
        let mut partial = issue(1);
        partial.labels = labels(&["good first issue"]);
        partial.repo_pushed_at = Some(now() - Duration::hours(1));
        let p = score(&partial, None, &w, now());
        assert_eq!(p.used, 3);

        let mut full = issue(1);
        full.labels = labels(&["good first issue"]);
        full.repo_pushed_at = Some(now() - Duration::hours(1));
        let stats = RepoStats {
            pushed_at: None,
            merged_hours: vec![48.0; 5],
            outside_merged: 4,
            outside_closed_unmerged: 1,
        };
        let f = score(&full, Some(&stats), &w, now());
        assert_eq!(f.used, 5);
        assert!(f.total > p.total, "{} vs {}", f.total, p.total);
        assert_eq!(p.review_speed.detail, "no data");
    }

    #[test]
    fn all_five_terms_combine_as_a_weighted_mean() {
        let mut i = issue(0); // freshness 1.0
        i.labels = labels(&["bug"]); // task fit 0.8
        i.opened_by_maintainer = true;
        i.created_at = now() - Duration::days(14); // opened by project 14d ago -> 0.5
        let stats = RepoStats {
            pushed_at: None,
            merged_hours: vec![7.0 * 24.0; 4], // review 0.5
            outside_merged: 3,
            outside_closed_unmerged: 1, // outside 0.75
        };
        let w = Weights {
            task_fit: 1.0,
            maintainer_activity: 1.0,
            review_speed: 1.0,
            outside_merge_rate: 1.0,
            freshness: 0.0,
        };
        let b = score(&i, Some(&stats), &w, now());
        assert_eq!(b.used, 5);
        assert!(
            close(b.total, (0.8 + 0.5 + 0.5 + 0.75) / 4.0),
            "{}",
            b.total
        );
        assert_eq!(
            b.maintainer_activity.detail,
            "opened by the project 14d ago"
        );
        assert_eq!(
            b.review_speed.detail,
            "median outside PR merged in 7.0 days (n=4)"
        );
        assert_eq!(b.outside_merge_rate.detail, "3 of 4 outside PRs merged");
    }

    #[test]
    fn too_few_samples_is_no_data_not_a_number() {
        let stats = RepoStats {
            pushed_at: None,
            merged_hours: vec![1.0, 2.0],
            outside_merged: 1,
            outside_closed_unmerged: 1,
        };
        let b = score(&issue(1), Some(&stats), &Weights::default(), now());
        assert_eq!(b.review_speed.value, None);
        assert!(b.review_speed.detail.contains("only 2 merged outside PRs"));
        assert_eq!(b.outside_merge_rate.value, None);
    }

    #[test]
    fn a_project_reply_beats_a_push_which_gets_half_credit() {
        let mut pushed = issue(10);
        pushed.repo_pushed_at = Some(now() - Duration::hours(1));
        let p = score(&pushed, None, &Weights::default(), now());
        assert!(p.maintainer_activity.value.unwrap() <= PUSH_ONLY_CAP);
        assert!(
            p.maintainer_activity
                .detail
                .starts_with("nobody from the project")
        );

        let mut replied = pushed.clone();
        replied.comments = vec![IssueComment {
            author: Some("lead".into()),
            is_bot: false,
            by_maintainer: true,
            at: now() - Duration::hours(3),
            body: "PRs welcome".into(),
        }];
        let r = score(&replied, None, &Weights::default(), now());
        assert_eq!(
            r.maintainer_activity.detail,
            "project member replied 3h ago"
        );
        assert!(r.maintainer_activity.value.unwrap() > 0.99);
    }

    #[test]
    fn a_zero_weight_term_does_not_move_the_total() {
        let mut i = issue(0);
        i.labels = labels(&["good first issue"]);
        let w = Weights {
            task_fit: 1.0,
            maintainer_activity: 0.0,
            review_speed: 0.0,
            outside_merge_rate: 0.0,
            freshness: 1.0,
        };
        assert!(close(score(&i, None, &w, now()).total, 1.0));
    }

    #[test]
    fn weights_are_validated() {
        assert!(Weights::default().validate().is_ok());
        let negative = Weights {
            freshness: -1.0,
            ..Weights::default()
        };
        assert!(negative.validate().unwrap_err().contains("freshness"));
        let zero = Weights {
            task_fit: 0.0,
            freshness: 0.0,
            maintainer_activity: 0.0,
            review_speed: 0.0,
            outside_merge_rate: 0.0,
        };
        assert!(zero.validate().is_err());
        let nan = Weights {
            task_fit: f64::NAN,
            ..Weights::default()
        };
        assert!(nan.validate().unwrap_err().contains("task_fit"));
    }

    #[test]
    fn the_median_handles_odd_and_even_counts() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
    }
}
