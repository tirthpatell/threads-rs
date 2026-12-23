use serde::{Deserialize, Serialize};

use super::common::RecentSearch;
use super::ids::UserId;

/// A Threads user profile with app-scoped data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    /// User ID.
    pub id: UserId,
    /// Username. Empty if the request does not name it.
    #[serde(default)]
    pub username: String,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Profile picture URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_profile_picture_url: Option<String>,
    /// Biography.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_biography: Option<String>,
    /// Never set: the API has no such field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    /// Never set: use [`AccountInsightMetric::FollowersCount`](crate::types::AccountInsightMetric::FollowersCount).
    #[serde(default)]
    pub followers_count: i64,
    /// Never set: the API has no such field.
    #[serde(default)]
    pub media_count: i64,
    /// Whether the user is verified.
    #[serde(default)]
    pub is_verified: bool,
    /// Whether the user is eligible for geo-gating.
    #[serde(default)]
    pub is_eligible_for_geo_gating: bool,
    /// Recently searched keywords.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recently_searched_keywords: Option<Vec<RecentSearch>>,
}

/// A public Threads user profile (via `threads_profile_discovery` scope).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicUser {
    /// Username.
    pub username: String,
    /// Display name (may be absent on some profiles).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Profile picture URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_picture_url: Option<String>,
    /// User biography.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub biography: Option<String>,
    /// Whether the user is verified.
    #[serde(default)]
    pub is_verified: bool,
    /// Follower count.
    #[serde(default)]
    pub follower_count: i64,
    /// Likes in the past 7 days.
    #[serde(default)]
    pub likes_count: i64,
    /// Quotes in the past 7 days.
    #[serde(default)]
    pub quotes_count: i64,
    /// Replies in the past 7 days.
    #[serde(default)]
    pub replies_count: i64,
    /// Reposts in the past 7 days.
    #[serde(default)]
    pub reposts_count: i64,
    /// Views in the past 7 days.
    #[serde(default)]
    pub views_count: i64,
}
