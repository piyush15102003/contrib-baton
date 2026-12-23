//! Performance sanity: the rules are regexes run over text written by strangers, so the worst
//! case matters more than the average. These limits are generous (debug build, slow CI box);
//! they exist to catch a rule that goes quadratic or a block splitter that does, not to
//! benchmark.

use std::time::{Duration, Instant};

use contrib_baton_core::policy::{PolicyFile, Rules, classify};

fn file(path: &str, text: String) -> PolicyFile {
    PolicyFile {
        path: path.into(),
        url: format!("https://github.com/o/r/blob/HEAD/{path}"),
        oid: "x".into(),
        text,
    }
}

fn timed(label: &str, limit: Duration, text: String) {
    let rules = Rules::bundled();
    let started = Instant::now();
    let verdict = classify(&[file("CONTRIBUTING.md", text)], &rules);
    let took = started.elapsed();
    println!("{label}: {took:?} -> {}", verdict.level.as_str());
    assert!(took < limit, "{label} took {took:?} (limit {limit:?})");
}

#[test]
fn a_maximum_size_file_of_ordinary_prose_classifies_quickly() {
    let para = "Thank you for contributing. Please open an issue first and run the tests. \
                We use AI tools sometimes, and agents may help review.\n\n";
    timed(
        "64 KB prose",
        Duration::from_secs(3),
        para.repeat(65_536 / para.len() + 1),
    );
}

#[test]
fn one_enormous_line_with_no_sentence_ends_does_not_blow_up() {
    // Rules use bounded gaps like `[^.]{0,80}`; with no full stop anywhere those are the
    // worst case for backtracking engines. The regex crate is linear, and this keeps it so.
    timed(
        "64 KB single line",
        Duration::from_secs(3),
        "AI ".repeat(21_845),
    );
}

#[test]
fn many_tiny_list_items_classify_quickly() {
    timed(
        "5000 list items",
        Duration::from_secs(3),
        "- do not use AI agents here\n".repeat(2_400),
    );
}

#[test]
fn deeply_nested_markdown_noise_is_cheap() {
    timed(
        "markup soup",
        Duration::from_secs(3),
        "> * [**_`x`_**](http://a) <b>AI</b> <!-- c -->\n".repeat(1_400),
    );
}

#[test]
fn sixty_four_files_in_a_row_stay_well_under_a_second_each_on_average() {
    let rules = Rules::bundled();
    let text = "Contributions written by an LLM are not accepted.\n\nBe kind.\n".repeat(200);
    let started = Instant::now();
    for _ in 0..64 {
        classify(&[file("CONTRIBUTING.md", text.clone())], &rules);
    }
    let took = started.elapsed();
    println!("64 files: {took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
}
