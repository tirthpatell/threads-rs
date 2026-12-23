use std::collections::HashMap;

use crate::api::request::{Params, set, set_name};
use crate::client::Client;
use crate::constants::{MAX_OEMBED_WIDTH, MIN_OEMBED_WIDTH};
use crate::error;
use crate::types::{OEmbedOptions, OEmbedResponse};

impl Client {
    /// Get the embed HTML and metadata of a public Threads post or profile.
    ///
    /// `url` is a post permalink, a post share link or a profile URL. The
    /// endpoint needs no access token, so none is sent.
    ///
    /// Meta allows the result to be used only to display the post or profile.
    pub async fn get_oembed(
        &self,
        url: &str,
        opts: Option<&OEmbedOptions>,
    ) -> crate::Result<OEmbedResponse> {
        let url = url.trim();
        if url.is_empty() {
            return Err(error::new_validation_error(
                400,
                "URL is required",
                "",
                "url",
            ));
        }

        let mut params: Params = HashMap::from([("url".to_owned(), url.to_owned())]);
        if let Some(opts) = opts {
            if let Some(width) = opts.max_width {
                if !(MIN_OEMBED_WIDTH..=MAX_OEMBED_WIDTH).contains(&width) {
                    return Err(error::new_validation_error(
                        400,
                        &format!(
                            "max_width must be between {MIN_OEMBED_WIDTH} and {MAX_OEMBED_WIDTH} pixels"
                        ),
                        "",
                        "max_width",
                    ));
                }
            }
            set(&mut params, "maxwidth", opts.max_width);
            set_name(&mut params, "theme", opts.theme.as_ref());
        }

        self.http_client.get("/oembed", params, "").await?.json()
    }
}
