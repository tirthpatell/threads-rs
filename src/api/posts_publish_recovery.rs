//! Recovery from `/threads_publish` false failures.
//!
//! Meta's `/threads_publish` endpoint sometimes returns an error response
//! (HTTP 5xx with error code 10, "Application does not have permission for
//! this action") even though the container was actually published. A server
//! error or a lost connection can hide a success too. Per the Threads API
//! troubleshooting docs (section "Publishing Does Not Return a Media ID"), the
//! canonical recovery strategy is to check the container's status and, if it
//! flipped to PUBLISHED, locate the resulting post.

use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::api::posts::is_unreadable_success;
use crate::client::Client;
use crate::constants;
use crate::error::{self, Error};
use crate::http::Retry;
use crate::types::{
    CarouselPostContent, ContainerContent, ContainerId, ImagePostContent, MediaType, Post, PostId,
    PostsOptions, TextPostContent, UserId, VideoPostContent,
};

/// Negative buffer applied to the publish-start timestamp when querying
/// recent posts during recovery. It absorbs clock skew between the local
/// machine and Meta's servers without widening the search enough to risk
/// collisions with prior unrelated publishes.
const PUBLISH_RECOVERY_WINDOW: Duration = Duration::from_secs(5);

/// Recovery polling bounds. Both the container's status and the list of the
/// user's posts can lag behind the publish, so do a few brief polls before
/// concluding anything.
const MAX_RECOVERY_STATUS_POLLS: u32 = 5;
const MAX_RECOVERY_LIST_POLLS: u32 = 3;
const RECOVERY_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// What the container's status says about a publish that reported a failure.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The post is live.
    Published,
    /// The container failed or expired, so nothing can go live any more.
    Failed,
    /// Neither is certain: the publish can still be running.
    Unknown,
}

/// Returns `true` if `err` matches the documented Meta pattern where
/// `/threads_publish` returns an error response (code 10) despite the container
/// actually being published, or a success response without a usable ID.
/// Deliberately independent from the retry policy's permanent-code list in
/// `http.rs`: "don't waste retries on this code" and "this publish may have
/// secretly succeeded" are different judgments that happen to share code 10.
fn is_false_failure(err: &Error) -> bool {
    is_unreadable_success(err)
        || error::extract_base_fields(err)
            .is_some_and(|fields| fields.code == constants::ERR_CODE_PERMISSION)
}

/// Returns `true` if the post may be live although the publish failed with
/// `err`: a false failure, a server error, or no complete answer at all.
fn may_be_live(err: &Error) -> bool {
    is_false_failure(err) || error::may_have_worked(err)
}

impl Client {
    /// Turn a failed publish into the post, if it is live after all, or into
    /// the error for the caller:
    ///
    /// 1. Poll the container's status briefly until it flips to PUBLISHED,
    ///    unless `is_live` says that it already was before this publish.
    /// 2. Publish the container again. For a published container the API does
    ///    not publish twice; it returns the ID of the existing post.
    /// 3. If that is refused too, look for the post among the user's recent
    ///    ones. Only a unique match for `content` counts.
    pub(crate) async fn recover_publish(
        &self,
        container_id: &ContainerId,
        is_live: bool,
        publish_start: DateTime<Utc>,
        publish_err: Error,
        content: Option<ContainerContent<'_>>,
    ) -> crate::Result<Post> {
        let outcome = if is_live {
            Outcome::Published
        } else if may_be_live(&publish_err) {
            self.publish_outcome(container_id, is_false_failure(&publish_err))
                .await
        } else {
            Outcome::Failed
        };
        match outcome {
            Outcome::Published => {}
            Outcome::Failed => {
                return Err(Error::Publish {
                    container_id: container_id.clone(),
                    source: Box::new(publish_err),
                });
            }
            Outcome::Unknown => {
                return Err(Error::Publish {
                    container_id: container_id.clone(),
                    source: Box::new(error::not_temporary(publish_err)),
                });
            }
        }

        if let Ok(published) = self.post_publish(container_id).await {
            tracing::info!(%container_id, post_id = %published.id, "Recovered post after a failed publish");
            return self.finish_published(container_id, published).await;
        }
        if let Some(content) = content {
            if let Some(post) = self.find_recent_post(publish_start, content).await {
                tracing::info!(%container_id, post_id = %post.id, "Recovered post after a failed publish");
                return Ok(post);
            }
        }
        Err(Error::PostFetch {
            post_id: None,
            container_id: Some(container_id.clone()),
            share_to_instagram_status: None,
            source: Box::new(publish_err),
        })
    }

    /// Poll the container's status until it settles what happened to a publish.
    /// The publish response can arrive before the status is updated, so
    /// FINISHED proves nothing.
    async fn publish_outcome(&self, container_id: &ContainerId, false_failure: bool) -> Outcome {
        // After a failure of the server, the polls are the retries
        let retry = if false_failure {
            Retry::Safe
        } else {
            Retry::Never
        };
        for attempt in 0..MAX_RECOVERY_STATUS_POLLS {
            if attempt > 0 {
                tokio::time::sleep(RECOVERY_POLL_INTERVAL).await;
            }
            match self.container_status(container_id, retry).await {
                Ok(status) => match status.status.as_str() {
                    constants::CONTAINER_STATUS_PUBLISHED => return Outcome::Published,
                    constants::CONTAINER_STATUS_ERROR | constants::CONTAINER_STATUS_EXPIRED => {
                        return Outcome::Failed;
                    }
                    _ => {}
                },
                Err(err) => {
                    tracing::debug!(error = %err, "Recovery: failed to fetch container status");
                    // Already retried, or no answer at all, which has cost the
                    // publish all of its retries
                    if false_failure || err.is_network() {
                        return Outcome::Unknown;
                    }
                }
            }
        }
        Outcome::Unknown
    }

    /// Find the post made from `content` since `publish_start`. Zero or more
    /// than one match is `None`, as we would be guessing.
    async fn find_recent_post(
        &self,
        publish_start: DateTime<Utc>,
        content: ContainerContent<'_>,
    ) -> Option<Post> {
        let user_id = UserId::from(self.user_id().await);
        let opts = PostsOptions {
            limit: Some(25),
            since: Some(publish_start.timestamp() - PUBLISH_RECOVERY_WINDOW.as_secs() as i64),
            ..Default::default()
        };

        for attempt in 0..MAX_RECOVERY_LIST_POLLS {
            if attempt > 0 {
                tokio::time::sleep(RECOVERY_POLL_INTERVAL).await;
            }
            // The API keeps replies apart: /threads has none
            let listed = if content.is_reply() {
                let replies = self.get_user_replies(&user_id, Some(&opts)).await;
                replies.map(|replies| replies.data)
            } else {
                let posts = self.get_user_posts(&user_id, Some(&opts)).await;
                posts.map(|posts| posts.data)
            };
            let posts = match listed {
                Ok(posts) => posts,
                Err(err) => {
                    tracing::debug!(error = %err, "Recovery: failed to list recent posts");
                    return None;
                }
            };
            let mut matching = posts.into_iter().filter(|post| content.matches(post));
            match (matching.next(), matching.next()) {
                (Some(post), None) => return Some(post),
                (Some(_), Some(_)) => return None,
                _ => {}
            }
        }
        None
    }
}

impl ContainerContent<'_> {
    fn is_reply(self) -> bool {
        match self {
            Self::Text(content) => content.reply_to_id.is_some(),
            Self::Image(content) => content.reply_to_id.is_some(),
            Self::Video(content) => content.reply_to_id.is_some(),
            Self::Carousel(content) => content.reply_to_id.is_some(),
        }
    }

    /// Whether `post` is what publishing this content produced.
    fn matches(self, post: &Post) -> bool {
        match self {
            Self::Text(content) => text_matcher(content)(post),
            Self::Image(content) => image_matcher(content)(post),
            Self::Video(content) => video_matcher(content)(post),
            Self::Carousel(content) => carousel_matcher(content)(post),
        }
    }
}

// ---------------------------------------------------------------------------
// Matchers
// ---------------------------------------------------------------------------

/// Returns `true` if a retrieved post's quote state aligns with what the
/// caller asked for. `None` means "must not be a quote post"; `Some(id)`
/// means "must be a quote of that specific post". Matching across the
/// quote/non-quote boundary would let a regular post masquerade as a quote
/// post (or vice-versa) during recovery.
fn quote_matches(post: &Post, want_quoted_id: Option<&PostId>) -> bool {
    match want_quoted_id {
        None => !post.is_quote_post,
        Some(want) => {
            post.is_quote_post
                && post
                    .quoted_post
                    .as_ref()
                    .is_some_and(|quoted| &quoted.id == want)
        }
    }
}

/// Returns `true` if the (text, quoted_post_id) pair is strong enough to
/// single out one reply among potentially many to the same parent. Without
/// one of these signals we'd be guessing.
fn reply_has_unique_discriminator(text: &str, quoted_post_id: Option<&PostId>) -> bool {
    !text.is_empty() || quoted_post_id.is_some()
}

/// Returns `true` if a non-reply post has any content signal that
/// distinguishes it from prior unrelated posts in the recovery window. An
/// image-only or video-only root with empty text and empty topic_tag has no
/// such signal — matching by media_type + !is_reply alone would accept any
/// prior post of the same type. Such recoveries fail closed.
fn root_has_unique_discriminator(
    text: &str,
    topic_tag: &str,
    quoted_post_id: Option<&PostId>,
) -> bool {
    !text.is_empty() || !topic_tag.is_empty() || quoted_post_id.is_some()
}

/// Returns the parent post ID for a reply from the embedded `replied_to`
/// object, or `None` if it isn't populated.
fn replied_to_id(post: &Post) -> Option<&PostId> {
    post.replied_to.as_ref().map(|parent| &parent.id)
}

fn post_text(post: &Post) -> &str {
    post.text.as_deref().unwrap_or("")
}

fn post_topic_tag(post: &Post) -> &str {
    post.topic_tag.as_deref().unwrap_or("")
}

/// Shared reply/root matching logic for media posts (image, video,
/// carousel). `text` and `topic_tag` are the values the caller asked to
/// publish (empty string when unset).
fn media_content_matches(
    post: &Post,
    text: &str,
    topic_tag: &str,
    reply_to: Option<&PostId>,
    quoted_post_id: Option<&PostId>,
) -> bool {
    if !quote_matches(post, quoted_post_id) {
        return false;
    }
    match reply_to {
        None => {
            if !root_has_unique_discriminator(text, topic_tag, quoted_post_id) {
                return false;
            }
            !post.is_reply && post_text(post) == text && post_topic_tag(post) == topic_tag
        }
        Some(parent) => {
            if !post.is_reply || replied_to_id(post) != Some(parent) {
                return false;
            }
            if !reply_has_unique_discriminator(text, quoted_post_id) {
                return false;
            }
            post_text(post) == text
        }
    }
}

/// Matcher for a text-only post. Text posts always have non-empty text
/// (validated upstream), so text equality is itself a strong discriminator
/// and the shared discriminator gates are trivially satisfied.
fn text_matcher(content: &TextPostContent) -> impl Fn(&Post) -> bool {
    let text = content.text.clone();
    let topic_tag = content.topic_tag.clone().unwrap_or_default();
    let reply_to = content.reply_to_id.clone();
    let quoted = content.quoted_post_id.clone();
    move |post: &Post| {
        // Some text post variants come back as TEXT_POST or omit media_type
        // entirely. Accept both shapes.
        if !matches!(
            post.media_type,
            None | Some(MediaType::TextPost) | Some(MediaType::Text)
        ) {
            return false;
        }
        media_content_matches(post, &text, &topic_tag, reply_to.as_ref(), quoted.as_ref())
    }
}

/// Matcher for a single-image post.
///
/// For non-replies, exact text + topic_tag + non-reply state is the match
/// key; we additionally require at least one of (text, topic_tag,
/// quoted_post_id) to be non-empty, because an image-only root with no text
/// and no tag has no unique signal.
///
/// For replies, parent ID is necessary but not sufficient (multiple replies
/// to the same parent are valid). Require non-empty text or a matching
/// quoted-post target; blank-text non-quote replies fail closed.
///
/// The image URL stored on the post is Meta's CDN URL, not ours, so we
/// don't compare it.
fn image_matcher(content: &ImagePostContent) -> impl Fn(&Post) -> bool {
    let text = content.text.clone().unwrap_or_default();
    let topic_tag = content.topic_tag.clone().unwrap_or_default();
    let reply_to = content.reply_to_id.clone();
    let quoted = content.quoted_post_id.clone();
    move |post: &Post| {
        if post.media_type != Some(MediaType::Image) {
            return false;
        }
        media_content_matches(post, &text, &topic_tag, reply_to.as_ref(), quoted.as_ref())
    }
}

/// Matcher for a video post; mirrors [`image_matcher`]. After publish, Meta
/// may report video posts as media_type `VIDEO` or `AUDIO` (for audio-only
/// uploads). Accept either.
fn video_matcher(content: &VideoPostContent) -> impl Fn(&Post) -> bool {
    let text = content.text.clone().unwrap_or_default();
    let topic_tag = content.topic_tag.clone().unwrap_or_default();
    let reply_to = content.reply_to_id.clone();
    let quoted = content.quoted_post_id.clone();
    move |post: &Post| {
        if !matches!(
            post.media_type,
            Some(MediaType::Video) | Some(MediaType::Audio)
        ) {
            return false;
        }
        media_content_matches(post, &text, &topic_tag, reply_to.as_ref(), quoted.as_ref())
    }
}

/// Matcher for a published carousel post.
///
/// Note on why we don't match by child IDs: Meta's create endpoint takes
/// MEDIA CONTAINER IDs in the `children` parameter, but the read endpoint
/// (`children` field) returns CHILD POST IDs of the individual published
/// children — these are different IDs. So matching by ID-set never works
/// after publish. Instead match by content: text + topic_tag + reply/quote
/// state + children count, with the same uniqueness rules as image posts.
fn carousel_matcher(content: &CarouselPostContent) -> impl Fn(&Post) -> bool {
    let text = content.text.clone().unwrap_or_default();
    let topic_tag = content.topic_tag.clone().unwrap_or_default();
    let reply_to = content.reply_to_id.clone();
    let quoted = content.quoted_post_id.clone();
    let want_children = content.children.len();
    move |post: &Post| {
        if post.media_type != Some(MediaType::CarouselAlbum) {
            return false;
        }
        if post
            .children
            .as_ref()
            .is_none_or(|children| children.data.len() != want_children)
        {
            return false;
        }
        media_content_matches(post, &text, &topic_tag, reply_to.as_ref(), quoted.as_ref())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::common::{ChildPost, ChildrenData};

    fn base_post(media_type: MediaType) -> Post {
        serde_json::from_value(serde_json::json!({
            "id": "post-1",
            "media_type": serde_json::to_value(media_type).unwrap(),
        }))
        .unwrap()
    }

    fn text_content(text: &str) -> TextPostContent {
        TextPostContent {
            text: text.to_owned(),
            ..Default::default()
        }
    }

    fn image_content(text: Option<&str>) -> ImagePostContent {
        ImagePostContent {
            text: text.map(str::to_owned),
            image_url: "https://example.com/img.jpg".into(),
            ..Default::default()
        }
    }

    #[test]
    fn test_may_be_live() {
        let with_status = |mut err: Error, status| {
            error::set_error_metadata(&mut err, false, status, 0);
            err
        };
        for live in [
            with_status(error::new_api_error(10, "no permission", "", ""), 500),
            with_status(error::new_validation_error(10, "x", "", ""), 400),
            with_status(error::new_api_error(1, "down", "", ""), 503),
            error::new_api_error(200, "no ID", "", ""),
            error::new_network_error(0, "timeout", "", true),
            Error::ResponseTooLarge { limit: 1 },
        ] {
            assert!(may_be_live(&live), "{live}");
        }
        for refused in [
            with_status(error::new_validation_error(100, "x", "", ""), 400),
            with_status(error::new_authentication_error(190, "x", ""), 500),
            with_status(error::new_rate_limit_error(4, "x", "", Duration::ZERO), 403),
        ] {
            assert!(!may_be_live(&refused), "{refused}");
        }
    }

    #[test]
    fn test_text_matcher_matches_by_text() {
        let content = text_content("hello world");
        let matches = text_matcher(&content);

        let mut post = base_post(MediaType::TextPost);
        post.text = Some("hello world".into());
        assert!(matches(&post));

        post.text = Some("different".into());
        assert!(!matches(&post));
    }

    #[test]
    fn test_text_matcher_accepts_missing_media_type() {
        let content = text_content("hello");
        let matches = text_matcher(&content);

        let mut post = base_post(MediaType::TextPost);
        post.media_type = None;
        post.text = Some("hello".into());
        assert!(matches(&post));
    }

    #[test]
    fn test_text_matcher_rejects_wrong_media_type() {
        let content = text_content("hello");
        let matches = text_matcher(&content);

        let mut post = base_post(MediaType::Image);
        post.text = Some("hello".into());
        assert!(!matches(&post));
    }

    #[test]
    fn test_text_matcher_rejects_quote_mismatch() {
        let content = text_content("hello");
        let matches = text_matcher(&content);

        let mut post = base_post(MediaType::TextPost);
        post.text = Some("hello".into());
        post.is_quote_post = true;
        assert!(!matches(&post), "unexpected quote post must not match");
    }

    #[test]
    fn test_text_matcher_matches_quote_post() {
        let mut content = text_content("hello");
        content.quoted_post_id = Some(PostId::from("quoted-1"));
        let matches = text_matcher(&content);

        let mut post = base_post(MediaType::TextPost);
        post.text = Some("hello".into());
        post.is_quote_post = true;
        post.quoted_post = Some(Box::new(base_post(MediaType::TextPost)));
        post.quoted_post.as_mut().unwrap().id = PostId::from("quoted-1");
        assert!(matches(&post));

        post.quoted_post.as_mut().unwrap().id = PostId::from("quoted-other");
        assert!(!matches(&post));
    }

    #[test]
    fn test_text_matcher_reply() {
        let mut content = text_content("reply text");
        content.reply_to_id = Some(PostId::from("parent-1"));
        let matches = text_matcher(&content);

        let mut post = base_post(MediaType::TextPost);
        post.text = Some("reply text".into());
        post.is_reply = true;
        post.replied_to = Some(Box::new(base_post(MediaType::TextPost)));
        post.replied_to.as_mut().unwrap().id = PostId::from("parent-1");
        assert!(matches(&post));

        // Same text but a reply to a different parent
        post.replied_to.as_mut().unwrap().id = PostId::from("parent-other");
        assert!(!matches(&post));

        // Same text but not a reply at all
        post.is_reply = false;
        post.replied_to = None;
        assert!(!matches(&post));
    }

    #[test]
    fn test_text_matcher_topic_tag_disambiguates_roots() {
        let mut content = text_content("same text");
        content.topic_tag = Some("rust".into());
        let matches = text_matcher(&content);

        let mut post = base_post(MediaType::TextPost);
        post.text = Some("same text".into());
        post.topic_tag = Some("rust".into());
        assert!(matches(&post));

        post.topic_tag = Some("golang".into());
        assert!(!matches(&post));
    }

    #[test]
    fn test_image_matcher_root_requires_discriminator() {
        // Image-only root with no text/tag/quote has no unique signal —
        // must fail closed even against an otherwise-plausible image post.
        let content = image_content(None);
        let matches = image_matcher(&content);

        let post = base_post(MediaType::Image);
        assert!(!matches(&post));
    }

    #[test]
    fn test_image_matcher_root_with_text() {
        let content = image_content(Some("caption"));
        let matches = image_matcher(&content);

        let mut post = base_post(MediaType::Image);
        post.text = Some("caption".into());
        assert!(matches(&post));

        post.text = None;
        assert!(!matches(&post));
    }

    #[test]
    fn test_image_matcher_reply_requires_discriminator() {
        // Blank-text non-quote reply fails closed even when the parent matches.
        let mut content = image_content(None);
        content.reply_to_id = Some(PostId::from("parent-1"));
        let matches = image_matcher(&content);

        let mut post = base_post(MediaType::Image);
        post.is_reply = true;
        post.replied_to = Some(Box::new(base_post(MediaType::TextPost)));
        post.replied_to.as_mut().unwrap().id = PostId::from("parent-1");
        assert!(!matches(&post));
    }

    #[test]
    fn test_image_matcher_reply_with_text() {
        let mut content = image_content(Some("reply caption"));
        content.reply_to_id = Some(PostId::from("parent-1"));
        let matches = image_matcher(&content);

        let mut post = base_post(MediaType::Image);
        post.text = Some("reply caption".into());
        post.is_reply = true;
        post.replied_to = Some(Box::new(base_post(MediaType::TextPost)));
        post.replied_to.as_mut().unwrap().id = PostId::from("parent-1");
        assert!(matches(&post));
    }

    #[test]
    fn test_video_matcher_accepts_video_and_audio() {
        let content = VideoPostContent {
            text: Some("vid".into()),
            video_url: "https://example.com/v.mp4".into(),
            ..Default::default()
        };
        let matches = video_matcher(&content);

        let mut post = base_post(MediaType::Video);
        post.text = Some("vid".into());
        assert!(matches(&post));

        post.media_type = Some(MediaType::Audio);
        assert!(matches(&post));

        post.media_type = Some(MediaType::Image);
        assert!(!matches(&post));
    }

    #[test]
    fn test_carousel_matcher_children_count() {
        let content = CarouselPostContent {
            text: Some("album".into()),
            children: vec![ContainerId::from("c1"), ContainerId::from("c2")],
            ..Default::default()
        };
        let matches = carousel_matcher(&content);

        let mut post = base_post(MediaType::CarouselAlbum);
        post.text = Some("album".into());
        post.children = Some(ChildrenData {
            data: vec![
                ChildPost {
                    id: PostId::from("p1"),
                },
                ChildPost {
                    id: PostId::from("p2"),
                },
            ],
        });
        assert!(matches(&post));

        // Wrong child count
        post.children.as_mut().unwrap().data.pop();
        assert!(!matches(&post));

        // No children data at all
        post.children = None;
        assert!(!matches(&post));
    }

    #[test]
    fn test_quote_matches() {
        let mut post = base_post(MediaType::TextPost);
        assert!(quote_matches(&post, None));

        post.is_quote_post = true;
        assert!(!quote_matches(&post, None));

        let want = PostId::from("q1");
        // is_quote_post but no embedded quoted_post
        assert!(!quote_matches(&post, Some(&want)));

        post.quoted_post = Some(Box::new(base_post(MediaType::TextPost)));
        post.quoted_post.as_mut().unwrap().id = PostId::from("q1");
        assert!(quote_matches(&post, Some(&want)));
    }

    #[test]
    fn test_discriminator_helpers() {
        assert!(!root_has_unique_discriminator("", "", None));
        assert!(root_has_unique_discriminator("t", "", None));
        assert!(root_has_unique_discriminator("", "tag", None));
        let q = PostId::from("q");
        assert!(root_has_unique_discriminator("", "", Some(&q)));

        assert!(!reply_has_unique_discriminator("", None));
        assert!(reply_has_unique_discriminator("t", None));
        assert!(reply_has_unique_discriminator("", Some(&q)));
    }
}
