use crate::api::request::check_success;
use crate::client::Client;
use crate::constants;
use crate::error;
use crate::types::PostId;

impl Client {
    /// Delete a post by ID. Returns the deleted post ID.
    pub async fn delete_post(&self, post_id: &PostId) -> crate::Result<String> {
        if !post_id.is_valid() {
            return Err(error::new_validation_error(
                0,
                constants::ERR_EMPTY_POST_ID,
                "",
                "post_id",
            ));
        }

        let token = self.request_token().await?;
        let path = format!("/{}", post_id);
        let resp = self.http_client.delete(&path, &token.access_token).await?;
        let deleted_id = check_success(&resp, "delete the post")?;
        Ok(deleted_id.unwrap_or_else(|| post_id.to_string()))
    }
}
