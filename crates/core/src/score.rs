//! Winnability score (PRD R4): how likely is a PR for this issue to be reviewed and merged soon?
//!
//! `total = Σ wᵢ·termᵢ / Σ wᵢ` over the terms that have data. Every term is 0..1 and is kept
//! next to the total with a one-line explanation, so the report never shows a bare number
//! ("transparent scoring", PROBLEMS.md). The exact formulas are in LLD issue-finder §5.
//!
//! A term with no data is `None`, shown as "no data", and left out of the total. Filling the
//! gap with 0.5 would rank a repo we know nothing about above one we know is slow.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::issues::{IssueSnapshot, maintainer_last_touch};

/// Half-lives (LLD issue-finder §5). `0.5^(x / h)` is 1 at x = 0 and 0.5 at x = h.
const FRESHNESS_HALF_LIFE_HOURS: f64 = 48.0;
const ACTIVITY_HALF_LIFE_DAYS: f64 = 14.0;
const REVIEW_HALF_LIFE_DAYS: f64 = 7.0;
/// Fewer samples than this and a repo-level term says "no data".
pub const MIN_SAMPLES: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct Weights {
    pub freshness: f64,
    pub maintainer_activity: f64,
    pub review_speed: f64,
    pub outside_merge_rate: f64,
}

impl Default for Weights {
    /// Freshness first: losing claims to faster people is the main problem (PROBLEMS.md).
    fn default() -> Self {
        Weights {
            freshness: 0.35,
            maintainer_activity: 0.25,
            review_speed: 0.20,
            outside_merge_rate: 0.20,
        }
    }
}

impl Weights {
    /// Each weight >= 0 and finite, and at least one > 0.
    pub fn validate(&self) -> Result<(), String> {
        let all = [
            ("freshness", self.freshness),
            ("maintainer_activity", self.maintainer_activity),
            ("review_speed", self.review_speed),
            ("outside_merge_rate", self.outside_merge_rate),
        ];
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
    /// 0..=1, or `None` when there is no data.
    pub value: Option<f64>,
    pub weight: f64,
    /// Plain words: "opened 5h ago", "median merge 2.1 days (n=12)".
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Breakdown {
    pub freshness: Term,
    pub maintainer_activity: Term,
    pub review_speed: Term,
    pub outside_merge_rate: Term,
    /// 0..=1 over the terms with data.
    pub total: f64,
    /// How many of the 4 terms had data.
    pub used: u8,
}

impl Breakdown {
    pub fn terms(&self) -> [(&'static str, &Term); 4] {
        [
            ("freshness", &self.freshness),
            ("maintainer activity", &self.maintainer_activity),
            ("review speed", &self.review_speed),
            ("outside merge rate", &self.outside_merge_rate),
        ]
    }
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

pub fn score(
    issue: &IssueSnapshot,
    stats: Option<&RepoStats>,
    w: &Weights,
    now: DateTime<Utc>,
) -> Breakdown {
    // freshness: from the issue itself, always available.
    let age = hours_between(issue.created_at, now);
    let freshness = Term {
        value: Some(half_life(age, FRESHNESS_HALF_LIFE_HOURS)),
        weight: w.freshness,
        detail: format!("opened {}", ago(age)),
    };

    // maintainer activity: latest of a maintainer touch on the issue and the repo's last push.
    let pushed = issue.repo_pushed_at.or(stats.and_then(|s| s.pushed_at));
    let touch = maintainer_last_touch(issue);
    let latest = touch.max(pushed);
    let maintainer_activity = match latest {
        Some(at) => {
            let hours = hours_between(at, now);
            let what = if touch.is_some() && touch == latest {
                "maintainer on this issue"
            } else {
                "last push to the repo"
            };
            Term {
                value: Some(half_life(hours / 24.0, ACTIVITY_HALF_LIFE_DAYS)),
                weight: w.maintainer_activity,
                detail: format!("{what} {}", ago(hours)),
            }
        }
        None => Term {
            value: None,
            weight: w.maintainer_activity,
            detail: "no data".to_string(),
        },
    };

    // review speed: median open-to-merge of recently merged PRs.
    let review_speed = match stats.map(|s| &s.merged_hours) {
        Some(h) if h.len() >= MIN_SAMPLES => {
            let days = median(h).unwrap_or(0.0) / 24.0;
            Term {
                value: Some(half_life(days, REVIEW_HALF_LIFE_DAYS)),
                weight: w.review_speed,
                detail: format!("median outside PR merged in {days:.1} days (n={})", h.len()),
            }
        }
        Some(h) => Term {
            value: None,
            weight: w.review_speed,
            detail: format!("no data (only {} merged outside PRs seen)", h.len()),
        },
        None => Term {
            value: None,
            weight: w.review_speed,
            detail: "no data".to_string(),
        },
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
                Term {
                    value: None,
                    weight: w.outside_merge_rate,
                    detail: format!("no data (only {n} outside PRs seen)"),
                }
            }
        }
        None => Term {
            value: None,
            weight: w.outside_merge_rate,
            detail: "no data".to_string(),
        },
    };

    let terms = [
        &freshness,
        &maintainer_activity,
        &review_speed,
        &outside_merge_rate,
    ];
    let (sum, weights, used) = terms
        .iter()
        .filter_map(|t| t.value.map(|v| (v, t.weight)))
        .fold((0.0, 0.0, 0u8), |(s, ws, n), (v, w)| {
            (s + v * w, ws + w, n + 1)
        });
    let total = if weights > 0.0 { sum / weights } else { 0.0 };

    Breakdown {
        freshness,
        maintainer_activity,
        review_speed,
        outside_merge_rate,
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
            assignees: 0,
            labels: vec![],
            locked: false,
            comments: vec![],
            linked_open_prs: 0,
            language: None,
            repo_pushed_at: None,
            repo_stars: 100,
            source: Source::MergedRepo,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn freshness_halves_every_48_hours() {
        let w = Weights::default();
        assert!(close(
            score(&issue(0), None, &w, now()).freshness.value.unwrap(),
            1.0
        ));
        assert!(close(
            score(&issue(48), None, &w, now()).freshness.value.unwrap(),
            0.5
        ));
        assert!(close(
            score(&issue(96), None, &w, now()).freshness.value.unwrap(),
            0.25
        ));
    }

    #[test]
    fn with_no_repo_data_only_freshness_counts_and_says_so() {
        let b = score(&issue(48), None, &Weights::default(), now());
        assert_eq!(b.used, 1);
        assert!(
            close(b.total, 0.5),
            "the total is freshness alone, not padded with guesses"
        );
        assert_eq!(b.review_speed.detail, "no data");
        assert_eq!(b.outside_merge_rate.value, None);
    }

    #[test]
    fn all_four_terms_combine_as_a_weighted_mean() {
        let mut i = issue(0); // freshness 1.0
        i.repo_pushed_at = Some(now() - Duration::days(14)); // activity 0.5
        let stats = RepoStats {
            pushed_at: None,
            merged_hours: vec![7.0 * 24.0; 4], // review 0.5
            outside_merged: 3,
            outside_closed_unmerged: 1, // outside 0.75
        };
        let w = Weights {
            freshness: 1.0,
            maintainer_activity: 1.0,
            review_speed: 1.0,
            outside_merge_rate: 1.0,
        };
        let b = score(&i, Some(&stats), &w, now());
        assert_eq!(b.used, 4);
        assert!(
            close(b.total, (1.0 + 0.5 + 0.5 + 0.75) / 4.0),
            "{}",
            b.total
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
    fn a_maintainer_comment_beats_an_older_push() {
        let mut i = issue(10);
        i.repo_pushed_at = Some(now() - Duration::days(30));
        i.comments = vec![IssueComment {
            author: Some("lead".into()),
            is_bot: false,
            by_maintainer: true,
            at: now() - Duration::hours(3),
            body: "PRs welcome".into(),
        }];
        let b = score(&i, None, &Weights::default(), now());
        assert_eq!(
            b.maintainer_activity.detail,
            "maintainer on this issue 3h ago"
        );
        assert!(b.maintainer_activity.value.unwrap() > 0.99);
    }

    #[test]
    fn a_zero_weight_term_does_not_move_the_total() {
        let mut i = issue(0);
        i.repo_pushed_at = Some(now() - Duration::days(140)); // activity ~0.001
        let w = Weights {
            maintainer_activity: 0.0,
            ..Weights::default()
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
            freshness: 0.0,
            maintainer_activity: 0.0,
            review_speed: 0.0,
            outside_merge_rate: 0.0,
        };
        assert!(zero.validate().is_err());
        let nan = Weights {
            review_speed: f64::NAN,
            ..Weights::default()
        };
        assert!(nan.validate().is_err());
    }

    #[test]
    fn the_median_handles_odd_and_even_counts() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
    }
}
