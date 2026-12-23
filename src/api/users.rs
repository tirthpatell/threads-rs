use crate::api::request::{Params, clean_username};
use crate::client::Client;
use crate::constants;
use crate::error;
use crate::types::{
    PostsOptions, PostsResponse, PublicUser, RecentSearch, RepliesResponse, User, UserId,
};

impl Client {
    /// Get a user profile by ID.
    pub async fn get_user(&self, user_id: &UserId) -> crate::Result<User> {
        self.get_user_with_fields(user_id, &[]).await
    }

    /// Get the authenticated user's profile.
    pub async fn get_me(&self) -> crate::Result<User> {
        let user_id = UserId::from(self.own_token().await?.user_id);
        self.get_user(&user_id).await
    }

    /// Look up a public user profile by username, with or without the `@`.
    pub async fn lookup_public_profile(&self, username: &str) -> crate::Result<PublicUser> {
        let params = Params::from([
            (
                "username".to_owned(),
                clean_username(username, "username")?.to_owned(),
            ),
            (
                "fields".to_owned(),
                constants::PUBLIC_USER_FIELDS.to_owned(),
            ),
        ]);
        self.get_json("/profile_lookup", params).await
    }

    /// Get a user profile with custom field selection.
    pub async fn get_user_with_fields(
        &self,
        user_id: &UserId,
        fields: &[&str],
    ) -> crate::Result<User> {
        if !user_id.is_valid() {
            return Err(error::new_validation_error(
                0,
                constants::ERR_EMPTY_USER_ID,
                "",
                "user_id",
            ));
        }

        let fields = if fields.is_empty() {
            constants::USER_PROFILE_FIELDS.to_owned()
        } else {
            fields.join(",")
        };
        let params = Params::from([("fields".to_owned(), fields)]);
        self.get_json(&format!("/{user_id}"), params).await
    }

    /// Get posts from a public user profile by username, with or without the
    /// `@`.
    pub async fn get_public_profile_posts(
        &self,
        username: &str,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<PostsResponse> {
        let username = clean_username(username, "username")?;
        let params = Params::from([("username".to_owned(), username.to_owned())]);
        self.list_posts(
            "/profile_posts",
            params,
            opts,
            constants::PUBLIC_POST_FIELDS,
        )
        .await
    }

    /// Get replies posted by a user.
    pub async fn get_user_replies(
        &self,
        user_id: &UserId,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<RepliesResponse> {
        self.list_user_edge(user_id, "replies", opts, constants::REPLY_FIELDS)
            .await
    }

    // ---- Convenience methods using `me` ----

    /// Get the authenticated user's posts.
    pub async fn get_my_posts(&self, opts: Option<&PostsOptions>) -> crate::Result<PostsResponse> {
        let user_id = UserId::from(self.own_token().await?.user_id);
        self.get_user_posts(&user_id, opts).await
    }

    /// Get the authenticated user's replies.
    pub async fn get_my_replies(
        &self,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<RepliesResponse> {
        let user_id = UserId::from(self.own_token().await?.user_id);
        self.get_user_replies(&user_id, opts).await
    }

    /// Get posts where the authenticated user is mentioned.
    pub async fn get_my_mentions(
        &self,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<PostsResponse> {
        let user_id = UserId::from(self.own_token().await?.user_id);
        self.get_user_mentions(&user_id, opts).await
    }

    /// Get the authenticated user's ghost posts.
    pub async fn get_my_ghost_posts(
        &self,
        opts: Option<&PostsOptions>,
    ) -> crate::Result<PostsResponse> {
        let user_id = UserId::from(self.own_token().await?.user_id);
        self.get_user_ghost_posts(&user_id, opts).await
    }

    /// Get the authenticated user's recently searched keywords.
    pub async fn get_recently_searched_keywords(&self) -> crate::Result<Vec<RecentSearch>> {
        let user_id = UserId::from(self.own_token().await?.user_id);
        let user = self
            .get_user_with_fields(&user_id, &["recently_searched_keywords"])
            .await?;
        Ok(user.recently_searched_keywords.unwrap_or_default())
    }
}
