//! Helpers shared by the endpoint implementations.

use std::collections::HashMap;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::client::{Client, TokenInfo};
use crate::constants;
use crate::error;
use crate::http::{RequestBody, RequestOptions, Response, Retry};
use crate::types::{PostsOptions, UserId};
use crate::validation;

/// Query or form parameters of a request.
pub(crate) type Params = HashMap<String, String>;

/// Add `key` if there is a value.
pub(crate) fn set(params: &mut Params, key: &str, value: Option<impl ToString>) {
    if let Some(value) = value {
        params.insert(key.to_owned(), value.to_string());
    }
}

/// Add `key` with the name `value` has in the API.
pub(crate) fn set_name(params: &mut Params, key: &str, value: Option<&impl Serialize>) {
    let name = value.and_then(|value| serde_json::to_value(value).ok());
    if let Some(serde_json::Value::String(name)) = name {
        params.insert(key.to_owned(), name);
    }
}

pub(crate) fn set_paging(
    params: &mut Params,
    limit: Option<usize>,
    before: Option<&str>,
    after: Option<&str>,
) {
    set(params, "limit", limit);
    set(params, "before", before);
    set(params, "after", after);
}

/// The comma-separated `fields` to request, or `defaults` if there are none.
pub(crate) fn fields_or(fields: Option<&[String]>, defaults: &str) -> String {
    match fields {
        Some(fields) if !fields.is_empty() => fields.join(","),
        _ => defaults.to_owned(),
    }
}

/// Remove surrounding space and a leading `@`, and refuse an empty username.
pub(crate) fn clean_username<'a>(username: &'a str, field: &str) -> crate::Result<&'a str> {
    let username = username.trim();
    let username = username.strip_prefix('@').unwrap_or(username);
    if username.is_empty() {
        return Err(error::new_validation_error(
            0,
            "Username is required",
            "",
            field,
        ));
    }
    Ok(username)
}

/// Read a `{"success": bool}` response and return the `deleted_id` in it, if
/// any. A 200 response that cannot be read counts as success.
pub(crate) fn check_success(resp: &Response, action: &str) -> crate::Result<Option<String>> {
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap_or_default();
    if body["success"] == false {
        return Err(error::new_api_error(
            resp.status_code,
            &format!("API could not {action}"),
            "The response has success=false",
            &resp.request_id,
        ));
    }
    Ok(body["deleted_id"].as_str().map(str::to_owned))
}

impl Client {
    /// The token for a request to an edge of the authenticated user.
    pub(crate) async fn own_token(&self) -> crate::Result<TokenInfo> {
        let token = self.request_token().await?;
        if !UserId::from(token.user_id.as_str()).is_valid() {
            return Err(error::new_authentication_error(
                401,
                constants::ERR_EMPTY_USER_ID,
                "The token has no valid user ID",
            ));
        }
        Ok(token)
    }

    /// Send a GET request with the user's token and decode the response.
    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        params: Params,
    ) -> crate::Result<T> {
        self.get_json_retrying(path, params, Retry::Safe).await
    }

    pub(crate) async fn get_json_retrying<T: DeserializeOwned>(
        &self,
        path: &str,
        query_params: Params,
        retry: Retry,
    ) -> crate::Result<T> {
        let token = self.request_token().await?;
        let opts = RequestOptions {
            method: reqwest::Method::GET,
            path: path.to_owned(),
            query_params,
            body: None,
            headers: HashMap::new(),
        };
        let resp = self.http_client.send(&opts, &token.access_token, retry);
        resp.await?.json()
    }

    /// Get one page of posts. `params` holds what the endpoint needs besides
    /// `opts`.
    pub(crate) async fn list_posts<T: DeserializeOwned>(
        &self,
        path: &str,
        mut params: Params,
        opts: Option<&PostsOptions>,
        default_fields: &str,
    ) -> crate::Result<T> {
        let fields = opts.and_then(|opts| opts.fields.as_deref());
        params.insert("fields".into(), fields_or(fields, default_fields));
        if let Some(opts) = opts {
            validation::validate_posts_options(opts)?;
            set_paging(
                &mut params,
                opts.limit,
                opts.before.as_deref(),
                opts.after.as_deref(),
            );
            set(&mut params, "since", opts.since);
            set(&mut params, "until", opts.until);
        }
        self.get_json(path, params).await
    }

    /// Send a POST request whose response only reports success. `action`
    /// describes it in errors.
    pub(crate) async fn post_action(
        &self,
        path: &str,
        params: Params,
        action: &str,
    ) -> crate::Result<()> {
        let token = self.request_token().await?;
        let body = RequestBody::Form(params);
        let resp = self
            .http_client
            .post(path, Some(body), &token.access_token)
            .await?;
        check_success(&resp, action).map(|_| ())
    }
}
