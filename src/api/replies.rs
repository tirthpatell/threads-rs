use crate::api::request::{Params, fields_or, set, set_name, set_paging};
use crate::client::Client;
use crate::constants;
use crate::error;
use crate::types::{
    ImagePostContent, PendingRepliesOptions, Post, PostId, RepliesOptions, RepliesResponse,
    TextPostContent, VideoPostContent,
};
use crate::validation;

fn check_id(id: &PostId, field: &str) -> crate::Result<()> {
    if id.is_valid() {
        return Ok(());
    }
    Err(error::new_validation_error(
        0,
        constants::ERR_EMPTY_POST_ID,
        "",
        field,
    ))
}

fn replies_params(opts: Option<&RepliesOptions>) -> crate::Result<Params> {
    let fields = opts.and_then(|opts| opts.fields.as_deref());
    let mut params = Params::from([(
        "fields".to_owned(),
        fields_or(fields, constants::REPLY_FIELDS),
    )]);
    if let Some(opts) = opts {
        validation::validate_replies_options(opts)?;
        set_paging(
            &mut params,
            opts.limit,
            opts.before.as_deref(),
            opts.after.as_deref(),
        );
        set(&mut params, "reverse", opts.reverse);
    }
    Ok(params)
}

impl Client {
    /// Get replies to a post.
    pub async fn get_replies(
        &self,
        post_id: &PostId,
        opts: Option<&RepliesOptions>,
    ) -> crate::Result<RepliesResponse> {
        check_id(post_id, "post_id")?;
        self.get_json(&format!("/{post_id}/replies"), replies_params(opts)?)
            .await
    }

    /// Get the full conversation thread for a post.
    pub async fn get_conversation(
        &self,
        post_id: &PostId,
        opts: Option<&RepliesOptions>,
    ) -> crate::Result<RepliesResponse> {
        check_id(post_id, "post_id")?;
        self.get_json(&format!("/{post_id}/conversation"), replies_params(opts)?)
            .await
    }

    /// Get pending replies awaiting moderation.
    pub async fn get_pending_replies(
        &self,
        post_id: &PostId,
        opts: Option<&PendingRepliesOptions>,
    ) -> crate::Result<RepliesResponse> {
        check_id(post_id, "post_id")?;
        let fields = opts.and_then(|opts| opts.fields.as_deref());
        let mut params = Params::from([(
            "fields".to_owned(),
            fields_or(fields, constants::PENDING_REPLY_FIELDS),
        )]);
        if let Some(opts) = opts {
            validation::validate_pending_replies_options(opts)?;
            set_paging(
                &mut params,
                opts.limit,
                opts.before.as_deref(),
                opts.after.as_deref(),
            );
            set(&mut params, "reverse", opts.reverse);
            set_name(
                &mut params,
                "approval_status",
                opts.approval_status.as_ref(),
            );
        }
        self.get_json(&format!("/{post_id}/pending_replies"), params)
            .await
    }

    /// Approve a pending reply.
    pub async fn approve_pending_reply(&self, reply_id: &PostId) -> crate::Result<()> {
        self.manage_reply(reply_id, "manage_pending_reply", "approve", true)
            .await
    }

    /// Ignore a pending reply.
    pub async fn ignore_pending_reply(&self, reply_id: &PostId) -> crate::Result<()> {
        self.manage_reply(reply_id, "manage_pending_reply", "approve", false)
            .await
    }

    /// Hide a reply.
    pub async fn hide_reply(&self, reply_id: &PostId) -> crate::Result<()> {
        self.manage_reply(reply_id, "manage_reply", "hide", true)
            .await
    }

    /// Unhide a reply.
    pub async fn unhide_reply(&self, reply_id: &PostId) -> crate::Result<()> {
        self.manage_reply(reply_id, "manage_reply", "hide", false)
            .await
    }

    /// Set `param` to `value` on an edge of a reply.
    async fn manage_reply(
        &self,
        reply_id: &PostId,
        edge: &str,
        param: &str,
        value: bool,
    ) -> crate::Result<()> {
        check_id(reply_id, "reply_id")?;
        let params = Params::from([(param.to_owned(), value.to_string())]);
        let action = format!("set {param}={value} on the reply");
        self.post_action(&format!("/{reply_id}/{edge}"), params, &action)
            .await
    }

    /// Reply to a post with text.
    ///
    /// Convenience wrapper: builds a `TextPostContent` with `reply_to_id` set
    /// and delegates to `create_text_post`.
    pub async fn reply_to_post(&self, post_id: &PostId, text: &str) -> crate::Result<Post> {
        check_id(post_id, "post_id")?;
        let content = TextPostContent {
            text: text.to_owned(),
            reply_to_id: Some(post_id.clone()),
            ..Default::default()
        };
        self.create_text_post(&content).await
    }

    /// Create a text reply.
    ///
    /// Validates that `reply_to_id` is set, then delegates to `create_text_post`.
    pub async fn create_reply(&self, content: &TextPostContent) -> crate::Result<Post> {
        if content.reply_to_id.is_none() {
            return Err(error::new_validation_error(
                0,
                "reply_to_id is required for create_reply",
                "",
                "reply_to_id",
            ));
        }

        self.create_text_post(content).await
    }

    /// Create an image reply.
    ///
    /// Validates that `reply_to_id` is set, then delegates to `create_image_post`.
    pub async fn create_image_reply(&self, content: &ImagePostContent) -> crate::Result<Post> {
        if content.reply_to_id.is_none() {
            return Err(error::new_validation_error(
                0,
                "reply_to_id is required for create_image_reply",
                "",
                "reply_to_id",
            ));
        }

        self.create_image_post(content).await
    }

    /// Create a video reply.
    ///
    /// Validates that `reply_to_id` is set, then delegates to `create_video_post`.
    pub async fn create_video_reply(&self, content: &VideoPostContent) -> crate::Result<Post> {
        if content.reply_to_id.is_none() {
            return Err(error::new_validation_error(
                0,
                "reply_to_id is required for create_video_reply",
                "",
                "reply_to_id",
            ));
        }

        self.create_video_post(content).await
    }
}
