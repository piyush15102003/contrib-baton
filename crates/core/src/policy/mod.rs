//! AI-policy classification (PRD R5).
//!
//! Pure functions: files in, a [`Verdict`] out. No network, no clock, no database, so every
//! rule can be tested with a string. Fetching the files is `github`'s job, caching verdicts
//! is `store`'s, and choosing *which* repos to look at is `run`'s.
//!
//! Two rules from the HLD govern everything here:
//! * **Unknown unless a rule explicitly matches.** A repo that says nothing is `Unknown`,
//!   never `Permit`: silence is not permission, and a false "safe" can get a contribution
//!   deleted or a user banned.
//! * **Every verdict quotes its source line** and links the file, so the reader can check it.

mod blocks;
pub mod rules;

use serde::{Deserialize, Serialize};

pub use rules::{Rule, Rules, RulesError};

/// How a repo treats AI-assisted contributions, strictest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ban,
    Restrict,
    Disclose,
    Permit,
    Unknown,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Ban => "ban",
            Level::Restrict => "restrict",
            Level::Disclose => "disclose",
            Level::Permit => "permit",
            Level::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Level> {
        Some(match s {
            "ban" => Level::Ban,
            "restrict" => Level::Restrict,
            "disclose" => Level::Disclose,
            "permit" => Level::Permit,
            "unknown" => Level::Unknown,
            _ => return None,
        })
    }

    /// Report order: what the reader most needs to see first. `Unknown` ranks above
    /// `Disclose` and `Permit` because "go and read it yourself" is a call to action.
    pub fn report_rank(self) -> u8 {
        match self {
            Level::Ban => 0,
            Level::Restrict => 1,
            Level::Unknown => 2,
            Level::Disclose => 3,
            Level::Permit => 4,
        }
    }
}

/// One contribution file as fetched from a repo.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyFile {
    /// Path in the repo, e.g. `.github/CONTRIBUTING.md`.
    pub path: String,
    pub url: String,
    pub oid: String,
    pub text: String,
}

/// The result for one repo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub level: Level,
    /// The sentence that decided it. `None` only when there was nothing to quote.
    pub quote: Option<String>,
    pub source_path: Option<String>,
    pub source_url: Option<String>,
    /// For `Restrict`: what the matching rules say, strongest first (max 5).
    pub rules: Vec<String>,
    /// Which files were read, so `Unknown` can say what it looked at.
    pub files: Vec<String>,
}

impl Verdict {
    /// What a repo carries when we could not read it at all: `Unknown`, nothing quoted.
    pub fn unverified() -> Verdict {
        Verdict {
            level: Level::Unknown,
            quote: None,
            source_path: None,
            source_url: None,
            rules: Vec::new(),
            files: Vec::new(),
        }
    }
}

/// Files that GitHub-hosted projects use to state contribution rules, matched by name
/// (case-insensitive, any extension) in the repo root, `.github/` and `docs/`.
pub fn is_policy_file_name(name: &str) -> bool {
    // `code-of-conduct.md` and `CODE_OF_CONDUCT.md` are the same file to a reader, so `-` and
    // `_` are treated alike (found on a live run: Mirantis/cri-dockerd uses hyphens).
    let lower = name.to_ascii_lowercase().replace('-', "_");
    let stem = lower.split('.').next().unwrap_or("");
    matches!(
        stem,
        "contributing" | "pull_request_template" | "ai_policy" | "aipolicy" | "code_of_conduct"
    )
}

/// Which file a verdict prefers on a tie: an explicit AI policy beats a general guide.
fn file_rank(path: &str) -> u8 {
    let lower = path.to_ascii_lowercase();
    if lower.contains("ai_policy") || lower.contains("ai-policy") {
        0
    } else if lower.contains("contributing") {
        1
    } else if lower.contains("pull_request_template") {
        2
    } else {
        3
    }
}

struct Hit<'a> {
    rule: &'a Rule,
    file: &'a PolicyFile,
    quote: String,
}

pub fn classify(files: &[PolicyFile], rules: &Rules) -> Verdict {
    let mut hits: Vec<Hit> = Vec::new();
    for file in files {
        for block in blocks::blocks(&file.text) {
            let context = format!("{} {}", block.heading, block.text);
            for rule in rules.iter() {
                if rule.heading_only && !block.is_heading {
                    continue;
                }
                let Some(found) = rule.pattern.find(&block.text) else {
                    continue;
                };
                if let Some(also) = &rule.also
                    && !also.is_match(&context)
                {
                    continue;
                }
                hits.push(Hit {
                    rule,
                    file,
                    quote: blocks::sentence_at(&block.text, found.start(), 300),
                });
            }
        }
    }

    let file_names: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
    // Highest priority wins; on a tie the more specific file; then the earlier one.
    let best = hits.iter().enumerate().min_by_key(|(i, h)| {
        (
            std::cmp::Reverse(h.rule.priority),
            file_rank(&h.file.path),
            *i,
        )
    });
    let Some((_, best)) = best else {
        return Verdict {
            level: Level::Unknown,
            quote: None,
            source_path: None,
            source_url: None,
            rules: Vec::new(),
            files: file_names,
        };
    };

    let level = best.rule.level;
    let mut labels: Vec<(u32, &str)> = hits
        .iter()
        .filter(|h| h.rule.level == level)
        .map(|h| (h.rule.priority, h.rule.label.as_str()))
        .collect();
    labels.sort_by_key(|(p, _)| std::cmp::Reverse(*p));
    let mut shown: Vec<String> = Vec::new();
    for (_, label) in labels {
        if !shown.iter().any(|s| s == label) && shown.len() < 5 {
            shown.push(label.to_string());
        }
    }

    Verdict {
        level,
        quote: Some(best.quote.clone()),
        source_path: Some(best.file.path.clone()),
        source_url: Some(best.file.url.clone()),
        // Only a restriction needs its list spelled out; the others are one-liners.
        rules: if level == Level::Restrict {
            shown
        } else {
            Vec::new()
        },
        files: file_names,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> PolicyFile {
        PolicyFile {
            path: path.into(),
            url: format!("https://github.com/o/r/blob/HEAD/{path}"),
            oid: "abc".into(),
            text: text.into(),
        }
    }

    fn level_of(text: &str) -> Level {
        classify(&[file("CONTRIBUTING.md", text)], &Rules::bundled()).level
    }

    #[test]
    fn silence_is_unknown_never_permit() {
        let v = classify(
            &[file(
                "CONTRIBUTING.md",
                "Please run the tests before opening a PR.",
            )],
            &Rules::bundled(),
        );
        assert_eq!(v.level, Level::Unknown);
        assert_eq!(v.quote, None);
        assert_eq!(v.files, ["CONTRIBUTING.md"]);
    }

    #[test]
    fn no_files_at_all_is_unknown() {
        let v = classify(&[], &Rules::bundled());
        assert_eq!(v.level, Level::Unknown);
        assert!(v.files.is_empty());
    }

    #[test]
    fn a_ban_is_found_and_quoted_with_its_file() {
        let v = classify(
            &[file(
                "CONTRIBUTING.md",
                "Intro.\n\nExternal contributors are not allowed to drive agents in pull requests.\n",
            )],
            &Rules::bundled(),
        );
        assert_eq!(v.level, Level::Ban);
        assert_eq!(
            v.quote.as_deref(),
            Some("External contributors are not allowed to drive agents in pull requests.")
        );
        assert_eq!(v.source_path.as_deref(), Some("CONTRIBUTING.md"));
        assert!(v.source_url.unwrap().ends_with("CONTRIBUTING.md"));
    }

    #[test]
    fn a_pr_template_attestation_of_no_ai_is_a_ban() {
        assert_eq!(
            level_of(
                "- [ ] This contribution has not been created with the assistance of artificial intelligence tools."
            ),
            Level::Ban
        );
    }

    #[test]
    fn a_disclosure_request_is_disclose() {
        assert_eq!(
            level_of("## AI Disclosure\n\nSay how you used AI."),
            Level::Disclose
        );
    }

    #[test]
    fn welcome_with_no_conditions_is_permit() {
        assert_eq!(
            level_of("You can use AI for development. We welcome it."),
            Level::Permit
        );
    }

    #[test]
    fn a_stricter_rule_beats_a_friendlier_one_in_the_same_file() {
        let v = classify(
            &[file(
                "CONTRIBUTING.md",
                "AI tools are welcome.\n\nYou must understand every line you submit when AI wrote it.\n",
            )],
            &Rules::bundled(),
        );
        assert_eq!(v.level, Level::Restrict);
        assert!(
            v.rules.iter().any(|r| r.contains("understand")),
            "{:?}",
            v.rules
        );
    }

    #[test]
    fn a_ban_in_any_file_beats_a_welcome_in_another() {
        let v = classify(
            &[
                file("CONTRIBUTING.md", "We welcome AI use."),
                file(
                    ".github/PULL_REQUEST_TEMPLATE.md",
                    "- [ ] This was not written with AI.",
                ),
            ],
            &Rules::bundled(),
        );
        assert_eq!(v.level, Level::Ban);
        assert_eq!(
            v.source_path.as_deref(),
            Some(".github/PULL_REQUEST_TEMPLATE.md")
        );
    }

    #[test]
    fn a_bare_mention_with_no_rule_is_unknown_but_still_quoted() {
        let v = classify(
            &[file(
                "CONTRIBUTING.md",
                "See the shared guidelines on AI usage in the org repo.",
            )],
            &Rules::bundled(),
        );
        assert_eq!(v.level, Level::Unknown);
        assert!(v.quote.unwrap().contains("AI usage"));
    }

    #[test]
    fn a_heading_gives_a_later_sentence_its_meaning() {
        // "closed" alone means nothing; under "Use of AI" it is a restriction.
        assert_eq!(
            level_of("## Use of AI\n\nIf it does not follow the policy it will be closed."),
            Level::Restrict
        );
        assert_eq!(
            level_of("## Releases\n\nIf it does not follow the policy it will be closed."),
            Level::Unknown
        );
    }

    #[test]
    fn a_sample_trailer_inside_a_code_fence_is_not_policy() {
        assert_eq!(
            level_of("```\nCo-Authored-By: Claude <x@y>\n```"),
            Level::Unknown
        );
    }

    #[test]
    fn unrelated_words_that_contain_ai_do_not_match() {
        assert_eq!(
            level_of("Maintain the main chain; explain the failure."),
            Level::Unknown
        );
    }

    #[test]
    fn policy_file_names_match_any_case_and_extension() {
        for name in [
            "CONTRIBUTING.md",
            "contributing.rst",
            "Contributing",
            "AI_POLICY.md",
            "AI-POLICY.md",
            "pull_request_template.md",
            "CODE_OF_CONDUCT.md",
            "code-of-conduct.md",
            "pull-request-template.md",
        ] {
            assert!(is_policy_file_name(name), "{name}");
        }
        for name in [
            "README.md",
            "contributing-guide-images",
            "LICENSE",
            "AGENTS.md",
        ] {
            assert!(!is_policy_file_name(name), "{name}");
        }
    }

    #[test]
    fn restrict_lists_each_rule_once_strongest_first() {
        let v = classify(
            &[file(
                "AI_POLICY.md",
                "Agents are strictly forbidden here.\n\nYou must understand the code.\n\nYou must understand the code.\n",
            )],
            &Rules::bundled(),
        );
        assert_eq!(v.level, Level::Restrict);
        let mut sorted = v.rules.clone();
        sorted.dedup();
        assert_eq!(sorted, v.rules, "no duplicates");
        assert_eq!(v.rules[0], "no autonomous agents");
    }
}

#[cfg(test)]
mod word_boundary_tests {
    use super::*;

    fn verdict(text: &str) -> Verdict {
        classify(
            &[PolicyFile {
                path: "CONTRIBUTING.md".into(),
                url: "https://github.com/o/r/blob/HEAD/CONTRIBUTING.md".into(),
                oid: "x".into(),
                text: text.into(),
            }],
            &Rules::bundled(),
        )
    }

    /// Found on a live run: "disclose" contains "close", so `close ... AI` matched inside it and
    /// a plain request to disclose AI use was read as a threat to close contributions.
    #[test]
    fn disclose_is_not_close() {
        let v = verdict("Please disclose your usage of AI in the pull request description.");
        assert_ne!(v.level, Level::Restrict, "{v:?}");
        assert_eq!(v.level, Level::Disclose, "{v:?}");
    }

    #[test]
    fn a_real_threat_to_close_still_restricts() {
        let v = verdict("Pull requests that use AI carelessly will be closed.");
        assert_eq!(v.level, Level::Restrict, "{v:?}");
        let v = verdict("We close PRs that contain unreviewed AI output.");
        assert_eq!(v.level, Level::Restrict, "{v:?}");
    }
}
