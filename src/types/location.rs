use serde::{Deserialize, Deserializer, Serialize};

/// A geographic location that can be tagged in posts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Location {
    /// Location ID.
    pub id: String,
    /// Location name.
    #[serde(default)]
    pub name: String,
    /// Street address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// City name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    /// Country name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    /// Geographic latitude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    /// Geographic longitude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    /// Postal code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
}

/// Response from the location search endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationSearchResponse {
    /// List of matching locations.
    pub data: Vec<Location>,
}

/// Read the location of a post, which the API wraps in a `{"data": [...]}` list.
pub(crate) fn tagged_location<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Location>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Tagged {
        List { data: Vec<Location> },
        Plain(Location),
    }
    Ok(match Option::deserialize(deserializer)? {
        Some(Tagged::List { data }) => data.into_iter().next(),
        Some(Tagged::Plain(location)) => Some(location),
        None => None,
    })
}
