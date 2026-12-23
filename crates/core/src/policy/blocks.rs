//! Cut a contribution file into *blocks* that rules are matched against.
//!
//! A block is one heading, one list item or one paragraph, with markdown noise removed and
//! wrapped lines joined into a single line. Matching per block (not per line) is what lets a
//! rule see "AI-generated code ... will be closed" even when the file wraps it at 80 columns.
//! Each block remembers the nearest heading above it, because "If it does not follow the
//! policy it will be closed" only means something under a heading like "Use of AI".

use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The nearest heading above this block (empty before the first heading).
    pub heading: String,
    pub text: String,
    /// `true` when this block *is* a heading line rather than text under one.
    pub is_heading: bool,
}

fn link() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\[([^\]]*)\]\([^)]*\)|\[([^\]]*)\]\[[^\]]*\]").expect("valid"))
}

fn list_marker() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?").expect("valid"))
}

/// Remove markdown/HTML decoration but keep the words.
fn clean(line: &str) -> String {
    let no_comment = line.replace("<!--", " ").replace("-->", " ");
    let no_links = link().replace_all(&no_comment, "$1$2");
    no_links
        .replace("**", "")
        .replace('`', "")
        .replace("__", "")
        .trim()
        .to_string()
}

pub fn blocks(text: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut heading = String::new();
    let mut current = String::new();
    let mut in_fence = false;

    let flush = |current: &mut String, heading: &str, out: &mut Vec<Block>| {
        let text = current.trim();
        if !text.is_empty() {
            out.push(Block {
                heading: heading.to_string(),
                text: text.to_string(),
                is_heading: false,
            });
        }
        current.clear();
    };

    for raw in text.lines() {
        let trimmed = raw.trim();
        // Code fences hold examples (a sample commit trailer), not the project's own words.
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            flush(&mut current, &heading, &mut out);
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let line = clean(trimmed);
        if line.is_empty() {
            flush(&mut current, &heading, &mut out);
            continue;
        }
        if let Some(rest) = line.strip_prefix('#') {
            flush(&mut current, &heading, &mut out);
            heading = rest.trim_start_matches('#').trim().to_string();
            out.push(Block {
                heading: heading.clone(),
                text: heading.clone(),
                is_heading: true,
            });
            continue;
        }
        if let Some(m) = list_marker().find(&line) {
            flush(&mut current, &heading, &mut out);
            current.push_str(&line[m.end()..]);
            continue;
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(line.trim_start_matches('>').trim());
    }
    flush(&mut current, &heading, &mut out);
    out
}

/// The sentence of `text` that contains byte offset `at`, whitespace collapsed and cut to
/// `max` characters. This is what the report quotes, so a reader can check the verdict.
pub fn sentence_at(text: &str, at: usize, max: usize) -> String {
    let bytes = text.as_bytes();
    let is_end = |i: usize| {
        matches!(bytes[i], b'.' | b'!' | b'?')
            && bytes.get(i + 1).is_some_and(|b| b.is_ascii_whitespace())
    };
    let mut start = 0;
    for i in 0..at.min(bytes.len()) {
        if is_end(i) {
            start = i + 1;
        }
    }
    let mut end = text.len();
    for i in at.min(bytes.len())..bytes.len() {
        if is_end(i) {
            end = i + 1;
            break;
        }
    }
    let sentence = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if sentence.chars().count() <= max {
        sentence
    } else {
        let cut: String = sentence.chars().take(max).collect();
        format!("{}…", cut.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(blocks: &[Block]) -> Vec<&str> {
        blocks.iter().map(|b| b.text.as_str()).collect()
    }

    #[test]
    fn wrapped_lines_become_one_paragraph() {
        let b = blocks("We accept AI as long as\nit is digestible.\n\nSecond paragraph.");
        assert_eq!(
            texts(&b),
            [
                "We accept AI as long as it is digestible.",
                "Second paragraph."
            ]
        );
    }

    #[test]
    fn headings_are_blocks_and_label_what_follows() {
        let b = blocks("# Title\n\n## Use of AI\n\nIt will be closed.");
        assert_eq!(texts(&b), ["Title", "Use of AI", "It will be closed."]);
        assert_eq!(b[2].heading, "Use of AI");
    }

    #[test]
    fn only_heading_lines_are_marked_as_headings() {
        let b = blocks(
            "## AI usage

See the AI usage guide.",
        );
        assert_eq!(
            b.iter().map(|b| b.is_heading).collect::<Vec<_>>(),
            [true, false]
        );
    }

    #[test]
    fn each_list_item_is_its_own_block_and_checkboxes_are_dropped() {
        let b = blocks("- [ ] I did not use AI\n- [x] Tests added\n  and passing");
        assert_eq!(texts(&b), ["I did not use AI", "Tests added and passing"]);
    }

    #[test]
    fn markdown_links_keep_their_words_and_lose_their_urls() {
        let b = blocks("Read the [AI policy](https://example.com/ai) and **follow** `it`.");
        assert_eq!(texts(&b), ["Read the AI policy and follow it."]);
    }

    #[test]
    fn code_fences_are_skipped() {
        let b = blocks("Before.\n```\nCo-Authored-By: Claude\n```\nAfter.");
        assert_eq!(texts(&b), ["Before.", "After."]);
    }

    #[test]
    fn html_comment_markers_are_removed_but_their_words_are_kept() {
        let b = blocks("<!--\nIf you used AI, say so.\n-->");
        assert_eq!(texts(&b), ["If you used AI, say so."]);
    }

    #[test]
    fn the_quote_is_the_sentence_around_the_match() {
        let text = "First sentence. We reject LLM slop here. Last one.";
        let at = text.find("LLM").unwrap();
        assert_eq!(sentence_at(text, at, 300), "We reject LLM slop here.");
    }

    #[test]
    fn a_long_sentence_is_cut_with_an_ellipsis() {
        let text = format!("{} AI.", "word ".repeat(100));
        let q = sentence_at(&text, 0, 40);
        assert!(q.chars().count() <= 41 && q.ends_with('…'), "{q}");
    }
}
