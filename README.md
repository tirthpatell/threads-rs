# threads-rs

Rust client library for the [Meta Threads API](https://developers.facebook.com/documentation/threads).

> Rust port of [threads-go](https://github.com/tirthpatell/threads-go).

## Features

- Full Threads API coverage: posts, replies, insights, user profiles, search, location tagging, trending topics, and oEmbed
- OAuth 2.0 authentication with short-lived and long-lived token exchange
- Tokens are refreshed on their own before they expire
- Automatic rate limiting and retry with exponential backoff
- Publishing that recovers posts the API published but reported as failed
- Cursor-based pagination helpers
- Strongly typed request/response models
- Pluggable token storage

## Requirements

- Rust 1.85+
- A [Meta Threads API](https://developers.facebook.com/documentation/threads/get-started) app with client ID, secret, and redirect URI

## Installation

Add to your `Cargo.toml`:

```toml
[dependencies]
threads-rs = { git = "https://github.com/tirthpatell/threads-rs" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

## Quick start

```rust,no_run
use threads_rs::client::{Config, Client};

#[tokio::main]
async fn main() -> threads_rs::Result<()> {
    let config = Config::new("client-id", "client-secret", "https://example.com/cb");
    let client = Client::with_token(config, "YOUR_ACCESS_TOKEN").await?;

    let me = client.get_me().await?;
    println!("Logged in as @{}", me.username);

    Ok(())
}
```

## Authentication

The library supports the full Threads OAuth 2.0 flow:

```rust,no_run
use threads_rs::client::{Config, Client};

# async fn run() -> threads_rs::Result<()> {
let config = Config::new("client-id", "client-secret", "https://example.com/cb");
let client = Client::new(config).await?;

// 1. Generate the authorization URL
let (auth_url, state) = client.get_auth_url(&[]);
// Persist `state` in the user's session (signed cookie, server-side store, ...)
// and redirect the user to `auth_url`.

// 2. On the OAuth callback, exchange the authorization code for a short-lived
//    token. You must pass both the state you persisted and the state query
//    parameter received on the callback; mismatch or empty values fail closed.
let received_state = "STATE_FROM_CALLBACK_QUERY";
client.exchange_code_for_token("AUTH_CODE", &state, received_state).await?;

// 3. Convert to a long-lived token (60 days)
client.get_long_lived_token().await?;

// Requests refresh the token on their own in its last hour.
# Ok(())
# }
```

An expired token cannot be refreshed. If your app can go unused for weeks, call `refresh_token` on a schedule; the token must be at least 24 hours old.

You can also create a client from environment variables:

```rust,no_run
# async fn run() -> threads_rs::Result<()> {
// Reads THREADS_CLIENT_ID, THREADS_CLIENT_SECRET, THREADS_REDIRECT_URI
let client = threads_rs::client::Client::from_env().await?;
# Ok(())
# }
```

## API coverage

### Posts

| Method | Description |
|--------|-------------|
| `create_text_post` | Create a text post |
| `create_image_post` | Create an image post |
| `create_video_post` | Create a video post |
| `create_carousel_post` | Create a carousel post (2-20 items) |
| `create_quote_post` | Quote an existing post |
| `repost_post` | Repost an existing post |
| `get_post` | Get a single post by ID |
| `get_user_posts` | Get a user's posts (paginated) |
| `get_user_mentions` | Get posts mentioning the user |
| `get_user_ghost_posts` | Get ephemeral/ghost posts |
| `get_post_with_fields` | Get a post with custom fields |
| `delete_post` | Delete a post |
| `create_container` / `publish_container` | Create a post and publish it later, within 24 hours |
| `create_media_container` | Create a carousel item |
| `get_container_status` | Check media upload status |
| `get_publishing_limits` | Get current quota usage |

### Replies

| Method | Description |
|--------|-------------|
| `reply_to_post` | Reply to a post with text |
| `create_reply` | Reply with full content options |
| `get_replies` | Get replies to a post (paginated) |
| `get_conversation` | Get the full conversation thread |
| `get_pending_replies` | Get replies awaiting approval |
| `approve_pending_reply` | Approve a pending reply |
| `ignore_pending_reply` | Ignore a pending reply |
| `hide_reply` / `unhide_reply` | Toggle reply visibility |

### Users

| Method | Description |
|--------|-------------|
| `get_me` | Get the authenticated user's profile |
| `get_user` | Get a user by ID |
| `get_user_with_fields` | Get a user with custom fields |
| `lookup_public_profile` | Look up a public profile by username |
| `get_public_profile_posts` | Get a public user's posts |
| `get_user_replies` | Get a user's replies |

### Insights

| Method | Description |
|--------|-------------|
| `get_post_insights` | Get metrics for a post |
| `get_account_insights` | Get account-level metrics |
| `get_post_insights_with_options` | Post insights with typed options |
| `get_account_insights_with_options` | Account insights with typed options |

### Search, Trends & Location

| Method | Description |
|--------|-------------|
| `keyword_search` | Search posts by keyword or hashtag |
| `get_trending_topics` | Get the topics trending in a country |
| `get_trending_topic_posts` | Get the top or recent posts of a trending topic |
| `search_locations` | Search for taggable locations |
| `get_location` | Get location details by ID |

### oEmbed

| Method | Description |
|--------|-------------|
| `get_oembed` | Get the embed HTML of a public post or profile (no token needed) |

### Pagination

Built-in iterators for paginated endpoints:

```rust,no_run
use threads_rs::client::{Config, Client};
use threads_rs::pagination::PostIterator;
use threads_rs::types::ids::UserId;

# async fn run() -> threads_rs::Result<()> {
# let config = Config::new("id", "secret", "https://example.com/cb");
# let client = Client::with_token(config, "TOKEN").await?;
let user_id = UserId::from("me");
let mut iter = PostIterator::new(&client, user_id, None);

while let Some(page) = iter.next().await? {
    for post in &page.data {
        println!("{}: {}", post.id, post.text.as_deref().unwrap_or(""));
    }
}
# Ok(())
# }
```

`ReplyIterator` and `SearchIterator` work the same way.

## Configuration

All fields on `Config` are public and can be customized:

```rust
use threads_rs::client::Config;
use std::time::Duration;

let mut config = Config::new("client-id", "client-secret", "https://example.com/cb");
config.http_timeout = Duration::from_secs(60);
config.retry_config.max_retries = 5;
```

| Field | Default | Description |
|-------|---------|-------------|
| `http_client` | `None` | Your own `reqwest::Client`, for example with a proxy |
| `retry_config` | 3 retries | Number of retries and their delays |
| `max_response_body_size` | 16 MiB | Largest response accepted |
| `container_poll_interval` | 1 second | Pause between checks of a new container's status |
| `container_poll_timeout` | 5 minutes | How long to wait for a container |
| `fetch_published_post` | `false` | Return the full post after publishing, not only its ID |
| `allow_insecure_base_url` | `false` | Allow `http://` for a host other than loopback |

Environment variable configuration is also supported via `Config::from_env()`:

| Variable | Required | Description |
|----------|----------|-------------|
| `THREADS_CLIENT_ID` | Yes | OAuth client ID |
| `THREADS_CLIENT_SECRET` | Yes | OAuth client secret |
| `THREADS_REDIRECT_URI` | Yes | OAuth redirect URI |
| `THREADS_SCOPES` | No | Comma-separated scopes |
| `THREADS_HTTP_TIMEOUT` | No | Timeout in seconds |
| `THREADS_BASE_URL` | No | API base URL override |
| `THREADS_MAX_RETRIES` | No | Max retry attempts |

## Error handling

All API methods return `threads_rs::Result<T>`. Errors are strongly typed:

```rust,no_run
use threads_rs::Error;

# async fn run(client: &threads_rs::client::Client) {
# let post_id = threads_rs::types::ids::PostId::from("123");
match client.get_post(&post_id).await {
    Ok(post) => println!("{:?}", post),
    Err(Error::Authentication { message, .. }) => eprintln!("Auth failed: {message}"),
    Err(Error::RateLimit { retry_after, .. }) => eprintln!("Rate limited, retry in {retry_after:?}"),
    Err(Error::Validation { field, message, .. }) => eprintln!("Invalid {field}: {message}"),
    Err(e) => eprintln!("Error: {e}"),
}
# }
```

`retry_after` is zero if the API did not say how long to wait.

The publishing methods have errors of their own. Creating a post again is safe only after some of them:

| Error | Is the post live? | What to do |
|-------|-------------------|------------|
| `Container` | No | Fix the media and create the post again |
| `ContainerTimeout` | No | Call `publish_container` with its `container_id` later. If that is a carousel item, create the carousel again |
| `Publish` | Usually not | Call `publish_container` with its `container_id`; it never publishes twice |
| `PostFetch` | Yes | Do not repeat the call. `post_id` names the post, if it is known; if not, `publish_container` with its `container_id` can still return it |

Any other error of a `create_*` method means that no post was created. The exception is text with `auto_publish_text`: check the account before you repeat the call, unless the error is a rate limit. The same goes for `repost_post`. After any other error of `publish_container`, call it again.

## License

MIT
