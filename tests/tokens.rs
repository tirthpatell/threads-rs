//! Tokens: refreshing before they expire, without losing one on the way.

mod common;

use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use wiremock::ResponseTemplate;

use common::{Api, answer, ok, set_token, token};
use threads_rs::client::{Client, TokenInfo, TokenStorage};
use threads_rs::error;

const REFRESH: &str = "GET /refresh_access_token";
const POST: &str = "GET /5";

fn new_token() -> ResponseTemplate {
    ok(json!({"access_token": "new", "token_type": "bearer", "expires_in": 5_184_000}))
}

async fn api(refresh: ResponseTemplate) -> Api {
    let post = ok(json!({"id": "5"}));
    Api::start(vec![(REFRESH, vec![refresh]), (POST, vec![post])]).await
}

async fn authorization_of_last(api: &Api, route: &str) -> String {
    let requests = api.requests(route).await;
    let header = &requests.last().unwrap().headers["authorization"];
    header.to_str().unwrap().to_owned()
}

#[tokio::test]
async fn requests_refresh_the_token_once_in_its_last_hour() {
    let api = api(new_token().set_delay(Duration::from_millis(100))).await;
    let client = Arc::new(api.client().await);
    client.get_post(&"5".into()).await.unwrap();
    assert_eq!(api.count(REFRESH).await, 0, "it lasts for a month");

    set_token(&client, "old", 600).await;
    let mut requests = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let client = Arc::clone(&client);
        requests.spawn(async move { client.get_post(&"5".into()).await });
    }
    for result in requests.join_all().await {
        result.unwrap();
    }
    assert_eq!(api.count(REFRESH).await, 1);
    assert_eq!(api.params(REFRESH).await["access_token"], "old");
    assert_eq!(client.access_token().await, "new");

    client.get_post(&"5".into()).await.unwrap();
    assert_eq!(authorization_of_last(&api, POST).await, "Bearer new");
}

#[tokio::test]
async fn refused_refresh_does_not_stop_requests() {
    let refused = answer(400, json!({"error": {"message": "too young", "code": 452}}));
    let api = api(refused).await;
    let client = api.client().await;
    for secs in [600, -600] {
        // An expiry in the past can be wrong too, so the API decides
        set_token(&client, &format!("old{secs}"), secs).await;
        client.get_post(&"5".into()).await.unwrap();
        client.get_post(&"5".into()).await.unwrap();
        let sent = authorization_of_last(&api, POST).await;
        assert_eq!(sent, format!("Bearer old{secs}"));
    }
    assert_eq!(api.count(REFRESH).await, 2, "one for each token");
}

#[tokio::test]
async fn refresh_goes_on_without_its_caller() {
    let api = api(new_token().set_delay(Duration::from_millis(300))).await;
    let client = api.client().await;
    set_token(&client, "old", 600).await;
    let post_id = "5".into();
    let request = client.get_post(&post_id);
    let dropped = tokio::time::timeout(Duration::from_millis(50), request).await;
    assert!(dropped.is_err());

    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(client.access_token().await, "new");
}

#[tokio::test]
async fn slow_refresh_does_not_hold_back_other_requests() {
    let api = api(new_token().set_delay(Duration::from_secs(3))).await;
    let client = api.client().await;
    set_token(&client, "old", 600).await;
    let post_id = "5".into();
    let first = client.get_post(&post_id);
    let second = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let start = Instant::now();
        client.get_post(&post_id).await.unwrap();
        start.elapsed()
    };
    let (first, elapsed) = tokio::join!(first, second);
    first.unwrap();
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

#[tokio::test]
async fn newer_token_wins_over_a_running_refresh() {
    let api = api(new_token().set_delay(Duration::from_millis(200))).await;
    let client = api.client().await;
    let (refreshed, ()) = tokio::join!(client.refresh_token(), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        set_token(&client, "newer", 86_400).await;
    });
    refreshed.unwrap();
    assert_eq!(client.access_token().await, "newer");

    let (refreshed, cleared) = tokio::join!(client.refresh_token(), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        client.clear_token().await
    });
    refreshed.unwrap();
    cleared.unwrap();
    assert!(client.get_token_info().await.is_none());
}

#[tokio::test]
async fn response_without_a_token_keeps_the_old_one() {
    let api = api(ok(json!({"access_token": "", "expires_in": 60}))).await;
    let client = api.client().await;
    assert!(client.refresh_token().await.is_err());
    assert_eq!(client.access_token().await, "token");
}

#[tokio::test]
async fn ensure_valid_token_reports_only_a_token_that_no_longer_works() {
    let refused = answer(400, json!({"error": {"message": "no", "code": 190}}));
    let api = api(refused).await;
    let client = api.client().await;
    set_token(&client, "old", 600).await;
    client.ensure_valid_token().await.unwrap();
    set_token(&client, "expired", -600).await;
    assert!(client.ensure_valid_token().await.is_err());
    client.clear_token().await.unwrap();
    assert!(client.ensure_valid_token().await.is_err());
}

#[tokio::test]
async fn login_accepts_what_the_api_really_sends() {
    let api = Api::start(vec![
        (
            "POST /oauth/access_token",
            vec![ok(json!({"access_token": "short", "user_id": 1}))],
        ),
        (
            "GET /access_token",
            vec![ok(json!({"access_token": "long"}))],
        ),
    ])
    .await;
    let client = Client::new(api.config()).await.unwrap();
    client
        .exchange_code_for_token("abc#_", "s", "s")
        .await
        .unwrap();
    assert_eq!(api.params("POST /oauth/access_token").await["code"], "abc");

    client.get_long_lived_token().await.unwrap();
    let token = client.get_token_info().await.unwrap();
    assert_eq!((&*token.access_token, &*token.user_id), ("long", "1"));
    let days = (token.expires_at - token.created_at).num_days();
    assert_eq!(days, 60);
}

#[tokio::test]
async fn oauth_error_message_is_reported() {
    let body = json!({"error_type": "OAuthException", "code": 400, "error_message": "Invalid authorization code"});
    let api = Api::start(vec![("POST /oauth/access_token", vec![answer(400, body)])]).await;
    let client = Client::new(api.config()).await.unwrap();
    let err = client.exchange_code_for_token("c", "s", "s").await;
    let err = err.unwrap_err().to_string();
    assert!(err.contains("Invalid authorization code"), "{err}");
}

#[tokio::test]
async fn token_without_expiry_is_not_expired() {
    let data = json!({"data": {"is_valid": true, "expires_at": 0, "user_id": "1"}});
    let api = Api::start(vec![("GET /debug_token", vec![ok(data)])]).await;
    let client = Client::with_token(api.config(), "t").await.unwrap();
    assert!(!client.is_token_expired().await);
}

#[tokio::test]
async fn token_without_a_user_id_is_looked_up() {
    let api = Api::start(vec![
        (
            "GET /debug_token",
            vec![ok(json!({"data": {"is_valid": true}}))],
        ),
        ("GET /me", vec![ok(json!({"id": "7"}))]),
    ])
    .await;
    let client = Client::with_token(api.config(), "t").await.unwrap();
    assert_eq!(client.get_token_info().await.unwrap().user_id, "7");
}

/// A storage that is full, and panics on demand.
struct Broken {
    panics: bool,
}

type StorageFuture<'a, T> = Pin<Box<dyn Future<Output = threads_rs::Result<T>> + Send + 'a>>;

impl TokenStorage for Broken {
    fn store(&self, _: &TokenInfo) -> StorageFuture<'_, ()> {
        assert!(!self.panics, "storage panics");
        Box::pin(async { Err(error::new_api_error(0, "disk full", "", "")) })
    }
    fn load(&self) -> StorageFuture<'_, TokenInfo> {
        Box::pin(async { Ok(token("old", 600)) })
    }
    fn delete(&self) -> StorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn token_survives_a_broken_storage() {
    for panics in [false, true] {
        let api = api(new_token()).await;
        let storage = Box::new(Broken { panics });
        let client = Client::with_token_storage(api.config(), storage).await;
        let client = client.unwrap();
        client.get_post(&"5".into()).await.unwrap();
        assert_eq!(client.access_token().await, "new");
        client.get_post(&"5".into()).await.unwrap();
        assert_eq!(api.count(REFRESH).await, 1);
    }
}
