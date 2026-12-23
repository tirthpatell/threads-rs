//! A fake Threads API, shared by the integration tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use chrono::Utc;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any};

use threads_rs::client::{Client, Config, TokenInfo};

/// Answers of each route such as `GET /c1`, one per request. The last repeats.
struct Routes(Mutex<HashMap<String, Vec<ResponseTemplate>>>);

fn route_of(request: &Request) -> String {
    format!("{} {}", request.method, request.url.path())
}

impl Respond for Routes {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut routes = self.0.lock().unwrap();
        match routes.get_mut(&route_of(request)) {
            Some(answers) if answers.len() > 1 => answers.remove(0),
            Some(answers) => answers[0].clone(),
            None => answer(
                400,
                json!({"error": {"message": "no such route", "code": 100}}),
            ),
        }
    }
}

pub fn answer(status: u16, body: Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}

pub fn ok(body: Value) -> ResponseTemplate {
    answer(200, body)
}

pub struct Api(MockServer);

impl Api {
    pub async fn start(routes: Vec<(&str, Vec<ResponseTemplate>)>) -> Self {
        let routes = routes.into_iter().map(|(k, v)| (k.to_owned(), v));
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(Routes(Mutex::new(routes.collect())))
            .mount(&server)
            .await;
        Self(server)
    }

    pub async fn requests(&self, route: &str) -> Vec<Request> {
        let mut requests = self.0.received_requests().await.unwrap();
        requests.retain(|request| route_of(request) == route);
        requests
    }

    pub async fn count(&self, route: &str) -> usize {
        self.requests(route).await.len()
    }

    /// Query and form parameters of the first request to `route`.
    pub async fn params(&self, route: &str) -> HashMap<String, String> {
        let requests = self.requests(route).await;
        let request = requests.first().expect("no request to the route");
        let query = request.url.query_pairs().into_owned();
        let form = url::form_urlencoded::parse(&request.body).into_owned();
        query.chain(form).collect()
    }

    pub fn config(&self) -> Config {
        let mut config = Config::new("app", "secret", "https://example.com/callback");
        config.base_url = self.0.uri();
        config.retry_config.initial_delay = Duration::from_millis(1);
        config.container_poll_interval = Duration::from_millis(100);
        config
    }

    /// A client of user 1 with a token that lasts for a month.
    pub async fn client(&self) -> Client {
        client_with(self.config()).await
    }
}

pub async fn client_with(config: Config) -> Client {
    let client = Client::new(config).await.unwrap();
    set_token(&client, "token", 30 * 86_400).await;
    client
}

pub async fn set_token(client: &Client, access_token: &str, expires_in_secs: i64) {
    let token = token(access_token, expires_in_secs);
    client.set_token_info(token).await.unwrap();
}

pub fn token(access_token: &str, expires_in_secs: i64) -> TokenInfo {
    TokenInfo {
        access_token: access_token.into(),
        token_type: "Bearer".into(),
        expires_at: Utc::now() + chrono::Duration::seconds(expires_in_secs),
        user_id: "1".into(),
        created_at: Utc::now(),
    }
}
