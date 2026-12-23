use serde::{Deserialize, Serialize};

/// Display mode of an embedded post or profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OEmbedTheme {
    /// Always light (the API default).
    Light,
    /// Always dark.
    Dark,
    /// Follow the viewer's appearance setting.
    Auto,
}

/// Options for `get_oembed`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OEmbedOptions {
    /// Maximum width in pixels, 320 to 658.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    /// Display mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<OEmbedTheme>,
}

/// Embed code and metadata of a Threads post or profile.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OEmbedResponse {
    /// HTML that displays the post or profile.
    pub html: String,
    /// Name of the provider.
    pub provider_name: String,
    /// URL of the provider.
    pub provider_url: String,
    /// oEmbed resource type.
    #[serde(rename = "type")]
    pub embed_type: String,
    /// oEmbed version.
    pub version: String,
    /// Width in pixels the HTML needs.
    pub width: u32,
}
