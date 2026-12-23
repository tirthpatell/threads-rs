use serde::{Deserialize, Serialize};

use super::ids::TrendId;

/// A topic trending on Threads in one country.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrendingTopic {
    /// Trend ID, for `get_trending_topic_posts`.
    pub trend_id: TrendId,
    /// Display name.
    #[serde(default)]
    pub title: String,
    /// Description. Not returned for every country.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Response of `get_trending_topics`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrendingTopicsResponse {
    /// The trending topics.
    pub trends: Vec<TrendingTopic>,
}

/// Which posts of a trending topic to return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrendingPostType {
    /// The top posts.
    Top,
    /// The most recent posts.
    Recent,
}

/// Options for `get_trending_topic_posts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrendingPostsOptions {
    /// Top or recent posts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_type: Option<TrendingPostType>,
    /// Maximum number of results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Cursor for previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Cursor for next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Post fields to request. Default: `TRENDING_POST_FIELDS`. The endpoint
    /// refuses reply, owner, children and insights fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}
