//! API endpoint implementations grouped by resource.

/// Insights and metrics endpoints.
pub mod insights;
/// Location search and tagging endpoints.
pub mod location;
/// oEmbed endpoint.
pub mod oembed;
/// Post creation and publishing endpoints.
pub mod posts;
/// Post deletion endpoints.
pub mod posts_delete;
/// Recovery from `/threads_publish` false failures.
pub mod posts_publish_recovery;
/// Post retrieval and listing endpoints.
pub mod posts_read;
/// Reply management endpoints.
pub mod replies;
pub(crate) mod request;
/// Keyword and hashtag search endpoints.
pub mod search;
/// Trending topics endpoints.
pub mod trending;
/// User profile and account endpoints.
pub mod users;
