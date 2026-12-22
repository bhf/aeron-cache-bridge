//! Bridge domain model: the declarative [`BridgeSpec`] (shared by the REST API and
//! the YAML config), the transport/endpoint descriptors, and the runtime
//! [`BridgeStatus`].

pub mod engine;
pub mod event;
pub mod registry;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A single bridge definition. This is the JSON body accepted by `POST /api/v1/bridges`
/// and the shape of each entry under `bridges:` in the YAML config.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BridgeSpec {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: CacheKind,
    pub source: EndpointSpec,
    pub target: EndpointSpec,
    pub mode: BridgeMode,
    #[serde(default)]
    pub migrate: Option<MigrateSpec>,
    #[serde(default)]
    pub filter: Option<FilterSpec>,
    #[serde(default)]
    pub batch: BatchSpec,
    /// Verify the copy after hydration by comparing the source and target cache content
    /// hashes. Applies to one-shot and migrate modes. On a mismatch the bridge fails;
    /// in migrate mode the source is left intact (the hash check runs before any delete).
    #[serde(default)]
    pub verify: bool,
}

/// Which kind of cache this bridge moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CacheKind {
    #[default]
    Cache,
    Counter,
}

/// How the bridge runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BridgeMode {
    /// Copy the current contents once, then stop.
    OneShot,
    /// Hydrate, then keep the target in sync with the source's live stream.
    Continuous,
    /// Hydrate, then optionally delete the source (see [`MigrateSpec`]).
    Migrate,
}

/// One end of a bridge: a transport plus the cache id on that backend.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointSpec {
    pub transport: TransportSpec,
    pub cache_id: String,
}

/// Transport selection for an endpoint. Serialized with an internal `type` tag:
/// `{ "type": "http", "baseUrl": "...", "wsUrl": "..." }`, etc.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TransportSpec {
    /// HTTP for commands + WebSocket for streaming (`AeronCacheClient`).
    #[serde(rename_all = "camelCase")]
    Http { base_url: String, ws_url: String },
    /// Single bidirectional WebSocket (`AeronBidiClient`).
    #[serde(rename_all = "camelCase")]
    Bidi { ws_url: String },
    /// Aeron SBE gateway (`AeronGatewayClient`), UDP or IPC.
    #[serde(rename_all = "camelCase")]
    Aeron {
        #[serde(default)]
        media: AeronMedia,
        aeron_dir: String,
        #[serde(default)]
        host: Option<String>,
        #[serde(default)]
        request_stream: Option<i32>,
        #[serde(default)]
        response_stream: Option<i32>,
    },
}

/// Aeron media: UDP (default, networked) or IPC (co-located, same media driver).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AeronMedia {
    #[default]
    Udp,
    Ipc,
}

/// Migration behaviour. Only consulted when `mode = migrate`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrateSpec {
    #[serde(default)]
    pub delete_source: bool,
    #[serde(default)]
    pub delete_when: DeleteWhen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeleteWhen {
    #[default]
    OnComplete,
}

/// Optional key filtering (reserved — not yet wired into subscribe/snapshot).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FilterSpec {
    #[serde(default)]
    pub keys: Option<Vec<String>>,
    #[serde(default)]
    pub key_prefix: Option<String>,
}

/// Batching parameters for writes into the target.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchSpec {
    pub max_items: usize,
    pub max_delay_ms: u64,
}

impl Default for BatchSpec {
    fn default() -> Self {
        Self {
            max_items: 500,
            max_delay_ms: 50,
        }
    }
}

/// Lifecycle state of a running bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BridgeState {
    Pending,
    Connecting,
    Hydrating,
    Verifying,
    Streaming,
    Completed,
    Failed,
    Stopped,
}

/// Live, mutable status shared between a bridge's engine thread and the API.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatus {
    pub state: BridgeState,
    pub hydrated: u64,
    pub applied: u64,
    pub errors: u64,
    pub last_error: Option<String>,
    /// Source cache content hash recorded during verification (`verify = true`); `None`
    /// until the verification step runs.
    pub source_hash: Option<i64>,
    /// Target cache content hash recorded during verification; `None` until it runs.
    pub target_hash: Option<i64>,
    /// Whether verification passed (source hash == target hash). `None` until it runs.
    pub verified: Option<bool>,
}

impl Default for BridgeStatus {
    fn default() -> Self {
        Self {
            state: BridgeState::Pending,
            hydrated: 0,
            applied: 0,
            errors: 0,
            last_error: None,
            source_hash: None,
            target_hash: None,
            verified: None,
        }
    }
}
