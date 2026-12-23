//! Requests and responses in the shapes of Meta's documentation.

mod common;

use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Value, json};
use wiremock::ResponseTemplate;

use common::{Api, answer, client_with, ok};
use threads_rs::Error;
use threads_rs::client::Client;
use threads_rs::pagination::{PostIterator, ReplyIterator, SearchIterator};
use threads_rs::types::*;

fn post(body: Value) -> Post {
    serde_json::from_value(body).unwrap()
}

fn page(id: &str, after: &str) -> ResponseTemplate {
    ok(json!({"data": [{"id": id}], "paging": {"cursors": {"before": "b", "after": after}}}))
}

fn ids(posts: &[Post]) -> Vec<&str> {
    posts.iter().map(|post| post.id.0.as_str()).collect()
}

// ---- Responses ----

#[test]
fn tagged_location() {
    let hq = json!({"id": "9", "name": "HQ", "latitude": 37.5});
    for location in [json!({"data": [hq]}), hq.clone()] {
        let location = post(json!({"id": "1", "location": location})).location;
        let location = location.unwrap();
        assert_eq!(location.name, "HQ");
        assert_eq!(location.latitude, Some(37.5));
    }
    let empty = post(json!({"id": "1", "location": {"data": []}}));
    assert!(empty.location.is_none());

    // What the library writes, it reads
    let stored = serde_json::to_value(post(json!({"id": "1", "location": hq}))).unwrap();
    assert_eq!(post(stored).location.unwrap().id, "9");
}

#[test]
fn poll_with_and_without_votes() {
    let poll = post(json!({"id": "1", "poll_attachment": {"option_a": "one", "option_b": "two"}}));
    assert_eq!(poll.poll_attachment.unwrap().total_votes, 0);
    let poll = post(json!({"id": "1", "poll_attachment": {
        "option_a": "one", "option_b": "two", "option_b_votes_percentage": 0.75, "total_votes": 4,
        "expiration_timestamp": "2026-12-22T23:00:00+0000"
    }}));
    let poll = poll.poll_attachment.unwrap();
    assert_eq!(
        (poll.total_votes, poll.option_b_votes_percentage),
        (4, 0.75)
    );
    assert!(poll.expiration_timestamp.is_some());
}

#[test]
fn empty_timestamp_is_none() {
    for empty in [json!(""), json!(null)] {
        assert!(
            post(json!({"id": "1", "timestamp": empty}))
                .timestamp
                .is_none()
        );
    }
    let time = post(json!({"id": "1", "timestamp": "2026-12-22T23:00:00+0000"})).timestamp;
    assert_eq!(time.unwrap().0.timestamp(), 1_797_980_400);
}

#[test]
fn unknown_values_do_not_fail_a_post() {
    let post = post(json!({"id": "1", "reply_audience": "NEW", "hide_status": "NEW"}));
    assert_eq!(post.reply_audience, Some(ReplyAudience::Unknown));
    assert_eq!(post.hide_status, Some(HideStatus::Unknown));
}

#[tokio::test]
async fn insights_with_breakdowns_and_links() {
    let body = json!({"data": [
        {"name": "follower_demographics", "period": "lifetime", "total_value": {"breakdowns": [
            {"dimension_keys": ["country"], "results": [{"dimension_values": ["GB"], "value": 850}]}
        ]}},
        {"name": "clicks", "period": "day", "link_total_values": [{"value": 11, "link_url": "https://ai.meta.com/blog/"}]}
    ]});
    let api = Api::start(vec![("GET /1/threads_insights", vec![ok(body)])]).await;
    let client = api.client().await;
    let metrics = ["follower_demographics", "clicks"];
    let insights = client.get_account_insights(&"1".into(), &metrics, "").await;
    let [demographics, clicks] = <[Insight; 2]>::try_from(insights.unwrap().data).unwrap();
    let breakdowns = demographics.total_value.unwrap().breakdowns.unwrap();
    assert_eq!(breakdowns[0].results[0].dimension_values, ["GB"]);
    assert_eq!(breakdowns[0].results[0].value, 850.0);
    assert_eq!(clicks.link_total_values.unwrap()[0].value, 11);
}

#[tokio::test]
async fn default_metrics_fit_a_time_range() {
    let empty = ok(json!({"data": []}));
    let api = Api::start(vec![("GET /1/threads_insights", vec![empty])]).await;
    let opts = AccountInsightsOptions {
        since: Some(Utc::now()),
        ..Default::default()
    };
    let client = api.client().await;
    client
        .get_account_insights_with_options(&"1".into(), &opts)
        .await
        .unwrap();
    let params = api.params("GET /1/threads_insights").await;
    assert_eq!(params["metric"], "views,likes,replies,reposts,quotes");
}

#[tokio::test]
async fn recently_searched_keywords() {
    let body =
        json!({"id": "1", "recently_searched_keywords": [{"query": "rust", "timestamp": 1}]});
    let api = Api::start(vec![("GET /1", vec![ok(body)])]).await;
    let keywords = api.client().await.get_recently_searched_keywords().await;
    assert_eq!(keywords.unwrap()[0].query, "rust");
}

#[tokio::test]
async fn success_false_is_an_error() {
    let failed = || vec![ok(json!({"success": false}))];
    let api = Api::start(vec![
        ("DELETE /5", failed()),
        ("POST /5/manage_reply", failed()),
        ("POST /5/manage_pending_reply", failed()),
    ])
    .await;
    let client = api.client().await;
    let id = "5".into();
    assert!(client.delete_post(&id).await.is_err());
    assert!(client.hide_reply(&id).await.is_err());
    assert!(client.unhide_reply(&id).await.is_err());
    assert!(client.approve_pending_reply(&id).await.is_err());
    assert!(client.ignore_pending_reply(&id).await.is_err());
}

// ---- Fields ----

#[tokio::test]
async fn posts_of_others_are_read_without_the_refused_field() {
    let refused = json!({"error": {"message": "no permission", "code": 10}});
    let list = || vec![ok(json!({"data": []}))];
    let api = Api::start(vec![
        ("GET /5", vec![answer(500, refused), ok(json!({"id": "5"}))]),
        ("GET /profile_posts", list()),
        ("GET /keyword_search", list()),
        ("GET /1/mentions", list()),
    ])
    .await;
    let client = api.client().await;
    assert_eq!(client.get_post(&"5".into()).await.unwrap().id.0, "5");
    client
        .get_public_profile_posts("@meta", None)
        .await
        .unwrap();
    client.keyword_search("rust", None).await.unwrap();
    client.get_user_mentions(&"1".into(), None).await.unwrap();

    let refused_field = |url: &str| url.contains("allowlisted_country_codes");
    let requests = api.requests("GET /5").await;
    assert!(refused_field(requests[0].url.as_str()));
    assert!(!refused_field(requests[1].url.as_str()));
    for route in [
        "GET /profile_posts",
        "GET /keyword_search",
        "GET /1/mentions",
    ] {
        let params = api.params(route).await;
        assert!(!refused_field(&params["fields"]), "{route}");
        assert!(params["fields"].contains("total_votes"), "{route}");
    }
    assert_eq!(api.params("GET /profile_posts").await["username"], "meta");
}

#[tokio::test]
async fn fields_can_be_chosen() {
    let list = || vec![ok(json!({"data": []}))];
    let api = Api::start(vec![
        ("GET /5", vec![ok(json!({"id": "5"}))]),
        ("GET /keyword_search", list()),
        ("GET /1/threads", list()),
        ("GET /5/replies", list()),
        ("GET /5/pending_replies", list()),
    ])
    .await;
    let client = api.client().await;
    let id = "5".into();
    let fields = || Some(vec!["id".to_owned(), "text".to_owned()]);
    let search = SearchOptions {
        fields: fields(),
        media_type: Some("image".into()),
        ..Default::default()
    };
    let posts = PostsOptions {
        fields: fields(),
        ..Default::default()
    };
    let replies = RepliesOptions {
        fields: fields(),
        ..Default::default()
    };
    let pending = PendingRepliesOptions {
        fields: fields(),
        ..Default::default()
    };
    client
        .get_post_with_fields(&id, &["id", "text"])
        .await
        .unwrap();
    client.keyword_search("rust", Some(&search)).await.unwrap();
    client
        .get_user_posts(&"1".into(), Some(&posts))
        .await
        .unwrap();
    client.get_replies(&id, Some(&replies)).await.unwrap();
    client
        .get_pending_replies(&id, Some(&pending))
        .await
        .unwrap();
    for route in [
        "GET /5",
        "GET /keyword_search",
        "GET /1/threads",
        "GET /5/replies",
        "GET /5/pending_replies",
    ] {
        assert_eq!(api.params(route).await["fields"], "id,text", "{route}");
    }
    let params = api.params("GET /keyword_search").await;
    assert_eq!(params["media_type"], "IMAGE");
}

// ---- Iterators ----

#[tokio::test]
async fn iterators_drop_before_and_stop_on_an_unchanged_cursor() {
    let pages = || vec![page("1", "a"), page("2", "b"), page("3", "b")];
    let api = Api::start(vec![
        ("GET /1/threads", pages()),
        ("GET /5/replies", pages()),
        ("GET /keyword_search", pages()),
    ])
    .await;
    let client = api.client().await;
    let before = Some("x".to_owned());

    let opts = PostsOptions {
        before: before.clone(),
        ..Default::default()
    };
    let posts = PostIterator::new(&client, "1".into(), Some(opts))
        .collect_all()
        .await;
    assert_eq!(ids(&posts.unwrap()), ["1", "2", "3"]);

    let opts = RepliesOptions {
        before: before.clone(),
        ..Default::default()
    };
    let replies = ReplyIterator::new(&client, "5".into(), Some(opts))
        .collect_all()
        .await;
    assert_eq!(ids(&replies.unwrap()), ["1", "2", "3"]);

    let opts = SearchOptions {
        before,
        ..Default::default()
    };
    let found = SearchIterator::new(&client, "rust", Some(opts))
        .collect_all()
        .await;
    assert_eq!(ids(&found.unwrap()), ["1", "2", "3"]);

    for route in ["GET /1/threads", "GET /5/replies", "GET /keyword_search"] {
        let requests = api.requests(route).await;
        let queries: Vec<&str> = requests.iter().filter_map(|r| r.url.query()).collect();
        assert!(queries[0].contains("before=x"));
        assert!(queries[1].contains("after=a") && !queries[1].contains("before="));
        assert_eq!(queries.len(), 3);
    }
}

#[tokio::test]
async fn collect_all_continues_after_a_failed_page() {
    let refused = answer(400, json!({"error": {"message": "x", "code": 100}}));
    let api = Api::start(vec![(
        "GET /1/threads",
        vec![page("1", "a"), refused, page("2", "")],
    )])
    .await;
    let client = api.client().await;
    let mut posts = PostIterator::new(&client, "1".into(), None);
    assert!(posts.collect_all().await.is_err());
    assert_eq!(ids(&posts.collect_all().await.unwrap()), ["1", "2"]);
}

// ---- Errors ----

#[tokio::test]
async fn throttling_codes_are_rate_limits() {
    for (status, error, requests) in [
        (403, json!({"message": "x", "code": 4}), 1),
        (400, json!({"message": "x", "code": 17}), 1),
        (
            403,
            json!({"message": "x", "code": 4, "is_transient": true}),
            4,
        ),
        (429, json!({"message": "x", "code": 1}), 4),
    ] {
        let answers = vec![answer(status, json!({"error": error}))];
        let api = Api::start(vec![("GET /5", answers)]).await;
        let err = api.client().await.get_post(&"5".into()).await.unwrap_err();
        assert!(err.is_rate_limit() && !err.is_authentication(), "{err:?}");
        assert_eq!(api.count("GET /5").await, requests, "{status} {error}");
    }
}

#[tokio::test]
async fn retry_after_is_waited_for_or_reported() {
    let limited = |retry_after: &str| {
        let body = json!({"error": {"message": "x", "code": 1}});
        answer(429, body).insert_header("Retry-After", retry_after)
    };
    let in_an_hour = (Utc::now() + chrono::Duration::hours(1)).to_rfc2822();
    let api = Api::start(vec![
        ("GET /5", vec![limited("1"), ok(json!({"id": "5"}))]),
        ("GET /6", vec![limited("3600")]),
        ("GET /7", vec![limited(&in_an_hour.replace("+0000", "GMT"))]),
    ])
    .await;
    let client = api.client().await;
    for id in ["6", "7"] {
        let start = Instant::now();
        let err = client.get_post(&id.into()).await.unwrap_err();
        let Error::RateLimit { retry_after, .. } = err else {
            panic!("{err:?}");
        };
        assert!((3590..=3600).contains(&retry_after.as_secs()), "{id}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    // The limit was about those requests. No other is held back.
    let start = Instant::now();
    client.get_post(&"5".into()).await.unwrap();
    assert!((1..5).contains(&start.elapsed().as_secs()));
}

#[tokio::test]
async fn retry_waits_for_a_limit_another_request_ran_into() {
    let down = answer(503, json!({"error": {"message": "down", "code": 2}}));
    let reset = (Utc::now().timestamp() + 3).to_string();
    let limited = answer(429, json!({"error": {"message": "x", "code": 1}}))
        .insert_header("x-ratelimit-remaining", "0")
        .insert_header("x-ratelimit-reset", reset.as_str());
    let api = Api::start(vec![
        ("GET /5", vec![down, ok(json!({"id": "5"}))]),
        ("GET /6", vec![limited]),
    ])
    .await;
    let mut config = api.config();
    config.retry_config.initial_delay = Duration::from_millis(300);
    config.retry_config.max_delay = Duration::from_millis(300);
    let client = client_with(config).await;
    let (retried, refused) = (PostId::from("5"), PostId::from("6"));
    let start = Instant::now();
    let (post, limited) = tokio::join!(client.get_post(&retried), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        client.get_post(&refused).await
    });
    assert!(limited.unwrap_err().is_rate_limit());
    post.unwrap();
    assert!(start.elapsed() > Duration::from_millis(1500));
}

#[tokio::test]
async fn user_message_is_reported() {
    let body = json!({"error": {
        "message": "The requested resource does not exist", "code": 24, "error_subcode": 4_279_056,
        "error_user_title": "Media Not Found", "error_user_msg": "Could not be embedded"
    }});
    let api = Api::start(vec![("GET /oembed", vec![answer(400, body)])]).await;
    let client = Client::new(api.config()).await.unwrap();
    let err = client
        .get_oembed("https://www.threads.com/@meta/post/A", None)
        .await;
    let err = err.unwrap_err();
    let explanation = err.user_message().unwrap();
    assert_eq!(explanation.title, "Media Not Found");
    assert_eq!(explanation.message, "Could not be embedded");
    assert!(matches!(
        err,
        Error::Validation {
            error_subcode: 4_279_056,
            ..
        }
    ));
}

#[tokio::test]
async fn response_size_is_limited() {
    let body = json!({"id": "5", "text": "x".repeat(2000)});
    let api = Api::start(vec![("GET /5", vec![ok(body)])]).await;
    let mut config = api.config();
    config.max_response_body_size = 1000;
    let err = client_with(config).await.get_post(&"5".into()).await;
    assert!(matches!(
        err.unwrap_err(),
        Error::ResponseTooLarge { limit: 1000 }
    ));
    assert_eq!(api.count("GET /5").await, 1);
}

// ---- Configuration ----

#[tokio::test]
async fn own_http_client_and_trailing_slash() {
    let api = Api::start(vec![("GET /5", vec![ok(json!({"id": "5"}))])]).await;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("x-own", "yes".parse().unwrap());
    let own = reqwest::Client::builder().default_headers(headers).build();
    let mut config = api.config();
    config.http_client = Some(own.unwrap());
    config.base_url.push('/');
    client_with(config)
        .await
        .get_post(&"5".into())
        .await
        .unwrap();
    assert_eq!(api.requests("GET /5").await[0].headers["x-own"], "yes");
}

// ---- oEmbed and trending topics ----

#[tokio::test]
async fn oembed() {
    let body = json!({
        "version": "1.0", "provider_name": "Threads", "provider_url": "https://www.threads.com/",
        "width": 658, "html": "<blockquote>", "type": "rich"
    });
    let api = Api::start(vec![("GET /oembed", vec![ok(body)])]).await;
    let client = api.client().await;
    let opts = OEmbedOptions {
        max_width: Some(400),
        theme: Some(OEmbedTheme::Dark),
    };
    let url = "https://www.threads.com/@meta/post/A";
    let embed = client.get_oembed(url, Some(&opts)).await.unwrap();
    assert_eq!((&*embed.embed_type, embed.width), ("rich", 658));
    let params = api.params("GET /oembed").await;
    assert_eq!(params["url"], url);
    assert_eq!((&*params["maxwidth"], &*params["theme"]), ("400", "dark"));
    let sent = &api.requests("GET /oembed").await[0];
    assert!(!sent.headers.contains_key("authorization"));

    let too_wide = OEmbedOptions {
        max_width: Some(659),
        ..Default::default()
    };
    assert!(client.get_oembed(url, Some(&too_wide)).await.is_err());
    assert!(client.get_oembed(" ", None).await.is_err());
    assert_eq!(api.count("GET /oembed").await, 1);
}

#[tokio::test]
async fn trending_topics() {
    let topics = json!({"trends": [{"trend_id": "t1", "title": "Rust 2.0"}]});
    let api = Api::start(vec![
        ("GET /trending_topics", vec![ok(topics)]),
        ("GET /t1/posts", vec![page("9", "")]),
    ])
    .await;
    let client = Client::new(api.config()).await.unwrap(); // No user is signed in
    let topics = client.get_trending_topics("us").await.unwrap().trends;
    assert_eq!(topics[0].title, "Rust 2.0");
    let params = api.params("GET /trending_topics").await;
    assert_eq!(params["country_code"], "US");

    let opts = TrendingPostsOptions {
        post_type: Some(TrendingPostType::Recent),
        limit: Some(10),
        ..Default::default()
    };
    let posts = client.get_trending_topic_posts(&topics[0].trend_id, Some(&opts));
    assert_eq!(ids(&posts.await.unwrap().data), ["9"]);
    let params = api.params("GET /t1/posts").await;
    assert_eq!(params["trending_post_type"], "recent");
    assert_eq!(params["limit"], "10");
    let sent = &api.requests("GET /t1/posts").await[0];
    assert_eq!(sent.headers["authorization"], "Bearer TH|app|secret");
    assert!(!sent.url.as_str().contains("secret"));

    for bad in ["", "USA", "1A"] {
        assert!(client.get_trending_topics(bad).await.is_err(), "{bad}");
    }
    let both_cursors = TrendingPostsOptions {
        before: Some("a".into()),
        after: Some("b".into()),
        ..Default::default()
    };
    let refused = client.get_trending_topic_posts(&topics[0].trend_id, Some(&both_cursors));
    assert!(refused.await.unwrap_err().is_validation());
    let missing = client.get_trending_topic_posts(&"".into(), None).await;
    assert!(missing.unwrap_err().is_validation());
}
