//! The Repo policies stage end to end through `run()`, against a stateful fake GitHub:
//! file listings and contents live in a map the tests can change between runs, and every
//! request is counted. This is what proves the blob-OID cache (no re-fetch when nothing
//! changed) and the failure fallbacks.

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, TimeZone, Utc};
use common::*;
use contrib_baton_core::github::Token;
use contrib_baton_core::policy::{Level, Rules};
use contrib_baton_core::report_model::{SectionKind, SectionStatus};
use contrib_baton_core::{RunConfig, run};
use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{body_string_contains, method};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// `repo -> [(path, oid, text)]`
type Files = HashMap<String, Vec<(String, String, String)>>;

#[derive(Clone, Default)]
struct Fake {
    files: Arc<Mutex<Files>>,
    tree_calls: Arc<AtomicUsize>,
    blob_calls: Arc<AtomicUsize>,
    /// Texts requested, in order, so tests can see exactly which blobs were fetched.
    fetched_oids: Arc<Mutex<Vec<String>>>,
    fail_blobs: Arc<AtomicUsize>, // 1 = answer blob requests with HTTP 500
    fail_trees: Arc<AtomicUsize>, // 1 = answer tree requests with a rate limit
}

fn vars(req: &Request) -> (String, serde_json::Map<String, Value>) {
    let body: Value = serde_json::from_slice(&req.body).unwrap();
    (
        body["query"].as_str().unwrap().to_string(),
        body["variables"].as_object().unwrap().clone(),
    )
}

struct Trees(Fake);
struct Blobs(Fake);

impl Respond for Trees {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        self.0.tree_calls.fetch_add(1, Ordering::SeqCst);
        if self.0.fail_trees.load(Ordering::SeqCst) == 1 {
            return ResponseTemplate::new(403)
                .insert_header("x-ratelimit-remaining", "0")
                .insert_header("x-ratelimit-reset", "1798110000");
        }
        let (query, v) = vars(req);
        assert!(query.starts_with("query PolicyTrees"), "{query}");
        let files = self.0.files.lock().unwrap();
        let mut data = serde_json::Map::new();
        data.insert(
            "rateLimit".into(),
            json!({"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"}),
        );
        let mut i = 0;
        while let Some(owner) = v.get(&format!("o{i}")) {
            let repo = format!(
                "{}/{}",
                owner.as_str().unwrap(),
                v[&format!("n{i}")].as_str().unwrap()
            );
            let node = match files.get(&repo) {
                None => Value::Null,
                Some(list) => {
                    let entries = |dir: &str| -> Value {
                        let es: Vec<Value> = list
                            .iter()
                            .filter(|(p, _, _)| match p.rsplit_once('/') {
                                Some((d, _)) => d == dir,
                                None => dir.is_empty(),
                            })
                            .map(|(p, oid, text)| {
                                let name = p.rsplit('/').next().unwrap();
                                json!({"name": name, "type": "blob", "oid": oid, "size": text.len()})
                            })
                            .collect();
                        json!({"entries": es})
                    };
                    json!({"root": entries(""), "gh": entries(".github"), "docs": entries("docs")})
                }
            };
            data.insert(format!("r{i}"), node);
            i += 1;
        }
        ResponseTemplate::new(200).set_body_json(json!({"data": data}))
    }
}

impl Respond for Blobs {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        self.0.blob_calls.fetch_add(1, Ordering::SeqCst);
        if self.0.fail_blobs.load(Ordering::SeqCst) == 1 {
            return ResponseTemplate::new(500);
        }
        let (_, v) = vars(req);
        let files = self.0.files.lock().unwrap();
        let mut data = serde_json::Map::new();
        data.insert(
            "rateLimit".into(),
            json!({"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"}),
        );
        let mut i = 0;
        while let Some(oid) = v.get(&format!("i{i}")) {
            let oid = oid.as_str().unwrap();
            self.0.fetched_oids.lock().unwrap().push(oid.to_string());
            let text = files
                .values()
                .flatten()
                .find(|(_, o, _)| o == oid)
                .map(|(_, _, t)| t.clone());
            data.insert(format!("b{i}"), json!({"object": {"text": text}}));
            i += 1;
        }
        ResponseTemplate::new(200).set_body_json(json!({"data": data}))
    }
}

async fn setup(prs: Vec<Value>, files: Files) -> (MockServer, Fake) {
    let server = MockServer::start().await;
    let fake = Fake::default();
    *fake.files.lock().unwrap() = files;
    let post = || Mock::given(method("POST"));
    post()
        .and(body_string_contains("query Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(viewer_body("octocat")))
        .mount(&server)
        .await;
    let total = prs.len() as u32;
    post()
        .and(body_string_contains("query SearchOpenPrs"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(search_page(prs, None, total, 28, 4971)),
        )
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query PolicyTrees"))
        .respond_with(Trees(fake.clone()))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query PolicyBlobs"))
        .respond_with(Blobs(fake.clone()))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query StackInputs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "rateLimit": {"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"},
            "search": {"nodes": [
                {"__typename": "PullRequest", "repository": {"nameWithOwner": "x/y",
                    "primaryLanguage": {"name": "Rust"},
                    "repositoryTopics": {"nodes": [{"topic": {"name": "database"}}]}}},
                {"__typename": "PullRequest", "repository": {"nameWithOwner": "x/z",
                    "primaryLanguage": {"name": "Rust"}, "repositoryTopics": {"nodes": []}}},
                {"__typename": "PullRequest", "repository": {"nameWithOwner": "x/w",
                    "primaryLanguage": null, "repositoryTopics": {"nodes": []}}}
            ]},
            "user": {"repositories": {"nodes": [
                {"primaryLanguage": {"name": "Java"}}, {"primaryLanguage": null}]}}
        }})))
        .mount(&server)
        .await;
    (server, fake)
}

fn files_of(repo: &str, list: &[(&str, &str, &str)]) -> Files {
    HashMap::from([(
        repo.to_string(),
        list.iter()
            .map(|(p, o, t)| (p.to_string(), o.to_string(), t.to_string()))
            .collect(),
    )])
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0).unwrap()
}

fn cfg(server: &MockServer, db: &Path, at: DateTime<Utc>) -> RunConfig {
    RunConfig {
        token: Token::new("ghp_policy_test"),
        login: Some("octocat".into()),
        db_path: db.to_path_buf(),
        endpoint: Url::parse(&format!("{}/graphql", server.uri())).unwrap(),
        now: at,
        watch: Vec::new(),
        stack_override: Default::default(),
        rules: Rules::bundled(),
        issues: contrib_baton_core::issues_stage::IssueConfig {
            enabled: false,
            ..Default::default()
        },
    }
}

const BAN: &str =
    "# Contributing\n\nExternal contributors are not allowed to drive agents in pull requests.\n";

fn one_pr() -> Vec<Value> {
    vec![pr_node("acme/widgets", 1)]
}

#[tokio::test]
async fn a_first_run_lists_fetches_and_classifies_with_a_quoted_source() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), now()))
        .await
        .unwrap();

    assert_eq!(report.policies.len(), 1);
    let row = &report.policies[0];
    assert_eq!(row.repo, "acme/widgets");
    assert_eq!(row.verdict.level, Level::Ban);
    assert_eq!(
        row.verdict.quote.as_deref(),
        Some("External contributors are not allowed to drive agents in pull requests.")
    );
    assert_eq!(
        row.verdict.source_url.as_deref(),
        Some("https://github.com/acme/widgets/blob/HEAD/CONTRIBUTING.md")
    );
    assert_eq!(
        report.status_of(SectionKind::RepoPolicies),
        Some(&SectionStatus::Complete)
    );
    assert_eq!(
        (
            fake.tree_calls.load(Ordering::SeqCst),
            fake.blob_calls.load(Ordering::SeqCst)
        ),
        (1, 1)
    );
    // search 28 + trees 1 + blobs 1 + stack 1 (the login is configured, so no viewer call)
    assert_eq!(report.graphql_cost, 31);
}

#[tokio::test]
async fn a_second_run_with_nothing_changed_fetches_no_file_text_at_all() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let db = tempfile::tempdir().unwrap();
    let db = db.path().join("c.db");

    run(cfg(&server, &db, now())).await.unwrap();
    let second = run(cfg(&server, &db, now() + Duration::hours(24)))
        .await
        .unwrap();

    assert_eq!(
        fake.blob_calls.load(Ordering::SeqCst),
        1,
        "only the first run fetched text"
    );
    assert_eq!(
        fake.tree_calls.load(Ordering::SeqCst),
        2,
        "the listing is checked every run"
    );
    assert_eq!(
        second.policies[0].verdict.level,
        Level::Ban,
        "served from the cache"
    );
    assert!(second.is_complete());
}

#[tokio::test]
async fn a_changed_blob_id_is_fetched_and_reclassified() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let db = tempfile::tempdir().unwrap();
    let db = db.path().join("c.db");
    run(cfg(&server, &db, now())).await.unwrap();

    *fake.files.lock().unwrap() = files_of(
        "acme/widgets",
        &[(
            "CONTRIBUTING.md",
            "oid2",
            "# Contributing\n\nYou can use AI for this project. We welcome it.\n",
        )],
    );
    let second = run(cfg(&server, &db, now() + Duration::hours(24)))
        .await
        .unwrap();

    assert_eq!(fake.blob_calls.load(Ordering::SeqCst), 2);
    assert_eq!(*fake.fetched_oids.lock().unwrap(), ["oid1", "oid2"]);
    assert_eq!(second.policies[0].verdict.level, Level::Permit);
}

#[tokio::test]
async fn a_changed_rule_reclassifies_even_when_no_file_changed() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let db = tempfile::tempdir().unwrap();
    let db = db.path().join("c.db");
    run(cfg(&server, &db, now())).await.unwrap();

    // The user disables the ban rules in their local rules.toml.
    let local = r#"disable = ["ban-not-allowed-to-use", "ban-not-accepted", "ban-attest-no-ai", "ban-no-ai-contributions"]"#;
    let mut config = cfg(&server, &db, now() + Duration::hours(24));
    config.rules = Rules::load(Some(("rules.toml", local))).unwrap();
    let second = run(config).await.unwrap();

    assert_eq!(
        fake.blob_calls.load(Ordering::SeqCst),
        2,
        "the verdict was recomputed"
    );
    assert_ne!(
        second.policies[0].verdict.level,
        Level::Ban,
        "the new rules took effect"
    );
}

#[tokio::test]
async fn a_verdict_older_than_seven_days_is_refreshed_even_if_nothing_changed() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let db = tempfile::tempdir().unwrap();
    let db = db.path().join("c.db");
    run(cfg(&server, &db, now())).await.unwrap();

    run(cfg(&server, &db, now() + Duration::days(6)))
        .await
        .unwrap();
    assert_eq!(
        fake.blob_calls.load(Ordering::SeqCst),
        1,
        "6 days: still fresh"
    );

    run(cfg(&server, &db, now() + Duration::days(8)))
        .await
        .unwrap();
    assert_eq!(
        fake.blob_calls.load(Ordering::SeqCst),
        2,
        "8 days: refreshed"
    );
}

#[tokio::test]
async fn a_failed_file_fetch_keeps_the_old_verdict_marked_stale_and_the_section_incomplete() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let db = tempfile::tempdir().unwrap();
    let db = db.path().join("c.db");
    run(cfg(&server, &db, now())).await.unwrap();

    *fake.files.lock().unwrap() = files_of(
        "acme/widgets",
        &[("CONTRIBUTING.md", "oid2", "AI is welcome.")],
    );
    fake.fail_blobs.store(1, Ordering::SeqCst);
    let second = run(cfg(&server, &db, now() + Duration::hours(24)))
        .await
        .unwrap();

    let row = &second.policies[0];
    assert_eq!(row.verdict.level, Level::Ban, "the old verdict is kept");
    assert!(row.stale);
    assert!(matches!(
        second.status_of(SectionKind::RepoPolicies),
        Some(SectionStatus::Incomplete { .. })
    ));
    assert!(!second.is_complete());
}

#[tokio::test]
async fn a_failed_fetch_with_no_cache_shows_the_repo_as_unverified_not_as_safe() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    fake.fail_blobs.store(1, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), now()))
        .await
        .unwrap();

    let row = &report.policies[0];
    assert_eq!(row.verdict.level, Level::Unknown);
    assert!(row.error.is_some(), "{row:?}");
    assert!(!report.is_complete());
}

#[tokio::test]
async fn a_rate_limit_on_the_listing_falls_back_to_the_cache_and_says_so() {
    let (server, fake) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let db = tempfile::tempdir().unwrap();
    let db = db.path().join("c.db");
    run(cfg(&server, &db, now())).await.unwrap();

    fake.fail_trees.store(1, Ordering::SeqCst);
    let second = run(cfg(&server, &db, now() + Duration::hours(24)))
        .await
        .unwrap();

    assert_eq!(second.policies[0].verdict.level, Level::Ban);
    assert!(second.policies[0].stale);
    match second.status_of(SectionKind::RepoPolicies) {
        Some(SectionStatus::Incomplete { reason, .. }) => assert_eq!(reason, "rate limited"),
        other => panic!("{other:?}"),
    }
    // The PR sections were fetched before the limit and are unaffected.
    assert_eq!(
        second.status_of(SectionKind::YourTurn),
        Some(&SectionStatus::Complete)
    );
}

#[tokio::test]
async fn a_repo_github_cannot_find_is_listed_as_unverified() {
    let (server, _fake) = setup(one_pr(), HashMap::new()).await; // acme/widgets unknown to the fake
    let dir = tempfile::tempdir().unwrap();
    let report = run(cfg(&server, &dir.path().join("c.db"), now()))
        .await
        .unwrap();
    let row = &report.policies[0];
    assert!(
        row.error.as_deref().unwrap().contains("could not find"),
        "{row:?}"
    );
}

#[tokio::test]
async fn a_repo_with_no_contribution_files_is_unknown_and_says_what_it_looked_for() {
    let (server, _) = setup(
        one_pr(),
        files_of("acme/widgets", &[("README.md", "r1", "# hi")]),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let report = run(cfg(&server, &dir.path().join("c.db"), now()))
        .await
        .unwrap();
    let row = &report.policies[0];
    assert_eq!(row.verdict.level, Level::Unknown);
    assert!(row.error.is_none());
    assert!(row.verdict.files.is_empty());
    assert!(
        report.is_complete(),
        "no files is a real answer, not a failure"
    );
}

#[tokio::test]
async fn watched_repos_are_the_open_pr_repos_plus_the_watch_list_without_duplicates() {
    let mut files = files_of("acme/widgets", &[("CONTRIBUTING.md", "o1", BAN)]);
    files.extend(files_of(
        "other/thing",
        &[(".github/CONTRIBUTING.md", "o2", "AI use is welcome.")],
    ));
    let (server, fake) = setup(one_pr(), files).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = cfg(&server, &dir.path().join("c.db"), now());
    config.watch = vec![
        "other/thing".into(),
        "acme/widgets".into(),
        "not a repo".into(),
    ];

    let report = run(config).await.unwrap();

    let repos: Vec<&str> = report.policies.iter().map(|p| p.repo.as_str()).collect();
    assert_eq!(
        repos,
        ["acme/widgets", "other/thing"],
        "ban sorts before permit"
    );
    assert_eq!(
        fake.tree_calls.load(Ordering::SeqCst),
        1,
        "both repos in one aliased request"
    );
    assert_eq!(
        report.policies[1].verdict.source_path.as_deref(),
        Some(".github/CONTRIBUTING.md")
    );
}

#[tokio::test]
async fn twenty_five_repos_need_two_listing_requests_not_twenty_five() {
    let mut files = Files::new();
    for i in 0..25 {
        files.extend(files_of(
            &format!("o/r{i}"),
            &[("CONTRIBUTING.md", &format!("oid{i}"), "Be nice.")],
        ));
    }
    let (server, fake) = setup(vec![], files).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = cfg(&server, &dir.path().join("c.db"), now());
    config.watch = (0..25).map(|i| format!("o/r{i}")).collect();

    let report = run(config).await.unwrap();

    assert_eq!(report.policies.len(), 25);
    assert_eq!(fake.tree_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        fake.blob_calls.load(Ordering::SeqCst),
        2,
        "25 files, 20 per request"
    );
}

#[tokio::test]
async fn the_stack_is_inferred_from_merged_prs_and_owned_repos() {
    let (server, _) = setup(vec![], HashMap::new()).await;
    let dir = tempfile::tempdir().unwrap();
    let report = run(cfg(&server, &dir.path().join("c.db"), now()))
        .await
        .unwrap();
    let stack = report.stack.expect("a stack");
    // Rust: 2 merged PRs x3 = 6; Java: 1 owned repo = 1.
    let langs: Vec<(&str, u32)> = stack
        .languages
        .iter()
        .map(|w| (w.name.as_str(), (w.share * 7.0).round() as u32))
        .collect();
    assert_eq!(langs, [("Rust", 6), ("Java", 1)]);
    assert_eq!(stack.areas[0].name, "database");
}

#[tokio::test]
async fn a_config_override_replaces_the_inferred_stack_and_skips_the_request_when_complete() {
    let (server, _) = setup(vec![], HashMap::new()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = cfg(&server, &dir.path().join("c.db"), now());
    config.stack_override = contrib_baton_core::stack::StackOverride {
        languages: Some(vec!["Go".into()]),
        areas: Some(vec!["fintech".into()]),
    };
    let report = run(config).await.unwrap();
    assert_eq!(report.stack.as_ref().unwrap().languages[0].name, "Go");
    let asked = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .any(|r| String::from_utf8_lossy(&r.body).contains("query StackInputs"));
    assert!(!asked, "nothing left to infer, so no StackInputs request");
}

#[tokio::test]
async fn a_failing_stack_request_is_a_warning_not_an_incomplete_report() {
    let (server, _) = setup(vec![], HashMap::new()).await;
    // Replace the stack answer with a server error.
    server.reset().await;
    let post = || Mock::given(method("POST"));
    post()
        .and(body_string_contains("query Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(viewer_body("octocat")))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query SearchOpenPrs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(search_page(
            vec![],
            None,
            0,
            28,
            4900,
        )))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query StackInputs"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), now()))
        .await
        .unwrap();

    assert!(report.stack.is_none());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("could not work out your stack")),
        "{:?}",
        report.warnings
    );
    assert!(
        report.is_complete(),
        "a missing stack never blocks the report"
    );
}

#[tokio::test]
async fn repo_names_travel_as_variables_never_inside_the_query_text() {
    let (server, _) = setup(
        one_pr(),
        files_of("acme/widgets", &[("CONTRIBUTING.md", "oid1", BAN)]),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    run(cfg(&server, &dir.path().join("c.db"), now()))
        .await
        .unwrap();
    for req in server.received_requests().await.unwrap() {
        let text = String::from_utf8_lossy(&req.body);
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let query = body["query"].as_str().unwrap();
        if query.contains("PolicyTrees") || query.contains("PolicyBlobs") {
            assert!(
                !query.contains("acme") && !query.contains("widgets") && !query.contains("oid1"),
                "{query}"
            );
            assert!(text.contains("acme"), "the values are in the variables");
            assert!(
                !text.contains("ghp_policy_test"),
                "the token is never in a body"
            );
        }
    }
}
