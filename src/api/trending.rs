use crate::api::request::{Params, fields_or, set_name, set_paging};
use crate::client::Client;
use crate::constants;
use crate::error;
use crate::types::{PostsResponse, TrendId, TrendingPostsOptions, TrendingTopicsResponse};
use crate::validation;

impl Client {
    /// Get the topics trending on Threads in a country.
    ///
    /// `country_code` has two letters, such as `US`; Meta's documentation lists
    /// the countries with trending topics. The request uses the app access
    /// token, so no user needs to be signed in.
    pub async fn get_trending_topics(
        &self,
        country_code: &str,
    ) -> crate::Result<TrendingTopicsResponse> {
        let country_code = country_code.trim().to_uppercase();
        if country_code.len() != 2 || !country_code.bytes().all(|c| c.is_ascii_uppercase()) {
            return Err(error::new_validation_error(
                400,
                "Country code must be two letters, for example US",
                "",
                "country_code",
            ));
        }

        let params = Params::from([("country_code".to_owned(), country_code)]);
        self.get_with_app_token("/trending_topics", params).await
    }

    /// Get the top or recent posts of a trending topic.
    ///
    /// `trend_id` comes from [`get_trending_topics`](Self::get_trending_topics).
    /// The app needs advanced access to the Threads Trending Topics feature.
    /// The request uses the app access token.
    pub async fn get_trending_topic_posts(
        &self,
        trend_id: &TrendId,
        opts: Option<&TrendingPostsOptions>,
    ) -> crate::Result<PostsResponse> {
        if !trend_id.is_valid() {
            return Err(error::new_validation_error(
                400,
                constants::ERR_EMPTY_TREND_ID,
                "",
                "trend_id",
            ));
        }

        let fields = opts.and_then(|opts| opts.fields.as_deref());
        let mut params = Params::from([(
            "fields".to_owned(),
            fields_or(fields, constants::TRENDING_POST_FIELDS),
        )]);
        if let Some(opts) = opts {
            validation::validate_limit(opts.limit)?;
            validation::validate_cursors(opts.before.as_deref(), opts.after.as_deref())?;
            set_name(&mut params, "trending_post_type", opts.post_type.as_ref());
            set_paging(
                &mut params,
                opts.limit,
                opts.before.as_deref(),
                opts.after.as_deref(),
            );
        }
        self.get_with_app_token(&format!("/{trend_id}/posts"), params)
            .await
    }

    /// Send a GET request with the app access token. It goes in the
    /// `Authorization` header, so the app secret stays out of the URL.
    async fn get_with_app_token<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        params: Params,
    ) -> crate::Result<T> {
        let token = self.get_app_access_token_shorthand();
        self.http_client.get(path, params, &token).await?.json()
    }
}
