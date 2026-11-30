//! Axum handlers. The registry is shared via `State`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;

use super::models::{ApiError, CreateBridgeResponse};
use crate::bridge::registry::{BridgeInfo, BridgeRegistry};
use crate::bridge::{BridgeMode, BridgeSpec};

/// `POST /api/v1/bridges` — create and start a bridge.
pub async fn create_bridge(
    State(reg): State<BridgeRegistry>,
    Json(spec): Json<BridgeSpec>,
) -> (StatusCode, Json<CreateBridgeResponse>) {
    let id = reg.create(spec);
    (StatusCode::CREATED, Json(CreateBridgeResponse { id }))
}

/// `POST /api/v1/migrations` — convenience for a bridge with `mode = migrate`.
pub async fn create_migration(
    State(reg): State<BridgeRegistry>,
    Json(mut spec): Json<BridgeSpec>,
) -> (StatusCode, Json<CreateBridgeResponse>) {
    spec.mode = BridgeMode::Migrate;
    let id = reg.create(spec);
    (StatusCode::CREATED, Json(CreateBridgeResponse { id }))
}

/// `GET /api/v1/bridges` — list all bridges.
pub async fn list_bridges(State(reg): State<BridgeRegistry>) -> Json<Vec<BridgeInfo>> {
    Json(reg.list())
}

/// `GET /api/v1/bridges/{id}` — one bridge's status.
pub async fn get_bridge(
    State(reg): State<BridgeRegistry>,
    Path(id): Path<String>,
) -> Result<Json<BridgeInfo>, ApiError> {
    reg.get(&id)
        .map(Json)
        .ok_or_else(|| ApiError::NotFound(format!("no bridge with id {id}")))
}

/// `DELETE /api/v1/bridges/{id}` — stop and remove a bridge.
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

/// `GET /healthz` — liveness.
pub async fn healthz() -> &'static str {
    "ok"
}

/// `GET /metrics` — minimal per-bridge counters in a text format.
pub async fn metrics(State(reg): State<BridgeRegistry>) -> String {
    let mut out = String::new();
    for b in reg.list() {
        let name = b.spec.name.as_deref().unwrap_or("");
        out.push_str(&format!(
            "bridge id={} name={:?} state={:?} hydrated={} applied={} errors={}\n",
            b.id, name, b.status.state, b.status.hydrated, b.status.applied, b.status.errors
        ));
    }
    out
}
