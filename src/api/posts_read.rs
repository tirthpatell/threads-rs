use crate::api::request::Params;
use crate::client::Client;
use crate::constants;
use crate::error;
use crate::types::{Post, PostId, PostsOptions, PostsResponse, PublishingLimits, UserId};

impl Client {
    /// Get a single post by ID with extended fields. For posts of other users
    /// these are the [`PUBLIC_POST_FIELDS`](constants::PUBLIC_POST_FIELDS).
    pub async fn get_post(&self, post_id: &PostId) -> crate::Result<Post> {
        let result = self
            .get_post_with_fields(post_id, &[constants::POST_EXTENDED_FIELDS])
            .await;
        match result {
            Err(ref err)
                if error::extract_base_fields(err)
                    .is_some_and(|fields| fields.code == constants::ERR_CODE_PERMISSION) =>
            {
                self.get_post_with_fields(post_id, &[constants::PUBLIC_POST_FIELDS])
                    .await
            }
            result => result,
        }
    }

    /// Get only the given fields of a post, for example `id` and `text`. While
    /// an app is in development mode, the API refuses some of the fields that
    /// `get_post` requests for posts of other users.
    pub async fn get_post_with_fields(
        &self,
        post_id: &PostId,
        fields: &[&str],
    ) -> crate::Result<Post> {
        if !post_id.is_valid() {
            return Err(error::new_validation_error(
                0,
                constants::ERR_EMPTY_POST_ID,
                "",
                "post_id",
            ));
        }

        let fields = if fields.is_empty() {
            constants::POST_EXTENDED_FIELDS.to_owned()
        } else {
            fields.join(",")
        };
        let params = Params::from([("fields".to_owned(), fields)]);
        self.get_json(&format!("/{post_id}"), params).await
    }

    /// Get posts created by a user.
    pub async fn get_user_posts(
        &self,
        user_id: &UserId,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<PostsResponse> {
        self.list_user_edge(user_id, "threads", opts, constants::POST_EXTENDED_FIELDS)
            .await
    }

    /// Get posts where the user is mentioned.
    ///
    /// Supports `since` and `until` for time-range filtering in addition to
    /// cursor-based pagination.
    pub async fn get_user_mentions(
        &self,
        user_id: &UserId,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<PostsResponse> {
        self.list_user_edge(user_id, "mentions", opts, constants::PUBLIC_POST_FIELDS)
            .await
    }

    /// Get ghost posts for a user.
    ///
    /// Supports `since` and `until` for time-range filtering in addition to
    /// cursor-based pagination.
    pub async fn get_user_ghost_posts(
        &self,
        user_id: &UserId,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<PostsResponse> {
        self.list_user_edge(user_id, "ghost_posts", opts, constants::GHOST_POST_FIELDS)
            .await
    }

    /// Get one page of posts from an edge of a user.
    pub(crate) async fn list_user_edge<T: serde::de::DeserializeOwned>(
        &self,
        user_id: &UserId,
        edge: &str,
        opts: Option<&PostsOptions>,
        default_fields: &str,
    ) -> crate::Result<T> {
        if !user_id.is_valid() {
            return Err(error::new_validation_error(
                0,
                constants::ERR_EMPTY_USER_ID,
                "",
                "user_id",
            ));
        }
        let path = format!("/{user_id}/{edge}");
        self.list_posts(&path, Params::new(), opts, default_fields)
            .await
    }

    /// Get the publishing rate limits for the authenticated user.
    pub async fn get_publishing_limits(&self) -> crate::Result<PublishingLimits> {
        // API wraps publishing limits in {"data": [PublishingLimits]}
        #[derive(serde::Deserialize)]
        struct Wrapper {
            data: Vec<PublishingLimits>,
        }

        let user_id = self.own_token().await?.user_id;
        let params = Params::from([(
            "fields".to_owned(),
            constants::PUBLISHING_LIMIT_FIELDS.to_owned(),
        )]);
        let path = format!("/{user_id}/threads_publishing_limit");
        let wrapper: Wrapper = self.get_json(&path, params).await?;
        wrapper
            .data
            .into_iter()
            .next()
            .ok_or_else(|| error::new_api_error(0, "No publishing limits data returned", "", ""))
    }
}
