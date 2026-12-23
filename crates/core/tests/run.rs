//! `run()` end to end against a fake GitHub (LLD §7.6, §12 "Review-fix tests").

mod common;

use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};
use common::*;
use contrib_baton_core::github::{GithubError, Token};
use contrib_baton_core::model::*;
use contrib_baton_core::report_model::*;
use contrib_baton_core::store::{RunStatus, Store};
use contrib_baton_core::{FatalError, RunConfig, run};
use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{body_partial_json, body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "ghp_run_test_secret";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0).unwrap()
}

fn cfg(server: &MockServer, db: &Path, login: Option<&str>) -> RunConfig {
    RunConfig {
        token: Token::new(SECRET),
        login: login.map(String::from),
        db_path: db.to_path_buf(),
        endpoint: Url::parse(&format!("{}/graphql", server.uri())).unwrap(),
        now: now(),
        watch: Vec::new(),
        stack_override: Default::default(),
        rules: contrib_baton_core::policy::Rules::bundled(),
        issues: contrib_baton_core::issues_stage::IssueConfig {
            enabled: false,
            ..Default::default()
        },
    }
}

async fn serve(server: &MockServer, query_name: &str, template: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains(format!("query {query_name}")))
        .respond_with(template)
        .mount(server)
        .await;
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// A server where the viewer is `octocat` and the search returns one page of `nodes`.
async fn server_with_prs(nodes: Vec<Value>) -> MockServer {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(&server, "Viewer", ok(viewer_body("octocat"))).await;
    let total = nodes.len() as u32;
    serve(
        &server,
        "SearchOpenPrs",
        ok(search_page(nodes, None, total, 28, 4971)),
    )
    .await;
    server
}

/// `pr` with an unresolved review thread whose last word is alice's, on 2026-12-05.
fn with_open_thread(mut pr: Value) -> Value {
    pr["reviewThreads"] = json!({"totalCount": 1, "nodes": [{"isResolved": false, "comments": {"nodes": [
        {"author": author("alice"), "createdAt": "2026-12-05T00:00:00Z"}]}}]});
    pr
}

fn runs(db: &Path) -> Vec<contrib_baton_core::store::RunSummary> {
    Store::open(db).last_runs(10).unwrap()
}

// ---- the happy path ---------------------------------------------------------------------

#[tokio::test]
async fn a_normal_run_sorts_rows_into_your_turn_and_their_turn() {
    let mut conflicted = pr_node("a/x", 1);
    conflicted["mergeable"] = json!("CONFLICTING");
    let quiet = pr_node("a/x", 2);
    let threads = with_open_thread(pr_node("a/x", 3));
    let server = server_with_prs(vec![quiet, threads, conflicted]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    assert_eq!(report.login, "octocat");
    let mine: Vec<_> = report.your_turn.iter().map(|r| r.key.number).collect();
    assert_eq!(mine, [1, 3], "conflict outranks unresolved threads");
    let theirs: Vec<_> = report.their_turn.iter().map(|r| r.key.number).collect();
    assert_eq!(theirs, [2]);
    assert!(report.unknown.is_empty());
    assert!(report.is_complete());
    assert_eq!(report.graphql_cost, 29, "viewer 1 + one search page 28");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let last = &runs(&dir.path().join("c.db"))[0];
    assert_eq!(last.status, RunStatus::Complete);
    assert_eq!(last.graphql_cost, 29);
}

#[tokio::test]
async fn zero_open_prs_gives_three_complete_empty_sections() {
    let server = server_with_prs(vec![]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    assert!(
        report.your_turn.is_empty() && report.their_turn.is_empty() && report.unknown.is_empty()
    );
    assert!(report.is_complete());
    // Your turn, Their turn, and Repo policies (nothing to check without PRs or [watch]).
    assert_eq!(report.sections.len(), 3);
}

#[tokio::test]
async fn waiting_time_and_the_72_hour_flag_follow_the_since_time() {
    // Alice spoke on 12-05; now is 12-10 00:00, so 5 days = 120 hours.
    let server = server_with_prs(vec![with_open_thread(pr_node("a/x", 1))]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    let row = &report.your_turn[0];
    assert!(
        (row.waiting_hours - 120.0).abs() < 0.01,
        "{}",
        row.waiting_hours
    );
    assert!(row.over_72h);
    assert_eq!(report.over_72h_count(), 1);
}

#[tokio::test]
async fn a_recent_your_turn_item_is_not_flagged_and_their_turn_is_never_flagged() {
    let mut recent = with_open_thread(pr_node("a/x", 1));
    recent["reviewThreads"]["nodes"][0]["comments"]["nodes"][0]["createdAt"] =
        json!("2026-12-09T12:00:00Z");
    let old_their = pr_node("a/x", 2); // waiting 9 days, but it is their turn
    let server = server_with_prs(vec![recent, old_their]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    assert!(!report.your_turn[0].over_72h);
    assert!(!report.their_turn[0].over_72h);
}

#[tokio::test]
async fn a_since_time_in_the_future_is_clamped_to_zero_waiting() {
    // Clock skew: the reviewer's timestamp is after "now".
    let mut pr = with_open_thread(pr_node("a/x", 1));
    pr["reviewThreads"]["nodes"][0]["comments"]["nodes"][0]["createdAt"] =
        json!("2026-12-11T00:00:00Z");
    let server = server_with_prs(vec![pr]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    assert_eq!(report.your_turn[0].waiting_hours, 0.0);
}

#[tokio::test]
async fn your_turn_is_sorted_by_reason_priority_then_longest_wait() {
    let mut conflict = pr_node("a/x", 1);
    conflict["mergeable"] = json!("CONFLICTING");
    let old_thread = with_open_thread(pr_node("a/x", 2)); // 12-05
    let mut new_thread = with_open_thread(pr_node("a/x", 3));
    new_thread["reviewThreads"]["nodes"][0]["comments"]["nodes"][0]["createdAt"] =
        json!("2026-12-08T00:00:00Z");
    let mut draft = pr_node("a/x", 4);
    draft["isDraft"] = json!(true);
    let server = server_with_prs(vec![draft, new_thread, old_thread, conflict]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    let order: Vec<_> = report.your_turn.iter().map(|r| r.key.number).collect();
    assert_eq!(
        order,
        [1, 2, 3, 4],
        "conflict, then threads (older first), then draft"
    );
}

#[tokio::test]
async fn a_pr_with_missing_data_is_shown_as_unknown_not_hidden() {
    let mut broken = pr_node("a/x", 1);
    broken["createdAt"] = json!("not a time");
    let server = server_with_prs(vec![broken, pr_node("a/x", 2)]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    assert_eq!(report.unknown.len(), 1);
    assert_eq!(report.unknown[0].key.number, 1);
    assert!(matches!(report.unknown[0].turn, Turn::Unknown { .. }));
    assert_eq!(
        report.their_turn.len(),
        1,
        "the other PR is classified normally"
    );
    assert!(
        report.is_complete(),
        "an unknown PR is not an incomplete fetch"
    );
}

// ---- partial reports (review finding F2) --------------------------------------------------

#[tokio::test]
async fn a_rate_limit_on_page_two_renders_page_one_and_marks_both_sections_incomplete() {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(&server, "Viewer", ok(viewer_body("octocat"))).await;
    let page1: Vec<Value> = (1..=50).map(|n| pr_node("a/x", n)).collect();
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"variables": {"after": null}})))
        .respond_with(ok(search_page(page1, Some("c1"), 143, 28, 4943)))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"variables": {"after": "c1"}})))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("x-ratelimit-remaining", "0")
                .insert_header("x-ratelimit-reset", "1798110000"),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    let report = run(cfg(&server, &db, None)).await.unwrap();

    assert_eq!(
        report.their_turn.len(),
        50,
        "the fetched page is not thrown away"
    );
    assert!(!report.is_complete());
    for kind in [SectionKind::YourTurn, SectionKind::TheirTurn] {
        match report.status_of(kind).unwrap() {
            SectionStatus::Incomplete {
                reason,
                resets_at,
                fetched,
                total,
            } => {
                assert!(reason.contains("rate limit"), "{reason}");
                assert_eq!((*fetched, *total), (50, 143));
                assert_eq!(*resets_at, Utc.timestamp_opt(1798110000, 0).single());
            }
            other => panic!("expected Incomplete, got {other:?}"),
        }
    }
    assert_eq!(runs(&db)[0].status, RunStatus::Partial);
    assert_eq!(
        runs(&db)[0].incomplete_sections,
        ["Your turn", "Their turn"]
    );
}

#[tokio::test]
async fn with_the_network_down_the_report_is_still_written_with_everything_incomplete() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = cfg(&MockServer::start().await, &dir.path().join("c.db"), None);
    config.endpoint = Url::parse("http://127.0.0.1:1/graphql").unwrap();

    let report = run(config).await.unwrap();

    assert!(!report.is_complete());
    assert!(report.your_turn.is_empty() && report.their_turn.is_empty());
    assert_eq!(report.login, "unknown");
    match report.status_of(SectionKind::YourTurn).unwrap() {
        SectionStatus::Incomplete { reason, .. } => {
            assert!(reason.contains("could not reach GitHub"), "{reason}")
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_graphql_error_for_one_pr_makes_the_sections_incomplete_only_when_a_pr_was_lost() {
    // data + errors on a node that still came back = one partial PR, run complete (tested above).
    // A *null* node is a PR we cannot even name: that does make the report incomplete.
    let server = server_with_prs(vec![pr_node("a/x", 1), Value::Null]).await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();

    assert!(!report.is_complete());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("could not be read")),
        "{:?}",
        report.warnings
    );
    assert_eq!(report.their_turn.len(), 1);
}

// ---- fatal problems (exit code 2) and the `failed` run record (review finding F8) --------

#[tokio::test]
async fn a_rejected_token_is_fatal_and_the_run_is_recorded_as_failed() {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(&server, "Viewer", ResponseTemplate::new(401)).await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    let err = run(cfg(&server, &db, None)).await.unwrap_err();

    assert!(
        matches!(err, FatalError::Github(GithubError::Unauthorized)),
        "{err:?}"
    );
    let all = runs(&db);
    assert_eq!(all.len(), 1, "a run row was started");
    assert_eq!(
        all[0].status,
        RunStatus::Failed,
        "and closed as failed, not left 'running'"
    );
}

#[tokio::test]
async fn a_token_that_cannot_ask_who_it_is_needs_a_configured_login() {
    // GitHub Actions' GITHUB_TOKEN: the `viewer` query is refused.
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(
        &server,
        "Viewer",
        ok(json!({"errors": [{"message": "Resource not accessible by integration"}]})),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    let err = run(cfg(&server, &db, None)).await.unwrap_err();

    assert!(matches!(err, FatalError::LoginRequired), "{err:?}");
    assert_eq!(runs(&db)[0].status, RunStatus::Failed);
}

#[tokio::test]
async fn an_app_login_ending_in_bot_needs_a_configured_login() {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(&server, "Viewer", ok(viewer_body("github-actions[bot]"))).await;
    let dir = tempfile::tempdir().unwrap();

    let err = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap_err();

    assert!(matches!(err, FatalError::LoginRequired), "{err:?}");
}

#[tokio::test]
async fn a_configured_login_skips_the_viewer_query() {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(
        &server,
        "SearchOpenPrs",
        ok(search_page(vec![pr_node("a/x", 1)], None, 1, 28, 4972)),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(cfg(&server, &dir.path().join("c.db"), Some("someone")))
        .await
        .unwrap();

    assert_eq!(report.login, "someone");
    let bodies = request_bodies(&server).await;
    assert!(
        !bodies.iter().any(|b| b.contains("query Viewer")),
        "a configured login means no viewer request"
    );
    let search = bodies.iter().find(|b| b.contains("query SearchOpenPrs"));
    assert!(
        search.is_some_and(|b| b.contains("author:someone")),
        "{bodies:?}"
    );
}

#[tokio::test]
async fn a_token_rejected_during_the_search_is_fatal_too() {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(&server, "SearchOpenPrs", ResponseTemplate::new(401)).await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    let err = run(cfg(&server, &db, Some("octocat"))).await.unwrap_err();

    assert!(
        matches!(err, FatalError::Github(GithubError::Unauthorized)),
        "{err:?}"
    );
    assert_eq!(runs(&db)[0].status, RunStatus::Failed);
}

#[tokio::test]
async fn an_invalid_login_is_fatal_and_sends_nothing() {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    let dir = tempfile::tempdir().unwrap();

    let err = run(cfg(&server, &dir.path().join("c.db"), Some("a b")))
        .await
        .unwrap_err();

    assert!(
        matches!(err, FatalError::Github(GithubError::InvalidLogin(_))),
        "{err:?}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ---- token scope warning (review finding F5) -----------------------------------------------

async fn warnings_for_scopes(scopes: Option<&str>) -> Vec<String> {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    let mut viewer = ResponseTemplate::new(200).set_body_json(viewer_body("octocat"));
    let mut search =
        ResponseTemplate::new(200).set_body_json(search_page(vec![], None, 0, 28, 4971));
    if let Some(s) = scopes {
        viewer = viewer.insert_header("x-oauth-scopes", s);
        search = search.insert_header("x-oauth-scopes", s);
    }
    serve(&server, "Viewer", viewer).await;
    serve(&server, "SearchOpenPrs", search).await;
    let dir = tempfile::tempdir().unwrap();
    run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap()
        .warnings
}

#[tokio::test]
async fn a_classic_token_without_repo_scope_warns_that_private_repos_are_skipped() {
    let w = warnings_for_scopes(Some("read:org")).await;
    assert_eq!(w, ["Private repos not included: token lacks scope `repo`"]);
}

#[tokio::test]
async fn a_classic_token_with_no_scopes_at_all_warns_too() {
    let w = warnings_for_scopes(Some("")).await;
    assert_eq!(w.len(), 1, "{w:?}");
}

#[tokio::test]
async fn a_token_with_repo_scope_does_not_warn() {
    assert!(warnings_for_scopes(Some("repo, read:org")).await.is_empty());
}

#[tokio::test]
async fn a_token_type_that_does_not_report_scopes_does_not_warn() {
    assert!(warnings_for_scopes(None).await.is_empty());
}

// ---- CI limbo on any row (review finding F1) -----------------------------------------------

fn limbo_suite() -> Value {
    suite(
        "CS_limbo",
        Some("ACTION_REQUIRED"),
        "2026-12-06T00:00:00Z",
        "2026-12-06T00:00:00Z",
    )
}

#[tokio::test]
async fn ci_limbo_is_shown_even_when_a_review_thread_makes_it_your_turn() {
    let pr = with_suites(with_open_thread(pr_node("a/x", 1)), vec![limbo_suite()]);
    let server = server_with_prs(vec![pr]).await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    let report = run(cfg(&server, &db, None)).await.unwrap();

    let row = &report.your_turn[0];
    assert!(matches!(
        row.turn,
        Turn::YourTurn {
            reason: YourReason::UnresolvedThreads { .. },
            ..
        }
    ));
    assert_eq!(
        row.ci_limbo_since,
        Utc.with_ymd_and_hms(2026, 12, 6, 0, 0, 0).single(),
        "the badge must not depend on whose turn it is"
    );
    let pending = Store::open(&db).pending_approvals().unwrap();
    assert_eq!(
        pending.len(),
        1,
        "a pending sample is recorded for the suite"
    );
    assert_eq!(pending[0].suite_id, "CS_limbo");
    assert_eq!((pending[0].repo.as_str(), pending[0].pr_number), ("a/x", 1));
}

// ---- change markers ------------------------------------------------------------------------

#[tokio::test]
async fn the_first_run_marks_nothing_new_and_the_second_marks_what_changed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    // Run 1: PR 1 and PR 2 exist, both waiting on review.
    let first = server_with_prs(vec![pr_node("a/x", 1), pr_node("a/x", 2)]).await;
    let report = run(cfg(&first, &db, None)).await.unwrap();
    assert!(
        report.their_turn.iter().all(|r| r.change == Change::Same),
        "first run: nothing is new"
    );

    // Run 2: PR 2 now has a review thread (state change); PR 3 is brand new.
    let second = server_with_prs(vec![
        pr_node("a/x", 1),
        with_open_thread(pr_node("a/x", 2)),
        pr_node("a/x", 3),
    ])
    .await;
    let report = run(cfg(&second, &db, None)).await.unwrap();

    let by_number = |n: u32| {
        report
            .your_turn
            .iter()
            .chain(&report.their_turn)
            .find(|r| r.key.number == n)
            .unwrap()
    };
    assert_eq!(by_number(1).change, Change::Same);
    assert_eq!(by_number(2).change, Change::StateChanged);
    assert_eq!(by_number(3).change, Change::New);
}

#[tokio::test]
async fn a_failed_first_run_does_not_make_everything_new_on_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");
    let bad = MockServer::start().await;
    serve(&bad, "Viewer", ResponseTemplate::new(401)).await;
    run(cfg(&bad, &db, None)).await.unwrap_err();

    let good = server_with_prs(vec![pr_node("a/x", 1)]).await;
    let report = run(cfg(&good, &db, None)).await.unwrap();

    assert_eq!(report.their_turn[0].change, Change::Same);
}

// ---- approval-wait samples -----------------------------------------------------------------

#[tokio::test]
async fn an_approved_suite_gets_its_wait_recorded_on_the_next_run() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");

    // Run 1: the suite (created 12-06 00:00) is waiting for approval.
    let first = server_with_prs(vec![with_suites(pr_node("a/x", 1), vec![limbo_suite()])]).await;
    run(cfg(&first, &db, None)).await.unwrap();
    assert_eq!(Store::open(&db).pending_approvals().unwrap().len(), 1);

    // Run 2: the PR's head now has a different, green suite, and the old suite's first run
    // started 12-06 18:30, i.e. 18.5 hours after it was created.
    let second = server_with_prs(vec![with_suites(
        pr_node("a/x", 1),
        vec![suite(
            "CS_new",
            Some("SUCCESS"),
            "2026-12-07T00:00:00Z",
            "2026-12-07T00:00:00Z",
        )],
    )])
    .await;
    serve(
        &second,
        "SuiteStarts",
        ok(json!({"data": {
            "rateLimit": {"cost": 1, "remaining": 4970, "resetAt": "2026-12-24T10:00:00Z"},
            "nodes": [{"__typename": "CheckSuite", "id": "CS_limbo", "conclusion": "SUCCESS",
                       "checkRuns": {"nodes": [{"startedAt": "2026-12-06T18:30:00Z"}]}}]}})),
    )
    .await;
    let report = run(cfg(&second, &db, None)).await.unwrap();

    assert!(
        Store::open(&db).pending_approvals().unwrap().is_empty(),
        "no longer pending"
    );
    let conn = rusqlite::Connection::open(&db).unwrap();
    let hours: f64 = conn
        .query_row(
            "SELECT hours FROM latency_samples WHERE subject_id = 'CS_limbo'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!((hours - 18.5).abs() < 0.001, "{hours}");
    assert_eq!(
        report.graphql_cost,
        1 + 28 + 1,
        "viewer + search + suite lookup"
    );
}

#[tokio::test]
async fn a_suite_still_waiting_is_not_looked_up_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");
    let pr = || with_suites(pr_node("a/x", 1), vec![limbo_suite()]);
    run(cfg(&server_with_prs(vec![pr()]).await, &db, None))
        .await
        .unwrap();

    // Second run: the same suite is still ACTION_REQUIRED in the fetched data, so there is
    // nothing to look up. The server has no SuiteStarts mock; a request would 404.
    let second = server_with_prs(vec![pr()]).await;
    let report = run(cfg(&second, &db, None)).await.unwrap();

    assert_eq!(report.graphql_cost, 29);
    let bodies = request_bodies(&second).await;
    assert!(
        !bodies.iter().any(|b| b.contains("query SuiteStarts")),
        "no suite lookup on the second run"
    );
    assert!(bodies.iter().any(|b| b.contains("query SearchOpenPrs")));
}

#[tokio::test]
async fn a_failing_suite_lookup_never_fails_the_report() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");
    run(cfg(
        &server_with_prs(vec![with_suites(pr_node("a/x", 1), vec![limbo_suite()])]).await,
        &db,
        None,
    ))
    .await
    .unwrap();

    let second = server_with_prs(vec![pr_node("a/x", 1)]).await;
    serve(&second, "SuiteStarts", ResponseTemplate::new(500)).await;
    let report = run(cfg(&second, &db, None)).await.unwrap();

    assert!(report.is_complete(), "samples are best effort");
}

#[tokio::test]
async fn the_repo_wait_note_appears_only_with_five_samples_and_only_on_limbo_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");
    {
        let store = Store::open(&db);
        for i in 0..5 {
            let id = format!("OLD_{i}");
            store
                .upsert_pending(&id, "a/x", 100 + i, now(), now())
                .unwrap();
            store
                .resolve_approval(&id, 10.0 + f64::from(i), now())
                .unwrap(); // 10..14, median 12
        }
    }
    let limbo = with_suites(pr_node("a/x", 1), vec![limbo_suite()]);
    let server = server_with_prs(vec![limbo, pr_node("a/x", 2)]).await;

    let report = run(cfg(&server, &db, None)).await.unwrap();

    let by_number = |n| {
        report
            .their_turn
            .iter()
            .find(|r| r.key.number == n)
            .unwrap()
    };
    let wait = by_number(1)
        .repo_ci_wait
        .clone()
        .expect("limbo row gets the note");
    assert_eq!((wait.median_hours, wait.samples), (12.0, 5));
    assert_eq!(
        by_number(2).repo_ci_wait,
        None,
        "rows without limbo never get it"
    );
}

// ---- cache problems and secrets -------------------------------------------------------------

#[tokio::test]
async fn a_corrupt_cache_is_reported_as_a_warning_and_the_run_still_completes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");
    std::fs::write(&db, b"definitely not sqlite").unwrap();
    let server = server_with_prs(vec![pr_node("a/x", 1)]).await;

    let report = run(cfg(&server, &db, None)).await.unwrap();

    assert!(report.is_complete());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("cache was reset")),
        "{:?}",
        report.warnings
    );
}

#[tokio::test]
async fn the_token_never_reaches_the_cache_file_or_the_report_model() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");
    let server = server_with_prs(vec![with_suites(pr_node("a/x", 1), vec![limbo_suite()])]).await;

    let report = run(cfg(&server, &db, None)).await.unwrap();

    assert!(!format!("{report:?}").contains(SECRET));
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(SECRET), "token found in a cache file");
    }
}

// ---- performance (LLD §12 P-1): 130 PRs over 3 slow pages --------------------------------------

/// Pages are fetched one after another (each cursor comes from the previous page), so three
/// pages at 5 s each cost about 15 s. The bound is 60 s, and no page may be fetched twice.
#[tokio::test(flavor = "multi_thread")]
async fn three_slow_pages_finish_under_a_minute_and_each_page_is_fetched_once() {
    let server = MockServer::start().await;
    mount_quiet_extras(&server).await;
    serve(&server, "Viewer", ok(viewer_body("octocat"))).await;
    let slow = |nodes: Vec<Value>, next: Option<&str>| {
        ok(search_page(nodes, next, 130, 28, 4900)).set_delay(std::time::Duration::from_secs(5))
    };
    let prs = |from: u32, n: u32| {
        (from..from + n)
            .map(|i| pr_node("acme/widgets", i))
            .collect()
    };
    for (after, template) in [
        (Value::Null, slow(prs(1, 50), Some("c1"))),
        (json!("c1"), slow(prs(51, 50), Some("c2"))),
        (json!("c2"), slow(prs(101, 30), None)),
    ] {
        Mock::given(method("POST"))
            .and(body_partial_json(json!({"variables": {"after": after}})))
            .respond_with(template)
            .expect(1)
            .mount(&server)
            .await;
    }
    let dir = tempfile::tempdir().unwrap();

    let started = std::time::Instant::now();
    let report = run(cfg(&server, &dir.path().join("c.db"), None))
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert!(elapsed.as_secs() < 60, "took {elapsed:?}");
    assert_eq!(report.their_turn.len() + report.your_turn.len(), 130);
    assert!(report.is_complete());
    server.verify().await; // each page exactly once
}

/// The text of every request the fake server received, in order.
async fn request_bodies(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect()
}
