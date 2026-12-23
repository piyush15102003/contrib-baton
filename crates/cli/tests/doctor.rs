//! `contrib-baton doctor` end to end: the real binary against a fake GitHub (LLD §12).

use assert_cmd::Command;
use chrono::{TimeZone, Utc};
use contrib_baton_core::store::{RunStatus, Store};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "ghp_end_to_end_secret";

fn viewer_ok(scopes: Option<&str>) -> ResponseTemplate {
    let mut t = ResponseTemplate::new(200).set_body_json(json!({"data": {
        "viewer": {"login": "octocat"},
        "rateLimit": {"cost": 1, "remaining": 4983, "limit": 5000, "resetAt": "2026-12-24T10:00:00Z"}
    }}));
    if let Some(s) = scopes {
        t = t.insert_header("x-oauth-scopes", s);
    }
    t
}

async fn server_with(template: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(template)
        .mount(&server)
        .await;
    server
}

/// A `doctor` command with an isolated home, a fake token and no real `gh` on PATH.
fn doctor(home: &std::path::Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("contrib-baton").unwrap();
    cmd.arg("doctor")
        .env("CONTRIB_BATON_HOME", home)
        .env("CONTRIB_BATON_API_URL", format!("{}/graphql", server.uri()))
        .env("GITHUB_TOKEN", SECRET)
        .env_remove("GH_TOKEN");
    cmd
}

fn out(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_healthy_setup_passes_and_prints_every_check() {
    let server = server_with(viewer_ok(Some("repo, read:org"))).await;
    let home = tempfile::tempdir().unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("from GITHUB_TOKEN (scopes: repo, read:org)"),
        "{text}"
    );
    assert!(text.contains("octocat"), "{text}");
    assert!(text.contains("4,983 / 5,000 points, resets"), "{text}");
    assert!(text.contains("schema v3, 0 runs"), "{text}");
    assert!(text.contains("config"), "{text}");
    assert!(
        !text.contains(SECRET),
        "the token must never be printed:\n{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_without_the_repo_scope_warns_but_still_exits_zero() {
    let server = server_with(viewer_ok(Some("read:org"))).await;
    let home = tempfile::tempdir().unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert!(
        output.status.success(),
        "a warning must not fail doctor:\n{text}"
    );
    assert!(text.contains("warn"), "{text}");
    assert!(
        text.contains("private repos are skipped (missing scope: repo)"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_type_that_hides_its_scopes_is_not_a_warning() {
    let server = server_with(viewer_ok(None)).await;
    let home = tempfile::tempdir().unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("scopes: not reported by this token type"),
        "{text}"
    );
    assert!(!text.contains("missing scope"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_token_fails_with_exit_code_two() {
    let server = server_with(ResponseTemplate::new(401)).await;
    let home = tempfile::tempdir().unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("FAIL"), "{text}");
    assert!(text.contains("GitHub rejected the token"), "{text}");
    assert!(!text.contains(SECRET), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_token_anywhere_fails_with_a_helpful_message() {
    let server = server_with(viewer_ok(None)).await;
    let home = tempfile::tempdir().unwrap();
    let empty_path = tempfile::tempdir().unwrap(); // so `gh` cannot be found

    let output = doctor(home.path(), &server)
        .env_remove("GITHUB_TOKEN")
        .env("PATH", empty_path.path())
        .output()
        .unwrap();
    let text = out(&output);

    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("No GitHub token found"), "{text}");
    assert!(text.contains("GITHUB_TOKEN"), "{text}");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "no request may be sent without a token"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_github_fails_and_the_rest_of_doctor_still_runs() {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::cargo_bin("contrib-baton").unwrap();
    let output = cmd
        .arg("doctor")
        .env("CONTRIB_BATON_HOME", home.path())
        .env("CONTRIB_BATON_API_URL", "http://127.0.0.1:1/graphql")
        .env("GITHUB_TOKEN", SECRET)
        .output()
        .unwrap();
    let text = out(&output);

    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("could not reach GitHub"), "{text}");
    assert!(
        text.contains("cache"),
        "the cache check must still run:\n{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_config_file_fails_and_names_the_file() {
    let server = server_with(viewer_ok(Some("repo"))).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), "[github\nlogin = 1").unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("invalid config file"), "{text}");
    assert!(text.contains("config.toml"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_config_keys_warn_without_failing() {
    let server = server_with(viewer_ok(Some("repo"))).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), "mystery = 1\n").unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("unknown config key `mystery` ignored"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_login_that_differs_from_the_token_owner_is_flagged() {
    let server = server_with(viewer_ok(Some("repo"))).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[github]\nlogin = \"someone-else\"\n",
    )
    .unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert!(output.status.success(), "{text}");
    assert!(text.contains("config says `someone-else`"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn previous_runs_are_listed_newest_first() {
    let server = server_with(viewer_ok(Some("repo"))).await;
    let home = tempfile::tempdir().unwrap();
    {
        let store = Store::open(&home.path().join("cache.db"));
        let t = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
        let a = store.begin_run(t).unwrap();
        store
            .finish_run(a, RunStatus::Complete, 17, &[], t)
            .unwrap();
        let b = store.begin_run(t).unwrap();
        store
            .finish_run(b, RunStatus::Partial, 5, &["Their turn".into()], t)
            .unwrap();
    }

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert!(output.status.success(), "{text}");
    assert!(text.contains("schema v3, 2 runs"), "{text}");
    let newest = text.find("#2 ").expect(&text);
    let oldest = text.find("#1 ").expect(&text);
    assert!(newest < oldest, "newest run must come first:\n{text}");
    assert!(
        text.contains("partial 5 pts") && text.contains("complete 17 pts"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_cache_is_reset_with_a_warning_and_doctor_still_passes() {
    let server = server_with(viewer_ok(Some("repo"))).await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("cache.db"), b"not a database at all").unwrap();

    let output = doctor(home.path(), &server).output().unwrap();
    let text = out(&output);

    assert!(output.status.success(), "{text}");
    assert!(text.contains("cache was reset"), "{text}");
    assert!(home.path().join("cache.db.bak").exists());
}

#[test]
fn running_with_no_arguments_is_the_run_command_and_fails_cleanly_without_a_token() {
    // `run` is the default command, so this would hit the real GitHub if the environment
    // leaked through. Isolate it completely: no token variables, no `gh` on PATH, temp home.
    let home = tempfile::tempdir().unwrap();
    let empty_path = tempfile::tempdir().unwrap();
    let output = Command::cargo_bin("contrib-baton")
        .unwrap()
        .env("CONTRIB_BATON_HOME", home.path())
        .env("CONTRIB_BATON_API_URL", "http://127.0.0.1:1/graphql")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .env("PATH", empty_path.path())
        .current_dir(home.path())
        .output()
        .unwrap();
    let text = out(&output);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("No GitHub token found"), "{text}");
    assert!(
        !home.path().join("report.html").exists(),
        "no report without a token"
    );
}

#[test]
fn version_flag_works() {
    let output = Command::cargo_bin("contrib-baton")
        .unwrap()
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains(env!("CARGO_PKG_VERSION")));
}
