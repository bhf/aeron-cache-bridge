//! In-memory registry of running bridges. One process owns many bridges; each runs on
//! its own OS thread. State is ephemeral — nothing survives a restart (by design).

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::engine::{self, BridgeCtx};
use super::{BridgeSpec, BridgeStatus};

struct BridgeHandle {
    spec: BridgeSpec,
    ctx: BridgeCtx,
    join: Option<JoinHandle<()>>,
}

/// A point-in-time view of a bridge, returned by the API.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BridgeInfo {
    pub id: String,
    pub spec: BridgeSpec,
    pub status: BridgeStatus,
}

/// Thread-safe collection of bridges, cloneable (shares the inner map).
#[derive(Clone, Default)]
pub struct BridgeRegistry {
    inner: Arc<Mutex<HashMap<String, BridgeHandle>>>,
}

impl BridgeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create and start a bridge. Returns its id immediately; connection and hydration
    /// happen on the bridge's worker thread, so failures surface via [`BridgeInfo::status`].
    pub fn create(&self, spec: BridgeSpec) -> String {
        let id = Uuid::new_v4().to_string();
        let ctx = BridgeCtx::new();
        let thread_spec = spec.clone();
        let thread_ctx = ctx.clone();
        let join = std::thread::Builder::new()
            .name(format!("bridge-{id}"))
            .spawn(move || engine::run_bridge(thread_spec, thread_ctx))
            .expect("failed to spawn bridge thread");

        self.inner.lock().unwrap().insert(
            id.clone(),
            BridgeHandle {
                spec,
                ctx,
                join: Some(join),
            },
        );
        id
    }

    pub fn list(&self) -> Vec<BridgeInfo> {
        let map = self.inner.lock().unwrap();
        map.iter().map(|(id, h)| info_from(id, h)).collect()
    }

    pub fn get(&self, id: &str) -> Option<BridgeInfo> {
        let map = self.inner.lock().unwrap();
        map.get(id).map(|h| info_from(id, h))
    }

    /// Stop a bridge and remove it. Returns `false` if no such bridge exists.
    pub fn remove(&self, id: &str) -> bool {
        let handle = self.inner.lock().unwrap().remove(id);
        match handle {
            Some(mut h) => {
                h.ctx.stop.store(true, Ordering::Release);
                if let Some(join) = h.join.take() {
                    let _ = join.join();
                }
                true
            }
            None => false,
        }
    }

    /// Stop every bridge (used on shutdown).
    pub fn shutdown(&self) {
        let ids: Vec<String> = self.inner.lock().unwrap().keys().cloned().collect();
        for id in ids {
            self.remove(&id);
        }
    }
}

fn info_from(id: &str, h: &BridgeHandle) -> BridgeInfo {
    BridgeInfo {
        id: id.to_string(),
        spec: h.spec.clone(),
        status: h.ctx.status.lock().unwrap().clone(),
    }
}
