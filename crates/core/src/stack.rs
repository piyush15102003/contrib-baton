//! Stack inference (PRD R6): which languages and areas the user works in, weighted.
//!
//! Merged PRs in other people's repos are the strongest evidence (they were accepted), so each
//! counts 3. The user's own non-fork repos count 1 each (they show interest, not acceptance).
//! `[stack]` in `config.toml` replaces an inferred list outright: a person who says "Rust,
//! Java" does not want Python mixed back in because they once owned a Python repo.
//!
//! Pure functions: the fetching is `Client::stack_inputs`.

use std::collections::BTreeMap;

pub const MERGED_PR_WEIGHT: f64 = 3.0;
pub const OWNED_REPO_WEIGHT: f64 = 1.0;

/// One merged PR, reduced to what stack inference needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPr {
    pub repo: String,
    pub language: Option<String>,
    pub topics: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StackInputs {
    pub merged: Vec<MergedPr>,
    /// Primary language of each owned, non-fork repo (repos with no language are left out).
    pub owned_languages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Weighted {
    pub name: String,
    /// Share of the total, 0.0..=1.0. Shares of one list add up to 1.
    pub share: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stack {
    pub languages: Vec<Weighted>,
    pub areas: Vec<Weighted>,
}

/// `config.toml` `[stack]`. `None` = infer; `Some` (even an empty list) = use exactly this.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StackOverride {
    pub languages: Option<Vec<String>>,
    pub areas: Option<Vec<String>>,
}

impl StackOverride {
    /// Both lists given: there is nothing left to infer, so the request can be skipped.
    pub fn is_complete(&self) -> bool {
        self.languages.is_some() && self.areas.is_some()
    }
}

fn weigh(counts: BTreeMap<String, (String, f64)>) -> Vec<Weighted> {
    let total: f64 = counts.values().map(|(_, w)| w).sum();
    let mut list: Vec<Weighted> = counts
        .into_values()
        .map(|(name, w)| Weighted {
            name,
            share: if total > 0.0 { w / total } else { 0.0 },
        })
        .collect();
    // Biggest first; ties alphabetical so the order never flickers between runs.
    list.sort_by(|a, b| {
        b.share
            .total_cmp(&a.share)
            .then_with(|| a.name.cmp(&b.name))
    });
    list
}

/// Add `weight` to `name`, case-insensitively (GitHub topics are lowercase, languages are
/// not; "rust" and "Rust" are one thing). The first spelling seen is kept for display.
fn add(map: &mut BTreeMap<String, (String, f64)>, name: &str, weight: f64) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    map.entry(name.to_lowercase())
        .or_insert_with(|| (name.to_string(), 0.0))
        .1 += weight;
}

fn equal(names: &[String]) -> Vec<Weighted> {
    let mut seen: BTreeMap<String, (String, f64)> = BTreeMap::new();
    for n in names {
        add(&mut seen, n, 1.0);
    }
    // Every listed name weighs the same, however many times it was written.
    for (_, w) in seen.values_mut() {
        *w = 1.0;
    }
    weigh(seen)
}

pub fn infer(inputs: &StackInputs, over: &StackOverride) -> Stack {
    let languages = match &over.languages {
        Some(list) => equal(list),
        None => {
            let mut counts = BTreeMap::new();
            for pr in &inputs.merged {
                if let Some(lang) = &pr.language {
                    add(&mut counts, lang, MERGED_PR_WEIGHT);
                }
            }
            for lang in &inputs.owned_languages {
                add(&mut counts, lang, OWNED_REPO_WEIGHT);
            }
            weigh(counts)
        }
    };
    let areas = match &over.areas {
        Some(list) => equal(list),
        None => {
            // Areas come from the topics of repos that merged the user's PRs only: topics on
            // one's own repos mostly describe the repo, not a field the user is known for.
            let mut counts = BTreeMap::new();
            for pr in &inputs.merged {
                for topic in &pr.topics {
                    add(&mut counts, topic, MERGED_PR_WEIGHT);
                }
            }
            weigh(counts)
        }
    };
    Stack { languages, areas }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(lang: &str, topics: &[&str]) -> MergedPr {
        MergedPr {
            repo: "o/r".into(),
            language: Some(lang.into()),
            topics: topics.iter().map(|t| t.to_string()).collect(),
        }
    }

    fn names(list: &[Weighted]) -> Vec<&str> {
        list.iter().map(|w| w.name.as_str()).collect()
    }

    #[test]
    fn a_merged_pr_counts_three_times_an_owned_repo() {
        let inputs = StackInputs {
            merged: vec![pr("Rust", &[])],
            owned_languages: vec!["Java".into(), "Java".into(), "Java".into(), "Python".into()],
        };
        let stack = infer(&inputs, &StackOverride::default());
        // Rust 3, Java 3, Python 1 => Java and Rust tie on 3 (alphabetical), Python last.
        assert_eq!(names(&stack.languages), ["Java", "Rust", "Python"]);
        assert!((stack.languages[0].share - 3.0 / 7.0).abs() < 1e-9);
    }

    #[test]
    fn shares_add_up_to_one() {
        let inputs = StackInputs {
            merged: vec![
                pr("Rust", &["a"]),
                pr("Go", &["b"]),
                pr("Rust", &["a", "c"]),
            ],
            owned_languages: vec!["TypeScript".into()],
        };
        let stack = infer(&inputs, &StackOverride::default());
        let sum = |l: &[Weighted]| l.iter().map(|w| w.share).sum::<f64>();
        assert!((sum(&stack.languages) - 1.0).abs() < 1e-9);
        assert!((sum(&stack.areas) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn languages_are_matched_without_regard_to_case() {
        let inputs = StackInputs {
            merged: vec![pr("Rust", &[]), pr("rust", &[])],
            owned_languages: vec![],
        };
        let stack = infer(&inputs, &StackOverride::default());
        assert_eq!(names(&stack.languages), ["Rust"], "first spelling is kept");
        assert!((stack.languages[0].share - 1.0).abs() < 1e-9);
    }

    #[test]
    fn areas_come_from_merged_pr_repo_topics() {
        let inputs = StackInputs {
            merged: vec![pr("Rust", &["database", "sql"]), pr("Java", &["database"])],
            owned_languages: vec![],
        };
        let stack = infer(&inputs, &StackOverride::default());
        assert_eq!(names(&stack.areas), ["database", "sql"]);
    }

    #[test]
    fn an_override_replaces_the_inferred_list_with_equal_weights() {
        let inputs = StackInputs {
            merged: vec![pr("Python", &["ml"])],
            owned_languages: vec![],
        };
        let over = StackOverride {
            languages: Some(vec!["Rust".into(), "Java".into(), "rust".into()]),
            areas: None,
        };
        let stack = infer(&inputs, &over);
        assert_eq!(
            names(&stack.languages),
            ["Java", "Rust"],
            "Python is gone, duplicates merged"
        );
        assert!((stack.languages[0].share - 0.5).abs() < 1e-9);
        assert_eq!(names(&stack.areas), ["ml"], "areas were not overridden");
    }

    #[test]
    fn an_empty_override_means_an_empty_list_not_infer() {
        let inputs = StackInputs {
            merged: vec![pr("Python", &[])],
            owned_languages: vec![],
        };
        let over = StackOverride {
            languages: Some(vec![]),
            areas: Some(vec![]),
        };
        let stack = infer(&inputs, &over);
        assert!(stack.languages.is_empty() && stack.areas.is_empty());
        assert!(over.is_complete());
    }

    #[test]
    fn no_evidence_gives_an_empty_stack() {
        assert_eq!(
            infer(&StackInputs::default(), &StackOverride::default()),
            Stack::default()
        );
    }

    #[test]
    fn a_repo_with_no_language_adds_nothing() {
        let inputs = StackInputs {
            merged: vec![MergedPr {
                repo: "o/r".into(),
                language: None,
                topics: vec![],
            }],
            owned_languages: vec![],
        };
        assert!(
            infer(&inputs, &StackOverride::default())
                .languages
                .is_empty()
        );
    }
}
