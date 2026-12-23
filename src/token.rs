//! The client's token: one copy shared by memory and storage, refreshed before
//! it expires.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use tokio::sync::{Mutex, RwLock};
use tokio::time::timeout;

use crate::auth::LongLivedTokenResponse;
use crate::client::{Client, TokenInfo, TokenStorage};
use crate::error::{self, Error};
use crate::http::{HttpClient, Response};

/// How long before its expiry a token is refreshed.
const REFRESH_WINDOW: Duration = Duration::from_secs(60 * 60);
/// Limit for one refresh, retries included.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a request waits for the refresh of a token that still works.
const REFRESH_MAX_WAIT: Duration = Duration::from_secs(10);
/// Pause before the next refresh of the same token, after the API refused one.
const REFUSED_DELAY: Duration = Duration::from_secs(5 * 60);
/// The same after any other failure.
const FAILED_DELAY: Duration = Duration::from_secs(30);
/// Assumed when the API gives no expiry.
pub(crate) const LONG_LIVED_LIFETIME: Duration = Duration::from_secs(60 * 24 * 60 * 60);

/// When a token that lasts `expires_in` seconds from `now` expires. `fallback`
/// is for a lifetime that is missing or makes no sense.
pub(crate) fn expiry(now: DateTime<Utc>, expires_in: i64, fallback: Duration) -> DateTime<Utc> {
    let lifetime = chrono::Duration::try_seconds(expires_in).filter(|_| expires_in > 0);
    lifetime
        .and_then(|lifetime| now.checked_add_signed(lifetime))
        .unwrap_or(now + fallback)
}

pub(crate) fn missing_token_error(resp: &Response) -> Error {
    error::new_api_error(
        resp.status_code,
        "Access token not returned",
        "The response has no access_token",
        &resp.request_id,
    )
}

impl TokenInfo {
    /// Whether the token is expired `within` from now.
    pub(crate) fn expires_within(&self, within: Duration) -> bool {
        match (self.expires_at - Utc::now()).to_std() {
            Ok(left) => left < within,
            Err(_) => true,
        }
    }
}

/// The current token and where it is persisted.
pub(crate) struct Tokens {
    current: RwLock<Option<TokenInfo>>,
    storage: Box<dyn TokenStorage>,
    /// Held while the token changes, so memory and storage end up the same.
    changing: Mutex<()>,
    /// Held by whoever refreshes the token.
    refresh: Arc<Mutex<RefreshState>>,
}

impl Tokens {
    pub(crate) fn new(storage: Box<dyn TokenStorage>, token: Option<TokenInfo>) -> Self {
        Self {
            current: RwLock::new(token.map(|token| token.normalized())),
            storage,
            changing: Mutex::new(()),
            refresh: Arc::default(),
        }
    }

    pub(crate) async fn get(&self) -> Option<TokenInfo> {
        self.current.read().await.clone()
    }

    /// Replace the token in memory with the stored one.
    pub(crate) async fn reload(&self) -> crate::Result<()> {
        let _changing = self.changing.lock().await;
        let token = self.storage.load().await?;
        *self.current.write().await = Some(token.normalized());
        Ok(())
    }

    pub(crate) async fn set(&self, token: TokenInfo) -> crate::Result<()> {
        let _changing = self.changing.lock().await;
        self.install(token).await
    }

    /// Set the token if the current one is still `old`. Returns whether it was.
    async fn replace(&self, old: &TokenInfo, token: TokenInfo) -> crate::Result<bool> {
        let _changing = self.changing.lock().await;
        let current = self.get().await;
        if current.is_none_or(|current| current.access_token != old.access_token) {
            return Ok(false);
        }
        self.install(token).await?;
        Ok(true)
    }

    /// The caller holds `changing`. Memory comes first: a token that cannot be
    /// stored still works.
    async fn install(&self, token: TokenInfo) -> crate::Result<()> {
        let token = token.normalized();
        *self.current.write().await = Some(token.clone());
        self.storage.store(&token).await
    }

    pub(crate) async fn clear(&self) -> crate::Result<()> {
        let _changing = self.changing.lock().await;
        *self.current.write().await = None;
        self.storage.delete().await
    }

    /// Install the token of a long-lived token response in place of `old`. If
    /// the token changed while the request ran, the newer one wins.
    pub(crate) async fn install_long_lived(
        &self,
        resp: &Response,
        old: &TokenInfo,
    ) -> crate::Result<()> {
        let answer: LongLivedTokenResponse = resp.json()?;
        if answer.access_token.is_empty() {
            return Err(missing_token_error(resp));
        }
        let now = Utc::now();
        let token = TokenInfo {
            token_type: answer.normalized_token_type(),
            access_token: answer.access_token,
            expires_at: expiry(now, answer.expires_in, LONG_LIVED_LIFETIME),
            user_id: old.user_id.clone(),
            created_at: now,
        };
        if !self.replace(old, token).await? {
            tracing::warn!("Token changed during the request, dropping the response");
        }
        Ok(())
    }

    /// Exchange `old`, a long-lived token, for one that lasts another 60 days.
    pub(crate) async fn refresh(&self, http: &HttpClient, old: &TokenInfo) -> crate::Result<()> {
        let params = [
            ("grant_type".into(), "th_refresh_token".into()),
            ("access_token".into(), old.access_token.clone()),
        ];
        let resp = http
            .get("/refresh_access_token", params.into(), &old.access_token)
            .await?;
        self.install_long_lived(&resp, old).await
    }
}

/// The last failed refresh.
#[derive(Default)]
struct RefreshState {
    token: String,
    retry_at: Option<Instant>,
}

impl RefreshState {
    fn is_due(&self, token: &TokenInfo) -> bool {
        let paused = self.token == token.access_token
            && self
                .retry_at
                .is_some_and(|retry_at| Instant::now() < retry_at);
        token.expires_within(REFRESH_WINDOW) && !paused
    }

    /// Pause for half of the time the token has left at most, so that there is
    /// always another attempt.
    fn failed(&mut self, token: &TokenInfo, delay: Duration) {
        let left = (token.expires_at - Utc::now()).to_std();
        self.token.clone_from(&token.access_token);
        self.retry_at = Some(Instant::now() + left.map_or(delay, |left| delay.min(left / 2)));
    }
}

/// Whether the API refused the refresh, so that repeating it soon is pointless.
fn is_refused(err: &Error) -> bool {
    let status = error::extract_base_fields(err).map_or(0, |fields| fields.http_status_code);
    err.is_authentication()
        || ((400..500).contains(&status) && !err.is_rate_limit() && !err.is_transient())
}

impl Client {
    /// The token for a request, refreshed if it is about to expire. A failed
    /// refresh is no error here: the API decides whether the token still works.
    pub(crate) async fn request_token(&self) -> crate::Result<TokenInfo> {
        let _ = self.refresh_if_due().await;
        self.tokens
            .get()
            .await
            .filter(|token| !token.access_token.is_empty())
            .ok_or_else(|| error::new_authentication_error(401, "Access token is required", ""))
    }

    /// Refresh a token that expires within the hour, once for all callers.
    ///
    /// A token that misses its refresh is lost, so the refresh runs in its own
    /// task and goes on if the caller is dropped or stops waiting.
    pub(crate) async fn refresh_if_due(&self) -> crate::Result<()> {
        let Some(token) = self.tokens.get().await else {
            return Ok(());
        };
        if !token.expires_within(REFRESH_WINDOW) {
            return Ok(());
        }

        let mut state = match Arc::clone(&self.tokens.refresh).try_lock_owned() {
            Ok(state) => state,
            // Someone is refreshing. Wait only if the token no longer works.
            Err(_) if !token.expires_within(Duration::ZERO) => return Ok(()),
            Err(_) => Arc::clone(&self.tokens.refresh).lock_owned().await,
        };
        let Some(token) = self.tokens.get().await else {
            return Ok(());
        };
        if !state.is_due(&token) {
            return Ok(());
        }

        let max_wait = if token.expires_within(REFRESH_MAX_WAIT) {
            REFRESH_TIMEOUT + REFRESH_MAX_WAIT
        } else {
            REFRESH_MAX_WAIT
        };
        let (http, tokens) = (Arc::clone(&self.http_client), Arc::clone(&self.tokens));
        let task = tokio::spawn(async move {
            // Noted in advance, as the caller's token storage could panic
            state.failed(&token, FAILED_DELAY);
            let refreshed = timeout(REFRESH_TIMEOUT, tokens.refresh(&http, &token)).await;
            let result = refreshed.unwrap_or_else(|_| {
                Err(error::new_network_error(
                    0,
                    "Token refresh timed out",
                    "",
                    true,
                ))
            });
            if let Err(ref err) = result {
                // Counted from here: callers that waited for this refresh
                // must not repeat it one after another
                let refused = is_refused(err);
                state.failed(&token, if refused { REFUSED_DELAY } else { FAILED_DELAY });
                let current = tokens.get().await;
                if current.is_some_and(|current| current.access_token != token.access_token) {
                    tracing::error!(error = %err, "Refreshed the token, but could not store it");
                } else {
                    tracing::warn!(error = %err, expires_at = %token.expires_at, "Could not refresh the token");
                }
            }
            result
        });
        match timeout(max_wait, task).await {
            Ok(Ok(result)) => result,
            Ok(Err(panic)) => Err(error::new_authentication_error(
                401,
                "Token refresh failed",
                &panic.to_string(),
            )),
            Err(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(secs: i64) -> TokenInfo {
        TokenInfo {
            access_token: "token".into(),
            token_type: "Bearer".into(),
            expires_at: Utc::now() + chrono::Duration::seconds(secs),
            user_id: "1".into(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn test_expires_within() {
        assert!(token(-1).expires_within(Duration::ZERO));
        assert!(!token(60).expires_within(Duration::ZERO));
        assert!(token(60).expires_within(Duration::from_secs(61)));
        assert!(token(60).expires_within(Duration::MAX));
    }

    #[test]
    fn test_expiry() {
        let now = Utc::now();
        let hour = Duration::from_secs(3600);
        assert_eq!(expiry(now, 60, hour), now + chrono::Duration::seconds(60));
        for missing in [0, -5, i64::MAX, i64::MAX / 1000] {
            assert_eq!(expiry(now, missing, hour), now + hour, "{missing}");
        }
    }

    #[test]
    fn test_refresh_pause() {
        let mut state = RefreshState::default();
        assert!(state.is_due(&token(1800)));
        assert!(!state.is_due(&token(86_400)), "not in the last hour yet");

        state.failed(&token(1800), REFUSED_DELAY);
        assert!(!state.is_due(&token(1800)));
        let mut other = token(1800);
        other.access_token = "other".into();
        assert!(state.is_due(&other), "the pause is about one token");

        let pause = |state: &RefreshState| state.retry_at.unwrap() - Instant::now();
        state.failed(&token(4), REFUSED_DELAY);
        assert!(pause(&state) <= Duration::from_secs(2));
        state.failed(&token(-4), REFUSED_DELAY);
        assert!(pause(&state) > REFUSED_DELAY / 2);
    }

    #[test]
    fn test_is_refused() {
        let with_status = |mut err: Error, status, transient| {
            error::set_error_metadata(&mut err, transient, status, 0);
            err
        };
        let validation = || error::new_validation_error(452, "", "", "");
        let limit = error::new_rate_limit_error(4, "", "", Duration::ZERO);
        assert!(is_refused(&with_status(validation(), 400, false)));
        assert!(is_refused(&with_status(
            error::new_authentication_error(190, "", ""),
            500,
            false
        )));
        assert!(!is_refused(&with_status(validation(), 400, true)));
        assert!(!is_refused(&with_status(limit, 403, false)));
        assert!(!is_refused(&with_status(
            error::new_api_error(2, "", "", ""),
            503,
            false
        )));
        assert!(!is_refused(&error::new_network_error(0, "", "", false)));
    }
}
