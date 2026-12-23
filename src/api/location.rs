use crate::api::request::{Params, set};
use crate::client::Client;
use crate::constants;
use crate::error;
use crate::types::{Location, LocationId, LocationSearchResponse};

impl Client {
    /// Search for locations by query string, coordinates, or both.
    ///
    /// Per the API docs, you can search by `query` alone, `latitude` + `longitude`
    /// alone, or all three together. At least one of `query` or coordinates must
    /// be provided.
    pub async fn search_locations(
        &self,
        query: Option<&str>,
        latitude: Option<f64>,
        longitude: Option<f64>,
    ) -> crate::Result<LocationSearchResponse> {
        let has_query = query.is_some_and(|q| !q.is_empty());
        let has_coords = latitude.is_some() && longitude.is_some();

        if !has_query && !has_coords {
            return Err(error::new_validation_error(
                0,
                "Either a search query or latitude+longitude coordinates are required",
                "",
                "query",
            ));
        }

        let mut params =
            Params::from([("fields".to_owned(), constants::LOCATION_FIELDS.to_owned())]);
        set(&mut params, "q", query.filter(|query| !query.is_empty()));
        set(&mut params, "latitude", latitude);
        set(&mut params, "longitude", longitude);
        self.get_json("/location_search", params).await
    }

    /// Get a location by ID.
    pub async fn get_location(&self, location_id: &LocationId) -> crate::Result<Location> {
        if !location_id.is_valid() {
            return Err(error::new_validation_error(
                0,
                "Location ID is required",
                "",
                "location_id",
            ));
        }

        let params = Params::from([("fields".to_owned(), constants::LOCATION_FIELDS.to_owned())]);
        self.get_json(&format!("/{location_id}"), params).await
    }
}
