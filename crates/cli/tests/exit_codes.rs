//! `contrib-baton run`: one test per row of the LLD §9 exit-code table, plus the secrets
//! checks (S-39). The real binary, a fake GitHub, an isolated home folder.

use std::path::Path;

use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, body_string_contains, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "ghp_exit_code_secret";

fn pr(number: u32, conflicting: bool) -> Value {
    json!({
        "__typename": "PullRequest", "number": number, "title": format!("PR {number}"),
        "url": format!("https://github.com/acme/widgets/pull/{number}"),
        "isDraft": false, "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z",
        "mergeable": if conflicting { "CONFLICTING" } else { "MERGEABLE" }, "reviewDecision": null,
        "repository": {"nameWithOwner": "acme/widgets"},
        "latestOpinionatedReviews": {"totalCount": 0, "nodes": []},
        "reviews": {"nodes": []},
        "reviewThreads": {"totalCount": 0, "nodes": []},
        "comments": {"nodes": []},
        "commits": {"nodes": [{"commit": {"oid": "abc", "committedDate": "2026-12-01T01:00:00Z",
            "checkSuites": {"totalCount": 0, "nodes": []}}}]}
    })
}

fn page(nodes: Vec<Value>, next: Option<&str>, total: u32) -> Value {
    json!({"data": {
        "rateLimit": {"cost": 28, "remaining": 4971, "resetAt": "2026-12-24T10:00:00Z"},
        "search": {"issueCount": total,
            "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}, "nodes": nodes}
    }})
}

fn viewer() -> Value {
    json!({"data": {"viewer": {"login": "octocat"},
        "rateLimit": {"cost": 1, "remaining": 4999, "limit": 5000, "resetAt": "2026-12-24T10:00:00Z"}}})
}

async fn mount(server: &MockServer, query: &str, template: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(body_string_contains(format!("query {query}")))
        .respond_with(template)
        .mount(server)
        .await;
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// Quiet answers for the policy and stack stages (zero cost, so totals are unchanged).
async fn quiet_extras(server: &MockServer) {
    let free = json!({"cost": 0, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"});
    let mut trees = serde_json::Map::new();
    trees.insert("rateLimit".into(), free.clone());
    for i in 0..20 {
        trees.insert(
            format!("r{i}"),
            json!({"root": {"entries": []}, "gh": null, "docs": null}),
        );
    }
    mount(server, "PolicyTrees", ok(json!({"data": trees}))).await;
    mount(
        server,
        "StackInputs",
        ok(json!({"data": {"rateLimit": free, "search": {"nodes": []},
            "user": {"repositories": {"nodes": []}}}})),
    )
    .await;
}

/// A server with a viewer and one search page of `nodes`.
async fn healthy(nodes: Vec<Value>) -> MockServer {
    let server = MockServer::start().await;
    quiet_extras(&server).await;
    mount(&server, "Viewer", ok(viewer())).await;
    let total = nodes.len() as u32;
    mount(&server, "SearchOpenPrs", ok(page(nodes, None, total))).await;
    server
}

/// `contrib-baton` with an isolated home that is also the working directory.
fn baton(home: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("contrib-baton").unwrap();
    cmd.current_dir(home)
        .env("CONTRIB_BATON_HOME", home)
        .env("CONTRIB_BATON_API_URL", format!("{}/graphql", server.uri()))
        .env("GITHUB_TOKEN", SECRET)
        .env_remove("GH_TOKEN");
    cmd
}

fn texts(output: &std::process::Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

// ---- §9 row: all sections complete -> 0 ------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn exit_0_a_complete_run_writes_the_report_and_one_summary_line() {
    let server = healthy(vec![pr(1, true), pr(2, false), pr(3, false)]).await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    assert!(
        stdout.contains(
            "report.html — 1 your turn, 2 their turn, 0 unknown, 0 to claim (29 GraphQL points)"
        ),
        "{stdout}"
    );
    assert_eq!(
        stdout.trim().lines().count(),
        1,
        "one summary line: {stdout}"
    );
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(html.contains("merge conflict"), "{html}");
    assert!(html.contains("acme/widgets#2"));
    assert!(stderr.is_empty(), "no warnings expected: {stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_0_no_open_prs_shows_both_empty_states() {
    let server = healthy(vec![]).await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();

    assert_eq!(output.status.code(), Some(0));
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(html.contains("Nothing waiting on you."), "{html}");
    assert!(html.contains("Nothing waiting on others."));
}

// ---- §9 rows: incomplete -> 1 ----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn exit_1_a_rate_limit_after_page_one_writes_a_partial_report_with_a_banner() {
    let server = MockServer::start().await;
    quiet_extras(&server).await;
    mount(&server, "Viewer", ok(viewer())).await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"variables": {"after": null}})))
        .respond_with(ok(page(vec![pr(1, false)], Some("c1"), 143)))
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
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    assert!(stderr.contains("the report is incomplete"), "{stderr}");
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(
        html.contains("Incomplete: fetched 1 of 143 PRs — rate limited, resets"),
        "{html}"
    );
    assert!(
        html.contains("acme/widgets#1"),
        "what was fetched is still shown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_1_with_the_network_down_the_report_is_still_written() {
    let home = tempfile::tempdir().unwrap();
    let dead = MockServer::start().await;
    let output = baton(home.path(), &dead)
        .env("CONTRIB_BATON_API_URL", "http://127.0.0.1:1/graphql")
        .output()
        .unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(
        html.contains("Incomplete: could not reach GitHub"),
        "{html}"
    );
}

/// A server whose stack says "Rust", so the issue finder runs one label search.
async fn with_rust_stack(server: &MockServer) {
    let free = json!({"cost": 0, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"});
    mount(
        server,
        "StackInputs",
        ok(json!({"data": {"rateLimit": free, "search": {"nodes": []},
            "user": {"repositories": {"nodes": [{"primaryLanguage": {"name": "Rust"}}]}}}})),
    )
    .await;
    mount(server, "Viewer", ok(viewer())).await;
    mount(server, "SearchOpenPrs", ok(page(vec![], None, 0))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_1_when_the_issue_search_fails_claim_now_is_marked_incomplete() {
    let server = MockServer::start().await;
    with_rust_stack(&server).await;
    mount(&server, "SearchIssues", ResponseTemplate::new(500)).await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    assert!(
        stderr.contains("the report is incomplete: Claim now"),
        "{stderr}"
    );
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(html.contains("<h2>Claim now"), "{html}");
    assert!(
        html.contains("class=\"banner\" role=\"status\">Incomplete"),
        "{html}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_0_one_free_issue_is_listed_with_its_score() {
    let server = MockServer::start().await;
    with_rust_stack(&server).await;
    let issue = json!({"__typename": "Issue", "number": 5, "title": "Handle empty input",
        "url": "https://github.com/acme/lib/issues/5", "createdAt": "2026-12-23T00:00:00Z",
        "locked": false, "authorAssociation": "NONE", "author": {"__typename": "User", "login": "x"},
        "repository": {"nameWithOwner": "acme/lib", "pushedAt": "2026-12-23T00:00:00Z",
            "isArchived": false, "stargazerCount": 100, "primaryLanguage": {"name": "Rust"},
            "licenseInfo": {"spdxId": "MIT"}},
        "assignees": {"totalCount": 0}, "labels": {"nodes": [{"name": "good first issue"}]},
        "comments": {"nodes": []}, "closedByPullRequestsReferences": {"nodes": []},
        "timelineItems": {"nodes": []}});
    mount(
        &server,
        "SearchIssues",
        ok(json!({"data": {"rateLimit": {"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"},
            "search": {"issueCount": 1, "nodes": [issue]}}})),
    )
    .await;
    let mut trees = serde_json::Map::new();
    trees.insert(
        "rateLimit".into(),
        json!({"cost": 0, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"}),
    );
    trees.insert(
        "r0".into(),
        json!({"root": {"entries": []}, "gh": null, "docs": null}),
    );
    mount(&server, "PolicyTrees", ok(json!({"data": trees}))).await;
    mount(
        &server,
        "RepoStats",
        ok(json!({"data": {"rateLimit": {"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"},
            "r0": {"pushedAt": "2026-12-23T00:00:00Z", "pullRequests": {"nodes": []}}}})),
    )
    .await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    assert!(stdout.contains(", 1 to claim"), "{stdout}");
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(html.contains("acme/lib#5"), "{html}");
    assert!(html.contains("NO POLICY"), "{html}");
    assert!(html.contains("<td>freshness</td>"), "{html}");
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_2_bad_score_weights_are_a_config_error() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), "[score]\nfreshness = -1\n").unwrap();
    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);
    assert_eq!(output.status.code(), Some(2), "{stdout}{stderr}");
    assert!(
        stderr.contains("[score] freshness must be a number >= 0"),
        "{stderr}"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "no request before config is valid"
    );
}

// ---- §9 rows: fatal -> 2 ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn exit_2_no_token_prints_how_to_get_one_and_writes_nothing() {
    let server = healthy(vec![]).await;
    let home = tempfile::tempdir().unwrap();
    let empty_path = tempfile::tempdir().unwrap(); // no `gh` here

    let output = baton(home.path(), &server)
        .env_remove("GITHUB_TOKEN")
        .env("PATH", empty_path.path())
        .output()
        .unwrap();
    let (_, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr.contains("No GitHub token found. Set GITHUB_TOKEN, or run `gh auth login`."),
        "{stderr}"
    );
    assert!(
        stderr.contains("Public repos need no scopes; private repos need `repo`."),
        "{stderr}"
    );
    assert!(!home.path().join("report.html").exists());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_2_a_rejected_token_names_the_problem_and_writes_no_report() {
    let server = MockServer::start().await;
    quiet_extras(&server).await;
    mount(&server, "Viewer", ResponseTemplate::new(401)).await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (_, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr.contains("GitHub rejected the token (401). Check it hasn't expired."),
        "{stderr}"
    );
    assert!(
        !home.path().join("report.html").exists(),
        "no stale or empty report on a fatal error"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_2_an_unresolvable_login_says_what_to_set() {
    let server = MockServer::start().await;
    quiet_extras(&server).await;
    mount(
        &server,
        "Viewer",
        ok(json!({"errors": [{"message": "Resource not accessible by integration"}]})),
    )
    .await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (_, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr.contains("Set github.login in config.toml or pass --login."),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_login_flag_and_the_config_file_both_satisfy_that_requirement() {
    let server = MockServer::start().await;
    quiet_extras(&server).await;
    mount(
        &server,
        "SearchOpenPrs",
        ok(page(vec![pr(1, false)], None, 1)),
    )
    .await;

    let home = tempfile::tempdir().unwrap();
    let with_flag = baton(home.path(), &server)
        .args(["--login", "octocat"])
        .output()
        .unwrap();
    assert_eq!(with_flag.status.code(), Some(0), "{}", texts(&with_flag).1);

    let home2 = tempfile::tempdir().unwrap();
    std::fs::write(
        home2.path().join("config.toml"),
        "[github]\nlogin = \"octocat\"\n",
    )
    .unwrap();
    let with_config = baton(home2.path(), &server).output().unwrap();
    assert_eq!(
        with_config.status.code(),
        Some(0),
        "{}",
        texts(&with_config).1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_2_an_invalid_config_file_names_the_file() {
    let server = healthy(vec![]).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), "[github\n").unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (_, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr.contains("invalid config file") && stderr.contains("config.toml"),
        "{stderr}"
    );
    assert!(!home.path().join("report.html").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_2_a_report_that_cannot_be_written_names_the_path() {
    let server = healthy(vec![]).await;
    let home = tempfile::tempdir().unwrap();
    let unwritable = home.path().join("no-such-folder").join("report.html");

    let output = baton(home.path(), &server)
        .arg("--out")
        .arg(&unwritable)
        .output()
        .unwrap();
    let (_, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr.contains("cannot write the report to"), "{stderr}");
    assert!(stderr.contains("no-such-folder"), "{stderr}");
}

// ---- §9 row: cache problems do not change the exit code ---------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn exit_0_a_corrupt_cache_is_recovered_with_a_warning_on_stderr_and_in_the_report() {
    let server = healthy(vec![pr(1, false)]).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("cache.db"), b"garbage").unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (_, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0));
    assert!(stderr.contains("cache was reset"), "{stderr}");
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(
        html.contains("cache was reset"),
        "the report carries the warning too"
    );
}

// ---- options ----------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn out_flag_overrides_the_config_file_which_overrides_the_default() {
    let server = healthy(vec![]).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[report]\nout = \"from-config.html\"\n",
    )
    .unwrap();

    baton(home.path(), &server).assert().code(0);
    assert!(
        home.path().join("from-config.html").exists(),
        "config beats the default"
    );

    baton(home.path(), &server)
        .args(["run", "--out", "from-flag.html"])
        .assert()
        .code(0);
    assert!(
        home.path().join("from-flag.html").exists(),
        "flag beats config"
    );
    assert!(!home.path().join("report.html").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_classic_token_without_repo_scope_warns_on_stderr() {
    let server = MockServer::start().await;
    quiet_extras(&server).await;
    mount(
        &server,
        "Viewer",
        ok(viewer()).insert_header("x-oauth-scopes", "read:org"),
    )
    .await;
    mount(
        &server,
        "SearchOpenPrs",
        ok(page(vec![], None, 0)).insert_header("x-oauth-scopes", "read:org"),
    )
    .await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (_, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0), "a warning is not a failure");
    assert!(
        stderr.contains("Private repos not included: token lacks scope `repo`"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_report_is_never_left_half_written() {
    let server = healthy(vec![pr(1, false)]).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("report.html"), "OLD REPORT").unwrap();

    baton(home.path(), &server).assert().code(0);

    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(html.contains("acme/widgets#1") && !html.contains("OLD REPORT"));
    assert!(
        !home.path().join("report.html.tmp").exists(),
        "temp file is renamed away"
    );
}

// ---- secrets (S-39) ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_token_appears_nowhere_a_verbose_run_leaves_behind() {
    let server = healthy(vec![pr(1, true)]).await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server)
        .arg("--verbose")
        .output()
        .unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    assert!(
        !stdout.contains(SECRET) && !stderr.contains(SECRET),
        "token in output:\n{stderr}"
    );
    assert!(
        stderr.contains("DEBUG") || stderr.contains("token found"),
        "verbose logging should be on:\n{stderr}"
    );
    for entry in std::fs::read_dir(home.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(SECRET),
            "token found in a file the run wrote"
        );
    }
}

// ---- Phase 2: Repo policies ------------------------------------------------------------------

/// A fake GitHub that serves one PR in `acme/widgets`, whose CONTRIBUTING.md bans AI agents.
/// `blobs` is what the file-text request answers with.
async fn with_policy(blobs: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    let free = json!({"cost": 0, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"});
    mount(&server, "Viewer", ok(viewer())).await;
    mount(
        &server,
        "SearchOpenPrs",
        ok(page(vec![pr(1, false)], None, 1)),
    )
    .await;
    mount(
        &server,
        "StackInputs",
        ok(json!({"data": {"rateLimit": free, "search": {"nodes": []},
            "user": {"repositories": {"nodes": []}}}})),
    )
    .await;
    mount(
        &server,
        "PolicyTrees",
        ok(json!({"data": {
            "rateLimit": {"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"},
            "r0": {"root": {"entries": [
                {"name": "CONTRIBUTING.md", "type": "blob", "oid": "oid1", "size": 90}]},
                "gh": null, "docs": null}}})),
    )
    .await;
    mount(&server, "PolicyBlobs", blobs).await;
    server
}

fn ban_blob() -> ResponseTemplate {
    ok(json!({"data": {
        "rateLimit": {"cost": 1, "remaining": 4900, "resetAt": "2026-12-24T10:00:00Z"},
        "b0": {"object": {"text": "# Contributing\n\nExternal contributors are not allowed to drive agents in pull requests.\n"}}}}))
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_0_the_report_shows_each_repos_policy_with_its_quote_and_the_summary_counts_them() {
    let server = with_policy(ban_blob()).await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    assert!(stdout.contains("; 1 repos: 1 ban"), "{stdout}");
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(html.contains("flag solid\"><span>BAN"), "{html}");
    assert!(
        html.contains("External contributors are not allowed to drive agents in pull requests."),
        "{html}"
    );
    assert!(html.contains("https://github.com/acme/widgets/blob/HEAD/CONTRIBUTING.md"));
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_1_when_the_policy_files_cannot_be_read_even_though_the_pr_sections_are_complete() {
    let server = with_policy(ResponseTemplate::new(500)).await;
    let home = tempfile::tempdir().unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    assert!(
        stderr.contains("Repo policies"),
        "the warning names the section: {stderr}"
    );
    let html = std::fs::read_to_string(home.path().join("report.html")).unwrap();
    assert!(
        html.contains("Read its CONTRIBUTING yourself"),
        "never shown as safe: {html}"
    );
    assert!(html.contains("Nothing waiting on you.") || html.contains("acme/widgets#1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_2_a_local_rules_file_with_a_bad_regex_names_the_file_and_the_line() {
    let server = healthy(vec![]).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("rules.toml"),
        "version = 1\n\n[[policy]]\nid = \"mine\"\nlevel = \"ban\"\npriority = 90\nlabel = \"x\"\npattern = \"(unclosed\"\n",
    )
    .unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(2), "{stdout}{stderr}");
    assert!(stderr.contains("rules.toml"), "{stderr}");
    // The line of the `pattern =` that holds the bad regex (line 8), not where the rule starts.
    assert!(stderr.contains("rules.toml:8:"), "names the line: {stderr}");
    assert!(stderr.contains("mine"), "names the rule: {stderr}");
    assert!(
        !home.path().join("report.html").exists(),
        "nothing is written on exit 2"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_rules_file_can_turn_a_ban_into_something_else() {
    let server = with_policy(ban_blob()).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("rules.toml"),
        "disable = [\"ban-not-allowed-to-use\", \"ban-not-accepted\", \"ban-attest-no-ai\", \"ban-no-ai-contributions\"]\n",
    )
    .unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    assert!(!stdout.contains("1 ban"), "{stdout}");
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_repos_in_the_config_are_checked_and_a_malformed_one_is_a_warning() {
    let server = with_policy(ban_blob()).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[watch]\nrepos = [\"acme/widgets\", \"nonsense\"]\n",
    )
    .unwrap();

    let output = baton(home.path(), &server).output().unwrap();
    let (stdout, stderr) = texts(&output);

    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    assert!(stderr.contains("ignoring `nonsense`"), "{stderr}");
    assert!(
        stdout.contains("1 repos"),
        "the duplicate and the bad name are not counted: {stdout}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_run_reuses_the_cache_and_asks_for_no_file_text() {
    let server = with_policy(ban_blob()).await;
    let home = tempfile::tempdir().unwrap();

    for _ in 0..2 {
        let output = baton(home.path(), &server).output().unwrap();
        assert_eq!(output.status.code(), Some(0));
    }

    let blob_requests = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| String::from_utf8_lossy(&r.body).contains("query PolicyBlobs"))
        .count();
    assert_eq!(
        blob_requests, 1,
        "the second run served the verdict from the cache"
    );
}
