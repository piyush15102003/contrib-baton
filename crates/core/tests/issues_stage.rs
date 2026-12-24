//! The Claim now stage end to end through `run()` (LLD issue-finder §8), against a fake GitHub
//! that counts requests. Proves the exclusion filters on GitHub-shaped data, BAN hiding, that
//! every recommendation carries a policy level, the stats cache, and partial results.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, TimeZone, Utc};
use common::*;
use contrib_baton_core::github::Token;
use contrib_baton_core::issues_stage::IssueConfig;
use contrib_baton_core::policy::{Level, Rules};
use contrib_baton_core::report_model::{ReportModel, SectionKind, SectionStatus};
use contrib_baton_core::{RunConfig, run};
use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{body_string_contains, method};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0).unwrap()
}

const RATE: &str = r#"{"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"}"#;

fn rate() -> Value {
    serde_json::from_str(RATE).unwrap()
}

fn issue(repo: &str, number: u32) -> Value {
    json!({
        "__typename": "Issue", "number": number, "title": format!("Issue {number}"),
        "url": format!("https://github.com/{repo}/issues/{number}"),
        "createdAt": "2026-12-09T00:00:00Z", "locked": false, "authorAssociation": "NONE",
        "author": author("reporter"),
        "repository": {"nameWithOwner": repo, "pushedAt": "2026-12-09T12:00:00Z",
            "isArchived": false, "stargazerCount": 100, "primaryLanguage": {"name": "Rust"},
            "licenseInfo": {"spdxId": "MIT"}},
        "assignees": {"totalCount": 0},
        "labels": {"nodes": [{"name": "good first issue"}]},
        "comments": {"nodes": []},
        "closedByPullRequestsReferences": {"nodes": []},
        "timelineItems": {"nodes": []}
    })
}

fn pr_event(kind: &str, state: &str) -> Value {
    let field = if kind == "CrossReferencedEvent" {
        "source"
    } else {
        "subject"
    };
    json!({"__typename": kind, field: {"__typename": "PullRequest", "state": state}})
}

/// From the merged-repo search: one free, one of each exclusion, one in a BAN repo.
fn merged_results() -> Vec<Value> {
    let free = issue("acme/lib", 1);
    let mut assigned = issue("acme/lib", 2);
    assigned["assignees"]["totalCount"] = json!(1);
    let mut cross = issue("acme/lib", 3);
    cross["timelineItems"]["nodes"] = json!([pr_event("CrossReferencedEvent", "OPEN")]);
    let mut claimed = issue("acme/lib", 4);
    claimed["comments"]["nodes"] = json!([{"author": author("speedy"),
        "authorAssociation": "NONE", "createdAt": "2026-12-09T06:00:00Z",
        "body": "Hi, can I work on this?"}]);
    let mut connected = issue("acme/other", 5);
    connected["timelineItems"]["nodes"] = json!([pr_event("ConnectedEvent", "OPEN")]);
    let mut sidebar = issue("acme/other", 6);
    sidebar["closedByPullRequestsReferences"]["nodes"] = json!([{"state": "OPEN"}]);
    let mut closed_ref = issue("acme/other", 7);
    closed_ref["timelineItems"]["nodes"] = json!([pr_event("CrossReferencedEvent", "CLOSED")]);
    let banned = issue("banned/repo", 8);
    vec![
        free, assigned, cross, claimed, connected, sidebar, closed_ref, banned,
    ]
}

/// From the label search: a duplicate of acme/lib#1 and one new issue.
fn label_results() -> Vec<Value> {
    let mut tiny = issue("tiny/repo", 10);
    tiny["repository"]["stargazerCount"] = json!(2);
    let mut unlicensed = issue("nolicence/repo", 11);
    unlicensed["repository"]["licenseInfo"] = json!(null);
    let mut by_bot = issue("botty/repo", 12);
    by_bot["author"] = json!({"__typename": "Bot", "login": "autofixer[bot]"});
    vec![
        issue("acme/lib", 1),
        issue("fresh/repo", 9),
        tiny,
        unlicensed,
        by_bot,
    ]
}

#[derive(Clone, Default)]
struct Counts {
    searches: Arc<AtomicUsize>,
    stats: Arc<AtomicUsize>,
    /// 1 = answer label searches with a rate limit.
    fail_label: Arc<AtomicUsize>,
}

struct Searches(Counts);
impl Respond for Searches {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        self.0.searches.fetch_add(1, Ordering::SeqCst);
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let q = body["variables"]["q"].as_str().unwrap().to_string();
        let nodes = if q.contains("language:") {
            if self.0.fail_label.load(Ordering::SeqCst) == 1 {
                return ResponseTemplate::new(403)
                    .insert_header("x-ratelimit-remaining", "0")
                    .insert_header("x-ratelimit-reset", "1798110000");
            }
            label_results()
        } else {
            assert!(q.contains("repo:acme/lib"), "{q}");
            merged_results()
        };
        ResponseTemplate::new(200).set_body_json(json!({"data": {"rateLimit": rate(),
            "search": {"issueCount": nodes.len(), "nodes": nodes}}}))
    }
}

struct Stats(Counts);
impl Respond for Stats {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        self.0.stats.fetch_add(1, Ordering::SeqCst);
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let v = body["variables"].as_object().unwrap();
        let mut data = serde_json::Map::new();
        data.insert("rateLimit".into(), rate());
        let pr = |merged: Option<&str>, assoc: &str| {
            json!({"createdAt": "2026-12-01T00:00:00Z", "mergedAt": merged,
                "authorAssociation": assoc, "author": author("someone")})
        };
        let mut i = 0;
        while v.contains_key(&format!("o{i}")) {
            data.insert(
                format!("r{i}"),
                json!({"pushedAt": "2026-12-09T12:00:00Z", "pullRequests": {"nodes": [
                    pr(Some("2026-12-02T00:00:00Z"), "CONTRIBUTOR"),
                    pr(Some("2026-12-03T00:00:00Z"), "CONTRIBUTOR"),
                    pr(Some("2026-12-04T00:00:00Z"), "FIRST_TIME_CONTRIBUTOR"),
                    pr(Some("2026-12-02T12:00:00Z"), "MEMBER"),
                    pr(None, "FIRST_TIME_CONTRIBUTOR"),
                ]}}),
            );
            i += 1;
        }
        ResponseTemplate::new(200).set_body_json(json!({"data": data}))
    }
}

/// Policy listings: banned/repo has a CONTRIBUTING.md that bans AI; everything else is silent.
struct Trees;
impl Respond for Trees {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let v = body["variables"].as_object().unwrap();
        let mut data = serde_json::Map::new();
        data.insert("rateLimit".into(), rate());
        let mut i = 0;
        while let Some(owner) = v.get(&format!("o{i}")) {
            let entries = if owner == "banned" {
                json!([{"name": "CONTRIBUTING.md", "type": "blob", "oid": "ban1", "size": 80}])
            } else {
                json!([])
            };
            data.insert(
                format!("r{i}"),
                json!({"root": {"entries": entries}, "gh": null, "docs": null}),
            );
            i += 1;
        }
        ResponseTemplate::new(200).set_body_json(json!({"data": data}))
    }
}

async fn setup() -> (MockServer, Counts) {
    let server = MockServer::start().await;
    let counts = Counts::default();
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
            1,
            4990,
        )))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query StackInputs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "rateLimit": rate(),
            "search": {"nodes": [
                {"__typename": "PullRequest", "repository": {"nameWithOwner": "acme/lib",
                    "primaryLanguage": {"name": "Rust"}, "repositoryTopics": {"nodes": []}}},
                {"__typename": "PullRequest", "repository": {"nameWithOwner": "acme/other",
                    "primaryLanguage": {"name": "Rust"}, "repositoryTopics": {"nodes": []}}}
            ]},
            "user": {"repositories": {"nodes": []}}
        }})))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query SearchIssues"))
        .respond_with(Searches(counts.clone()))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query RepoStats"))
        .respond_with(Stats(counts.clone()))
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query PolicyTrees"))
        .respond_with(Trees)
        .mount(&server)
        .await;
    post()
        .and(body_string_contains("query PolicyBlobs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "rateLimit": rate(),
            "b0": {"object": {"text":
                "# Contributing\n\nWe do not accept AI-generated contributions of any kind.\n"}}
        }})))
        .mount(&server)
        .await;
    (server, counts)
}

fn cfg(server: &MockServer, db: &std::path::Path, issues: IssueConfig) -> RunConfig {
    RunConfig {
        token: Token::new("ghp_issues_test"),
        login: Some("octocat".into()),
        db_path: db.to_path_buf(),
        endpoint: Url::parse(&format!("{}/graphql", server.uri())).unwrap(),
        now: now(),
        watch: Vec::new(),
        stack_override: Default::default(),
        rules: Rules::bundled(),
        issues,
    }
}

fn refs(report: &ReportModel) -> Vec<String> {
    let mut v: Vec<String> = report
        .claim_now
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .map(|r| format!("{}#{}", r.issue.repo, r.issue.number))
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn only_free_issues_are_recommended_and_each_carries_a_policy_level() {
    let (server, counts) = setup().await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(
        &server,
        &dir.path().join("c.db"),
        IssueConfig::default(),
    ))
    .await
    .unwrap();

    assert_eq!(
        refs(&report),
        vec!["acme/lib#1", "acme/other#7", "fresh/repo#9"],
        "assigned, linked (3 ways), claimed and BAN-repo issues are left out"
    );
    let claim = report.claim_now.as_ref().unwrap();
    assert_eq!(
        claim.candidates, 12,
        "acme/lib#1 came from both searches, counted once"
    );
    assert_eq!(
        claim.excluded.get("small repo"),
        Some(&1),
        "a label-search repo under 10 stars is skipped"
    );
    assert_eq!(
        claim.excluded.get("no licence"),
        Some(&1),
        "a label-search repo with no licence file is skipped"
    );
    assert_eq!(
        claim.excluded.get("opened by a bot"),
        Some(&1),
        "bot-written issues are never recommended"
    );
    assert_eq!(claim.excluded.get("assigned"), Some(&1));
    assert_eq!(claim.excluded.get("linked open PR"), Some(&3));
    assert_eq!(claim.excluded.get("claimed"), Some(&1));
    assert_eq!(claim.hidden_banned, 1);
    assert!(
        claim.rows.iter().all(|r| r.policy.is_some()),
        "100% of recommendations carry a policy verdict"
    );
    for r in &claim.rows {
        assert_eq!(r.score.used, 5, "{}: every term had data", r.issue.repo);
        assert!(r.score.total > 0.0 && r.score.total <= 1.0);
    }
    assert_eq!(
        report.status_of(SectionKind::ClaimNow),
        Some(&SectionStatus::Complete)
    );
    let kinds: Vec<_> = report.sections.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        vec![
            SectionKind::YourTurn,
            SectionKind::TheirTurn,
            SectionKind::ClaimNow,
            SectionKind::RepoPolicies
        ]
    );
    assert_eq!(
        counts.searches.load(Ordering::SeqCst),
        2,
        "1 merged-repo + 1 language search"
    );
    assert_eq!(
        counts.stats.load(Ordering::SeqCst),
        1,
        "one aliased stats request"
    );
}

#[tokio::test]
async fn show_banned_keeps_ban_repos_and_labels_them() {
    let (server, _) = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let issues = IssueConfig {
        show_banned: true,
        ..Default::default()
    };

    let report = run(cfg(&server, &dir.path().join("c.db"), issues))
        .await
        .unwrap();

    let claim = report.claim_now.unwrap();
    assert_eq!(claim.hidden_banned, 0);
    let banned = claim
        .rows
        .iter()
        .find(|r| r.issue.repo == "banned/repo")
        .expect("shown when show_banned = true");
    assert_eq!(banned.level(), Some(Level::Ban));
}

#[tokio::test]
async fn repo_stats_are_cached_between_runs() {
    let (server, counts) = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    run(cfg(&server, &db, IssueConfig::default()))
        .await
        .unwrap();
    let second = run(cfg(&server, &db, IssueConfig::default()))
        .await
        .unwrap();

    assert_eq!(
        counts.stats.load(Ordering::SeqCst),
        1,
        "second run reads the 24 h cache"
    );
    assert_eq!(
        counts.searches.load(Ordering::SeqCst),
        4,
        "issues themselves are always fresh"
    );
    assert_eq!(refs(&second).len(), 3);
}

#[tokio::test]
async fn a_rate_limited_search_keeps_what_was_found_and_marks_the_section_incomplete() {
    let (server, counts) = setup().await;
    counts.fail_label.store(1, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(
        &server,
        &dir.path().join("c.db"),
        IssueConfig::default(),
    ))
    .await
    .unwrap();

    assert_eq!(refs(&report), vec!["acme/lib#1", "acme/other#7"]);
    match report.status_of(SectionKind::ClaimNow) {
        Some(SectionStatus::Incomplete { reason, .. }) => assert_eq!(reason, "rate limited"),
        other => panic!("expected incomplete, got {other:?}"),
    }
    assert!(!report.is_complete(), "exit code 1");
}

#[tokio::test]
async fn switched_off_it_sends_no_issue_requests_and_has_no_section() {
    let (server, counts) = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let issues = IssueConfig {
        enabled: false,
        ..Default::default()
    };

    let report = run(cfg(&server, &dir.path().join("c.db"), issues))
        .await
        .unwrap();

    assert!(report.claim_now.is_none());
    assert_eq!(report.status_of(SectionKind::ClaimNow), None);
    assert_eq!(counts.searches.load(Ordering::SeqCst), 0);
    assert_eq!(counts.stats.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn max_cuts_the_list_and_counts_the_rest() {
    let (server, _) = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let issues = IssueConfig {
        max: 1,
        ..Default::default()
    };

    let report = run(cfg(&server, &dir.path().join("c.db"), issues))
        .await
        .unwrap();

    let claim = report.claim_now.unwrap();
    assert_eq!(claim.rows.len(), 1);
    assert_eq!(claim.cut, 2);
}
