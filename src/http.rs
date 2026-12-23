use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, USER_AGENT};
use serde::de::DeserializeOwned;

use crate::client::Config;
use crate::constants::{BASE_API_URL, DEFAULT_MAX_RESPONSE_BODY_SIZE, VERSION};
use crate::error::{self, Error, UserMessage};
use crate::rate_limit::{RateLimitInfo, RateLimiter};

/// Body for HTTP requests.
#[derive(Debug)]
pub enum RequestBody {
    /// JSON request body.
    Json(serde_json::Value),
    /// URL-encoded form body.
    Form(HashMap<String, String>),
}

/// Options for an HTTP request.
#[derive(Debug)]
pub struct RequestOptions {
    /// HTTP method.
    pub method: reqwest::Method,
    /// API endpoint path.
    pub path: String,
    /// URL query parameters.
    pub query_params: HashMap<String, String>,
    /// Optional request body.
    pub body: Option<RequestBody>,
    /// Additional HTTP headers.
    pub headers: HashMap<String, String>,
}

/// Response wrapper with metadata.
#[derive(Debug)]
pub struct Response {
    /// HTTP status code.
    pub status_code: u16,
    /// Raw response body bytes.
    pub body: Vec<u8>,
    /// Facebook request ID from `x-fb-request-id` header.
    pub request_id: String,
    /// Rate limit info parsed from response headers.
    pub rate_limit: Option<RateLimitInfo>,
    /// Round-trip request duration.
    pub duration: Duration,
}

impl Response {
    /// Deserialize the response body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> crate::Result<T> {
        if self.body.is_empty() {
            return Err(error::new_api_error(
                self.status_code,
                "Empty response",
                "Received empty response body",
                &self.request_id,
            ));
        }

        let text = String::from_utf8_lossy(&self.body);
        let trimmed = text.trim();

        if trimmed.is_empty() {
            return Err(error::new_api_error(
                self.status_code,
                "Empty response",
                "Received whitespace-only response",
                &self.request_id,
            ));
        }

        if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
            return Err(error::new_api_error(
                self.status_code,
                "Invalid JSON response",
                &format!(
                    "Received non-JSON response: {}",
                    &trimmed[..trimmed
                        .char_indices()
                        .map(|(i, c)| i + c.len_utf8())
                        .take_while(|&end| end <= 200)
                        .last()
                        .unwrap_or(trimmed.len().min(200))]
                ),
                &self.request_id,
            ));
        }

        serde_json::from_slice(&self.body).map_err(Error::from)
    }
}

/// Retry configuration for HTTP requests. `max_retries: 0` turns retries off.
#[derive(Debug, Clone)]
pub struct RetryConfig {
    /// Maximum number of retry attempts.
    pub max_retries: u32,
    /// Delay before the first retry.
    pub initial_delay: Duration,
    /// Maximum delay between retries.
    pub max_delay: Duration,
    /// Multiplier applied to delay after each retry.
    pub backoff_factor: f64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
            backoff_factor: 2.0,
        }
    }
}

/// Which failed requests are sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    /// Every failure that a retry can fix.
    Safe,
    /// The same, but the refusal of a later attempt does not hide that an
    /// earlier one may have worked: the error is then that of the earlier one.
    Publish,
    /// Only one the API refused for a rate limit. For requests that would act
    /// twice if they were sent twice.
    IfRefused,
    /// None.
    Never,
}

/// Returns `true` if `code` is a well-known Meta/Threads top-level auth error
/// that should always map to an authentication error, regardless of HTTP
/// status. Meta returns 5xx for these on some endpoints (e.g. `/debug_token`
/// returns HTTP 500 for error 190).
fn is_auth_error_code(code: u16) -> bool {
    matches!(
        code,
        190 // Invalid/revoked/expired access token (subcodes 463, 467)
        | 102 // Session invalidated / login required
    )
}

/// Returns `true` if `code` is one of Meta's throttling codes, which the API
/// sends with other statuses than 429 too. See
/// <https://developers.facebook.com/docs/graph-api/overview/rate-limiting>.
fn is_rate_limit_error_code(code: u16) -> bool {
    matches!(
        code,
        4 // App request limit reached
        | 17 // User request limit reached
        | 32 // User or app limit of the Pages API reached
        | 613 // Custom rate limit reached
    )
}

/// Returns `true` if the given Meta error code is a permanent failure that
/// won't be fixed by retrying. Meta returns HTTP 5xx for these on some
/// endpoints (notably `/threads_publish`), which would otherwise be
/// misclassified as a transient 5xx and retried — wasting API quota that's
/// counted per attempt.
///
/// Auth codes (190, 102) are deliberately not listed here; they go through
/// the authentication-error short-circuit in `is_retryable_error`.
///
/// Note: `posts_publish_recovery` keeps its own independent list of codes
/// that may indicate a secretly-successful publish. The two concepts ("don't
/// retry this" vs "this may have actually succeeded") happen to share code 10
/// today, but tuning one must not silently change the other.
fn is_non_retryable_permanent_error_code(code: u16) -> bool {
    matches!(
        code,
        // GraphMethodException — "Application does not have permission for
        // this action". Meta returns this from /threads_publish for some
        // app/permission configurations; per the API troubleshooting docs
        // the publish may actually have succeeded even when this is
        // returned, so callers can recover by checking container status.
        // Retrying the publish never helps and burns publishing quota.
        10
    )
}

/// Returns `true` if sending the request again can fix `err`.
fn is_retryable_error(err: &Error) -> bool {
    match err {
        // A throttling code under another status than 429 is a used up quota,
        // which a retry seconds later only adds to.
        Error::RateLimit {
            http_status_code,
            is_transient,
            ..
        } => matches!(http_status_code, 0 | 429) || *is_transient,
        Error::Validation {
            code,
            is_transient,
            http_status_code,
            ..
        }
        | Error::Api {
            code,
            is_transient,
            http_status_code,
            ..
        } => {
            // Meta returns 5xx for some permanent codes, e.g. code 10 from
            // /threads_publish; retrying those burns quota.
            !is_non_retryable_permanent_error_code(*code)
                && (*is_transient || (500..600).contains(http_status_code))
        }
        Error::Network { .. } => err.is_retryable(),
        // An invalid token stays invalid, whatever the HTTP status says.
        _ => false,
    }
}

/// Read a `Retry-After` header, which holds seconds or a date.
fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get("retry-after")?.to_str().ok()?;
    let wait = match value.parse() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => {
            let at = DateTime::parse_from_rfc2822(value).ok()?;
            (at.with_timezone(&Utc) - Utc::now()).to_std().ok()?
        }
    };
    (!wait.is_zero()).then_some(wait)
}

/// The first 500 bytes of `body`, cut at a character.
fn truncate_details(body: &[u8]) -> String {
    let details = String::from_utf8_lossy(body);
    if details.len() <= 500 {
        return details.into_owned();
    }
    let end = (0..=500).rev().find(|&i| details.is_char_boundary(i));
    format!("{}...", &details[..end.unwrap_or(0)])
}

/// HTTP client with retry logic, rate limiting, and error handling.
pub struct HttpClient {
    client: reqwest::Client,
    retry_config: RetryConfig,
    rate_limiter: Option<Arc<RateLimiter>>,
    base_url: String,
    user_agent: String,
    max_response_body_size: usize,
}

impl HttpClient {
    /// Create a new HTTP client.
    pub fn new(
        timeout: Duration,
        retry_config: RetryConfig,
        rate_limiter: Option<Arc<RateLimiter>>,
        base_url: Option<&str>,
        user_agent: Option<&str>,
    ) -> crate::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder().timeout(timeout).build()?,
            retry_config,
            rate_limiter,
            base_url: base_url
                .unwrap_or(BASE_API_URL)
                .trim_end_matches('/')
                .to_owned(),
            user_agent: user_agent
                .map(str::to_owned)
                .unwrap_or_else(|| format!("threads-rs/{VERSION}")),
            max_response_body_size: DEFAULT_MAX_RESPONSE_BODY_SIZE,
        })
    }

    /// Create the HTTP client a [`Config`] describes.
    pub(crate) fn from_config(
        config: &Config,
        rate_limiter: Arc<RateLimiter>,
    ) -> crate::Result<Self> {
        let mut http = Self::new(
            config.http_timeout,
            config.retry_config.clone(),
            Some(rate_limiter),
            Some(&config.base_url),
            Some(&config.user_agent),
        )?;
        if let Some(ref client) = config.http_client {
            http.client = client.clone();
        }
        http.max_response_body_size = config.max_response_body_size;
        Ok(http)
    }

    /// Execute an HTTP request with retry logic and rate-limit awareness.
    pub async fn do_request(
        &self,
        opts: &RequestOptions,
        access_token: &str,
    ) -> crate::Result<Response> {
        self.send(opts, access_token, Retry::Safe).await
    }

    /// Execute an HTTP request, sending it again as far as `retry` allows.
    pub(crate) async fn send(
        &self,
        opts: &RequestOptions,
        access_token: &str,
        retry: Retry,
    ) -> crate::Result<Response> {
        self.wait_for_rate_limit().await?;

        let max_retries = match retry {
            Retry::Never => 0,
            _ => self.retry_config.max_retries,
        };
        let max_delay = self.retry_config.max_delay;
        let mut delay = self.retry_config.initial_delay;
        let mut attempt = 0;
        let mut open_attempt = None;

        loop {
            let err = match self.execute_request(opts, access_token).await {
                Ok(resp) => {
                    if let (Some(rl), Some(info)) = (&self.rate_limiter, &resp.rate_limit) {
                        rl.update_from_headers(info).await;
                    }
                    return Ok(resp);
                }
                Err(err) => err,
            };

            if retry == Retry::IfRefused && !err.is_rate_limit() {
                return Err(error::not_temporary(err));
            }

            let retry_after = match err {
                Error::RateLimit { retry_after, .. } => retry_after,
                _ => Duration::ZERO,
            };
            // A retry before the API's own deadline would only be refused again
            if attempt == max_retries || !is_retryable_error(&err) || retry_after > max_delay {
                return Err(match open_attempt {
                    Some(earlier) if !error::may_have_worked(&err) => earlier,
                    _ => err,
                });
            }

            attempt += 1;
            tracing::warn!(
                attempt,
                max = max_retries + 1,
                error = %err,
                "Retrying HTTP request"
            );
            let is_limited = err.is_rate_limit();
            if retry == Retry::Publish && error::may_have_worked(&err) {
                open_attempt = Some(err);
            }
            tokio::time::sleep(delay.max(retry_after)).await;
            delay =
                Duration::try_from_secs_f64(delay.as_secs_f64() * self.retry_config.backoff_factor)
                    .unwrap_or(max_delay)
                    .min(max_delay);
            // Another request can have hit the limit meanwhile. After a refusal
            // of its own, a request waits only as long as the API told it to.
            if !is_limited {
                self.wait_for_rate_limit().await?;
            }
        }
    }

    async fn wait_for_rate_limit(&self) -> crate::Result<()> {
        match self.rate_limiter {
            Some(ref limiter) if limiter.should_wait().await => limiter.wait().await,
            _ => Ok(()),
        }
    }

    /// Execute a single HTTP request.
    async fn execute_request(
        &self,
        opts: &RequestOptions,
        access_token: &str,
    ) -> crate::Result<Response> {
        let start = Instant::now();

        let url = format!("{}{}", self.base_url, opts.path);

        let mut req = self.client.request(opts.method.clone(), &url);

        // Query parameters
        if !opts.query_params.is_empty() {
            req = req.query(
                &opts
                    .query_params
                    .iter()
                    .collect::<Vec<(&String, &String)>>(),
            );
        }

        // Standard headers
        req = req.header(USER_AGENT, &self.user_agent);
        if !access_token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", access_token));
        }

        // Custom headers
        for (key, value) in &opts.headers {
            req = req.header(key.as_str(), value.as_str());
        }

        // Body
        if let Some(ref body) = opts.body {
            match body {
                RequestBody::Json(val) => {
                    req = req.header(CONTENT_TYPE, "application/json");
                    req = req.json(val);
                }
                RequestBody::Form(params) => {
                    req = req.form(params);
                }
            }
        }

        tracing::debug!(method = %opts.method, path = %opts.path, "HTTP request");

        // Execute
        let http_resp = req.send().await.map_err(|e| self.wrap_network_error(e))?;
        let status = http_resp.status().as_u16();
        let request_id = http_resp
            .headers()
            .get("x-fb-request-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let rate_limit = Self::parse_rate_limit_headers(http_resp.headers());
        let retry_after = parse_retry_after(http_resp.headers());

        let resp = Response {
            status_code: status,
            body: self.read_body(http_resp).await?,
            request_id,
            rate_limit,
            duration: start.elapsed(),
        };

        tracing::debug!(
            status = resp.status_code,
            duration_ms = resp.duration.as_millis() as u64,
            request_id = %resp.request_id,
            "HTTP response"
        );

        if status >= 400 {
            return Err(self.create_error_from_response(&resp, retry_after).await);
        }

        Ok(resp)
    }

    /// Read the response body, up to the configured limit.
    async fn read_body(&self, mut http_resp: reqwest::Response) -> crate::Result<Vec<u8>> {
        let limit = self.max_response_body_size;
        let mut body = Vec::new();
        loop {
            match http_resp.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() > limit => {
                    return Err(Error::ResponseTooLarge { limit });
                }
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => return Ok(body),
                // The server got the request and may have acted on it, so this
                // is never temporary.
                Err(e) => {
                    let e = e.without_url();
                    return Err(error::new_network_error_with_cause(
                        0,
                        "Failed to read response body",
                        &e.to_string(),
                        false,
                        Some(e),
                    ));
                }
            }
        }
    }

    /// Convenience: GET request.
    pub async fn get(
        &self,
        path: &str,
        query_params: HashMap<String, String>,
        access_token: &str,
    ) -> crate::Result<Response> {
        self.do_request(
            &RequestOptions {
                method: reqwest::Method::GET,
                path: path.to_owned(),
                query_params,
                body: None,
                headers: HashMap::new(),
            },
            access_token,
        )
        .await
    }

    /// Convenience: POST request with optional body.
    pub async fn post(
        &self,
        path: &str,
        body: Option<RequestBody>,
        access_token: &str,
    ) -> crate::Result<Response> {
        self.do_request(
            &RequestOptions {
                method: reqwest::Method::POST,
                path: path.to_owned(),
                query_params: HashMap::new(),
                body,
                headers: HashMap::new(),
            },
            access_token,
        )
        .await
    }

    /// Convenience: DELETE request.
    pub async fn delete(&self, path: &str, access_token: &str) -> crate::Result<Response> {
        self.do_request(
            &RequestOptions {
                method: reqwest::Method::DELETE,
                path: path.to_owned(),
                query_params: HashMap::new(),
                body: None,
                headers: HashMap::new(),
            },
            access_token,
        )
        .await
    }

    /// Parse rate limit info from response headers.
    fn parse_rate_limit_headers(headers: &HeaderMap) -> Option<RateLimitInfo> {
        let limit_header = headers
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u32>().ok());

        let remaining_header = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u32>().ok());

        let reset_header = headers
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
            .and_then(|ts| DateTime::from_timestamp(ts, 0));

        // A Retry-After on its own is about one request, not about the limit
        if limit_header.is_none() && remaining_header.is_none() && reset_header.is_none() {
            return None;
        }

        Some(RateLimitInfo {
            limit: limit_header.unwrap_or(0),
            remaining: remaining_header.unwrap_or(0),
            reset: reset_header.unwrap_or(DateTime::UNIX_EPOCH),
            retry_after: parse_retry_after(headers),
        })
    }

    /// Create a typed error from an API error response. `retry_after` is the
    /// `Retry-After` header.
    async fn create_error_from_response(
        &self,
        resp: &Response,
        retry_after: Option<Duration>,
    ) -> Error {
        // Read field by field: one of an unexpected type must not hide the
        // others, as the code decides whether the request is retried.
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap_or_default();
        let api_err = &body["error"];
        let text = |value: &serde_json::Value| {
            let text = value.as_str().filter(|text| !text.is_empty());
            text.map(str::to_owned)
        };

        let status = resp.status_code;
        let message = text(&api_err["message"])
            // The OAuth endpoints answer {"error_type", "code", "error_message"}
            .or_else(|| text(&body["error_message"]))
            .unwrap_or_else(|| format!("HTTP {status}"));
        // A code too large for our field falls back to the HTTP status; the
        // ones we act on always fit.
        let code = api_err["code"]
            .as_u64()
            .and_then(|code| u16::try_from(code).ok())
            .filter(|&code| code != 0)
            .unwrap_or(status);
        let subcode = api_err["error_subcode"]
            .as_u64()
            .and_then(|code| u32::try_from(code).ok())
            .unwrap_or(0);
        let details = truncate_details(&resp.body);

        // API-level auth codes take priority over HTTP status. Meta returns
        // 5xx for token failures on some endpoints (e.g. /debug_token returns
        // HTTP 500 for error 190), which would otherwise be misclassified as
        // a retryable 5xx.
        let is_auth = is_auth_error_code(code);
        let mut err = match status {
            _ if is_auth => error::new_authentication_error(code, &message, &details),
            _ if status == 429 || is_rate_limit_error_code(code) => {
                let wait = self.note_rate_limit(resp).await.or(retry_after);
                error::new_rate_limit_error(code, &message, &details, wait.unwrap_or_default())
            }
            401 | 403 => error::new_authentication_error(code, &message, &details),
            400 | 422 => error::new_validation_error(code, &message, &details, ""),
            _ => error::new_api_error(code, &message, &details, &resp.request_id),
        };

        let is_transient = !is_auth && api_err["is_transient"].as_bool().unwrap_or(false);
        error::set_error_metadata(&mut err, is_transient, status, subcode);

        let explanation = UserMessage {
            title: text(&api_err["error_user_title"]).unwrap_or_default(),
            message: text(&api_err["error_user_msg"]).unwrap_or_default(),
        };
        if explanation != UserMessage::default() {
            error::set_user_message(&mut err, explanation);
        }

        err
    }

    /// Tell the rate limiter about the limit in the headers of a refused
    /// request, and return how long it lasts. Without such headers the refusal
    /// is about this request only and must not hold back the others.
    async fn note_rate_limit(&self, resp: &Response) -> Option<Duration> {
        let info = resp.rate_limit.as_ref()?;
        let until_reset = (info.reset - Utc::now()).to_std().ok();
        let wait = info.retry_after.or(until_reset)?;
        let reset = match until_reset {
            Some(_) => Some(info.reset),
            None => chrono::Duration::from_std(wait)
                .ok()
                .and_then(|wait| Utc::now().checked_add_signed(wait)),
        };
        if let (Some(rl), Some(reset)) = (&self.rate_limiter, reset) {
            rl.mark_rate_limited(reset).await;
        }
        Some(wait)
    }

    /// Wrap a reqwest error into our typed errors.
    ///
    /// The request URL is stripped from the error first: reqwest embeds it in
    /// the error's `Display` output, and several auth endpoints carry
    /// `access_token` / `client_secret` as query parameters, which would
    /// otherwise leak into error messages and logs.
    fn wrap_network_error(&self, err: reqwest::Error) -> Error {
        let err = err.without_url();
        if err.is_timeout() {
            return error::new_network_error_with_cause(
                0,
                "Request timeout",
                &err.to_string(),
                true,
                Some(err),
            );
        }
        if err.is_connect() {
            return error::new_network_error_with_cause(
                0,
                "Connection error",
                &err.to_string(),
                true,
                Some(err),
            );
        }
        error::new_network_error_with_cause(0, "Network error", &err.to_string(), false, Some(err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_retry_config_default() {
        let cfg = RetryConfig::default();
        assert_eq!(cfg.max_retries, 3);
        assert_eq!(cfg.initial_delay, Duration::from_secs(1));
        assert_eq!(cfg.max_delay, Duration::from_secs(30));
        assert!((cfg.backoff_factor - 2.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_response_json_empty_body() {
        let resp = Response {
            status_code: 200,
            body: vec![],
            request_id: "test".to_owned(),
            rate_limit: None,
            duration: Duration::ZERO,
        };
        let result: Result<serde_json::Value, _> = resp.json();
        assert!(result.is_err());
    }

    #[test]
    fn test_response_json_valid() {
        let resp = Response {
            status_code: 200,
            body: br#"{"id":"123"}"#.to_vec(),
            request_id: "test".to_owned(),
            rate_limit: None,
            duration: Duration::ZERO,
        };
        let val: serde_json::Value = resp.json().unwrap();
        assert_eq!(val["id"], "123");
    }

    #[test]
    fn test_response_json_non_json() {
        let resp = Response {
            status_code: 200,
            body: b"not json at all".to_vec(),
            request_id: "test".to_owned(),
            rate_limit: None,
            duration: Duration::ZERO,
        };
        let result: Result<serde_json::Value, _> = resp.json();
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_rate_limit_headers_empty() {
        let headers = HeaderMap::new();
        assert!(HttpClient::parse_rate_limit_headers(&headers).is_none());
    }

    #[test]
    fn test_parse_rate_limit_headers_present() {
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-limit", "100".parse().unwrap());
        headers.insert("x-ratelimit-remaining", "42".parse().unwrap());
        headers.insert("x-ratelimit-reset", "1700000000".parse().unwrap());
        headers.insert("retry-after", "60".parse().unwrap());

        let info = HttpClient::parse_rate_limit_headers(&headers).unwrap();
        assert_eq!(info.limit, 100);
        assert_eq!(info.remaining, 42);
        assert_eq!(info.retry_after, Some(Duration::from_secs(60)));
    }

    fn test_client() -> HttpClient {
        HttpClient::new(
            Duration::from_secs(30),
            RetryConfig::default(),
            None,
            None,
            None,
        )
        .unwrap()
    }

    fn error_response(status_code: u16, body: &str) -> Response {
        Response {
            status_code,
            body: body.as_bytes().to_vec(),
            request_id: "test".to_owned(),
            rate_limit: None,
            duration: Duration::ZERO,
        }
    }

    #[tokio::test]
    async fn test_network_error_does_not_leak_query_secrets() {
        // Port 1 on loopback refuses connections, producing a connect error
        // whose reqwest Display would normally include the full URL.
        let client = HttpClient::new(
            Duration::from_secs(5),
            RetryConfig {
                max_retries: 0,
                ..RetryConfig::default()
            },
            None,
            Some("http://127.0.0.1:1"),
            None,
        )
        .unwrap();
        let mut params = HashMap::new();
        params.insert("client_secret".to_owned(), "SUPER_SECRET".to_owned());
        params.insert("access_token".to_owned(), "TOKEN_VALUE".to_owned());
        let err = client
            .get("/oauth/access_token", params, "")
            .await
            .unwrap_err();
        let rendered = format!("{err} {err:?}");
        assert!(!rendered.contains("SUPER_SECRET"), "leaked: {rendered}");
        assert!(!rendered.contains("TOKEN_VALUE"), "leaked: {rendered}");
    }

    #[tokio::test]
    async fn test_auth_error_code_190_classified_as_auth_despite_http_500() {
        let client = test_client();
        let resp = error_response(
            500,
            r#"{"error":{"message":"Invalid OAuth access token","code":190}}"#,
        );
        let err = client.create_error_from_response(&resp, None).await;
        assert!(err.is_authentication(), "code 190 must map to auth error");
        assert!(
            !is_retryable_error(&err),
            "auth errors must never be retried"
        );
    }

    #[tokio::test]
    async fn test_auth_error_code_102_classified_as_auth() {
        let client = test_client();
        let resp = error_response(
            500,
            r#"{"error":{"message":"Session invalidated","code":102}}"#,
        );
        let err = client.create_error_from_response(&resp, None).await;
        assert!(err.is_authentication());
        assert!(!is_retryable_error(&err));
    }

    #[tokio::test]
    async fn test_error_code_10_not_retryable_despite_http_500() {
        let client = test_client();
        let resp = error_response(
            500,
            r#"{"error":{"message":"Application does not have permission for this action","code":10}}"#,
        );
        let err = client.create_error_from_response(&resp, None).await;
        assert!(err.is_api());
        assert!(
            !is_retryable_error(&err),
            "code 10 is permanent — retrying burns publish quota"
        );
    }

    #[tokio::test]
    async fn test_error_code_10_not_retryable_even_when_flagged_transient() {
        let client = test_client();
        let resp = error_response(
            500,
            r#"{"error":{"message":"perm failure","code":10,"is_transient":true}}"#,
        );
        let err = client.create_error_from_response(&resp, None).await;
        assert!(!is_retryable_error(&err));
    }

    #[tokio::test]
    async fn test_generic_500_still_retryable() {
        let client = test_client();
        let resp = error_response(500, r#"{"error":{"message":"Internal error","code":1}}"#);
        let err = client.create_error_from_response(&resp, None).await;
        assert!(is_retryable_error(&err));
    }

    #[tokio::test]
    async fn test_error_subcode_exceeding_u16_does_not_break_classification() {
        // Meta subcodes routinely exceed u16 (e.g. 2207026). If the body
        // parse rejected them, code 190 would be lost and the error would be
        // misclassified as a retryable 5xx.
        let client = test_client();
        let resp = error_response(
            500,
            r#"{"error":{"message":"Invalid OAuth access token","code":190,"error_subcode":2207026}}"#,
        );
        let err = client.create_error_from_response(&resp, None).await;
        assert!(err.is_authentication());
        assert!(!is_retryable_error(&err));
        assert!(err.to_string().contains("Invalid OAuth access token"));
        assert_eq!(
            error::extract_base_fields(&err).unwrap().error_subcode,
            2207026
        );
    }

    #[tokio::test]
    async fn test_error_code_applied_even_with_empty_message() {
        let client = test_client();
        let resp = error_response(500, r#"{"error":{"code":190,"message":""}}"#);
        let err = client.create_error_from_response(&resp, None).await;
        assert!(
            err.is_authentication(),
            "code 190 must classify as auth even without a message"
        );
        assert!(!is_retryable_error(&err));
    }

    #[test]
    fn test_is_auth_error_code() {
        assert!(is_auth_error_code(190));
        assert!(is_auth_error_code(102));
        assert!(!is_auth_error_code(10));
        assert!(!is_auth_error_code(1));
    }

    #[test]
    fn test_is_non_retryable_permanent_error_code() {
        assert!(is_non_retryable_permanent_error_code(10));
        assert!(!is_non_retryable_permanent_error_code(190));
        assert!(!is_non_retryable_permanent_error_code(1));
    }

    #[tokio::test]
    async fn test_http_client_new() {
        let client = HttpClient::new(
            Duration::from_secs(30),
            RetryConfig::default(),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(client.base_url, BASE_API_URL);
        assert!(client.user_agent.starts_with("threads-rs/"));
    }
}
