//! The read-only guarantee and the "no LLM" rule, enforced by tests so they cannot rot
//! (HLD §2 non-goals, §6; LLD §7.2, §10; PRD R8).
//!
//! These scan source files rather than run code, because the promise is about what the
//! program is *able* to do, not just what one test happened to exercise.

use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Every `.rs` file under `crates/*/src`.
fn all_source_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for krate in fs::read_dir(workspace_root().join("crates")).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    assert!(
        !files.is_empty(),
        "found no source files, the scan is broken"
    );
    files
}

#[test]
fn every_graphql_document_is_a_query() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("graphql");
    let mut checked = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "graphql") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let code: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let first = code
            .first()
            .unwrap_or_else(|| panic!("{} is empty", path.display()));
        assert!(
            first.starts_with("query "),
            "{} must start with `query`, found: {first}",
            path.display()
        );
        let joined = code.join(" ");
        assert!(
            !joined.contains("mutation"),
            "{} mentions a mutation",
            path.display()
        );
        assert!(
            !joined.contains("subscription"),
            "{} mentions a subscription",
            path.display()
        );
        checked += 1;
    }
    assert!(checked >= 1, "no .graphql documents found");
}

#[test]
fn exactly_one_http_post_exists_and_it_is_in_the_client() {
    let mut posts = Vec::new();
    for file in all_source_files() {
        let text = fs::read_to_string(&file).unwrap();
        for forbidden in [
            ".put(",
            ".patch(",
            ".delete(",
            ".request(",
            "reqwest::blocking",
        ] {
            assert!(
                !text.contains(forbidden),
                "{} contains `{forbidden}`: this tool never writes to GitHub",
                file.display()
            );
        }
        for _ in text.matches(".post(") {
            posts.push(file.clone());
        }
    }
    assert_eq!(
        posts.len(),
        1,
        "expected exactly one `.post(` call site, found {posts:?}"
    );
    let only = posts[0].to_string_lossy().replace('\\', "/");
    assert!(
        only.ends_with("crates/core/src/github/client.rs"),
        "the single POST must live in github/client.rs, found it in {only}"
    );
}

#[test]
fn reqwest_is_only_used_inside_the_github_module() {
    for file in all_source_files() {
        let path = file.to_string_lossy().replace('\\', "/");
        if path.contains("crates/core/src/github/") {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            !text.contains("reqwest::"),
            "{path} uses reqwest directly; all network code belongs in github/"
        );
    }
}

/// S-06 / HLD non-goal: no AI in the core. If a dependency like this ever appears, this
/// test fails and the PR has to justify it. (Review finding F9.)
#[test]
fn no_llm_sdk_crate_is_in_the_dependency_tree() {
    let lock = fs::read_to_string(workspace_root().join("Cargo.lock")).unwrap();
    let banned = [
        "async-openai",
        "openai",
        "openai_dive",
        "anthropic",
        "anthropic-sdk",
        "misanthropy",
        "ollama-rs",
        "genai",
        "rig-core",
        "langchain-rust",
        "llm",
        "llm-chain",
        "kalosm",
    ];
    for line in lock.lines() {
        if let Some(name) = line
            .strip_prefix("name = \"")
            .and_then(|r| r.strip_suffix('"'))
        {
            assert!(
                !banned.contains(&name),
                "Cargo.lock contains `{name}`: contrib-baton's core must not depend on an LLM SDK"
            );
        }
    }
}

/// S-41 / review finding F10: nothing from GitHub may bypass HTML escaping. askama escapes
/// by default; the only ways around it are the `safe` filter and turning autoescape off.
#[test]
fn templates_never_switch_off_html_escaping() {
    let dir = workspace_root().join("crates/cli/templates");
    let mut checked = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        // Strip all whitespace so `| safe`, `|safe` and `|  safe` are all caught.
        let squashed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        for forbidden in [
            "|safe",
            "|escape(none",
            "autoescapenone",
            "autoescape=\"none\"",
            "|e(none",
        ] {
            assert!(
                !squashed.contains(forbidden),
                "{} contains `{forbidden}`: report data must always be escaped",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(checked >= 1, "no templates found, the scan is broken");
}

/// Policy fetches build their GraphQL text at run time (`github/dynamic.rs`), so the
/// `.graphql`-file check above cannot see them. These two checks stand in for it:
/// the builders only ever produce plain queries, and the one function that sends them
/// refuses anything else before it reaches the network.
#[test]
fn runtime_built_queries_are_plain_queries() {
    use contrib_baton_core::github::dynamic::{
        BlobRequest, blobs_request, check_read_only, stats_request, trees_request,
    };
    let (q, _) = stats_request(&["a/b"]);
    check_read_only(&q).unwrap();
    let (q, _) = trees_request(&["a/b", "c/d"]);
    check_read_only(&q).unwrap();
    let (q, _) = blobs_request(&[BlobRequest {
        repo: "a/b".into(),
        oid: "abc".into(),
    }]);
    check_read_only(&q).unwrap();
}

#[test]
fn the_dynamic_send_path_checks_read_only_before_sending() {
    let client =
        fs::read_to_string(workspace_root().join("crates/core/src/github/client.rs")).unwrap();
    let start = client
        .find("async fn post_dynamic")
        .expect("post_dynamic exists");
    let body = &client[start..];
    let check = body
        .find("check_read_only(&query)")
        .expect("post_dynamic must call the guard");
    let send = body.find("self.execute(").expect("post_dynamic must send");
    assert!(
        check < send,
        "the read-only check must come before the send"
    );
}
