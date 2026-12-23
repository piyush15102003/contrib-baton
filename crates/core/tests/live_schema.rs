//! Live schema check (HLD §7 risk "schema drift"). **Ignored by default**: it talks to the
//! real GitHub API. The weekly workflow `.github/workflows/live-schema.yml` runs it with
//! `cargo test -p contrib-baton-core --test live_schema -- --ignored`.
//!
//! Every query the tool sends is sent once, for real, against public data. A field GitHub
//! renamed or removed comes back as a GraphQL error and fails the test, long before a user
//! sees a broken report. Read-only like everything else: only `query` documents are sent.
//!
//! Env: `CONTRIB_BATON_LIVE_TOKEN` (falls back to `GITHUB_TOKEN`), optional
//! `CONTRIB_BATON_LIVE_LOGIN` (default `octocat`, a public account).

use chrono::Utc;
use contrib_baton_core::github::{Budget, Client, DEFAULT_ENDPOINT, Token};
use contrib_baton_core::issues::Source;
use contrib_baton_core::issues_stage::{label_query, merged_repo_queries};
use url::Url;

fn client() -> Client {
    let token = std::env::var("CONTRIB_BATON_LIVE_TOKEN")
        .or_else(|_| std::env::var("GITHUB_TOKEN"))
        .expect("set CONTRIB_BATON_LIVE_TOKEN or GITHUB_TOKEN");
    Client::new(Token::new(&token), Url::parse(DEFAULT_ENDPOINT).unwrap()).unwrap()
}

fn login() -> String {
    std::env::var("CONTRIB_BATON_LIVE_LOGIN").unwrap_or_else(|_| "octocat".to_string())
}

const PUBLIC_REPO: &str = "rust-lang/rust";

#[tokio::test]
#[ignore = "talks to the real GitHub API; run by the weekly live-schema workflow"]
async fn every_query_still_matches_githubs_schema() {
    let client = client();
    let mut budget = Budget::new();
    let login = login();
    let now = Utc::now();

    let open = client
        .open_prs(&login, &mut budget)
        .await
        .expect("SearchOpenPrs");
    assert!(
        open.stopped.is_none(),
        "SearchOpenPrs stopped: {:?}",
        open.stopped
    );

    client
        .stack_inputs(&login, &mut budget)
        .await
        .expect("StackInputs");

    let q = label_query("Rust", &login, now).unwrap();
    let source = Source::LabelSearch {
        language: "Rust".into(),
    };
    client
        .search_issues(&q, 5, &source, &mut budget, now)
        .await
        .expect("SearchIssues (label search)");
    let q = &merged_repo_queries(&[PUBLIC_REPO.to_string()])[0];
    client
        .search_issues(q, 5, &Source::MergedRepo, &mut budget, now)
        .await
        .expect("SearchIssues (repo search)");

    let stats = client
        .repo_stats(&[PUBLIC_REPO.to_string()], &mut budget)
        .await
        .expect("RepoStats");
    assert!(
        stats.stopped.is_none(),
        "RepoStats stopped: {:?}",
        stats.stopped
    );
    assert!(
        stats.items[0].1.is_some(),
        "RepoStats returned nothing for {PUBLIC_REPO}"
    );

    let trees = client
        .policy_trees(&[PUBLIC_REPO.to_string()], &mut budget)
        .await
        .expect("PolicyTrees");
    assert!(
        trees.stopped.is_none() && trees.items[0].found,
        "PolicyTrees"
    );

    println!(
        "live schema check used {} GraphQL points",
        budget.total_cost()
    );
}
