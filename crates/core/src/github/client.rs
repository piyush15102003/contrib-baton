//! The one file that talks to the network.
//!
//! [`Client::post_query`] is **private** and is the only function in the workspace that
//! sends an HTTP request. It is generic over `GraphQLQuery`, and every query document is a
//! `query` (never a `mutation`), so nothing here can change anything on GitHub.
//! `tests/readonly.rs` checks both facts so they cannot rot unnoticed.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use graphql_client::GraphQLQuery;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::Value;
use url::Url;

use super::budget::Budget;
use super::convert::{self, conclusion_from_suite_starts};
use super::dynamic::{self, BlobRequest, BlobText, RepoTree};
use super::queries::{
    self, SearchIssues, SearchOpenPrs, StackInputs, SuiteStarts, Viewer, search_issues,
    search_open_prs, stack_inputs, suite_starts,
};
use super::{
    GithubError, OpenPrs, Partial, RateLimitInfo, SuiteStart, Token, ViewerInfo, is_valid_login,
};

pub const DEFAULT_ENDPOINT: &str = "https://api.github.com/graphql";

/// GitHub search never returns more than 1000 results: 20 pages of 50.
const SEARCH_CAP: u32 = 1000;
const MAX_PAGES: usize = 20;

pub struct Client {
    http: reqwest::Client,
    endpoint: Url,
    /// Built once from the token and marked *sensitive*, so even reqwest's own debug
    /// output prints `Sensitive` instead of the secret.
    auth: HeaderValue,
    retry_delay: Duration,
    /// `X-OAuth-Scopes` from the most recent response. `None` = the header was never seen
    /// (fine-grained and Actions tokens don't send it); `Some("")` = a classic token
    /// with no scopes.
    last_scopes: Mutex<Option<String>>,
}

/// A failed attempt, plus whether trying once more is sensible.
struct Failure {
    error: GithubError,
    retryable: bool,
}

impl Client {
    pub fn new(token: Token, endpoint: Url) -> Result<Client, GithubError> {
        let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|_| GithubError::InvalidToken)?;
        auth.set_sensitive(true);
        let http = reqwest::Client::builder()
            .user_agent(concat!("contrib-baton/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| GithubError::Transport(describe(&e)))?;
        Ok(Client {
            http,
            endpoint,
            auth,
            retry_delay: Duration::from_secs(2),
            last_scopes: Mutex::new(None),
        })
    }

    /// Test hook: shorten the pause before the single retry.
    #[doc(hidden)]
    pub fn with_retry_delay(mut self, delay: Duration) -> Client {
        self.retry_delay = delay;
        self
    }

    /// The token's scopes as reported by the last response, if the token type reports them.
    pub fn token_scopes(&self) -> Option<String> {
        self.last_scopes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Who the token belongs to, and the API budget left. Used by `doctor`.
    pub async fn viewer(&self) -> Result<ViewerInfo, GithubError> {
        let (data, partial) = self
            .post_query::<Viewer>(queries::viewer::Variables)
            .await?;
        if !partial.is_empty() {
            tracing::warn!(errors = ?partial, "GitHub returned errors alongside the viewer data");
        }
        let rate = data.rate_limit.ok_or_else(|| {
            GithubError::BadResponse("the response had no rateLimit block".to_string())
        })?;
        Ok(ViewerInfo {
            login: data.viewer.login,
            rate_limit: RateLimitInfo {
                cost: to_u32("cost", rate.cost)?,
                remaining: to_u32("remaining", rate.remaining)?,
                limit: to_u32("limit", rate.limit)?,
                resets_at: parse_time(&rate.reset_at)?,
            },
        })
    }

    /// Every open PR authored by `login`, paged and de-duplicated.
    ///
    /// Returns `Err` only for a fatal problem (a rejected token). Anything else that stops
    /// paging part-way is reported in `OpenPrs::stopped` **together with the pages already
    /// fetched**: a rate limit on page 3 must not throw away pages 1 and 2 (review F2).
    pub async fn open_prs(&self, login: &str, budget: &mut Budget) -> Result<OpenPrs, GithubError> {
        if !is_valid_login(login) {
            return Err(GithubError::InvalidLogin(login.to_string()));
        }
        let query = format!("is:pr is:open archived:false author:{login} sort:created-asc");
        let mut out = OpenPrs::default();
        let mut seen = HashSet::new();
        let mut after: Option<String> = None;

        // GitHub search returns at most 1000 results = 20 pages of 50.
        for _ in 0..MAX_PAGES {
            if let Err(e) = budget.allow() {
                out.stopped = Some(e);
                break;
            }
            let variables = search_open_prs::Variables {
                q: query.clone(),
                after: after.clone(),
            };
            let (data, errors) = match self.post_query::<SearchOpenPrs>(variables).await {
                Ok(ok) => ok,
                Err(e) if e.is_fatal() => return Err(e),
                Err(e) => {
                    out.stopped = Some(e);
                    break;
                }
            };

            if let Some(rate) = &data.rate_limit {
                match parse_budget(rate.cost, rate.remaining, &rate.reset_at) {
                    Ok((cost, remaining, resets_at)) => budget.record(cost, remaining, resets_at),
                    Err(e) => tracing::warn!(error = %e, "ignoring an unreadable rateLimit block"),
                }
            }

            out.total = u32::try_from(data.search.issue_count).unwrap_or(u32::MAX);
            let page = convert::convert_page(data.search.nodes.unwrap_or_default(), &errors);
            out.unreadable += page.unreadable;
            for pr in page.prs {
                if seen.insert(pr.key.clone()) {
                    out.prs.push(pr);
                }
            }

            let info = data.search.page_info;
            match (info.has_next_page, info.end_cursor) {
                (true, Some(cursor)) => after = Some(cursor),
                _ => break,
            }
        }

        if out.total > SEARCH_CAP {
            out.warnings
                .push(format!("search capped at {SEARCH_CAP} open PRs"));
        }
        Ok(out)
    }

    /// For check suites recorded as waiting for approval: has a run started since?
    /// (Approval-wait samples, LLD §7.6.) Asks for at most 100 suites per request.
    pub async fn suite_starts(
        &self,
        ids: &[String],
        budget: &mut Budget,
    ) -> Result<Vec<SuiteStart>, GithubError> {
        let mut out = Vec::new();
        for chunk in ids.chunks(100) {
            budget.allow()?;
            let variables = suite_starts::Variables {
                ids: chunk.to_vec(),
            };
            let (data, _errors) = self.post_query::<SuiteStarts>(variables).await?;
            if let Some(rate) = &data.rate_limit
                && let Ok((cost, remaining, resets_at)) =
                    parse_budget(rate.cost, rate.remaining, &rate.reset_at)
            {
                budget.record(cost, remaining, resets_at);
            }
            for node in data.nodes.into_iter().flatten() {
                if let suite_starts::SuiteStartsNodes::CheckSuite(s) = node {
                    let started = s
                        .check_runs
                        .and_then(|c| c.nodes)
                        .and_then(|n| n.into_iter().flatten().next())
                        .and_then(|r| r.started_at)
                        .and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
                        .map(|t| t.with_timezone(&Utc));
                    out.push(SuiteStart {
                        id: s.id,
                        conclusion: s.conclusion.as_ref().and_then(conclusion_from_suite_starts),
                        first_run_started_at: started,
                    });
                }
            }
        }
        Ok(out)
    }

    /// What the stack is inferred from: languages and topics of repos where the user's PRs
    /// were merged, and languages of the user's own repos. One request, `StackInputs`.
    pub async fn stack_inputs(
        &self,
        login: &str,
        budget: &mut Budget,
    ) -> Result<crate::stack::StackInputs, GithubError> {
        if !is_valid_login(login) {
            return Err(GithubError::InvalidLogin(login.to_string()));
        }
        budget.allow()?;
        let variables = stack_inputs::Variables {
            login: login.to_string(),
            // `-user:` leaves out the user's own repos: those count as "owned", at weight 1.
            merged: format!("is:pr is:merged author:{login} -user:{login} sort:updated-desc"),
        };
        let (data, _errors) = self.post_query::<StackInputs>(variables).await?;
        if let Some(rate) = &data.rate_limit
            && let Ok((cost, remaining, resets_at)) =
                parse_budget(rate.cost, rate.remaining, &rate.reset_at)
        {
            budget.record(cost, remaining, resets_at);
        }
        let mut inputs = crate::stack::StackInputs::default();
        for node in data.search.nodes.into_iter().flatten().flatten() {
            if let stack_inputs::StackInputsSearchNodes::PullRequest(pr) = node {
                inputs.merged.push(crate::stack::MergedPr {
                    repo: pr.repository.name_with_owner,
                    language: pr.repository.primary_language.map(|l| l.name),
                    topics: pr
                        .repository
                        .repository_topics
                        .nodes
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|n| n.topic.name)
                        .collect(),
                });
            }
        }
        if let Some(user) = data.user {
            inputs.owned_languages = user
                .repositories
                .nodes
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|r| r.primary_language.map(|l| l.name))
                .collect();
        }
        Ok(inputs)
    }

    /// Send one query, with a single retry for transient failures.
    ///
    /// Returns the data plus any GraphQL `errors` that came *with* data (a partial result:
    /// callers decide what to do with the affected nodes). Errors *without* data are
    /// returned as `Err`.
    async fn post_query<Q: GraphQLQuery>(
        &self,
        variables: Q::Variables,
    ) -> Result<(Q::ResponseData, Vec<graphql_client::Error>), GithubError> {
        let body = Q::build_query(variables);
        let value = self.execute(&body).await?;
        let response: graphql_client::Response<Q::ResponseData> = serde_json::from_value(value)
            .map_err(|e| GithubError::BadResponse(format!("could not decode the response: {e}")))?;
        // Errors that come WITH data are a partial result: the caller decides which parts of
        // the data they affect (the `path` of each error says). Errors without data are failures.
        let errors = response.errors.unwrap_or_default();
        match response.data {
            Some(data) => Ok((data, errors)),
            None => Err(GithubError::Graphql {
                messages: if errors.is_empty() {
                    vec!["the response had neither data nor errors".to_string()]
                } else {
                    errors.into_iter().map(|e| e.message).collect()
                },
            }),
        }
    }

    /// Send a body, retrying once for transient failures, and map GitHub's rate-limit signals.
    /// Shared by the typed queries and the aliased ones, so both get identical behaviour.
    async fn execute<B: serde::Serialize>(&self, body: &B) -> Result<Value, GithubError> {
        let mut retried = false;
        let (value, headers) = loop {
            match self.send_raw(body).await {
                Ok(ok) => break ok,
                Err(failure) if failure.retryable && !retried => {
                    retried = true;
                    tracing::debug!(error = %failure.error, "transient failure, retrying once");
                    tokio::time::sleep(self.retry_delay).await;
                }
                Err(failure) => return Err(failure.error),
            }
        };

        // GitHub can report a rate limit as HTTP 200 with `errors[].type == "RATE_LIMITED"`.
        if has_error_type(&value, "RATE_LIMITED") {
            return Err(GithubError::RateLimited {
                resets_at: header_reset(&headers),
            });
        }
        Ok(value)
    }

    /// Send a runtime-built, aliased query (see `dynamic.rs`) and return its `data` object.
    /// Per-alias errors (e.g. a repo that does not exist) come back as `null` aliases, which
    /// the parsers treat as "not found"; only a response with no `data` at all is an error.
    async fn post_dynamic(
        &self,
        query: String,
        variables: serde_json::Map<String, Value>,
    ) -> Result<Value, GithubError> {
        dynamic::check_read_only(&query)?;
        let body = serde_json::json!({ "query": query, "variables": variables });
        let value = self.execute(&body).await?;
        match value.get("data") {
            Some(data) if data.is_object() => Ok(data.clone()),
            _ => {
                let messages: Vec<String> = value["errors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["message"].as_str().map(String::from))
                    .collect();
                Err(GithubError::Graphql {
                    messages: if messages.is_empty() {
                        vec!["the response had neither data nor errors".to_string()]
                    } else {
                        messages
                    },
                })
            }
        }
    }

    /// Candidate issues for one search string (LLD issue-finder D1/D2). One request.
    pub async fn search_issues(
        &self,
        query: &str,
        first: i64,
        source: &crate::issues::Source,
        budget: &mut Budget,
        now: DateTime<Utc>,
    ) -> Result<Vec<crate::issues::IssueSnapshot>, GithubError> {
        budget.allow()?;
        let variables = search_issues::Variables {
            q: query.to_string(),
            first,
        };
        let (data, errors) = self.post_query::<SearchIssues>(variables).await?;
        if !errors.is_empty() {
            tracing::debug!(?errors, "GitHub returned errors alongside the issue search");
        }
        if let Some(rate) = &data.rate_limit
            && let Ok((cost, remaining, resets_at)) =
                parse_budget(rate.cost, rate.remaining, &rate.reset_at)
        {
            budget.record(cost, remaining, resets_at);
        }
        let nodes = data.search.nodes.unwrap_or_default();
        Ok(super::issue_convert::convert(nodes, source, now))
    }

    /// Last push and recent closed PRs per repo, 20 repos per request (score inputs).
    pub async fn repo_stats(
        &self,
        repos: &[String],
        budget: &mut Budget,
    ) -> Result<Partial<(String, Option<crate::score::RepoStats>)>, GithubError> {
        let valid: Vec<&str> = repos
            .iter()
            .map(String::as_str)
            .filter(|r| dynamic::is_valid_repo(r))
            .collect();
        let mut out = Partial::default();
        for chunk in valid.chunks(dynamic::CHUNK) {
            if let Err(e) = budget.allow() {
                out.stopped = Some(e);
                break;
            }
            let (query, vars) = dynamic::stats_request(chunk);
            match self.post_dynamic(query, vars).await {
                Ok(data) => {
                    if let Some((cost, remaining, resets_at)) = dynamic::rate_limit(&data) {
                        budget.record(cost, remaining, resets_at);
                    }
                    out.items.extend(dynamic::parse_stats(&data, chunk));
                }
                Err(e) if e.is_fatal() => return Err(e),
                Err(e) => {
                    out.stopped = Some(e);
                    break;
                }
            }
        }
        Ok(out)
    }

    /// The contribution-file listing of each repo (root, `.github/`, `docs/`), 20 repos per
    /// request. Returns what it got before any non-fatal failure, plus that failure.
    pub async fn policy_trees(
        &self,
        repos: &[String],
        budget: &mut Budget,
    ) -> Result<Partial<RepoTree>, GithubError> {
        let valid: Vec<&str> = repos
            .iter()
            .map(String::as_str)
            .filter(|r| dynamic::is_valid_repo(r))
            .collect();
        let mut out = Partial::default();
        for chunk in valid.chunks(dynamic::CHUNK) {
            if let Err(e) = budget.allow() {
                out.stopped = Some(e);
                break;
            }
            let (query, vars) = dynamic::trees_request(chunk);
            match self.post_dynamic(query, vars).await {
                Ok(data) => {
                    if let Some((cost, remaining, resets_at)) = dynamic::rate_limit(&data) {
                        budget.record(cost, remaining, resets_at);
                    }
                    out.items.extend(dynamic::parse_trees(&data, chunk));
                }
                Err(e) if e.is_fatal() => return Err(e),
                Err(e) => {
                    out.stopped = Some(e);
                    break;
                }
            }
        }
        Ok(out)
    }

    /// The text of specific blobs, 20 per request.
    pub async fn policy_blobs(
        &self,
        wanted: &[BlobRequest],
        budget: &mut Budget,
    ) -> Result<Partial<BlobText>, GithubError> {
        let mut out = Partial::default();
        for chunk in wanted.chunks(dynamic::CHUNK) {
            if let Err(e) = budget.allow() {
                out.stopped = Some(e);
                break;
            }
            let (query, vars) = dynamic::blobs_request(chunk);
            match self.post_dynamic(query, vars).await {
                Ok(data) => {
                    if let Some((cost, remaining, resets_at)) = dynamic::rate_limit(&data) {
                        budget.record(cost, remaining, resets_at);
                    }
                    out.items.extend(dynamic::parse_blobs(&data, chunk));
                }
                Err(e) if e.is_fatal() => return Err(e),
                Err(e) => {
                    out.stopped = Some(e);
                    break;
                }
            }
        }
        Ok(out)
    }

    /// One HTTP round trip. This is the **only** place in the workspace that sends a request.
    async fn send_raw<B: serde::Serialize>(&self, body: &B) -> Result<(Value, HeaderMap), Failure> {
        let response = self
            .http
            .post(self.endpoint.clone())
            .header(AUTHORIZATION, self.auth.clone())
            .json(body)
            .send()
            .await
            .map_err(|e| Failure {
                retryable: e.is_timeout(),
                error: GithubError::Transport(describe(&e)),
            })?;

        let status = response.status().as_u16();
        let headers = response.headers().clone();
        self.remember_scopes(&headers);

        if let Some(error) = map_status(status, &headers, Utc::now()) {
            let retryable = matches!(error, GithubError::Http { status: 502..=504 });
            return Err(Failure { error, retryable });
        }

        let value: Value = response.json().await.map_err(|e| Failure {
            retryable: false,
            error: GithubError::BadResponse(format!("the body was not JSON: {}", describe(&e))),
        })?;
        Ok((value, headers))
    }

    fn remember_scopes(&self, headers: &HeaderMap) {
        if let Some(scopes) = header_str(headers, "x-oauth-scopes") {
            *self
                .last_scopes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(scopes.to_string());
        }
    }
}

/// Map an HTTP status (and GitHub's rate-limit headers) to our error type.
/// `None` means success. See LLD §7.2 for the table this implements.
fn map_status(status: u16, headers: &HeaderMap, now: DateTime<Utc>) -> Option<GithubError> {
    if (200..300).contains(&status) {
        return None;
    }
    if status == 401 {
        return Some(GithubError::Unauthorized);
    }
    if status == 403 || status == 429 {
        if header_str(headers, "x-ratelimit-remaining") == Some("0") {
            return Some(GithubError::RateLimited {
                resets_at: header_reset(headers),
            });
        }
        // Secondary (abuse) limits send `Retry-After` in seconds instead.
        if let Some(secs) = header_str(headers, "retry-after").and_then(|s| s.parse::<i64>().ok()) {
            return Some(GithubError::RateLimited {
                resets_at: Some(now + chrono::Duration::seconds(secs)),
            });
        }
        // A bare 429 is, by definition, "too many requests".
        if status == 429 {
            return Some(GithubError::RateLimited { resets_at: None });
        }
    }
    Some(GithubError::Http { status })
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// `X-RateLimit-Reset` is a Unix timestamp in seconds.
fn header_reset(headers: &HeaderMap) -> Option<DateTime<Utc>> {
    let secs: i64 = header_str(headers, "x-ratelimit-reset")?.parse().ok()?;
    Utc.timestamp_opt(secs, 0).single()
}

fn has_error_type(value: &Value, wanted: &str) -> bool {
    value
        .get("errors")
        .and_then(Value::as_array)
        .is_some_and(|errors| {
            errors
                .iter()
                .any(|e| e.get("type").and_then(Value::as_str) == Some(wanted))
        })
}

fn parse_time(s: &str) -> Result<DateTime<Utc>, GithubError> {
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| GithubError::BadResponse(format!("bad timestamp {s:?}: {e}")))
}

/// `rateLimit { cost remaining resetAt }` as numbers and a time.
fn parse_budget(
    cost: i64,
    remaining: i64,
    reset_at: &str,
) -> Result<(u32, u32, DateTime<Utc>), GithubError> {
    Ok((
        to_u32("cost", cost)?,
        to_u32("remaining", remaining)?,
        parse_time(reset_at)?,
    ))
}

fn to_u32(field: &str, n: i64) -> Result<u32, GithubError> {
    u32::try_from(n)
        .map_err(|_| GithubError::BadResponse(format!("rateLimit.{field} out of range: {n}")))
}

/// reqwest's `Display` for an error shows only the top message (e.g. "error sending
/// request for url (...)"); the useful part ("connection refused") is in the cause chain.
fn describe(e: &reqwest::Error) -> String {
    let mut text = e.to_string();
    let mut cause = std::error::Error::source(e);
    while let Some(c) = cause {
        text.push_str(": ");
        text.push_str(&c.to_string());
        cause = c.source();
    }
    text
}
