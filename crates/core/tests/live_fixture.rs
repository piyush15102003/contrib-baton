//! A recorded real response (LLD §12 "Live check", S-46, S-53): apache/datafusion#27837 on
//! 2026-12-23, scrubbed of logins and node IDs. It pins down two facts mocks cannot:
//!
//! * GitHub's GraphQL **does** expose `ACTION_REQUIRED` on a head commit's check suites
//!   (answers LLD open question Q1: no REST fallback is needed), and
//! * the timeline that exposed a bug in rule 4: the reviewer's threads predate the author's
//!   push and reply, and CI is waiting for a maintainer, so it is *their* turn.

mod common;

use chrono::{TimeZone, Utc};
use contrib_baton_core::github::Token;
use contrib_baton_core::model::*;
use contrib_baton_core::{RunConfig, run};
use serde_json::Value;
use url::Url;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/action_required.json")).unwrap()
}

#[test]
fn the_fixture_really_contains_action_required_suites() {
    let raw = include_str!("fixtures/action_required.json");
    assert!(raw.contains("\"conclusion\": \"ACTION_REQUIRED\""));
    assert!(
        !raw.contains("kosiew") && !raw.contains("piyush15102003"),
        "logins must stay scrubbed"
    );
}

#[tokio::test]
async fn a_real_action_required_pr_is_their_turn_with_the_ci_limbo_visible() {
    let server = MockServer::start().await;
    common::mount_quiet_extras(&server).await;
    Mock::given(method("POST"))
        .and(wiremock::matchers::body_string_contains(
            "query SearchOpenPrs",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture()))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();

    let report = run(RunConfig {
        token: Token::new("ghp_fixture"),
        login: Some("the-author".into()),
        db_path: dir.path().join("c.db"),
        endpoint: Url::parse(&format!("{}/graphql", server.uri())).unwrap(),
        now: Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap(),
        watch: Vec::new(),
        stack_override: Default::default(),
        rules: contrib_baton_core::policy::Rules::bundled(),
        issues: contrib_baton_core::issues_stage::IssueConfig {
            enabled: false,
            ..Default::default()
        },
    })
    .await
    .unwrap();

    assert!(
        report.your_turn.is_empty(),
        "nothing is waiting on the author: {:?}",
        report.your_turn
    );
    assert!(report.unknown.is_empty());
    let row = &report.their_turn[0];
    assert!(
        matches!(
            row.turn,
            Turn::TheirTurn {
                reason: TheirReason::CiApproval,
                ..
            }
        ),
        "{:?}",
        row.turn
    );
    assert_eq!(
        row.ci_limbo_since,
        Utc.with_ymd_and_hms(2026, 12, 22, 18, 11, 5).single()
    );
    assert_eq!(row.key.to_string(), "github:apache/datafusion#27837");
    // Eight workflows are all held for approval, and each was recorded as a pending sample.
    let store = contrib_baton_core::store::Store::open(&dir.path().join("c.db"));
    assert_eq!(store.pending_approvals().unwrap().len(), 8);
}
