//! Builders for GitHub-shaped JSON, shared by the integration tests.
//! Tests start from a quiet PR and change only the fields they care about.
#![allow(dead_code)] // each test binary uses a different subset

use serde_json::{Value, json};

/// A GraphQL `author` object.
pub fn author(login: &str) -> Value {
    json!({"__typename": "User", "login": login})
}

pub fn bot(login: &str) -> Value {
    json!({"__typename": "Bot", "login": login})
}

/// A quiet open PR: created 2026-12-01 00:00Z, one commit at 01:00Z, nothing else.
pub fn pr_node(repo: &str, number: u32) -> Value {
    json!({
        "__typename": "PullRequest",
        "number": number,
        "title": format!("PR {number}"),
        "url": format!("https://github.com/{repo}/pull/{number}"),
        "isDraft": false,
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-02T00:00:00Z",
        "mergeable": "MERGEABLE",
        "reviewDecision": null,
        "repository": {"nameWithOwner": repo},
        "latestOpinionatedReviews": {"totalCount": 0, "nodes": []},
        "reviews": {"nodes": []},
        "reviewThreads": {"totalCount": 0, "nodes": []},
        "comments": {"nodes": []},
        "commits": {"nodes": [{"commit": {
            "oid": "abc123",
            "committedDate": "2026-12-01T01:00:00Z",
            "checkSuites": {"totalCount": 0, "nodes": []}
        }}]}
    })
}

pub fn suite(id: &str, conclusion: Option<&str>, created: &str, updated: &str) -> Value {
    json!({
        "id": id,
        "status": "COMPLETED",
        "conclusion": conclusion,
        "createdAt": created,
        "updatedAt": updated,
        "app": {"slug": "github-actions"},
        "workflowRun": {"workflow": {"name": "CI"}}
    })
}

/// Put `suites` on the PR's head commit.
pub fn with_suites(mut pr: Value, suites: Vec<Value>) -> Value {
    let n = suites.len();
    pr["commits"]["nodes"][0]["commit"]["checkSuites"] = json!({"totalCount": n, "nodes": suites});
    pr
}

/// One page of search results. `cost` and `remaining` feed the budget guard.
pub fn search_page(
    nodes: Vec<Value>,
    next_cursor: Option<&str>,
    total: u32,
    cost: u32,
    remaining: u32,
) -> Value {
    json!({"data": {
        "rateLimit": {"cost": cost, "remaining": remaining, "resetAt": "2026-12-24T10:00:00Z"},
        "search": {
            "issueCount": total,
            "pageInfo": {"hasNextPage": next_cursor.is_some(), "endCursor": next_cursor},
            "nodes": nodes
        }
    }})
}

pub fn viewer_body(login: &str) -> Value {
    json!({"data": {
        "viewer": {"login": login},
        "rateLimit": {"cost": 1, "remaining": 4999, "limit": 5000, "resetAt": "2026-12-24T10:00:00Z"}
    }})
}

/// `rateLimit` block with zero cost, so tests written before Phase 2 keep their cost totals.
fn free_rate_limit() -> Value {
    json!({"cost": 0, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"})
}

/// Mount "quiet" answers for the Phase 2 stages: every repo has no policy files, and the user
/// has no merged PRs or repos. Lets older tests stay about what they were about.
pub async fn mount_quiet_extras(server: &wiremock::MockServer) {
    use wiremock::matchers::{body_string_contains, method};
    use wiremock::{Mock, ResponseTemplate};

    let mut trees = serde_json::Map::new();
    trees.insert("rateLimit".into(), free_rate_limit());
    for i in 0..20 {
        trees.insert(
            format!("r{i}"),
            json!({"root": {"entries": []}, "gh": null, "docs": null}),
        );
    }
    Mock::given(method("POST"))
        .and(body_string_contains("query PolicyTrees"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": trees})))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(body_string_contains("query StackInputs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "rateLimit": free_rate_limit(),
            "search": {"nodes": []},
            "user": {"repositories": {"nodes": []}}
        }})))
        .mount(server)
        .await;
}
