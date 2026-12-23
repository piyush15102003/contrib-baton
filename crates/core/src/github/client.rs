//! The one file that talks to the network.
//!
//! [`Client::post_query`] is **private** and is the only function in the workspace that
//! sends an HTTP request. It is generic over `GraphQLQuery`, and every query document is a
//! `query` (never a `mutation`), so nothing here can change anything on GitHub.
//! `tests/readonly.rs` checks both facts so they cannot rot unnoticed.

use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use graphql_client::{GraphQLQuery, QueryBody};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::Value;
use url::Url;

use super::queries::{self, Viewer};
use super::{GithubError, RateLimitInfo, Token, ViewerInfo};

pub const DEFAULT_ENDPOINT: &str = "https://api.github.com/graphql";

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

    /// Send one query, with a single retry for transient failures.
    ///
    /// Returns the data plus any GraphQL `errors` that came *with* data (a partial result:
    /// callers decide what to do with the affected nodes). Errors *without* data are
    /// returned as `Err`.
    async fn post_query<Q: GraphQLQuery>(
        &self,
        variables: Q::Variables,
    ) -> Result<(Q::ResponseData, Vec<String>), GithubError> {
        let body = Q::build_query(variables);
        let mut retried = false;
        let (value, headers) = loop {
            match self.send_raw(&body).await {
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

        let response: graphql_client::Response<Q::ResponseData> = serde_json::from_value(value)
            .map_err(|e| GithubError::BadResponse(format!("could not decode the response: {e}")))?;
        let errors: Vec<String> = response
            .errors
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.message)
            .collect();
        match response.data {
            Some(data) => Ok((data, errors)),
            None => Err(GithubError::Graphql {
                messages: if errors.is_empty() {
                    vec!["the response had neither data nor errors".to_string()]
                } else {
                    errors
                },
            }),
        }
    }

    /// One HTTP round trip. This is the **only** place in the workspace that sends a request.
    async fn send_raw<V: serde::Serialize>(
        &self,
        body: &QueryBody<V>,
    ) -> Result<(Value, HeaderMap), Failure> {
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
