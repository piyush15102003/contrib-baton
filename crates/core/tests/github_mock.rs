//! The GitHub client against a fake server (LLD §7.2, §12). No test touches the real API.

use std::time::Duration;

use chrono::{TimeZone, Utc};
use contrib_baton_core::github::{Client, GithubError, Token};
use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{body_string_contains, header, header_regex, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "ghp_super_secret_value";

fn client(server: &MockServer) -> Client {
    Client::new(
        Token::new(SECRET),
        Url::parse(&format!("{}/graphql", server.uri())).unwrap(),
    )
    .unwrap()
    .with_retry_delay(Duration::ZERO)
}

fn viewer_body() -> Value {
    json!({"data": {
        "viewer": {"login": "octocat"},
        "rateLimit": {"cost": 1, "remaining": 4999, "limit": 5000, "resetAt": "2026-12-24T10:00:00Z"}
    }})
}

async fn mount_status(server: &MockServer, template: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(template)
        .mount(server)
        .await;
}

#[tokio::test]
async fn viewer_returns_the_login_and_rate_limit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", format!("Bearer {SECRET}").as_str()))
        .and(header_regex("user-agent", "^contrib-baton/"))
        .and(body_string_contains("query Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(viewer_body()))
        .expect(1)
        .mount(&server)
        .await;

    let info = client(&server).viewer().await.unwrap();

    assert_eq!(info.login, "octocat");
    assert_eq!(info.rate_limit.cost, 1);
    assert_eq!(info.rate_limit.remaining, 4999);
    assert_eq!(info.rate_limit.limit, 5000);
    assert_eq!(
        info.rate_limit.resets_at,
        Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0).unwrap()
    );
}

#[tokio::test]
async fn the_request_body_is_a_query_never_a_mutation() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(200).set_body_json(viewer_body()),
    )
    .await;

    client(&server).viewer().await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let query = body["query"].as_str().unwrap();
    assert!(!query.contains("mutation"), "{query}");
    assert_eq!(requests[0].method.as_str(), "POST");
}

#[tokio::test]
async fn a_401_is_unauthorized_and_fatal() {
    let server = MockServer::start().await;
    mount_status(&server, ResponseTemplate::new(401)).await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(matches!(err, GithubError::Unauthorized), "{err:?}");
    assert!(err.is_fatal());
}

#[tokio::test]
async fn a_403_with_no_requests_remaining_is_a_rate_limit_with_its_reset_time() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(403)
            .insert_header("x-ratelimit-remaining", "0")
            .insert_header("x-ratelimit-reset", "1798110000"),
    )
    .await;

    let err = client(&server).viewer().await.unwrap_err();

    match err {
        GithubError::RateLimited { resets_at } => {
            assert_eq!(resets_at, Utc.timestamp_opt(1798110000, 0).single());
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
}

#[tokio::test]
async fn a_403_with_retry_after_is_a_secondary_rate_limit() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(403).insert_header("retry-after", "60"),
    )
    .await;

    let before = Utc::now();
    let err = client(&server).viewer().await.unwrap_err();

    match err {
        GithubError::RateLimited { resets_at: Some(t) } => {
            let wait = (t - before).num_seconds();
            assert!((55..=65).contains(&wait), "reset in {wait}s");
        }
        other => panic!("expected RateLimited with a time, got {other:?}"),
    }
}

#[tokio::test]
async fn a_bare_429_is_a_rate_limit_without_a_time() {
    let server = MockServer::start().await;
    mount_status(&server, ResponseTemplate::new(429)).await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(
        matches!(err, GithubError::RateLimited { resets_at: None }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_plain_403_is_just_an_http_error_not_a_rate_limit() {
    let server = MockServer::start().await;
    mount_status(&server, ResponseTemplate::new(403)).await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(matches!(err, GithubError::Http { status: 403 }), "{err:?}");
    assert!(!err.is_fatal());
}

#[tokio::test]
async fn a_rate_limit_reported_inside_a_200_response_is_still_a_rate_limit() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(200)
            .insert_header("x-ratelimit-reset", "1798110000")
            .set_body_json(
                json!({"errors": [{"type": "RATE_LIMITED", "message": "API rate limit exceeded"}]}),
            ),
    )
    .await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(
        matches!(err, GithubError::RateLimited { resets_at: Some(_) }),
        "{err:?}"
    );
}

#[tokio::test]
async fn graphql_errors_without_data_become_a_graphql_error_with_the_messages() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(200)
            .set_body_json(json!({"errors": [{"message": "boom"}, {"message": "bang"}]})),
    )
    .await;

    let err = client(&server).viewer().await.unwrap_err();

    match err {
        GithubError::Graphql { messages } => assert_eq!(messages, vec!["boom", "bang"]),
        other => panic!("expected Graphql, got {other:?}"),
    }
}

#[tokio::test]
async fn graphql_errors_alongside_data_do_not_fail_the_call() {
    let server = MockServer::start().await;
    let mut body = viewer_body();
    body["errors"] = json!([{"message": "one field was unavailable"}]);
    mount_status(&server, ResponseTemplate::new(200).set_body_json(body)).await;

    let info = client(&server).viewer().await.unwrap();

    assert_eq!(info.login, "octocat");
}

#[tokio::test]
async fn a_503_is_retried_once_and_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(viewer_body()))
        .mount(&server)
        .await;

    let info = client(&server).viewer().await.unwrap();

    assert_eq!(info.login, "octocat");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_503_twice_gives_up_after_exactly_two_attempts() {
    let server = MockServer::start().await;
    mount_status(&server, ResponseTemplate::new(503)).await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(matches!(err, GithubError::Http { status: 503 }), "{err:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_500_is_not_retried() {
    let server = MockServer::start().await;
    mount_status(&server, ResponseTemplate::new(500)).await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(matches!(err, GithubError::Http { status: 500 }), "{err:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_non_json_body_is_a_bad_response() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(200).set_body_string("<html>oops</html>"),
    )
    .await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(matches!(err, GithubError::BadResponse(_)), "{err:?}");
}

#[tokio::test]
async fn a_bad_timestamp_is_a_bad_response_not_a_panic() {
    let server = MockServer::start().await;
    let mut body = viewer_body();
    body["data"]["rateLimit"]["resetAt"] = json!("not a time");
    mount_status(&server, ResponseTemplate::new(200).set_body_json(body)).await;

    let err = client(&server).viewer().await.unwrap_err();

    assert!(matches!(err, GithubError::BadResponse(_)), "{err:?}");
}

#[tokio::test]
async fn an_unreachable_server_is_a_transport_error_and_never_mentions_the_token() {
    // Port 1 is reserved and nothing listens there.
    let client = Client::new(
        Token::new(SECRET),
        Url::parse("http://127.0.0.1:1/graphql").unwrap(),
    )
    .unwrap()
    .with_retry_delay(Duration::ZERO);

    let err = client.viewer().await.unwrap_err();

    assert!(matches!(err, GithubError::Transport(_)), "{err:?}");
    assert!(!format!("{err} {err:?}").contains(SECRET));
}

#[tokio::test]
async fn scopes_are_remembered_from_the_response_header() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(200)
            .insert_header("x-oauth-scopes", "repo, read:org")
            .set_body_json(viewer_body()),
    )
    .await;
    let client = client(&server);
    assert_eq!(client.token_scopes(), None, "nothing seen yet");

    client.viewer().await.unwrap();

    assert_eq!(client.token_scopes().as_deref(), Some("repo, read:org"));
}

#[tokio::test]
async fn a_classic_token_with_no_scopes_is_an_empty_string_not_none() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(200)
            .insert_header("x-oauth-scopes", "")
            .set_body_json(viewer_body()),
    )
    .await;
    let client = client(&server);

    client.viewer().await.unwrap();

    assert_eq!(client.token_scopes().as_deref(), Some(""));
}

#[tokio::test]
async fn tokens_that_do_not_report_scopes_leave_them_unknown() {
    let server = MockServer::start().await;
    mount_status(
        &server,
        ResponseTemplate::new(200).set_body_json(viewer_body()),
    )
    .await;
    let client = client(&server);

    client.viewer().await.unwrap();

    assert_eq!(client.token_scopes(), None);
}

#[test]
fn a_token_with_a_newline_is_rejected_before_any_request() {
    let result = Client::new(
        Token::new("ghp_abc\ndef"),
        Url::parse("http://127.0.0.1:1/graphql").unwrap(),
    );
    match result {
        Err(e) => {
            assert!(matches!(e, GithubError::InvalidToken), "{e:?}");
            assert!(e.is_fatal());
            assert!(!e.to_string().contains("ghp_abc"));
        }
        Ok(_) => panic!("a token containing a newline must be rejected"),
    }
}

#[test]
fn the_token_never_prints_its_secret() {
    let token = Token::new(SECRET);
    assert!(!format!("{token:?}").contains(SECRET));
    assert!(!format!("{token}").contains(SECRET));
    assert!(!format!("{token:#?}").contains(SECRET));
}
