//! How often does the classifier agree with a human? (PRD R5 / launch bar: >= 80% agreement
//! on 50 hand-labelled repos, UNKNOWN <= 30%.)
//!
//! Run `cargo test -p contrib-baton-core --test policy_accuracy -- --nocapture` to see the
//! numbers and every disagreement. CI runs exactly that, so accuracy is printed on every push.
//!
//! The corpus: `tests/policy_corpus/files/<owner>__<repo>/<path with __>` are the real files
//! of 50 repos, and `labels.toml` holds a human label for each. See the README there for
//! how the labels were made and what this number does NOT prove.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use contrib_baton_core::policy::{Level, PolicyFile, Rules, classify};
use serde::Deserialize;

#[derive(Deserialize)]
struct Labels {
    repo: Vec<Label>,
}

#[derive(Deserialize)]
struct Label {
    name: String,
    level: Level,
    #[allow(dead_code)]
    note: String,
}

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/policy_corpus")
}

fn run_corpus(rules: &Rules) -> Vec<Outcome> {
    run_set(&corpus(), rules)
}

fn load_files(set: &Path, repo: &str) -> Vec<PolicyFile> {
    let dir = set.join("files").join(repo.replace('/', "__"));
    let mut files: Vec<PolicyFile> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = name.replace("__", "/");
            PolicyFile {
                url: format!("https://github.com/{repo}/blob/HEAD/{path}"),
                oid: String::new(),
                text: fs::read_to_string(entry.path()).unwrap(),
                path,
            }
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

struct Outcome {
    repo: String,
    expected: Level,
    got: Level,
    quote: Option<String>,
}

fn run_set(set: &Path, rules: &Rules) -> Vec<Outcome> {
    let labels: Labels =
        toml::from_str(&fs::read_to_string(set.join("labels.toml")).unwrap()).unwrap();
    labels
        .repo
        .into_iter()
        .map(|l| {
            let verdict = classify(&load_files(set, &l.name), rules);
            Outcome {
                repo: l.name,
                expected: l.level,
                got: verdict.level,
                quote: verdict.quote,
            }
        })
        .collect()
}

#[test]
fn accuracy_on_the_50_repo_labelled_set() {
    let outcomes = run_corpus(&Rules::bundled());
    assert_eq!(outcomes.len(), 50, "the launch bar is a 50-repo set");

    let agree = outcomes.iter().filter(|o| o.expected == o.got).count();
    let unknown = outcomes.iter().filter(|o| o.got == Level::Unknown).count();
    let pct = |n: usize| 100.0 * n as f64 / outcomes.len() as f64;

    // Confusion matrix: expected (rows) vs got (columns).
    let levels = [
        Level::Ban,
        Level::Restrict,
        Level::Disclose,
        Level::Permit,
        Level::Unknown,
    ];
    let mut matrix: BTreeMap<(u8, u8), usize> = BTreeMap::new();
    for o in &outcomes {
        *matrix
            .entry((o.expected.report_rank(), o.got.report_rank()))
            .or_default() += 1;
    }
    println!(
        "\npolicy classifier vs hand labels ({} repos)",
        outcomes.len()
    );
    println!(
        "  agreement: {agree}/{} = {:.0}%   (launch bar: >= 80%)",
        outcomes.len(),
        pct(agree)
    );
    println!(
        "  UNKNOWN:   {unknown}/{} = {:.0}%   (launch bar: <= 30%)",
        outcomes.len(),
        pct(unknown)
    );
    println!(
        "\n  expected / got   {}",
        levels.map(|l| format!("{:>9}", l.as_str())).join("")
    );
    for e in levels {
        let row: Vec<String> = levels
            .iter()
            .map(|g| {
                format!(
                    "{:>9}",
                    matrix
                        .get(&(e.report_rank(), g.report_rank()))
                        .unwrap_or(&0)
                )
            })
            .collect();
        println!("  {:<15} {}", e.as_str(), row.join(""));
    }
    println!("\n  disagreements:");
    for o in outcomes.iter().filter(|o| o.expected != o.got) {
        println!(
            "    {:<32} expected {:<9} got {:<9} {}",
            o.repo,
            o.expected.as_str(),
            o.got.as_str(),
            o.quote
                .as_deref()
                .unwrap_or("-")
                .chars()
                .take(90)
                .collect::<String>()
        );
    }

    // The dangerous direction: calling a repo MORE permissive than the human did. Printed
    // separately because a false "safe" is what the HLD risk table worries about.
    let rank = |l: Level| match l {
        Level::Ban => 0,
        Level::Restrict => 1,
        Level::Disclose => 2,
        Level::Permit => 3,
        Level::Unknown => 4,
    };
    let too_lenient: Vec<&Outcome> = outcomes
        .iter()
        .filter(|o| {
            o.got != Level::Unknown
                && rank(o.got) > rank(o.expected)
                && o.expected != Level::Unknown
        })
        .collect();
    println!(
        "\n  more lenient than the human label: {}",
        too_lenient.len()
    );
    for o in &too_lenient {
        println!(
            "    {} (human: {}, tool: {})",
            o.repo,
            o.expected.as_str(),
            o.got.as_str()
        );
    }

    assert!(
        pct(agree) >= 80.0,
        "agreement {:.0}% is below the 80% launch bar",
        pct(agree)
    );
    assert!(
        pct(unknown) <= 30.0,
        "UNKNOWN {:.0}% is above the 30% launch bar",
        pct(unknown)
    );
}

#[test]
fn no_repo_with_a_human_ban_label_is_called_permit() {
    // The one error the HLD risk table calls out by name: a false "safe".
    for o in run_corpus(&Rules::bundled()) {
        if o.expected == Level::Ban {
            assert_ne!(
                o.got,
                Level::Permit,
                "{} is a ban but was called permit",
                o.repo
            );
        }
    }
}

#[test]
fn every_labelled_repo_has_its_files_on_disk_and_every_quote_is_real() {
    let rules = Rules::bundled();
    for l in toml::from_str::<Labels>(&fs::read_to_string(corpus().join("labels.toml")).unwrap())
        .unwrap()
        .repo
    {
        let files = load_files(&corpus(), &l.name);
        assert!(!files.is_empty(), "{} has no files", l.name);
        let verdict = classify(&files, &rules);
        if let Some(quote) = verdict.quote {
            // A quote is the matching sentence with whitespace collapsed; check its words appear
            // in the source file in order, ignoring markdown punctuation.
            let words = |s: &str| -> Vec<String> {
                s.split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(str::to_lowercase)
                    .collect()
            };
            let src = files
                .iter()
                .find(|f| Some(&f.path) == verdict.source_path.as_ref())
                .unwrap();
            let haystack = words(&src.text).join(" ");
            let needle = words(quote.trim_end_matches('…')).join(" ");
            assert!(
                haystack.contains(&needle),
                "{}: quote not found in {}: {quote}",
                l.name,
                src.path
            );
        }
    }
}

#[test]
fn holdout_set_the_rules_never_saw() {
    // 14 repos fetched and labelled after the rules were frozen. This is the honest number:
    // the 50-repo set above was used to tune the rules, so it flatters them.
    let outcomes = run_set(&corpus().join("holdout"), &Rules::bundled());
    let agree = outcomes.iter().filter(|o| o.expected == o.got).count();
    println!(
        "
HOLD-OUT (rules never tuned on these): {agree}/{} = {:.0}% agreement",
        outcomes.len(),
        100.0 * agree as f64 / outcomes.len() as f64
    );
    for o in outcomes.iter().filter(|o| o.expected != o.got) {
        println!(
            "    {:<28} expected {:<9} got {:<9} {}",
            o.repo,
            o.expected.as_str(),
            o.got.as_str(),
            o.quote
                .as_deref()
                .unwrap_or("-")
                .chars()
                .take(80)
                .collect::<String>()
        );
    }
    // A floor, not a target: 14 repos is too few for a precise number (one miss = 7 points).
    // Measured once, when the set was made: 12/14 = 86%. 70% catches a broken rule without
    // pretending the sample is bigger than it is.
    assert!(
        100.0 * agree as f64 / outcomes.len() as f64 >= 70.0,
        "hold-out agreement fell below the 70% floor"
    );
}
