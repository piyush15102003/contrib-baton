//! Queries whose *shape* depends on how many repos we ask about.
//!
//! `graphql_client` generates types from a fixed `.graphql` file, so it cannot express "the
//! same sub-query for N repos". GraphQL aliases can (`r0: repository(...) r1: repository(...)`),
//! and one aliased request for 20 repos costs about one point instead of 20.
//!
//! The price is that these two queries are built as strings at run time. The guard rails:
//! * values (`owner`, `name`, object IDs) always travel as GraphQL **variables**, never
//!   spliced into the text, so a hostile repo name cannot change the query;
//! * [`check_read_only`] refuses any text that is not a plain `query`, and runs on every
//!   send (`tests/readonly.rs` also checks the builders' output);
//! * the response parsers below are plain functions over `serde_json::Value`, so they are
//!   tested without a network.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::GithubError;

/// Repos (or blobs) per request. Cost is charged per request, so bigger chunks are cheaper,
/// but GitHub also limits query complexity; 20 stays far below it.
pub const CHUNK: usize = 20;

/// The folders where projects keep contribution files. Root, `.github/` and `docs/`.
const DIRS: [(&str, &str); 3] = [("root", ""), ("gh", ".github"), ("docs", "docs")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// `""`, `".github"` or `"docs"`.
    pub dir: String,
    pub name: String,
    pub oid: String,
    pub size: Option<u64>,
}

impl TreeEntry {
    /// Path inside the repo, e.g. `.github/CONTRIBUTING.md`.
    pub fn path(&self) -> String {
        if self.dir.is_empty() {
            self.name.clone()
        } else {
            format!("{}/{}", self.dir, self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoTree {
    pub repo: String,
    /// `false` = GitHub said the repo does not exist or is not visible to this token.
    pub found: bool,
    /// Files only (sub-folders are dropped).
    pub entries: Vec<TreeEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRequest {
    pub repo: String,
    pub oid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobText {
    pub repo: String,
    pub oid: String,
    pub text: String,
}

/// `owner/name` with only the characters GitHub allows.
pub fn is_valid_repo(s: &str) -> bool {
    let Some((owner, name)) = s.split_once('/') else {
        return false;
    };
    let ok = |part: &str, max: usize| {
        !part.is_empty()
            && part.len() <= max
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    ok(owner, 39) && ok(name, 100) && !name.contains('/')
}

/// Refuse anything that is not a read-only `query` (HLD §6: this tool never writes).
pub fn check_read_only(query: &str) -> Result<(), GithubError> {
    let lower = query.to_ascii_lowercase();
    if !query.trim_start().starts_with("query ")
        || lower.contains("mutation")
        || lower.contains("subscription")
    {
        return Err(GithubError::BadResponse(
            "refused to send a GraphQL document that is not a plain query".to_string(),
        ));
    }
    Ok(())
}

fn split(repo: &str) -> (&str, &str) {
    repo.split_once('/').unwrap_or((repo, ""))
}

/// One request listing the three folders of each repo. Returns the query text and variables.
pub fn trees_request(repos: &[&str]) -> (String, Map<String, Value>) {
    let mut params = Vec::new();
    let mut body = String::new();
    let mut vars = Map::new();
    for (i, repo) in repos.iter().enumerate() {
        let (owner, name) = split(repo);
        params.push(format!("$o{i}: String!, $n{i}: String!"));
        vars.insert(format!("o{i}"), json!(owner));
        vars.insert(format!("n{i}"), json!(name));
        body.push_str(&format!("r{i}: repository(owner: $o{i}, name: $n{i}) {{ "));
        for (alias, dir) in DIRS {
            let expr = if dir.is_empty() {
                "HEAD:".to_string()
            } else {
                format!("HEAD:{dir}")
            };
            body.push_str(&format!(
                "{alias}: object(expression: \"{expr}\") {{ ... on Tree {{ entries {{ name type oid size }} }} }} "
            ));
        }
        body.push_str("} ");
    }
    let query = format!(
        "query PolicyTrees({}) {{ rateLimit {{ cost remaining resetAt }} {body}}}",
        params.join(", ")
    );
    (query, vars)
}

pub fn parse_trees(data: &Value, repos: &[&str]) -> Vec<RepoTree> {
    repos
        .iter()
        .enumerate()
        .map(|(i, repo)| {
            let node = &data[format!("r{i}")];
            if node.is_null() {
                return RepoTree {
                    repo: repo.to_string(),
                    found: false,
                    entries: Vec::new(),
                };
            }
            let mut entries = Vec::new();
            for (alias, dir) in DIRS {
                for e in node[alias]["entries"].as_array().into_iter().flatten() {
                    if e["type"].as_str() != Some("blob") {
                        continue;
                    }
                    let (Some(name), Some(oid)) = (e["name"].as_str(), e["oid"].as_str()) else {
                        continue;
                    };
                    entries.push(TreeEntry {
                        dir: dir.to_string(),
                        name: name.to_string(),
                        oid: oid.to_string(),
                        size: e["size"].as_u64(),
                    });
                }
            }
            RepoTree {
                repo: repo.to_string(),
                found: true,
                entries,
            }
        })
        .collect()
}

/// One request fetching the text of specific blobs, addressed by object ID.
pub fn blobs_request(reqs: &[BlobRequest]) -> (String, Map<String, Value>) {
    let mut params = Vec::new();
    let mut body = String::new();
    let mut vars = Map::new();
    for (i, r) in reqs.iter().enumerate() {
        let (owner, name) = split(&r.repo);
        params.push(format!(
            "$o{i}: String!, $n{i}: String!, $i{i}: GitObjectID!"
        ));
        vars.insert(format!("o{i}"), json!(owner));
        vars.insert(format!("n{i}"), json!(name));
        vars.insert(format!("i{i}"), json!(r.oid));
        body.push_str(&format!(
            "b{i}: repository(owner: $o{i}, name: $n{i}) {{ object(oid: $i{i}) {{ ... on Blob {{ text }} }} }} "
        ));
    }
    let query = format!(
        "query PolicyBlobs({}) {{ rateLimit {{ cost remaining resetAt }} {body}}}",
        params.join(", ")
    );
    (query, vars)
}

/// Blobs that came back with text. Missing or binary blobs are simply absent.
pub fn parse_blobs(data: &Value, reqs: &[BlobRequest]) -> Vec<BlobText> {
    reqs.iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let text = data[format!("b{i}")]["object"]["text"].as_str()?;
            Some(BlobText {
                repo: r.repo.clone(),
                oid: r.oid.clone(),
                text: text.to_string(),
            })
        })
        .collect()
}

/// `rateLimit { cost remaining resetAt }` from a raw `data` object.
pub fn rate_limit(data: &Value) -> Option<(u32, u32, chrono::DateTime<chrono::Utc>)> {
    let r = &data["rateLimit"];
    let cost = u32::try_from(r["cost"].as_i64()?).ok()?;
    let remaining = u32::try_from(r["remaining"].as_i64()?).ok()?;
    let reset = chrono::DateTime::parse_from_rfc3339(r["resetAt"].as_str()?).ok()?;
    Some((cost, remaining, reset.with_timezone(&chrono::Utc)))
}

/// Group blob requests so one repo's several files travel together (purely cosmetic: it keeps
/// requests deterministic for tests).
pub fn group_by_repo(reqs: Vec<BlobRequest>) -> Vec<BlobRequest> {
    let mut by: BTreeMap<String, Vec<BlobRequest>> = BTreeMap::new();
    for r in reqs {
        by.entry(r.repo.clone()).or_default().push(r);
    }
    by.into_values().flatten().collect()
}

/// Associations of people outside a project (PRD R4 "outside merge rate").
const OUTSIDE: [&str; 4] = [
    "CONTRIBUTOR",
    "FIRST_TIME_CONTRIBUTOR",
    "FIRST_TIMER",
    "NONE",
];

/// One request with each repo's last push and its 20 most recently updated closed PRs
/// (merged or not), for the review-speed and outside-merge-rate score terms.
pub fn stats_request(repos: &[&str]) -> (String, Map<String, Value>) {
    let mut params = Vec::new();
    let mut body = String::new();
    let mut vars = Map::new();
    for (i, repo) in repos.iter().enumerate() {
        let (owner, name) = split(repo);
        params.push(format!("$o{i}: String!, $n{i}: String!"));
        vars.insert(format!("o{i}"), json!(owner));
        vars.insert(format!("n{i}"), json!(name));
        body.push_str(&format!(
            "r{i}: repository(owner: $o{i}, name: $n{i}) {{ pushedAt pullRequests(states: [MERGED, CLOSED], first: 20, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{ nodes {{ createdAt mergedAt authorAssociation author {{ __typename login }} }} }} }} "
        ));
    }
    let query = format!(
        "query RepoStats({}) {{ rateLimit {{ cost remaining resetAt }} {body}}}",
        params.join(", ")
    );
    (query, vars)
}

fn time(v: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
}

/// Per repo: `Some(stats)`, or `None` when GitHub returned nothing for it. Bot PRs (dependabot
/// and friends) are left out: they are not outside contributors and would flatter the rate.
pub fn parse_stats(data: &Value, repos: &[&str]) -> Vec<(String, Option<crate::score::RepoStats>)> {
    repos
        .iter()
        .enumerate()
        .map(|(i, repo)| {
            let r = &data[format!("r{i}")];
            if r.is_null() {
                return (repo.to_string(), None);
            }
            let mut stats = crate::score::RepoStats {
                pushed_at: time(&r["pushedAt"]),
                ..Default::default()
            };
            for pr in r["pullRequests"]["nodes"].as_array().into_iter().flatten() {
                let author = &pr["author"];
                let bot = author["__typename"] == "Bot"
                    || author["login"]
                        .as_str()
                        .is_some_and(|l| l.ends_with("[bot]"));
                if bot {
                    continue;
                }
                let merged = time(&pr["mergedAt"]);
                let outside = pr["authorAssociation"]
                    .as_str()
                    .is_some_and(|a| OUTSIDE.contains(&a));
                if !outside {
                    continue; // a maintainer's own PR says nothing about outside review speed
                }
                if let (Some(created), Some(merged)) = (time(&pr["createdAt"]), merged) {
                    stats
                        .merged_hours
                        .push((merged - created).num_seconds() as f64 / 3600.0);
                }
                {
                    if merged.is_some() {
                        stats.outside_merged += 1;
                    } else {
                        stats.outside_closed_unmerged += 1;
                    }
                }
            }
            (repo.to_string(), Some(stats))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stats_query_is_read_only_and_carries_names_as_variables() {
        let (query, vars) = stats_request(&["acme/widgets", "o/n"]);
        check_read_only(&query).unwrap();
        assert!(query.starts_with("query RepoStats($o0: String!, $n0: String!, $o1"));
        assert!(!query.contains("acme") && !query.contains("widgets"));
        assert_eq!(vars["o0"], "acme");
        assert_eq!(vars["n1"], "n");
    }

    #[test]
    fn stats_count_outsiders_and_merge_times_and_skip_bots() {
        let data = json!({
            "r0": {"pushedAt": "2026-12-20T00:00:00Z", "pullRequests": {"nodes": [
                {"createdAt": "2026-12-01T00:00:00Z", "mergedAt": "2026-12-02T00:00:00Z",
                 "authorAssociation": "CONTRIBUTOR", "author": {"__typename": "User", "login": "a"}},
                {"createdAt": "2026-12-01T00:00:00Z", "mergedAt": null,
                 "authorAssociation": "FIRST_TIME_CONTRIBUTOR", "author": {"__typename": "User", "login": "b"}},
                {"createdAt": "2026-12-01T00:00:00Z", "mergedAt": "2026-12-01T12:00:00Z",
                 "authorAssociation": "MEMBER", "author": {"__typename": "User", "login": "c"}},
                {"createdAt": "2026-12-01T00:00:00Z", "mergedAt": "2026-12-01T01:00:00Z",
                 "authorAssociation": "NONE", "author": {"__typename": "Bot", "login": "dependabot"}}
            ]}},
            "r1": null
        });
        let out = parse_stats(&data, &["acme/widgets", "gone/repo"]);
        let s = out[0].1.as_ref().unwrap();
        assert_eq!(s.merged_hours, vec![24.0], "only outsider merges count");
        assert_eq!((s.outside_merged, s.outside_closed_unmerged), (1, 1));
        assert!(s.pushed_at.is_some());
        assert_eq!(out[1], ("gone/repo".to_string(), None));
    }

    #[test]
    fn repo_names_are_validated() {
        for ok in ["apache/datafusion", "a/b", "o/n.js", "x_y/z-w"] {
            assert!(is_valid_repo(ok), "{ok}");
        }
        for bad in [
            "", "noslash", "a/b/c", "/x", "x/", "a b/c", "a/b\"c", "a/{b}",
        ] {
            assert!(!is_valid_repo(bad), "{bad}");
        }
    }

    #[test]
    fn the_read_only_guard_accepts_queries_and_refuses_everything_else() {
        assert!(check_read_only("query Q { a }").is_ok());
        assert!(check_read_only("mutation M { a }").is_err());
        assert!(check_read_only("query Q { a } mutation M { b }").is_err());
        assert!(check_read_only("subscription S { a }").is_err());
        assert!(check_read_only("{ a }").is_err());
    }

    #[test]
    fn built_queries_are_plain_queries_and_never_contain_the_repo_name() {
        let hostile = ["o\"}) { evil } #/n", "ok/repo"];
        let (q, vars) = trees_request(&hostile);
        check_read_only(&q).unwrap();
        assert!(
            !q.contains("evil"),
            "values travel as variables, not text: {q}"
        );
        assert_eq!(vars["o0"], "o\"}) { evil } #");
        assert_eq!(vars["n1"], "repo");

        let (q, vars) = blobs_request(&[BlobRequest {
            repo: "a/b".into(),
            oid: "abc123".into(),
        }]);
        check_read_only(&q).unwrap();
        assert!(!q.contains("abc123"));
        assert_eq!(vars["i0"], "abc123");
    }

    #[test]
    fn the_trees_response_keeps_only_files_and_remembers_the_folder() {
        let data = json!({
            "r0": {
                "root": {"entries": [
                    {"name": "CONTRIBUTING.md", "type": "blob", "oid": "o1", "size": 120},
                    {"name": "src", "type": "tree", "oid": "o2", "size": 0}]},
                "gh": {"entries": [{"name": "PULL_REQUEST_TEMPLATE.md", "type": "blob", "oid": "o3", "size": 9}]},
                "docs": null
            },
            "r1": null
        });
        let trees = parse_trees(&data, &["a/b", "c/d"]);
        assert!(trees[0].found && !trees[1].found);
        let paths: Vec<String> = trees[0].entries.iter().map(TreeEntry::path).collect();
        assert_eq!(
            paths,
            ["CONTRIBUTING.md", ".github/PULL_REQUEST_TEMPLATE.md"]
        );
        assert_eq!(trees[0].entries[0].size, Some(120));
    }

    #[test]
    fn blobs_without_text_are_dropped() {
        let reqs = vec![
            BlobRequest {
                repo: "a/b".into(),
                oid: "x".into(),
            },
            BlobRequest {
                repo: "a/b".into(),
                oid: "y".into(),
            },
        ];
        let data = json!({"b0": {"object": {"text": "hello"}}, "b1": {"object": {}}});
        let blobs = parse_blobs(&data, &reqs);
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[0].text, "hello");
    }

    #[test]
    fn rate_limit_is_read_from_the_data_block() {
        let data =
            json!({"rateLimit": {"cost": 1, "remaining": 4998, "resetAt": "2026-12-24T10:00:00Z"}});
        let (cost, remaining, _) = rate_limit(&data).unwrap();
        assert_eq!((cost, remaining), (1, 4998));
        assert!(rate_limit(&json!({})).is_none());
    }
}
