//! Generated OpenAPI document for the REST API, derived from the handlers and DTOs so
//! it cannot drift from the code. Served at `/openapi.json` and `/openapi.yaml`, and
//! dumpable via the `openapi` CLI subcommand.

use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use utoipa::OpenApi;

use super::models::CreateBridgeResponse;
use super::routes;
use crate::bridge::registry::BridgeInfo;
use crate::bridge::{
    AeronMedia, BatchSpec, BridgeMode, BridgeSpec, BridgeState, BridgeStatus, CacheKind,
    DeleteWhen, EndpointSpec, FilterSpec, MigrateSpec, TransportSpec,
};

/// The OpenAPI document. `info` (title/version/description) defaults from the crate.
#[derive(OpenApi)]
#[openapi(
    paths(
        routes::create_bridge,
        routes::create_migration,
        routes::list_bridges,
        routes::get_bridge,
        routes::delete_bridge,
        routes::healthz,
        routes::metrics,
    ),
    components(schemas(
        BridgeSpec,
        CacheKind,
        BridgeMode,
        EndpointSpec,
        TransportSpec,
        AeronMedia,
        MigrateSpec,
        DeleteWhen,
        FilterSpec,
        BatchSpec,
        BridgeState,
        BridgeStatus,
        BridgeInfo,
        CreateBridgeResponse,
    )),
    tags(
        (name = "bridges", description = "Create, inspect, and stop cache bridges"),
        (name = "ops", description = "Liveness and metrics"),
    )
)]
pub struct ApiDoc;

/// `GET /openapi.json`
pub async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

/// `GET /openapi.yaml`
pub async fn openapi_yaml() -> impl IntoResponse {
    match ApiDoc::openapi().to_yaml() {
        Ok(yaml) => ([(CONTENT_TYPE, "application/yaml")], yaml).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_builds_with_paths_and_schemas() {
        let doc = ApiDoc::openapi();
        assert!(doc.paths.paths.contains_key("/api/v1/bridges"));
        assert!(doc.paths.paths.contains_key("/api/v1/bridges/{id}"));
        let schemas = &doc.components.as_ref().expect("components").schemas;
        for name in ["BridgeSpec", "TransportSpec", "BridgeInfo"] {
            assert!(schemas.contains_key(name), "missing schema {name}");
        }
        // Serialising to both formats must succeed.
        doc.to_json().expect("json");
        doc.to_yaml().expect("yaml");
    }
}
