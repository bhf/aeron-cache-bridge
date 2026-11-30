//! REST API: router construction over a shared [`BridgeRegistry`].

pub mod models;
pub mod openapi;
pub mod routes;

use axum::routing::{get, post};
use axum::Router;

use crate::bridge::registry::BridgeRegistry;

/// Build the axum router with all routes and the registry as shared state.
pub fn router(registry: BridgeRegistry) -> Router {
    Router::new()
        .route(
            "/api/v1/bridges",
            post(routes::create_bridge).get(routes::list_bridges),
        )
        .route(
            "/api/v1/bridges/:id",
            get(routes::get_bridge).delete(routes::delete_bridge),
        )
        .route("/api/v1/migrations", post(routes::create_migration))
        .route("/healthz", get(routes::healthz))
        .route("/metrics", get(routes::metrics))
        .route("/openapi.json", get(openapi::openapi_json))
        .route("/openapi.yaml", get(openapi::openapi_yaml))
        .with_state(registry)
}
