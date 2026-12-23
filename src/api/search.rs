use crate::api::request::{Params, clean_username, fields_or, set, set_name, set_paging};
use crate::client::Client;
use crate::constants;
use crate::error;
use crate::types::search::SearchOptions;
use crate::types::{PostsResponse, SearchMode};
use crate::validation;

impl Client {
    /// Search for posts by keyword.
    pub async fn keyword_search(
        &self,
        query: &str,
        opts: Option<&SearchOptions>,
    ) -> crate::Result<PostsResponse> {
        if query.is_empty() {
            return Err(error::new_validation_error(
                0,
                constants::ERR_EMPTY_SEARCH_QUERY,
                "",
                "query",
            ));
        }

        let fields = opts.and_then(|opts| opts.fields.as_deref());
        let mut params = Params::from([
            ("q".to_owned(), query.to_owned()),
            (
                "fields".to_owned(),
                fields_or(fields, constants::PUBLIC_POST_FIELDS),
            ),
        ]);
        if let Some(opts) = opts {
            validation::validate_search_options(opts)?;
            set_name(&mut params, "search_type", opts.search_type.as_ref());
            set_name(&mut params, "search_mode", opts.search_mode.as_ref());
            set(
                &mut params,
                "media_type",
                opts.media_type
                    .as_ref()
                    .map(|media_type| media_type.to_uppercase()),
            );
            if let Some(ref author) = opts.author_username {
                let author = clean_username(author, "author_username")?;
                set(&mut params, "author_username", Some(author));
            }
            set_paging(
                &mut params,
                opts.limit,
                opts.before.as_deref(),
                opts.after.as_deref(),
            );
            set(&mut params, "since", opts.since);
            set(&mut params, "until", opts.until);
        }
        self.get_json("/keyword_search", params).await
    }

    /// Search for posts by hashtag.
    ///
    /// Convenience wrapper around `keyword_search` with `search_mode` set to `TAG`.
    pub async fn hashtag_search(
        &self,
        tag: &str,
        opts: Option<&SearchOptions>,
    ) -> crate::Result<PostsResponse> {
        let mut tag_opts = opts.cloned().unwrap_or_default();
        tag_opts.search_mode = Some(SearchMode::Tag);
        self.keyword_search(tag, Some(&tag_opts)).await
    }
}
