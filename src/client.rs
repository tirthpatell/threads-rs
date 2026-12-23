use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::constants::{
    BASE_API_URL, DEFAULT_CONTAINER_POLL_INTERVAL, DEFAULT_CONTAINER_POLL_TIMEOUT,
    DEFAULT_HTTP_TIMEOUT, DEFAULT_MAX_RESPONSE_BODY_SIZE, VERSION,
};
use crate::error;
use crate::http::{HttpClient, RetryConfig};
use crate::rate_limit::{RateLimitStatus, RateLimiter, RateLimiterConfig};
use crate::token::{LONG_LIVED_LIFETIME, Tokens};

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

/// Valid OAuth scopes for the Threads API.
pub const VALID_SCOPES: &[&str] = &[
    "threads_basic",
    "threads_content_publish",
    "threads_manage_insights",
    "threads_manage_replies",
    "threads_read_replies",
    "threads_manage_mentions",
    "threads_keyword_search",
    "threads_delete",
    "threads_location_tagging",
    "threads_profile_discovery",
    "threads_share_to_instagram",
];

/// Configuration for the Threads API client.
#[derive(Debug, Clone)]
pub struct Config {
    /// OAuth application client ID.
    pub client_id: String,
    /// OAuth application client secret.
    pub client_secret: String,
    /// OAuth redirect URI.
    pub redirect_uri: String,
    /// OAuth scopes to request.
    pub scopes: Vec<String>,
    /// HTTP request timeout. Does not apply to `http_client`.
    pub http_timeout: Duration,
    /// HTTP client for every request, the token endpoints included, for example
    /// to use a proxy. It is used as given, so set its own timeout. Default:
    /// `None`, a client of the library's own.
    pub http_client: Option<reqwest::Client>,
    /// Largest response body accepted, in bytes. Default: 16 MiB.
    pub max_response_body_size: usize,
    /// Retry configuration for failed requests.
    pub retry_config: RetryConfig,
    /// Base URL for the Threads API. Plain `http://` is refused, except for a
    /// loopback host or with `allow_insecure_base_url`.
    pub base_url: String,
    /// Allow a plain `http://` base URL, which sends access tokens in
    /// cleartext. Only for a gateway in a private network. Default: `false`.
    pub allow_insecure_base_url: bool,
    /// User-Agent header value.
    pub user_agent: String,
    /// Has no effect in the library, which logs through `tracing`: set the level
    /// in your subscriber.
    pub debug: bool,
    /// How long the publishing methods wait between checks of a new container's
    /// status, 100 milliseconds to 1 minute. Default: 1 second.
    pub container_poll_interval: Duration,
    /// How long the publishing methods wait for a container before they return
    /// [`Error::ContainerTimeout`](crate::Error::ContainerTimeout). Default: 5
    /// minutes.
    pub container_poll_timeout: Duration,
    /// Fetch a post after publishing it and return it in full, or
    /// [`Error::PostFetch`](crate::Error::PostFetch) if only that failed.
    /// Default: `false`, which returns a `Post` with nothing but the ID (and
    /// `share_to_instagram_status`). Posts published with `auto_publish_text`
    /// are always fetched.
    pub fetch_published_post: bool,
}

impl Config {
    /// Create a new config with required fields and sensible defaults.
    pub fn new(
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
        redirect_uri: impl Into<String>,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            redirect_uri: redirect_uri.into(),
            scopes: vec![
                "threads_basic".into(),
                "threads_content_publish".into(),
                "threads_manage_replies".into(),
                "threads_manage_insights".into(),
                "threads_read_replies".into(),
                "threads_manage_mentions".into(),
                "threads_keyword_search".into(),
                "threads_delete".into(),
                "threads_location_tagging".into(),
                "threads_profile_discovery".into(),
            ],
            http_timeout: DEFAULT_HTTP_TIMEOUT,
            http_client: None,
            max_response_body_size: DEFAULT_MAX_RESPONSE_BODY_SIZE,
            retry_config: RetryConfig::default(),
            base_url: BASE_API_URL.to_owned(),
            allow_insecure_base_url: false,
            user_agent: format!("threads-rs/{}", VERSION),
            debug: false,
            container_poll_interval: DEFAULT_CONTAINER_POLL_INTERVAL,
            container_poll_timeout: DEFAULT_CONTAINER_POLL_TIMEOUT,
            fetch_published_post: false,
        }
    }

    /// Create a config from environment variables.
    ///
    /// Required: `THREADS_CLIENT_ID`, `THREADS_CLIENT_SECRET`, `THREADS_REDIRECT_URI`.
    pub fn from_env() -> crate::Result<Self> {
        let client_id = std::env::var("THREADS_CLIENT_ID").map_err(|_| {
            error::new_validation_error(
                0,
                "THREADS_CLIENT_ID environment variable is required",
                "",
                "client_id",
            )
        })?;

        let client_secret = std::env::var("THREADS_CLIENT_SECRET").map_err(|_| {
            error::new_validation_error(
                0,
                "THREADS_CLIENT_SECRET environment variable is required",
                "",
                "client_secret",
            )
        })?;

        let redirect_uri = std::env::var("THREADS_REDIRECT_URI").map_err(|_| {
            error::new_validation_error(
                0,
                "THREADS_REDIRECT_URI environment variable is required",
                "",
                "redirect_uri",
            )
        })?;

        let mut config = Self::new(client_id, client_secret, redirect_uri);

        if let Ok(scopes) = std::env::var("THREADS_SCOPES") {
            config.scopes = scopes.split(',').map(|s| s.trim().to_owned()).collect();
        }

        if let Ok(timeout) = std::env::var("THREADS_HTTP_TIMEOUT") {
            if let Ok(secs) = timeout.parse::<u64>() {
                config.http_timeout = Duration::from_secs(secs);
            }
        }

        if let Ok(base_url) = std::env::var("THREADS_BASE_URL") {
            config.base_url = base_url;
        }

        if let Ok(ua) = std::env::var("THREADS_USER_AGENT") {
            config.user_agent = ua;
        }

        if let Ok(debug) = std::env::var("THREADS_DEBUG") {
            config.debug = debug.parse().unwrap_or(false);
        }

        if let Ok(retries) = std::env::var("THREADS_MAX_RETRIES") {
            if let Ok(n) = retries.parse::<u32>() {
                config.retry_config.max_retries = n;
            }
        }

        Ok(config)
    }

    /// Set defaults for any unset/zero values.
    pub fn set_defaults(&mut self) {
        if self.scopes.is_empty() {
            self.scopes = vec![
                "threads_basic".into(),
                "threads_content_publish".into(),
                "threads_manage_insights".into(),
                "threads_manage_replies".into(),
                "threads_read_replies".into(),
            ];
        }
        if self.http_timeout.is_zero() {
            self.http_timeout = DEFAULT_HTTP_TIMEOUT;
        }
        if self.max_response_body_size == 0 {
            self.max_response_body_size = DEFAULT_MAX_RESPONSE_BODY_SIZE;
        }
        if self.container_poll_timeout.is_zero() {
            self.container_poll_timeout = DEFAULT_CONTAINER_POLL_TIMEOUT;
        }
        if self.container_poll_interval.is_zero() {
            self.container_poll_interval =
                DEFAULT_CONTAINER_POLL_INTERVAL.min(self.container_poll_timeout);
        }
        if self.base_url.is_empty() {
            self.base_url = BASE_API_URL.to_owned();
        }
        if self.user_agent.is_empty() {
            self.user_agent = format!("threads-rs/{}", VERSION);
        }
    }

    /// Validate configuration and return an error if invalid.
    pub fn validate(&self) -> crate::Result<()> {
        if self.client_id.is_empty() {
            return Err(error::new_validation_error(
                0,
                "ClientID is required",
                "",
                "client_id",
            ));
        }
        if self.client_secret.is_empty() {
            return Err(error::new_validation_error(
                0,
                "ClientSecret is required",
                "",
                "client_secret",
            ));
        }
        if self.redirect_uri.is_empty() {
            return Err(error::new_validation_error(
                0,
                "RedirectURI is required",
                "",
                "redirect_uri",
            ));
        }
        if !self.redirect_uri.starts_with("http://") && !self.redirect_uri.starts_with("https://") {
            return Err(error::new_validation_error(
                0,
                "RedirectURI must be a valid HTTP or HTTPS URL",
                "",
                "redirect_uri",
            ));
        }
        if self.scopes.is_empty() {
            return Err(error::new_validation_error(
                0,
                "At least one scope is required",
                "",
                "scopes",
            ));
        }
        for scope in &self.scopes {
            if !VALID_SCOPES.contains(&scope.as_str()) {
                return Err(error::new_validation_error(
                    0,
                    &format!("Invalid scope: {}", scope),
                    "",
                    "scopes",
                ));
            }
        }
        if self.http_timeout.is_zero() {
            return Err(error::new_validation_error(
                0,
                "HTTPTimeout must be positive",
                "",
                "http_timeout",
            ));
        }
        if !(Duration::from_millis(100)..=Duration::from_secs(60))
            .contains(&self.container_poll_interval)
        {
            return Err(error::new_validation_error(
                0,
                "Container poll interval must be between 100 milliseconds and 1 minute",
                "",
                "container_poll_interval",
            ));
        }
        if self.container_poll_interval > self.container_poll_timeout {
            return Err(error::new_validation_error(
                0,
                "Container poll interval must not be longer than the timeout",
                "",
                "container_poll_interval",
            ));
        }
        self.validate_base_url()
    }

    fn validate_base_url(&self) -> crate::Result<()> {
        let refuse = |message: &str| Err(error::new_validation_error(0, message, "", "base_url"));
        let url = match url::Url::parse(&self.base_url) {
            Ok(url) if matches!(url.scheme(), "http" | "https") => url,
            _ => return refuse("BaseURL must be a valid HTTP or HTTPS URL"),
        };
        if !url.username().is_empty() || url.password().is_some() {
            return refuse("BaseURL must not contain user information");
        }
        if url.query().is_some() || url.fragment().is_some() {
            return refuse("BaseURL must not contain a query or fragment");
        }
        let is_loopback = match url.host() {
            Some(url::Host::Domain(name)) => {
                let name = name.trim_end_matches('.');
                name == "localhost" || name.ends_with(".localhost")
            }
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        if url.scheme() == "http" && !is_loopback && !self.allow_insecure_base_url {
            return refuse(
                "BaseURL must use HTTPS unless it targets a loopback host (set allow_insecure_base_url to override)",
            );
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Token types
// ---------------------------------------------------------------------------

/// Information about the current access token.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TokenInfo {
    /// The OAuth access token.
    pub access_token: String,
    /// Token type, normalized to the canonical
    /// [`TOKEN_TYPE_BEARER`](crate::constants::TOKEN_TYPE_BEARER) spelling
    /// whenever the client sets it.
    pub token_type: String,
    /// When the token expires.
    pub expires_at: DateTime<Utc>,
    /// App-scoped user ID.
    pub user_id: String,
    /// When the token was created.
    pub created_at: DateTime<Utc>,
}

impl TokenInfo {
    /// Return a copy with a canonical [`token_type`](Self::token_type).
    ///
    /// Tokens reach the client from several places — the token endpoints,
    /// persisted storage written by older versions, callers building
    /// `TokenInfo` by hand — and every one of them goes through here before
    /// becoming client state. Tokens loaded at construction are normalized in
    /// memory only; the backing store keeps its original spelling until the
    /// next [`set_token_info`](Client::set_token_info) writes through it.
    pub(crate) fn normalized(&self) -> Self {
        let mut normalized = self.clone();
        normalized.token_type = crate::auth::normalize_token_type(Some(&self.token_type));
        normalized
    }
}

/// Trait for persistent token storage.
///
/// All methods are async so implementations can perform I/O (file, database,
/// remote store) without blocking the Tokio executor.
pub trait TokenStorage: Send + Sync {
    /// Store a token.
    fn store(
        &self,
        token: &TokenInfo,
    ) -> Pin<Box<dyn Future<Output = crate::Result<()>> + Send + '_>>;
    /// Load the stored token.
    fn load(&self) -> Pin<Box<dyn Future<Output = crate::Result<TokenInfo>> + Send + '_>>;
    /// Delete the stored token.
    fn delete(&self) -> Pin<Box<dyn Future<Output = crate::Result<()>> + Send + '_>>;
}

/// In-memory token storage (default).
pub struct MemoryTokenStorage {
    token: std::sync::Mutex<Option<TokenInfo>>,
}

impl MemoryTokenStorage {
    /// Create a new empty in-memory token store.
    pub fn new() -> Self {
        Self {
            token: std::sync::Mutex::new(None),
        }
    }
}

impl Default for MemoryTokenStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenStorage for MemoryTokenStorage {
    fn store(
        &self,
        token: &TokenInfo,
    ) -> Pin<Box<dyn Future<Output = crate::Result<()>> + Send + '_>> {
        let token = token.clone();
        Box::pin(async move {
            let mut guard = self.token.lock().map_err(|_| {
                error::new_authentication_error(500, "Token storage lock poisoned", "")
            })?;
            *guard = Some(token);
            Ok(())
        })
    }

    fn load(&self) -> Pin<Box<dyn Future<Output = crate::Result<TokenInfo>> + Send + '_>> {
        Box::pin(async move {
            let guard = self.token.lock().map_err(|_| {
                error::new_authentication_error(500, "Token storage lock poisoned", "")
            })?;
            guard.clone().ok_or_else(|| {
                error::new_authentication_error(
                    401,
                    "No token stored",
                    "Token not found in memory storage",
                )
            })
        })
    }

    fn delete(&self) -> Pin<Box<dyn Future<Output = crate::Result<()>> + Send + '_>> {
        Box::pin(async move {
            let mut guard = self.token.lock().map_err(|_| {
                error::new_authentication_error(500, "Token storage lock poisoned", "")
            })?;
            *guard = None;
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Threads API client. Thread-safe; wrap in `Arc<Client>` to share across tasks.
pub struct Client {
    config: Config,
    pub(crate) http_client: Arc<HttpClient>,
    rate_limiter: Option<Arc<RateLimiter>>,
    pub(crate) tokens: Arc<Tokens>,
}

impl Client {
    /// Create a new client with the given configuration.
    pub async fn new(config: Config) -> crate::Result<Self> {
        Self::with_token_storage(config, Box::new(MemoryTokenStorage::new())).await
    }

    /// Create a new client with custom token storage.
    pub async fn with_token_storage(
        config: Config,
        token_storage: Box<dyn TokenStorage>,
    ) -> crate::Result<Self> {
        let config = Self::checked(config)?;
        let stored = token_storage.load().await.ok();
        Self::assemble(config, Arc::new(Tokens::new(token_storage, stored)))
    }

    fn checked(mut config: Config) -> crate::Result<Config> {
        config.set_defaults();
        config.validate()?;
        Ok(config)
    }

    /// Build the client from a checked configuration.
    fn assemble(config: Config, tokens: Arc<Tokens>) -> crate::Result<Self> {
        let rate_limiter = Arc::new(RateLimiter::new(&RateLimiterConfig::default()));
        let http_client = HttpClient::from_config(&config, Arc::clone(&rate_limiter))?;
        Ok(Self {
            config,
            http_client: Arc::new(http_client),
            rate_limiter: Some(rate_limiter),
            tokens,
        })
    }

    /// Create a client with a pre-existing access token.
    ///
    /// Calls the debug_token endpoint to resolve the user ID and exact
    /// expiry from the token. Useful for scripts and tests where the
    /// token is already known.
    ///
    /// # Expiry accuracy on the `/me` fallback
    ///
    /// If `debug_token` fails (graph.threads.net returns HTTP 500 for valid
    /// tokens on dev-mode apps), the token is validated via `/me` instead.
    /// That endpoint does not report the token's remaining lifetime, so
    /// `expires_at` is assumed to be a full 60 days (the standard Threads
    /// long-lived token lifetime) from now. For a token issued earlier, the
    /// stored expiry overestimates the real one and delays the automatic
    /// refresh window — callers that consistently hit this fallback should
    /// refresh proactively (e.g. call [`refresh_token`](Self::refresh_token)
    /// periodically) rather than relying on
    /// [`is_token_expiring_soon`](Self::is_token_expiring_soon).
    pub async fn with_token(config: Config, access_token: &str) -> crate::Result<Self> {
        let config = Self::checked(config)?;

        // Set a temporary token so we can call debug_token
        let temp_info = TokenInfo {
            access_token: access_token.to_owned(),
            token_type: crate::constants::TOKEN_TYPE_BEARER.to_owned(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            user_id: String::new(),
            created_at: Utc::now(),
        };
        let tokens = Tokens::new(Box::new(MemoryTokenStorage::new()), Some(temp_info));
        let client = Self::assemble(config, Arc::new(tokens))?;

        // Validate and get accurate token information via debug_token. If that
        // endpoint fails (graph.threads.net returns HTTP 500 for valid tokens
        // on dev-mode apps), fall back to a /me call which reliably validates
        // the token and returns the user ID needed to bootstrap TokenInfo.
        let debug_err = match client.debug_token(access_token).await {
            Ok(resp) if resp.data.is_valid && resp.data.user_id.is_empty() => {
                error::new_api_error(0, "debug_token returned no user ID", "", "")
            }
            Ok(debug_resp) => {
                client
                    .set_token_from_debug_info(access_token, &debug_resp)
                    .await?;
                return Ok(client);
            }
            Err(e) => e,
        };

        // debug_token failed — verify with /me as fallback. Propagate the
        // typed /me error on failure (auth vs transient matters to callers);
        // the debug_token error only provides context.
        tracing::debug!(
            error = %debug_err,
            "debug_token failed; falling back to /me for token validation"
        );
        let mut params = std::collections::HashMap::new();
        params.insert("fields".to_owned(), "id".to_owned());
        let me_resp = client.http_client.get("/me", params, access_token).await?;

        #[derive(serde::Deserialize)]
        struct Me {
            #[serde(default)]
            id: String,
        }

        let me: Me = me_resp.json()?;

        // /me answered but without a usable ID — the token could not be
        // validated either way, so surface the original debug_token error.
        if me.id.is_empty() {
            return Err(debug_err);
        }

        // /me succeeded — token is valid. Set token info with the user ID and
        // a 60-day expiry (standard Threads long-lived token lifetime).
        client
            .set_token_info(TokenInfo {
                access_token: access_token.to_owned(),
                token_type: crate::constants::TOKEN_TYPE_BEARER.to_owned(),
                expires_at: Utc::now() + LONG_LIVED_LIFETIME,
                user_id: me.id,
                created_at: Utc::now(),
            })
            .await?;

        Ok(client)
    }

    /// Create a client from environment variables.
    pub async fn from_env() -> crate::Result<Self> {
        let config = Config::from_env()?;
        Self::new(config).await
    }

    // ---- Token management ----

    /// Set token information (thread-safe). If only storing it fails, the
    /// client uses the new token and returns the storage's error.
    pub async fn set_token_info(&self, token_info: TokenInfo) -> crate::Result<()> {
        self.tokens.set(token_info).await
    }

    /// Get a copy of the current token info.
    pub async fn get_token_info(&self) -> Option<TokenInfo> {
        self.tokens.get().await
    }

    /// Returns `true` if the client has a valid access token.
    pub async fn is_authenticated(&self) -> bool {
        !self.access_token().await.is_empty()
    }

    /// Returns `true` if the current token has expired.
    pub async fn is_token_expired(&self) -> bool {
        self.is_token_expiring_soon(Duration::ZERO).await
    }

    /// Returns `true` if the token expires within the given duration.
    pub async fn is_token_expiring_soon(&self, within: Duration) -> bool {
        let token = self.tokens.get().await;
        token.is_none_or(|token| token.expires_within(within))
    }

    /// Clear the current token from the client and storage.
    pub async fn clear_token(&self) -> crate::Result<()> {
        self.tokens.clear().await
    }

    /// Get the current access token.
    pub async fn access_token(&self) -> String {
        let token = self.tokens.get().await;
        token.map(|token| token.access_token).unwrap_or_default()
    }

    /// Get the user ID from the current token info.
    pub(crate) async fn user_id(&self) -> String {
        let token = self.tokens.get().await;
        token.map(|token| token.user_id).unwrap_or_default()
    }

    // ---- Config access ----

    /// Returns a reference to the client configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Consume this client and create a new one with the given config,
    /// preserving the current token state.
    pub async fn update_config(self, new_config: Config) -> crate::Result<Client> {
        Self::assemble(Self::checked(new_config)?, self.tokens)
    }

    // ---- Rate limit access ----

    /// Returns the current rate limit status.
    pub async fn rate_limit_status(&self) -> Option<RateLimitStatus> {
        if let Some(ref rl) = self.rate_limiter {
            Some(rl.get_status().await)
        } else {
            None
        }
    }

    /// Returns `true` if we're close to the rate limit.
    pub async fn is_near_rate_limit(&self, threshold: f64) -> bool {
        if let Some(ref rl) = self.rate_limiter {
            rl.is_near_limit(threshold).await
        } else {
            false
        }
    }

    /// Returns `true` if we're currently rate-limited by the API.
    pub async fn is_rate_limited(&self) -> bool {
        if let Some(ref rl) = self.rate_limiter {
            rl.is_rate_limited().await
        } else {
            false
        }
    }

    /// Disable rate limiting. Requests will not be throttled.
    pub async fn disable_rate_limiting(&self) {
        if let Some(ref rl) = self.rate_limiter {
            rl.disable().await;
        }
    }

    /// Enable rate limiting.
    pub async fn enable_rate_limiting(&self) {
        if let Some(ref rl) = self.rate_limiter {
            rl.enable().await;
        }
    }

    /// Wait until the rate limiter allows a request.
    pub async fn wait_for_rate_limit(&self) -> crate::Result<()> {
        if let Some(ref rl) = self.rate_limiter {
            if rl.should_wait().await {
                rl.wait().await?;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        Config::new(
            "test-client-id",
            "test-secret",
            "https://example.com/callback",
        )
    }

    #[test]
    fn test_config_new_defaults() {
        let cfg = test_config();
        assert_eq!(cfg.client_id, "test-client-id");
        assert_eq!(cfg.base_url, BASE_API_URL);
        assert_eq!(cfg.http_timeout, DEFAULT_HTTP_TIMEOUT);
        assert!(!cfg.scopes.is_empty());
    }

    #[test]
    fn test_config_validate_ok() {
        let cfg = test_config();
        cfg.validate().unwrap();
    }

    #[test]
    fn test_config_validate_empty_client_id() {
        let cfg = Config::new("", "secret", "https://example.com/cb");
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn test_config_validate_bad_redirect_uri() {
        let cfg = Config::new("id", "secret", "not-a-url");
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn test_config_validate_invalid_scope() {
        let mut cfg = test_config();
        cfg.scopes.push("invalid_scope".into());
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn test_config_validate_empty_scopes() {
        let mut cfg = test_config();
        cfg.scopes.clear();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn test_config_validate_base_url() {
        let check = |url: &str, allow_insecure| {
            let mut cfg = test_config();
            cfg.base_url = url.into();
            cfg.allow_insecure_base_url = allow_insecure;
            cfg.validate().is_ok()
        };
        for ok in [
            "https://gateway.example.com/threads/",
            "http://localhost:8080",
            "http://api.localhost",
            "http://127.0.0.1:1",
            "http://[::1]:1",
        ] {
            assert!(check(ok, false), "{ok}");
        }
        for bad in [
            "ftp://example.com",
            "graph.threads.net",
            "https://user:pass@example.com",
            "https://example.com?x=1",
        ] {
            assert!(!check(bad, true), "{bad}");
        }
        assert!(!check("http://gateway.internal", false));
        assert!(!check("http://localhost.example.com", false));
        assert!(check("http://gateway.internal", true));
    }

    #[test]
    fn test_config_validate_container_poll() {
        let check = |timeout_ms, interval_ms| {
            let mut cfg = test_config();
            cfg.container_poll_timeout = Duration::from_millis(timeout_ms);
            cfg.container_poll_interval = Duration::from_millis(interval_ms);
            cfg.set_defaults();
            cfg.validate().is_ok()
        };
        assert!(check(0, 0), "zero means the default");
        assert!(check(500, 0));
        assert!(check(300_000, 60_000));
        assert!(!check(300_000, 60_001));
        assert!(!check(300_000, 99));
        assert!(!check(500, 1000), "would never check twice");
    }

    #[test]
    fn test_config_share_to_instagram_scope() {
        let mut cfg = test_config();
        cfg.scopes.push("threads_share_to_instagram".into());
        cfg.validate().unwrap();
    }

    #[tokio::test]
    async fn test_memory_token_storage() {
        let storage = MemoryTokenStorage::new();
        assert!(storage.load().await.is_err());

        let token = TokenInfo {
            access_token: "test-token".into(),
            token_type: "Bearer".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            user_id: "user-1".into(),
            created_at: Utc::now(),
        };

        storage.store(&token).await.unwrap();
        let loaded = storage.load().await.unwrap();
        assert_eq!(loaded.access_token, "test-token");

        storage.delete().await.unwrap();
        assert!(storage.load().await.is_err());
    }

    #[tokio::test]
    async fn test_client_new() {
        let client = Client::new(test_config()).await.unwrap();
        assert!(!client.is_authenticated().await);
        assert!(client.is_token_expired().await);
    }

    #[tokio::test]
    async fn test_client_set_and_get_token() {
        let client = Client::new(test_config()).await.unwrap();
        let token = TokenInfo {
            access_token: "my-token".into(),
            token_type: "Bearer".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            user_id: "u-123".into(),
            created_at: Utc::now(),
        };

        client.set_token_info(token).await.unwrap();
        assert!(client.is_authenticated().await);
        assert!(!client.is_token_expired().await);
        assert_eq!(client.access_token().await, "my-token");
        assert_eq!(client.user_id().await, "u-123");
    }

    #[tokio::test]
    async fn test_client_clear_token() {
        let client = Client::new(test_config()).await.unwrap();
        let token = TokenInfo {
            access_token: "tok".into(),
            token_type: "Bearer".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            user_id: "u-1".into(),
            created_at: Utc::now(),
        };

        client.set_token_info(token).await.unwrap();
        assert!(client.is_authenticated().await);

        client.clear_token().await.unwrap();
        assert!(!client.is_authenticated().await);
    }

    #[tokio::test]
    async fn test_client_token_expiring_soon() {
        let client = Client::new(test_config()).await.unwrap();
        let token = TokenInfo {
            access_token: "tok".into(),
            token_type: "Bearer".into(),
            expires_at: Utc::now() + chrono::Duration::minutes(30),
            user_id: "u-1".into(),
            created_at: Utc::now(),
        };

        client.set_token_info(token).await.unwrap();
        assert!(
            client
                .is_token_expiring_soon(Duration::from_secs(3600))
                .await
        );
        assert!(!client.is_token_expiring_soon(Duration::from_secs(60)).await);
    }

    #[tokio::test]
    async fn test_client_rate_limit_status() {
        let client = Client::new(test_config()).await.unwrap();
        let status = client.rate_limit_status().await;
        assert!(status.is_some());
        assert_eq!(status.unwrap().limit, 100);
    }

    #[tokio::test]
    async fn test_client_update_config() {
        let client = Client::new(test_config()).await.unwrap();
        let token = TokenInfo {
            access_token: "keep-me".into(),
            token_type: "Bearer".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            user_id: "u-1".into(),
            created_at: Utc::now(),
        };
        client.set_token_info(token).await.unwrap();

        let mut new_config = test_config();
        new_config.debug = true;
        let new_client = client.update_config(new_config).await.unwrap();

        assert!(new_client.config().debug);
        assert_eq!(new_client.access_token().await, "keep-me");
    }

    #[tokio::test]
    async fn test_client_disable_enable_rate_limiting() {
        let client = Client::new(test_config()).await.unwrap();
        assert!(!client.is_rate_limited().await);

        client.disable_rate_limiting().await;
        // Even if marked rate limited, should not report as limited when disabled
        // (tested at the rate_limiter level)

        client.enable_rate_limiting().await;
    }

    #[tokio::test]
    async fn test_client_wait_for_rate_limit() {
        let client = Client::new(test_config()).await.unwrap();
        // Should return immediately when not rate-limited
        client.wait_for_rate_limit().await.unwrap();
    }
}
