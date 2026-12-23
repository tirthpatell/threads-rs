use std::collections::HashMap;
use std::time::Instant;

use futures_util::future::try_join_all;
use serde::Serialize;

use crate::api::request::{Params, set, set_name};
use crate::client::Client;
use crate::constants;
use crate::error::{self, Error};
use crate::http::{RequestBody, RequestOptions, Response, Retry};
use crate::types::{
    CarouselPostContent, ContainerContent, ContainerId, ContainerStatus, ImagePostContent, Post,
    PostId, ReplyControl, TextEntity, TextPostContent, VideoPostContent,
};
use crate::validation;

impl Client {
    /// Create a text post. If `auto_publish_text` is true, skips the
    /// container+publish flow and posts directly.
    pub async fn create_text_post(&self, content: &TextPostContent) -> crate::Result<Post> {
        if !content.auto_publish_text {
            return self.create_post(content.into()).await;
        }

        validate_content(content.into())?;
        let result = self
            .post_for_id("threads", content_params(content.into()), Retry::IfRefused)
            .await;
        let published = match result {
            // Accepted, but the answer has no usable ID
            Err(err @ Error::Api { .. }) if is_unreadable_success(&err) => {
                return Err(Error::PostFetch {
                    post_id: None,
                    container_id: None,
                    share_to_instagram_status: None,
                    source: Box::new(err),
                });
            }
            result => result?,
        };
        self.fetch_published(None, published).await
    }

    /// Create an image post.
    pub async fn create_image_post(&self, content: &ImagePostContent) -> crate::Result<Post> {
        self.create_post(content.into()).await
    }

    /// Create a video post.
    pub async fn create_video_post(&self, content: &VideoPostContent) -> crate::Result<Post> {
        self.create_post(content.into()).await
    }

    /// Create a carousel post. Waits until all of its items are ready.
    pub async fn create_carousel_post(&self, content: &CarouselPostContent) -> crate::Result<Post> {
        self.create_post(content.into()).await
    }

    /// Create a quote post — a text post that quotes another post. To quote
    /// with media, set `quoted_post_id` in the content of the media post.
    pub async fn create_quote_post(
        &self,
        text: &str,
        quoted_post_id: &PostId,
    ) -> crate::Result<Post> {
        let content = TextPostContent {
            text: text.to_owned(),
            quoted_post_id: Some(quoted_post_id.clone()),
            ..Default::default()
        };
        self.create_text_post(&content).await
    }

    /// Create a media container without publishing it, for example from a
    /// `&TextPostContent`. Publish it within 24 hours with
    /// [`publish_container`](Self::publish_container).
    pub async fn create_container(
        &self,
        content: impl Into<ContainerContent<'_>>,
    ) -> crate::Result<ContainerId> {
        let content = content.into();
        if matches!(content, ContainerContent::Text(text) if text.auto_publish_text) {
            return Err(error::new_validation_error(
                400,
                "auto_publish_text publishes without a container; use create_text_post",
                "",
                "auto_publish_text",
            ));
        }
        validate_content(content)?;
        if let ContainerContent::Carousel(carousel) = content {
            self.wait_for_containers(&carousel.children).await?;
        }
        self.post_container(content_params(content)).await
    }

    /// Publish a container made by [`create_container`](Self::create_container),
    /// or the one named in an [`Error::ContainerTimeout`] or
    /// [`Error::Publish`]. Waits until the container is ready. Publishing the
    /// same container again returns the existing post.
    pub async fn publish_container(&self, container_id: &ContainerId) -> crate::Result<Post> {
        self.publish_when_ready(container_id, None).await
    }

    /// Create a media container for a carousel item and return its ID.
    ///
    /// `media_type` is `IMAGE` or `VIDEO`. `create_carousel_post` waits until
    /// the container is ready.
    pub async fn create_media_container(
        &self,
        media_type: &str,
        media_url: &str,
        alt_text: Option<&str>,
    ) -> crate::Result<ContainerId> {
        let media_type = media_type.to_uppercase();
        let url_key = match media_type.as_str() {
            constants::MEDIA_TYPE_IMAGE => "image_url",
            constants::MEDIA_TYPE_VIDEO => "video_url",
            _ => {
                return Err(error::new_validation_error(
                    400,
                    "Media type must be IMAGE or VIDEO",
                    "",
                    "media_type",
                ));
            }
        };
        validation::validate_media_url(media_url, &media_type.to_lowercase())?;

        let mut params = Params::from([
            ("media_type".to_owned(), media_type),
            ("is_carousel_item".to_owned(), "true".to_owned()),
            (url_key.to_owned(), media_url.to_owned()),
        ]);
        set(&mut params, "alt_text", alt_text);
        self.post_container(params).await
    }

    /// Repost an existing post and return the repost's post ID. Call
    /// `get_post` on it if you need the full post details.
    pub async fn repost_post(&self, post_id: &PostId) -> crate::Result<PostId> {
        if !post_id.is_valid() {
            return Err(error::new_validation_error(
                0,
                constants::ERR_EMPTY_POST_ID,
                "",
                "post_id",
            ));
        }

        let token = self.request_token().await?;
        let path = format!("/{}/repost", post_id);
        let resp = self
            .http_client
            .post(&path, None, &token.access_token)
            .await?;

        Ok(created_post(&resp)?.id)
    }

    /// Get the status of a media container.
    pub async fn get_container_status(
        &self,
        container_id: &ContainerId,
    ) -> crate::Result<ContainerStatus> {
        self.container_status(container_id, Retry::Safe).await
    }

    // ---- Private helpers ----

    pub(crate) async fn container_status(
        &self,
        container_id: &ContainerId,
        retry: Retry,
    ) -> crate::Result<ContainerStatus> {
        if !container_id.is_valid() {
            return Err(error::new_validation_error(
                0,
                constants::ERR_EMPTY_CONTAINER_ID,
                "",
                "container_id",
            ));
        }
        let params = Params::from([(
            "fields".to_owned(),
            constants::CONTAINER_STATUS_FIELDS.to_owned(),
        )]);
        self.get_json_retrying(&format!("/{container_id}"), params, retry)
            .await
    }

    /// Create a container from `content` and publish it.
    async fn create_post(&self, content: ContainerContent<'_>) -> crate::Result<Post> {
        let container_id = self.create_container(content).await?;
        self.publish_when_ready(&container_id, Some(content)).await
    }

    /// Send a POST request to an edge of the authenticated user that answers
    /// with an ID: that of a post, or of a container.
    async fn post_for_id(&self, edge: &str, params: Params, retry: Retry) -> crate::Result<Post> {
        let token = self.own_token().await?;
        let opts = RequestOptions {
            method: reqwest::Method::POST,
            path: format!("/{}/{edge}", token.user_id),
            query_params: HashMap::new(),
            body: Some(RequestBody::Form(params)),
            headers: HashMap::new(),
        };
        let resp = self
            .http_client
            .send(&opts, &token.access_token, retry)
            .await?;
        created_post(&resp)
    }

    async fn post_container(&self, params: Params) -> crate::Result<ContainerId> {
        let container = self.post_for_id("threads", params, Retry::Safe).await?;
        Ok(ContainerId(container.id.0))
    }

    /// Publish a container. Doing it again is safe: the API returns the ID of
    /// the existing post.
    pub(crate) async fn post_publish(&self, container_id: &ContainerId) -> crate::Result<Post> {
        let params = Params::from([("creation_id".to_owned(), container_id.to_string())]);
        self.post_for_id("threads_publish", params, Retry::Publish)
            .await
    }

    /// Wait until the container can be published, publish it and return the
    /// post. `content` finds the post if the API reports a failure although it
    /// published.
    async fn publish_when_ready(
        &self,
        container_id: &ContainerId,
        content: Option<ContainerContent<'_>>,
    ) -> crate::Result<Post> {
        let is_live = self
            .wait_for_containers(std::slice::from_ref(container_id))
            .await?;

        let publish_start = chrono::Utc::now();
        match self.post_publish(container_id).await {
            Ok(published) => self.finish_published(container_id, published).await,
            Err(err) => {
                self.recover_publish(container_id, is_live, publish_start, err, content)
                    .await
            }
        }
    }

    /// Return a post that was just published as the configuration asks for.
    pub(crate) async fn finish_published(
        &self,
        container_id: &ContainerId,
        published: Post,
    ) -> crate::Result<Post> {
        if self.config().fetch_published_post {
            self.fetch_published(Some(container_id), published).await
        } else {
            Ok(published)
        }
    }

    async fn fetch_published(
        &self,
        container_id: Option<&ContainerId>,
        published: Post,
    ) -> crate::Result<Post> {
        let share_to_instagram_status = published.share_to_instagram_status;
        match self.get_post(&published.id).await {
            Ok(post) => Ok(Post {
                share_to_instagram_status,
                ..post
            }),
            Err(err) => Err(Error::PostFetch {
                post_id: Some(published.id),
                container_id: container_id.cloned(),
                share_to_instagram_status,
                source: Box::new(err),
            }),
        }
    }

    /// Check the status of the containers until all of them can be published.
    /// Returns whether one of them already is.
    async fn wait_for_containers(&self, container_ids: &[ContainerId]) -> crate::Result<bool> {
        let interval = self.config().container_poll_interval;
        let max_wait = self.config().container_poll_timeout;
        let start = Instant::now();
        let mut pending: Vec<&ContainerId> = container_ids.iter().collect();
        let mut published = false;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let left = max_wait.saturating_sub(start.elapsed());
            let checks = pending.iter().map(|id| async move {
                // A check that takes too long counts as not ready
                let check = tokio::time::timeout(left, self.container_readiness(id));
                check.await.unwrap_or(Ok(Readiness::Pending))
            });
            let results = try_join_all(checks).await?;
            published |= results.contains(&Readiness::Published);
            let mut results = results.into_iter();
            pending.retain(|_| results.next() == Some(Readiness::Pending));

            let Some(&container_id) = pending.first() else {
                return Ok(published);
            };
            if start.elapsed() + interval > max_wait {
                return Err(Error::ContainerTimeout {
                    container_id: container_id.clone(),
                    attempts,
                });
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Whether the container can be published. One that never will is an error.
    async fn container_readiness(&self, container_id: &ContainerId) -> crate::Result<Readiness> {
        let status = self.get_container_status(container_id).await?;
        match status.status.as_str() {
            constants::CONTAINER_STATUS_FINISHED => Ok(Readiness::Ready),
            constants::CONTAINER_STATUS_PUBLISHED => Ok(Readiness::Published),
            constants::CONTAINER_STATUS_ERROR | constants::CONTAINER_STATUS_EXPIRED => {
                Err(Error::Container {
                    container_id: container_id.clone(),
                    status: status.status,
                    message: status.error_message.unwrap_or_default(),
                })
            }
            _ => Ok(Readiness::Pending),
        }
    }
}

/// What the status of a container says about publishing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    Pending,
    Ready,
    /// Its post is live. Publishing it again returns the ID.
    Published,
}

/// Read the response to a request that created something: a post, or a
/// container. All of it but the ID is optional.
fn created_post(resp: &Response) -> crate::Result<Post> {
    match resp.json::<Post>() {
        Ok(created) if !created.id.is_empty() => Ok(created),
        result => Err(error::new_api_error(
            resp.status_code,
            "The response has no ID",
            &result.err().map(|err| err.to_string()).unwrap_or_default(),
            &resp.request_id,
        )),
    }
}

/// Whether `err` is about a success response without a usable ID. Errors made
/// from an error response always have an HTTP status.
pub(crate) fn is_unreadable_success(err: &Error) -> bool {
    matches!(
        err,
        Error::Api {
            http_status_code: 0,
            ..
        }
    )
}

/// The fields that all kinds of posts share.
struct Common<'a> {
    text: Option<&'a str>,
    text_entities: Option<&'a [TextEntity]>,
    topic_tag: Option<&'a str>,
    country_codes: &'a [String],
    location_id: Option<&'a str>,
    reply_control: Option<&'a ReplyControl>,
    reply_to_id: Option<&'a PostId>,
    quoted_post_id: Option<&'a PostId>,
    /// Parameters that are sent as `true` or not at all.
    flags: [(&'static str, bool); 5],
}

macro_rules! common {
    ($content:expr, $text:expr, $spoiler:expr) => {
        Common {
            text: $text,
            text_entities: $content.text_entities.as_deref(),
            topic_tag: $content.topic_tag.as_deref(),
            country_codes: $content
                .allowlisted_country_codes
                .as_deref()
                .unwrap_or_default(),
            location_id: $content.location_id.as_deref(),
            reply_control: $content.reply_control.as_ref(),
            reply_to_id: $content.reply_to_id.as_ref(),
            quoted_post_id: $content.quoted_post_id.as_ref(),
            flags: [
                ("is_spoiler_media", $spoiler),
                ("enable_reply_approvals", $content.enable_reply_approvals),
                ("is_made_with_ai", $content.is_made_with_ai),
                ("crossreshare_to_ig", $content.share_to_instagram),
                // Dark mode alone does not share
                (
                    "crossreshare_to_ig_dark_mode",
                    $content.share_to_instagram && $content.share_to_instagram_dark_mode,
                ),
            ],
        }
    };
}

impl<'a> ContainerContent<'a> {
    fn common(self) -> Common<'a> {
        match self {
            Self::Text(c) => common!(c, Some(c.text.as_str()), false),
            Self::Image(c) => common!(c, c.text.as_deref(), c.is_spoiler_media),
            Self::Video(c) => common!(c, c.text.as_deref(), c.is_spoiler_media),
            Self::Carousel(c) => common!(c, c.text.as_deref(), c.is_spoiler_media),
        }
    }
}

fn validate_content(content: ContainerContent<'_>) -> crate::Result<()> {
    match content {
        ContainerContent::Text(text) => validate_text_content(text)?,
        ContainerContent::Image(image) => {
            validation::validate_media_url(&image.image_url, "image")?;
            validation::validate_alt_text(image.alt_text.as_deref().unwrap_or_default())?;
        }
        ContainerContent::Video(video) => {
            validation::validate_media_url(&video.video_url, "video")?;
            validation::validate_alt_text(video.alt_text.as_deref().unwrap_or_default())?;
        }
        ContainerContent::Carousel(carousel) => {
            validation::validate_carousel_children(carousel.children.len())?;
        }
    }

    let common = content.common();
    let text = common.text.unwrap_or_default();
    validation::validate_text_length(text, "text")?;
    if let Some(entities) = common.text_entities {
        validation::validate_text_entities(entities, text.chars().count())?;
    }
    if let Some(tag) = common.topic_tag {
        validation::validate_topic_tag(tag)?;
    }
    validation::validate_country_codes(common.country_codes)
}

fn validate_text_content(content: &TextPostContent) -> crate::Result<()> {
    if content.text.is_empty() {
        return Err(error::new_validation_error(
            0,
            "Text is required for text posts",
            "",
            "text",
        ));
    }
    let attachment = content.text_attachment.as_ref();
    let link = content
        .link_attachment
        .as_deref()
        .or_else(|| attachment?.link_attachment_url.as_deref());
    validation::validate_link_count(&content.text, link.unwrap_or_default())?;
    if let Some(attachment) = attachment {
        validation::validate_text_attachment(attachment)?;
    }
    if let Some(ref gif) = content.gif_attachment {
        validation::validate_gif_attachment(gif)?;
    }
    if let Some(ref poll) = content.poll_attachment {
        validation::validate_poll_attachment(poll)?;
    }
    Ok(())
}

fn set_json(params: &mut Params, key: &str, value: Option<&(impl Serialize + ?Sized)>) {
    let json = value.and_then(|value| serde_json::to_string(value).ok());
    set(params, key, json);
}

/// The parameters that create a container for `content`.
fn content_params(content: ContainerContent<'_>) -> Params {
    let mut params = Params::new();
    let media_type = match content {
        ContainerContent::Text(text) => {
            set(
                &mut params,
                "link_attachment",
                text.link_attachment.as_ref(),
            );
            set_json(
                &mut params,
                "text_attachment",
                text.text_attachment.as_ref(),
            );
            set_json(&mut params, "gif_attachment", text.gif_attachment.as_ref());
            set_json(
                &mut params,
                "poll_attachment",
                text.poll_attachment.as_ref(),
            );
            set_flag(&mut params, "auto_publish_text", text.auto_publish_text);
            set_flag(&mut params, "is_ghost_post", text.is_ghost_post);
            constants::MEDIA_TYPE_TEXT
        }
        ContainerContent::Image(image) => {
            set(&mut params, "image_url", Some(&image.image_url));
            set(&mut params, "alt_text", image.alt_text.as_ref());
            constants::MEDIA_TYPE_IMAGE
        }
        ContainerContent::Video(video) => {
            set(&mut params, "video_url", Some(&video.video_url));
            set(&mut params, "alt_text", video.alt_text.as_ref());
            constants::MEDIA_TYPE_VIDEO
        }
        ContainerContent::Carousel(carousel) => {
            let children: Vec<&str> = carousel.children.iter().map(|id| id.as_ref()).collect();
            set(&mut params, "children", Some(children.join(",")));
            constants::MEDIA_TYPE_CAROUSEL
        }
    };
    set(&mut params, "media_type", Some(media_type));

    let common = content.common();
    set(&mut params, "text", common.text);
    set_json(&mut params, "text_entities", common.text_entities);
    set(&mut params, "topic_tag", common.topic_tag);
    if !common.country_codes.is_empty() {
        let codes = common.country_codes.join(",").to_uppercase();
        set(&mut params, "allowlisted_country_codes", Some(codes));
    }
    set(&mut params, "location_id", common.location_id);
    set_name(&mut params, "reply_control", common.reply_control);
    set(&mut params, "reply_to_id", common.reply_to_id);
    set(&mut params, "quote_post_id", common.quoted_post_id);
    for (key, on) in common.flags {
        set_flag(&mut params, key, on);
    }
    params
}

fn set_flag(params: &mut Params, key: &str, on: bool) {
    set(params, key, on.then_some("true"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{GifAttachment, GifProvider, PollAttachment, TextAttachment};

    fn params<'a>(content: impl Into<ContainerContent<'a>>) -> Params {
        content_params(content.into())
    }

    fn expect(params: &Params, want: &[(&str, &str)]) {
        let want: Params = want
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        assert_eq!(params, &want);
    }

    #[test]
    fn test_plain_content_sends_only_what_is_set() {
        let text = TextPostContent {
            text: "hi".into(),
            share_to_instagram_dark_mode: true, // Does not share on its own
            ..Default::default()
        };
        expect(&params(&text), &[("media_type", "TEXT"), ("text", "hi")]);

        let image = ImagePostContent {
            image_url: "https://e.com/a.jpg".into(),
            ..Default::default()
        };
        expect(
            &params(&image),
            &[
                ("media_type", "IMAGE"),
                ("image_url", "https://e.com/a.jpg"),
            ],
        );
    }

    #[test]
    fn test_all_text_params() {
        let text = TextPostContent {
            text: "hi".into(),
            link_attachment: Some("https://e.com".into()),
            poll_attachment: Some(PollAttachment {
                option_a: "a".into(),
                option_b: "b".into(),
                option_c: None,
                option_d: None,
            }),
            reply_control: Some(ReplyControl::FollowersOnly),
            reply_to_id: Some("1".into()),
            topic_tag: Some("rust".into()),
            allowlisted_country_codes: Some(vec!["us".into(), "CA".into()]),
            location_id: Some("5".into()),
            auto_publish_text: true,
            quoted_post_id: Some("2".into()),
            text_entities: Some(vec![TextEntity {
                entity_type: "SPOILER".into(),
                offset: 0,
                length: 2,
            }]),
            text_attachment: Some(TextAttachment {
                plaintext: "long".into(),
                link_attachment_url: None,
                text_with_styling_info: None,
            }),
            gif_attachment: Some(GifAttachment {
                gif_id: "g".into(),
                provider: GifProvider::Giphy,
            }),
            is_ghost_post: true,
            enable_reply_approvals: true,
            is_made_with_ai: true,
            share_to_instagram: true,
            share_to_instagram_dark_mode: true,
        };
        expect(
            &params(&text),
            &[
                ("media_type", "TEXT"),
                ("text", "hi"),
                ("link_attachment", "https://e.com"),
                ("poll_attachment", r#"{"option_a":"a","option_b":"b"}"#),
                ("reply_control", "followers_only"),
                ("reply_to_id", "1"),
                ("topic_tag", "rust"),
                ("allowlisted_country_codes", "US,CA"),
                ("location_id", "5"),
                ("auto_publish_text", "true"),
                ("quote_post_id", "2"),
                (
                    "text_entities",
                    r#"[{"entity_type":"SPOILER","offset":0,"length":2}]"#,
                ),
                ("text_attachment", r#"{"plaintext":"long"}"#),
                ("gif_attachment", r#"{"gif_id":"g","provider":"GIPHY"}"#),
                ("is_ghost_post", "true"),
                ("enable_reply_approvals", "true"),
                ("is_made_with_ai", "true"),
                ("crossreshare_to_ig", "true"),
                ("crossreshare_to_ig_dark_mode", "true"),
            ],
        );
    }

    #[test]
    fn test_media_params() {
        let video = VideoPostContent {
            video_url: "https://e.com/a.mp4".into(),
            text: Some("clip".into()),
            alt_text: Some("alt".into()),
            is_spoiler_media: true,
            is_made_with_ai: true,
            ..Default::default()
        };
        expect(
            &params(&video),
            &[
                ("media_type", "VIDEO"),
                ("video_url", "https://e.com/a.mp4"),
                ("text", "clip"),
                ("alt_text", "alt"),
                ("is_spoiler_media", "true"),
                ("is_made_with_ai", "true"),
            ],
        );

        let carousel = CarouselPostContent {
            children: vec!["1".into(), "2".into()],
            share_to_instagram: true,
            ..Default::default()
        };
        expect(
            &params(&carousel),
            &[
                ("media_type", "CAROUSEL"),
                ("children", "1,2"),
                ("crossreshare_to_ig", "true"),
            ],
        );
    }

    #[test]
    fn test_link_of_a_text_attachment_counts() {
        let content = TextPostContent {
            text: "https://a.com https://b.com https://c.com https://d.com https://e.com".into(),
            text_attachment: Some(TextAttachment {
                plaintext: "x".into(),
                link_attachment_url: Some("https://f.com".into()),
                text_with_styling_info: None,
            }),
            ..Default::default()
        };
        assert!(validate_content((&content).into()).is_err());
    }
}
