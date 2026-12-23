//! `Client::open_prs` and the GraphQL -> domain conversion, against a fake GitHub.

mod common;

use std::time::Duration;

use chrono::{TimeZone, Utc};
use common::*;
use contrib_baton_core::github::{Budget, Client, GithubError, Token};
use contrib_baton_core::model::*;
use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(server: &MockServer) -> Client {
    Client::new(
        Token::new("ghp_test"),
        Url::parse(&format!("{}/graphql", server.uri())).unwrap(),
    )
    .unwrap()
    .with_retry_delay(Duration::ZERO)
}

/// Serve `body` for a request whose `variables.after` equals `after`.
async fn serve_page(server: &MockServer, after: Value, template: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(json!({"variables": {"after": after}})))
        .respond_with(template)
        .mount(server)
        .await;
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

#[tokio::test]
async fn three_pages_are_fetched_in_order_and_duplicates_are_dropped() {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(
            vec![pr_node("a/x", 1), pr_node("a/x", 2)],
            Some("c1"),
            5,
            28,
            4972,
        )),
    )
    .await;
    serve_page(
        &server,
        json!("c1"),
        // PR 2 shows up again (a PR created while we were paging can shift results).
        ok(search_page(
            vec![pr_node("a/x", 2), pr_node("a/y", 3)],
            Some("c2"),
            5,
            28,
            4944,
        )),
    )
    .await;
    serve_page(
        &server,
        json!("c2"),
        ok(search_page(vec![pr_node("b/z", 4)], None, 5, 28, 4916)),
    )
    .await;

    let mut budget = Budget::new();
    let out = client(&server)
        .open_prs("octocat", &mut budget)
        .await
        .unwrap();

    let keys: Vec<String> = out.prs.iter().map(|p| p.key.to_string()).collect();
    assert_eq!(
        keys,
        [
            "github:a/x#1",
            "github:a/x#2",
            "github:a/y#3",
            "github:b/z#4"
        ]
    );
    assert!(out.stopped.is_none());
    assert_eq!(out.total, 5);
    assert_eq!(budget.total_cost(), 84, "cost is taken from each response");
    assert_eq!(budget.remaining(), Some(4916));
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        3,
        "each page exactly once"
    );
}

#[tokio::test]
async fn the_search_asks_for_this_users_open_prs_oldest_first() {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(vec![], None, 0, 28, 4972)),
    )
    .await;

    client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    let body: Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(
        body["variables"]["q"],
        "is:pr is:open archived:false author:octocat sort:created-asc"
    );
    assert!(!body["query"].as_str().unwrap().contains("mutation"));
}

#[tokio::test]
async fn zero_open_prs_is_an_empty_success() {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(vec![], None, 0, 28, 4972)),
    )
    .await;

    let out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    assert!(out.prs.is_empty());
    assert!(out.stopped.is_none());
    assert_eq!(out.total, 0);
}

#[tokio::test]
async fn a_rate_limit_on_page_three_keeps_pages_one_and_two() {
    // Review finding F2: a partial fetch must not discard what it already has.
    let server = MockServer::start().await;
    let page = |range: std::ops::Range<u32>, next: &str, remaining| {
        ok(search_page(
            range.map(|n| pr_node("a/x", n)).collect(),
            Some(next),
            143,
            28,
            remaining,
        ))
    };
    serve_page(&server, Value::Null, page(0..50, "c1", 4972)).await;
    serve_page(&server, json!("c1"), page(50..100, "c2", 4944)).await;
    serve_page(
        &server,
        json!("c2"),
        ResponseTemplate::new(403)
            .insert_header("x-ratelimit-remaining", "0")
            .insert_header("x-ratelimit-reset", "1798110000"),
    )
    .await;

    let out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    assert_eq!(out.prs.len(), 100, "pages 1 and 2 survive");
    assert_eq!(out.total, 143, "we still know how many exist");
    match out.stopped {
        Some(GithubError::RateLimited { resets_at }) => {
            assert_eq!(resets_at, Utc.timestamp_opt(1798110000, 0).single());
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
}

#[tokio::test]
async fn a_graphql_rate_limit_inside_a_200_also_keeps_earlier_pages() {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(
            vec![pr_node("a/x", 1)],
            Some("c1"),
            60,
            28,
            4972,
        )),
    )
    .await;
    serve_page(
        &server,
        json!("c1"),
        ResponseTemplate::new(200)
            .insert_header("x-ratelimit-reset", "1798110000")
            .set_body_json(json!({"errors": [{"type": "RATE_LIMITED", "message": "limit"}]})),
    )
    .await;

    let out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    assert_eq!(out.prs.len(), 1);
    assert!(matches!(
        out.stopped,
        Some(GithubError::RateLimited { resets_at: Some(_) })
    ));
}

#[tokio::test]
async fn the_budget_guard_stops_before_a_page_it_cannot_afford() {
    let server = MockServer::start().await;
    // Page 1 reports only 10 points left, but the last page cost 28.
    serve_page(
        &server,
        Value::Null,
        ok(search_page(vec![pr_node("a/x", 1)], Some("c1"), 60, 28, 10)),
    )
    .await;

    let out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    assert_eq!(out.prs.len(), 1);
    assert!(
        matches!(
            out.stopped,
            Some(GithubError::BudgetExhausted { remaining: 10, .. })
        ),
        "{:?}",
        out.stopped
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "page 2 was never requested"
    );
}

#[tokio::test]
async fn a_rejected_token_on_a_later_page_is_fatal() {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(
            vec![pr_node("a/x", 1)],
            Some("c1"),
            60,
            28,
            4972,
        )),
    )
    .await;
    serve_page(&server, json!("c1"), ResponseTemplate::new(401)).await;

    let err = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap_err();

    assert!(matches!(err, GithubError::Unauthorized), "{err:?}");
}

#[tokio::test]
async fn a_login_that_could_change_the_search_is_refused_without_a_request() {
    let server = MockServer::start().await;

    let err = client(&server)
        .open_prs("octocat author:someone-else", &mut Budget::new())
        .await
        .unwrap_err();

    assert!(matches!(err, GithubError::InvalidLogin(_)), "{err:?}");
    assert!(err.is_fatal());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn more_results_than_githubs_cap_adds_a_warning() {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(vec![pr_node("a/x", 1)], None, 1500, 28, 4972)),
    )
    .await;

    let out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    assert_eq!(
        out.warnings,
        vec!["search capped at 1000 open PRs".to_string()]
    );
}

#[tokio::test]
async fn a_graphql_error_on_one_pr_makes_only_that_pr_partial() {
    let server = MockServer::start().await;
    let mut body = search_page(
        vec![pr_node("a/x", 1), pr_node("a/x", 2), pr_node("a/x", 3)],
        None,
        3,
        28,
        4972,
    );
    body["errors"] = json!([{
        "message": "Something went wrong while executing your query.",
        "path": ["search", "nodes", 1, "mergeable"]
    }]);
    serve_page(&server, Value::Null, ok(body)).await;

    let out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    assert_eq!(out.prs.len(), 3);
    assert_eq!(out.prs[0].partial, None);
    assert_eq!(out.prs[2].partial, None);
    let reason = out.prs[1].partial.as_deref().expect("PR 2 must be partial");
    assert!(reason.contains("mergeable"), "{reason}");
    assert!(out.stopped.is_none(), "this is not a failed fetch");
}

#[tokio::test]
async fn a_null_node_is_counted_not_silently_dropped() {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(
            vec![pr_node("a/x", 1), Value::Null],
            None,
            2,
            28,
            4972,
        )),
    )
    .await;

    let out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();

    assert_eq!(out.prs.len(), 1);
    assert_eq!(out.unreadable, 1);
}

// ---- conversion details ----------------------------------------------------------------

async fn convert_one(pr: Value) -> PrSnapshot {
    let server = MockServer::start().await;
    serve_page(
        &server,
        Value::Null,
        ok(search_page(vec![pr], None, 1, 28, 4972)),
    )
    .await;
    let mut out = client(&server)
        .open_prs("octocat", &mut Budget::new())
        .await
        .unwrap();
    assert_eq!(out.prs.len(), 1);
    out.prs.remove(0)
}

#[tokio::test]
async fn a_fully_populated_pr_converts_every_field() {
    let mut pr = with_suites(
        pr_node("acme/widgets", 7),
        vec![suite(
            "CS_1",
            Some("ACTION_REQUIRED"),
            "2026-12-03T00:00:00Z",
            "2026-12-03T00:00:00Z",
        )],
    );
    pr["isDraft"] = json!(true);
    pr["mergeable"] = json!("CONFLICTING");
    pr["reviewDecision"] = json!("CHANGES_REQUESTED");
    pr["latestOpinionatedReviews"] = json!({"totalCount": 1, "nodes": [
        {"author": author("alice"), "state": "CHANGES_REQUESTED", "submittedAt": "2026-12-04T00:00:00Z"}]});
    pr["reviews"] = json!({"nodes": [
        {"author": author("bob"), "submittedAt": "2026-12-05T00:00:00Z"}]});
    pr["reviewThreads"] = json!({"totalCount": 1, "nodes": [{"isResolved": false, "comments": {"nodes": [
        {"author": author("alice"), "createdAt": "2026-12-06T00:00:00Z"}]}}]});
    pr["comments"] =
        json!({"nodes": [{"author": author("carol"), "createdAt": "2026-12-07T00:00:00Z"}]});

    let s = convert_one(pr).await;

    assert_eq!(s.key.to_string(), "github:acme/widgets#7");
    assert_eq!(s.title, "PR 7");
    assert_eq!(s.url, "https://github.com/acme/widgets/pull/7");
    assert!(s.is_draft);
    assert_eq!(s.mergeable, Mergeable::Conflicting);
    assert_eq!(s.review_decision, Some(ReviewDecision::ChangesRequested));
    assert_eq!(s.opinionated.len(), 1);
    assert_eq!(s.opinionated[0].state, ReviewState::ChangesRequested);
    assert_eq!(s.opinionated[0].author.login, "alice");
    assert_eq!(s.commented[0].state, ReviewState::Commented);
    assert_eq!(s.threads.len(), 1);
    assert!(!s.threads[0].resolved);
    assert_eq!(s.comments[0].author.login, "carol");
    let head = s.head.unwrap();
    assert_eq!(head.oid, "abc123");
    assert_eq!(head.suites[0].conclusion, Some(Conclusion::ActionRequired));
    assert_eq!(
        head.suites[0].name, "CI",
        "the workflow name wins over the app slug"
    );
    assert_eq!(s.partial, None);
}

#[tokio::test]
async fn a_suite_with_no_workflow_falls_back_to_the_app_slug() {
    let mut sute = suite(
        "CS_1",
        Some("SUCCESS"),
        "2026-12-03T00:00:00Z",
        "2026-12-03T00:00:00Z",
    );
    sute["workflowRun"] = Value::Null;
    sute["app"] = json!({"slug": "codecov"});

    let s = convert_one(with_suites(pr_node("a/x", 1), vec![sute])).await;

    assert_eq!(s.head.unwrap().suites[0].name, "codecov");
}

#[tokio::test]
async fn bots_and_deleted_accounts_are_recognised() {
    let mut pr = pr_node("a/x", 1);
    pr["comments"] = json!({"nodes": [
        {"author": bot("codecov"), "createdAt": "2026-12-07T00:00:00Z"},
        {"author": {"__typename": "User", "login": "renovate[bot]"}, "createdAt": "2026-12-07T00:00:00Z"},
        {"author": Value::Null, "createdAt": "2026-12-07T00:00:00Z"}]});

    let s = convert_one(pr).await;

    assert!(s.comments[0].author.is_bot, "typed Bot");
    assert!(s.comments[1].author.is_bot, "[bot] suffix");
    assert_eq!(
        s.comments[2].author,
        Actor::person("ghost"),
        "deleted account"
    );
    assert_eq!(s.partial, None);
}

#[tokio::test]
async fn a_comment_window_full_of_bots_is_partial() {
    // Review finding F6: ten bot comments might be hiding an older human one.
    let mut pr = pr_node("a/x", 1);
    let bots: Vec<Value> = (0..10)
        .map(|_| json!({"author": bot("codecov"), "createdAt": "2026-12-07T00:00:00Z"}))
        .collect();
    pr["comments"] = json!({"nodes": bots});

    let s = convert_one(pr).await;

    assert_eq!(s.partial.as_deref(), Some("comment window full of bots"));
}

#[tokio::test]
async fn nine_bot_comments_are_not_a_full_window() {
    let mut pr = pr_node("a/x", 1);
    let bots: Vec<Value> = (0..9)
        .map(|_| json!({"author": bot("codecov"), "createdAt": "2026-12-07T00:00:00Z"}))
        .collect();
    pr["comments"] = json!({"nodes": bots});

    assert_eq!(convert_one(pr).await.partial, None);
}

#[tokio::test]
async fn ten_comments_with_one_human_are_fine() {
    let mut pr = pr_node("a/x", 1);
    let mut nodes: Vec<Value> = (0..9)
        .map(|_| json!({"author": bot("codecov"), "createdAt": "2026-12-07T00:00:00Z"}))
        .collect();
    nodes.push(json!({"author": author("alice"), "createdAt": "2026-12-07T00:00:00Z"}));
    pr["comments"] = json!({"nodes": nodes});

    assert_eq!(convert_one(pr).await.partial, None);
}

#[tokio::test]
async fn more_than_twenty_reviewers_is_partial() {
    let mut pr = pr_node("a/x", 1);
    pr["latestOpinionatedReviews"] = json!({"totalCount": 21, "nodes": []});

    assert_eq!(
        convert_one(pr).await.partial.as_deref(),
        Some("more than 20 reviewers")
    );
}

#[tokio::test]
async fn more_check_suites_than_were_fetched_is_partial() {
    let mut pr = pr_node("a/x", 1);
    pr["commits"]["nodes"][0]["commit"]["checkSuites"] = json!({"totalCount": 25, "nodes": []});

    assert_eq!(
        convert_one(pr).await.partial.as_deref(),
        Some("more check suites than were fetched")
    );
}

#[tokio::test]
async fn more_than_fifty_threads_sets_the_truncation_flag_but_is_not_partial() {
    let mut pr = pr_node("a/x", 1);
    pr["reviewThreads"]["totalCount"] = json!(73);

    let s = convert_one(pr).await;

    assert!(s.threads_truncated);
    assert_eq!(
        s.partial, None,
        "rule 4 can still count what it saw; the report shows 50+"
    );
}

#[tokio::test]
async fn an_unparseable_timestamp_makes_the_pr_partial_instead_of_failing_the_run() {
    let mut pr = pr_node("a/x", 1);
    pr["createdAt"] = json!("yesterday-ish");

    let s = convert_one(pr).await;

    assert!(
        s.partial.as_deref().unwrap().contains("createdAt"),
        "{:?}",
        s.partial
    );
}

#[tokio::test]
async fn a_pr_with_no_head_commit_is_partial() {
    let mut pr = pr_node("a/x", 1);
    pr["commits"] = json!({"nodes": []});

    assert_eq!(
        convert_one(pr).await.partial.as_deref(),
        Some("head commit missing")
    );
}

#[tokio::test]
async fn an_unknown_enum_value_from_a_newer_github_does_not_break_the_run() {
    let mut pr = with_suites(
        pr_node("a/x", 1),
        vec![suite(
            "CS_1",
            Some("SOME_NEW_CONCLUSION"),
            "2026-12-03T00:00:00Z",
            "2026-12-03T00:00:00Z",
        )],
    );
    pr["mergeable"] = json!("SOMETHING_NEW");

    let s = convert_one(pr).await;

    assert_eq!(s.mergeable, Mergeable::Unknown);
    assert_eq!(s.head.unwrap().suites[0].conclusion, None);
    assert_eq!(s.partial, None);
}

// ---- suite_starts ----------------------------------------------------------------------

#[tokio::test]
async fn suite_starts_reports_when_the_first_run_began() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({"variables": {"ids": ["CS_1", "CS_2", "CS_3"]}}),
        ))
        .respond_with(ok(json!({"data": {
        "rateLimit": {"cost": 1, "remaining": 4970, "resetAt": "2026-12-24T10:00:00Z"},
        "nodes": [
            {"__typename": "CheckSuite", "id": "CS_1", "conclusion": "SUCCESS",
             "checkRuns": {"nodes": [{"startedAt": "2026-12-03T10:00:00Z"}]}},
            {"__typename": "CheckSuite", "id": "CS_2", "conclusion": "ACTION_REQUIRED",
             "checkRuns": {"nodes": []}},
            null
        ]}})))
        .mount(&server)
        .await;
    let ids = ["CS_1", "CS_2", "CS_3"].map(String::from).to_vec();
    let mut budget = Budget::new();

    let out = client(&server)
        .suite_starts(&ids, &mut budget)
        .await
        .unwrap();

    assert_eq!(out.len(), 2, "the null node (a deleted suite) is skipped");
    assert_eq!(out[0].id, "CS_1");
    assert_eq!(out[0].conclusion, Some(Conclusion::Success));
    assert_eq!(
        out[0].first_run_started_at,
        Utc.with_ymd_and_hms(2026, 12, 3, 10, 0, 0).single()
    );
    assert_eq!(out[1].conclusion, Some(Conclusion::ActionRequired));
    assert_eq!(
        out[1].first_run_started_at, None,
        "still waiting: no run yet"
    );
    assert_eq!(budget.total_cost(), 1);
}

#[tokio::test]
async fn suite_starts_batches_at_most_one_hundred_ids_per_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ok(json!({"data": {
            "rateLimit": {"cost": 1, "remaining": 4970, "resetAt": "2026-12-24T10:00:00Z"},
            "nodes": []}})))
        .mount(&server)
        .await;
    let ids: Vec<String> = (0..250).map(|i| format!("CS_{i}")).collect();

    client(&server)
        .suite_starts(&ids, &mut Budget::new())
        .await
        .unwrap();

    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}
