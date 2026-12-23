//! Publishing: when to wait, when to repeat a request, and what is known about
//! the post when something fails halfway.

mod common;

use std::time::{Duration, Instant};

use serde_json::json;
use wiremock::ResponseTemplate;

use common::{Api, answer, client_with, ok};
use threads_rs::Error;
use threads_rs::client::Client;
use threads_rs::types::*;

const CREATE: &str = "POST /1/threads";
const PUBLISH: &str = "POST /1/threads_publish";
const STATUS: &str = "GET /c1";

fn status(status: &str) -> ResponseTemplate {
    ok(json!({"id": "c1", "status": status}))
}

fn code_10() -> ResponseTemplate {
    answer(
        500,
        json!({"error": {"message": "no permission", "code": 10, "is_transient": true}}),
    )
}

fn down() -> ResponseTemplate {
    answer(
        503,
        json!({"error": {"message": "down", "code": 2, "is_transient": true}}),
    )
}

/// A publishing flow that works, except for the routes in `changed`.
async fn api(changed: Vec<(&'static str, Vec<ResponseTemplate>)>) -> Api {
    let mut routes = vec![
        (CREATE, vec![ok(json!({"id": "c1"}))]),
        (STATUS, vec![status("FINISHED")]),
        (PUBLISH, vec![ok(json!({"id": "p1"}))]),
        (
            "GET /p1",
            vec![ok(json!({"id": "p1", "permalink": "https://t.com/p1"}))],
        ),
    ];
    routes.extend(changed); // Later entries win
    Api::start(routes).await
}

fn image() -> ImagePostContent {
    ImagePostContent {
        image_url: "https://example.com/a.jpg".into(),
        ..Default::default()
    }
}

fn text(auto_publish_text: bool) -> TextPostContent {
    TextPostContent {
        text: "hi".into(),
        auto_publish_text,
        ..Default::default()
    }
}

async fn without_retries(api: &Api) -> Client {
    let mut config = api.config();
    config.retry_config.max_retries = 0;
    client_with(config).await
}

/// Assert that `err` does not invite the caller to publish again.
fn assert_not_temporary(err: &Error) {
    assert!(!err.is_transient() && !err.is_retryable(), "{err:?}");
}

#[tokio::test]
async fn auto_publish_is_repeated_only_if_refused() {
    for (answers, requests) in [
        (vec![down()], 1),
        (vec![code_10()], 1),
        (
            vec![answer(429, json!({"error": {"message": "x", "code": 1}}))],
            4,
        ),
    ] {
        let api = api(vec![(CREATE, answers)]).await;
        let client = api.client().await;
        let err = client.create_text_post(&text(true)).await.unwrap_err();
        assert_eq!(api.count(CREATE).await, requests, "{err}");
        if requests == 1 {
            assert_not_temporary(&err);
        }
    }
}

#[tokio::test]
async fn auto_publish_timeout_is_not_temporary() {
    let late = ok(json!({"id": "p1"})).set_delay(Duration::from_secs(5));
    let api = api(vec![(CREATE, vec![late])]).await;
    let mut config = api.config();
    config.http_timeout = Duration::from_millis(100);
    let client = client_with(config).await;

    let err = client.create_text_post(&text(true)).await.unwrap_err();
    assert!(err.is_network());
    assert_not_temporary(&err);
    assert_eq!(api.count(CREATE).await, 1);
}

#[tokio::test]
async fn auto_publish_returns_the_post_or_its_id() {
    let created = || (CREATE, vec![ok(json!({"id": "p1"}))]);
    let ready = api(vec![created()]).await;
    let post = ready.client().await.create_text_post(&text(true)).await;
    assert!(post.unwrap().permalink.is_some());

    let unreadable = api(vec![created(), ("GET /p1", vec![down()])]).await;
    let err = unreadable
        .client()
        .await
        .create_text_post(&text(true))
        .await;
    let err = err.unwrap_err();
    assert!(matches!(&err, Error::PostFetch { post_id: Some(id), .. } if id.0 == "p1"));
    assert_not_temporary(&err);

    let no_id = api(vec![(CREATE, vec![ok(json!({}))])]).await;
    let err = no_id.client().await.create_text_post(&text(true)).await;
    assert!(matches!(
        err.unwrap_err(),
        Error::PostFetch { post_id: None, .. }
    ));
}

#[tokio::test]
async fn live_post_is_recovered() {
    let id = || ok(json!({"id": "p1"}));
    let html = ResponseTemplate::new(200).set_body_string("<html>");
    for publish in [
        vec![code_10(), id()],
        vec![down(), down(), down(), down(), id()],
        vec![ok(json!({})), id()],
        vec![html, id()],
    ] {
        let api = api(vec![
            (STATUS, vec![status("FINISHED"), status("PUBLISHED")]),
            (PUBLISH, publish),
        ])
        .await;
        let post = api.client().await.create_image_post(&image()).await;
        assert_eq!(post.unwrap().id.0, "p1");
        assert_eq!(api.count("GET /1/threads").await, 0, "no need to search");
    }
}

#[tokio::test]
async fn refused_retry_does_not_hide_a_live_post() {
    let limited = json!({"error": {"message": "limit", "code": 4}});
    let refused = json!({"error": {"message": "refused", "code": 24}});
    for second in [answer(403, limited), answer(400, refused)] {
        let api = api(vec![
            (STATUS, vec![status("FINISHED"), status("PUBLISHED")]),
            (PUBLISH, vec![down(), second, ok(json!({"id": "p1"}))]),
        ])
        .await;
        let post = api.client().await.create_image_post(&image()).await;
        assert_eq!(post.unwrap().id.0, "p1");
    }
}

#[tokio::test]
async fn status_checks_go_on_while_the_server_is_down() {
    let api = api(vec![
        (
            STATUS,
            vec![status("FINISHED"), down(), status("PUBLISHED")],
        ),
        (PUBLISH, vec![down(), ok(json!({"id": "p1"}))]),
    ])
    .await;
    let post = without_retries(&api)
        .await
        .create_image_post(&image())
        .await;
    assert_eq!(post.unwrap().id.0, "p1");
}

#[tokio::test]
async fn unsettled_publish_is_not_temporary() {
    // FINISHED proves nothing: the publish can still be running
    let api = api(vec![(PUBLISH, vec![down()])]).await;
    let client = without_retries(&api).await;
    let err = client.create_image_post(&image()).await.unwrap_err();
    assert!(matches!(&err, Error::Publish { container_id, .. } if container_id.0 == "c1"));
    assert!(err.to_string().contains("down"));
    assert_not_temporary(&err);
    assert_eq!(api.count(PUBLISH).await, 1);
    assert_eq!(api.count(STATUS).await, 1 + 5);
}

#[tokio::test]
async fn failed_container_keeps_a_temporary_error_temporary() {
    let api = api(vec![
        (STATUS, vec![status("FINISHED"), status("ERROR")]),
        (PUBLISH, vec![down()]),
    ])
    .await;
    let err = api.client().await.create_image_post(&image()).await;
    let err = err.unwrap_err();
    assert!(matches!(err, Error::Publish { .. }));
    assert!(err.is_transient());
}

#[tokio::test]
async fn refused_publish_names_the_container() {
    let refused = answer(400, json!({"error": {"message": "no", "code": 100}}));
    let api = api(vec![(PUBLISH, vec![refused])]).await;
    let err = api.client().await.create_image_post(&image()).await;
    let err = err.unwrap_err();
    assert!(matches!(&err, Error::Publish { container_id, .. } if container_id.0 == "c1"));
    assert!(err.is_validation());
}

#[tokio::test]
async fn live_post_that_cannot_be_found_is_reported_as_live() {
    let published = || (STATUS, vec![status("FINISHED"), status("PUBLISHED")]);
    let routes = || vec![published(), (PUBLISH, vec![code_10()])];
    let assert_live = |err: Error| {
        assert!(
            matches!(&err, Error::PostFetch { post_id: None, container_id: Some(id), .. } if id.0 == "c1"),
            "{err:?}"
        );
        assert_not_temporary(&err);
    };

    // Nothing to search for
    let api_1 = api(routes()).await;
    let client = api_1.client().await;
    assert_live(client.publish_container(&"c1".into()).await.unwrap_err());
    assert_eq!(api_1.count("GET /1/threads").await, 0);

    // The search fails
    let mut changed = routes();
    changed.push(("GET /1/threads", vec![down()]));
    let api_2 = api(changed).await;
    let err = api_2.client().await.create_image_post(&image()).await;
    assert_live(err.unwrap_err());

    // Recovered, but not readable
    let api_3 = api(vec![
        published(),
        (PUBLISH, vec![code_10(), ok(json!({"id": "p1"}))]),
        ("GET /p1", vec![down()]),
    ])
    .await;
    let mut config = api_3.config();
    config.fetch_published_post = true;
    let err = client_with(config).await.create_image_post(&image()).await;
    let err = err.unwrap_err();
    assert!(matches!(&err, Error::PostFetch { post_id: Some(id), .. } if id.0 == "p1"));
    assert_not_temporary(&err);
}

#[tokio::test]
async fn published_container_stays_published_when_the_api_refuses() {
    let limited = answer(403, json!({"error": {"message": "limit", "code": 4}}));
    let api = api(vec![
        (STATUS, vec![status("PUBLISHED")]),
        (PUBLISH, vec![limited]),
    ])
    .await;
    let client = api.client().await;
    let err = client.publish_container(&"c1".into()).await.unwrap_err();
    assert!(matches!(&err, Error::PostFetch { post_id: None, .. }));
    assert_not_temporary(&err);
}

#[tokio::test]
async fn reply_is_found_among_the_replies() {
    let post = json!({"id": "post", "text": "hi", "media_type": "TEXT_POST"});
    let reply = json!({"id": "reply", "text": "hi", "media_type": "TEXT_POST", "is_reply": true, "replied_to": {"id": "9"}});
    let api = api(vec![
        (STATUS, vec![status("FINISHED"), status("PUBLISHED")]),
        (PUBLISH, vec![code_10()]),
        ("GET /1/threads", vec![ok(json!({"data": [post]}))]),
        ("GET /1/replies", vec![ok(json!({"data": [reply]}))]),
    ])
    .await;
    let found = api.client().await.reply_to_post(&"9".into(), "hi").await;
    assert_eq!(found.unwrap().id.0, "reply");
}

#[tokio::test]
async fn published_post_is_fetched_on_request() {
    let published = json!({"id": "p1", "crossreshare_to_ig_status": "SUCCESS"});
    let api = api(vec![(PUBLISH, vec![ok(published)])]).await;
    let content = ImagePostContent {
        share_to_instagram: true,
        ..image()
    };

    let post = api.client().await.create_image_post(&content).await;
    let post = post.unwrap();
    assert_eq!(post.share_to_instagram_status.as_deref(), Some("SUCCESS"));
    assert_eq!(post.permalink, None);
    assert_eq!(api.count("GET /p1").await, 0);
    assert_eq!(api.params(CREATE).await["crossreshare_to_ig"], "true");

    let mut config = api.config();
    config.fetch_published_post = true;
    let post = client_with(config).await.create_image_post(&content).await;
    let post = post.unwrap();
    assert_eq!(post.share_to_instagram_status.as_deref(), Some("SUCCESS"));
    assert!(post.permalink.is_some());
}

#[tokio::test]
async fn container_is_created_and_published_apart() {
    let api = api(vec![]).await;
    let client = api.client().await;
    let container_id = client.create_container(&image()).await.unwrap();
    assert_eq!(container_id.0, "c1");
    assert_eq!(api.count(PUBLISH).await, 0);
    let post = client.publish_container(&container_id).await.unwrap();
    assert_eq!(post.id.0, "p1");
    assert_eq!(api.params(PUBLISH).await["creation_id"], "c1");

    let err = client.create_container(&text(true)).await.unwrap_err();
    assert!(err.is_validation(), "that would publish");
    assert_eq!(api.count(CREATE).await, 1);
}

#[tokio::test]
async fn container_is_checked_until_ready() {
    let start = Instant::now();
    let in_progress = status("IN_PROGRESS");
    let api = api(vec![(STATUS, vec![in_progress, status("FINISHED")])]).await;
    let client = api.client().await;
    client.reply_to_post(&"9".into(), "hi").await.unwrap();
    assert_eq!(api.count(STATUS).await, 2);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn container_that_never_gets_ready_times_out() {
    let api = api(vec![(STATUS, vec![status("IN_PROGRESS")])]).await;
    let mut config = api.config();
    config.container_poll_timeout = Duration::from_millis(250);
    let err = client_with(config).await.create_image_post(&image()).await;
    assert!(matches!(
        err.unwrap_err(),
        Error::ContainerTimeout { container_id, attempts: 3 } if container_id.0 == "c1"
    ));
    assert_eq!(api.count(PUBLISH).await, 0);
}

#[tokio::test]
async fn hanging_status_check_ends_with_the_time() {
    let ready = ok(json!({"id": "i1", "status": "FINISHED"}));
    let hanging = ok(json!({"id": "i2", "status": "FINISHED"})).set_delay(Duration::from_secs(5));
    let api = api(vec![("GET /i1", vec![ready]), ("GET /i2", vec![hanging])]).await;
    let mut config = api.config();
    config.container_poll_timeout = Duration::from_millis(500);
    let content = CarouselPostContent {
        children: vec!["i1".into(), "i2".into()],
        ..Default::default()
    };
    let start = Instant::now();
    let err = client_with(config)
        .await
        .create_carousel_post(&content)
        .await;
    assert!(matches!(
        err.unwrap_err(),
        Error::ContainerTimeout { container_id, .. } if container_id.0 == "i2"
    ));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn carousel_items_share_the_time() {
    let items: Vec<String> = (0..10).map(|i| format!("i{i}")).collect();
    let routes: Vec<String> = items.iter().map(|id| format!("GET /{id}")).collect();
    let in_progress = || status("IN_PROGRESS").set_delay(Duration::from_millis(100));
    let routes = routes.iter().map(|route| (&**route, vec![in_progress()]));
    let api = Api::start(routes.collect()).await;
    let mut config = api.config();
    config.container_poll_timeout = Duration::from_millis(500);
    let content = CarouselPostContent {
        children: items.iter().map(|id| id.as_str().into()).collect(),
        ..Default::default()
    };
    let start = Instant::now();
    let err = client_with(config)
        .await
        .create_carousel_post(&content)
        .await;
    assert!(matches!(err.unwrap_err(), Error::ContainerTimeout { .. }));
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn carousel_reports_the_item_that_failed() {
    let failed =
        json!({"id": "i2", "status": "ERROR", "error_message": "FAILED_DOWNLOADING_VIDEO"});
    let api = api(vec![
        (
            "GET /i1",
            vec![ok(json!({"id": "i1", "status": "FINISHED"}))],
        ),
        ("GET /i2", vec![ok(failed)]),
    ])
    .await;
    let content = CarouselPostContent {
        children: vec!["i1".into(), "i2".into()],
        ..Default::default()
    };
    let err = api.client().await.create_carousel_post(&content).await;
    let err = err.unwrap_err();
    assert!(err.is_container());
    assert!(
        err.to_string().contains("FAILED_DOWNLOADING_VIDEO"),
        "{err}"
    );
    assert!(matches!(err, Error::Container { container_id, .. } if container_id.0 == "i2"));
    assert_eq!(api.count(CREATE).await, 0);
}

#[tokio::test]
async fn repost_needs_an_id() {
    let api = api(vec![("POST /9/repost", vec![ok(json!({}))])]).await;
    assert!(api.client().await.repost_post(&"9".into()).await.is_err());
}
