//! Axum handlers. The registry is shared via `State`. `#[utoipa::path]` annotations
//! feed the generated OpenAPI document (see [`super::openapi`]).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;

use super::models::{ApiError, CreateBridgeResponse};
use crate::bridge::registry::{BridgeInfo, BridgeRegistry};
use crate::bridge::{BridgeMode, BridgeSpec};

/// Create and start a bridge.
#[utoipa::path(
    post,
    path = "/api/v1/bridges",
    tag = "bridges",
    request_body = BridgeSpec,
    responses((status = 201, description = "Bridge created and starting", body = CreateBridgeResponse))
)]
pub async fn create_bridge(
    State(reg): State<BridgeRegistry>,
    Json(spec): Json<BridgeSpec>,
) -> (StatusCode, Json<CreateBridgeResponse>) {
    let id = reg.create(spec);
    (StatusCode::CREATED, Json(CreateBridgeResponse { id }))
}

/// Create a migration (a bridge with `mode = migrate`).
#[utoipa::path(
    post,
    path = "/api/v1/migrations",
    tag = "bridges",
    request_body = BridgeSpec,
    responses((status = 201, description = "Migration created and starting", body = CreateBridgeResponse))
)]
pub async fn create_migration(
    State(reg): State<BridgeRegistry>,
    Json(mut spec): Json<BridgeSpec>,
) -> (StatusCode, Json<CreateBridgeResponse>) {
    spec.mode = BridgeMode::Migrate;
    let id = reg.create(spec);
    (StatusCode::CREATED, Json(CreateBridgeResponse { id }))
}

/// List all bridges with their current status.
#[utoipa::path(
    get,
    path = "/api/v1/bridges",
    tag = "bridges",
    responses((status = 200, description = "All bridges", body = [BridgeInfo]))
)]
pub async fn list_bridges(State(reg): State<BridgeRegistry>) -> Json<Vec<BridgeInfo>> {
    Json(reg.list())
}

/// Get one bridge's status.
#[utoipa::path(
    get,
    path = "/api/v1/bridges/{id}",
    tag = "bridges",
    params(("id" = String, Path, description = "Bridge id")),
    responses(
        (status = 200, description = "The bridge", body = BridgeInfo),
        (status = 404, description = "No such bridge")
    )
)]
pub async fn get_bridge(
    State(reg): State<BridgeRegistry>,
    Path(id): Path<String>,
) -> Result<Json<BridgeInfo>, ApiError> {
    reg.get(&id)
        .map(Json)
        .ok_or_else(|| ApiError::NotFound(format!("no bridge with id {id}")))
}

/// Stop and remove a bridge.
#[utoipa::path(
    delete,
    path = "/api/v1/bridges/{id}",
    tag = "bridges",
    params(("id" = String, Path, description = "Bridge id")),
    responses(
        (status = 204, description = "Bridge stopped and removed"),
        (status = 404, description = "No such bridge")
    )
)]
pub async fn delete_bridge(
    State(reg): State<BridgeRegistry>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if reg.remove(&id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound(format!("no bridge with id {id}")))
    }
}

/// Liveness probe.
#[utoipa::path(get, path = "/healthz", tag = "ops", responses((status = 200, description = "Service is live", body = String)))]
pub async fn healthz() -> &'static str {
    "ok"
}

/// Per-bridge metrics in a simple text format.
#[utoipa::path(get, path = "/metrics", tag = "ops", responses((status = 200, description = "Per-bridge counters", body = String)))]
pub async fn metrics(State(reg): State<BridgeRegistry>) -> String {
    let mut out = String::new();
    for b in reg.list() {
        let name = b.spec.name.as_deref().unwrap_or("");
        let verified = b
            .status
            .verified
            .map(|v| v.to_string())
            .unwrap_or_else(|| "na".to_string());
        out.push_str(&format!(
            "bridge id={} name={:?} state={:?} hydrated={} applied={} errors={} verified={}\n",
            b.id,
            name,
            b.status.state,
            b.status.hydrated,
            b.status.applied,
            b.status.errors,
            verified
        ));
    }
    out
}
