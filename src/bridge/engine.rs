//! The per-bridge engine: connect endpoints, hydrate, and (for continuous bridges)
//! apply the source's live stream to the target. Runs synchronously on a dedicated
//! OS thread owned by the [`crate::bridge::registry::BridgeRegistry`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;

use super::event::{CacheEvent, CounterEvent};
use super::{BridgeMode, BridgeSpec, BridgeState, BridgeStatus, CacheKind};
use crate::endpoint::{
    build_endpoint, BridgeEndpoint, CacheEventHandler, CounterEventHandler, Subscription,
};

/// Shared control/observation context for one running bridge.
#[derive(Clone)]
pub struct BridgeCtx {
    pub stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<BridgeStatus>>,
}

impl BridgeCtx {
    pub fn new() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new(BridgeStatus::default())),
        }
    }

    fn set_state(&self, state: BridgeState) {
        self.status.lock().unwrap().state = state;
    }

    fn fail(&self, err: &anyhow::Error) {
        let mut s = self.status.lock().unwrap();
        s.state = BridgeState::Failed;
        s.last_error = Some(err.to_string());
    }

    /// Record the hashes compared during verification and whether they agreed.
    fn record_verification(&self, source_hash: i64, target_hash: i64) {
        let mut s = self.status.lock().unwrap();
        s.source_hash = Some(source_hash);
        s.target_hash = Some(target_hash);
        s.verified = Some(source_hash == target_hash);
    }
}

impl Default for BridgeCtx {
    fn default() -> Self {
        Self::new()
    }
}

/// Entry point for a bridge's thread. Blocks until the work completes (one-shot /
/// migrate) or the stop flag is set (continuous). Terminal state is recorded in
/// `ctx.status`.
pub fn run_bridge(spec: BridgeSpec, ctx: BridgeCtx) {
    ctx.set_state(BridgeState::Connecting);
    let result = (|| -> Result<()> {
        let source = build_endpoint(&spec.source.transport)?;
        let target = build_endpoint(&spec.target.transport)?;
        tracing::info!(
            name = spec.name.as_deref().unwrap_or("<unnamed>"),
            source = source.transport_label(),
            target = target.transport_label(),
            "bridge endpoints connected"
        );
        match spec.kind {
            CacheKind::Cache => run_cache(&spec, source, target, &ctx),
            CacheKind::Counter => run_counter(&spec, source, target, &ctx),
        }
    })();

    if let Err(e) = result {
        tracing::error!(error = %e, "bridge failed");
        ctx.fail(&e);
    }
}

fn run_cache(
    spec: &BridgeSpec,
    source: Arc<dyn BridgeEndpoint>,
    target: Arc<dyn BridgeEndpoint>,
    ctx: &BridgeCtx,
) -> Result<()> {
    let src_id = &spec.source.cache_id;
    let tgt_id = &spec.target.cache_id;
    target.create_cache(tgt_id)?;

    match spec.mode {
        BridgeMode::OneShot => {
            hydrate_cache(spec, &*source, &*target, ctx)?;
            if spec.verify {
                verify_cache(spec, &*source, &*target, ctx)?;
            }
            ctx.set_state(BridgeState::Completed);
        }
        BridgeMode::Migrate => {
            hydrate_cache(spec, &*source, &*target, ctx)?;
            // Verify before deleting the source: a mismatch fails the bridge here, so a
            // bad copy never costs the source data.
            if spec.verify {
                verify_cache(spec, &*source, &*target, ctx)?;
            }
            if spec
                .migrate
                .as_ref()
                .map(|m| m.delete_source)
                .unwrap_or(false)
            {
                tracing::info!(cache = src_id, "migration: deleting source cache");
                source.delete_cache(src_id)?;
            }
            ctx.set_state(BridgeState::Completed);
        }
        BridgeMode::Continuous => {
            let handler = cache_apply_handler(target.clone(), tgt_id.clone(), ctx.clone());
            // hydrate = true: the server replays the current contents as ADD_ITEM
            // events, then streams live changes — both flow through `handler`.
            let sub = source.subscribe_cache(src_id, true, handler)?;
            ctx.set_state(BridgeState::Streaming);
            park_until_stop(&ctx.stop, sub);
            ctx.set_state(BridgeState::Stopped);
        }
    }
    Ok(())
}

fn run_counter(
    spec: &BridgeSpec,
    source: Arc<dyn BridgeEndpoint>,
    target: Arc<dyn BridgeEndpoint>,
    ctx: &BridgeCtx,
) -> Result<()> {
    let src_id = &spec.source.cache_id;
    let tgt_id = &spec.target.cache_id;
    target.create_counter_cache(tgt_id)?;

    match spec.mode {
        BridgeMode::OneShot => {
            hydrate_counters(spec, &*source, &*target, ctx)?;
            if spec.verify {
                verify_counters(spec, &*source, &*target, ctx)?;
            }
            ctx.set_state(BridgeState::Completed);
        }
        BridgeMode::Migrate => {
            hydrate_counters(spec, &*source, &*target, ctx)?;
            // Verify before deleting the source (see `run_cache`).
            if spec.verify {
                verify_counters(spec, &*source, &*target, ctx)?;
            }
            if spec
                .migrate
                .as_ref()
                .map(|m| m.delete_source)
                .unwrap_or(false)
            {
                tracing::info!(cache = src_id, "migration: deleting source counter cache");
                source.delete_counter_cache(src_id)?;
            }
            ctx.set_state(BridgeState::Completed);
        }
        BridgeMode::Continuous => {
            let handler = counter_apply_handler(target.clone(), tgt_id.clone(), ctx.clone());
            let sub = source.subscribe_counters(src_id, true, handler)?;
            ctx.set_state(BridgeState::Streaming);
            park_until_stop(&ctx.stop, sub);
            ctx.set_state(BridgeState::Stopped);
        }
    }
    Ok(())
}

fn hydrate_cache(
    spec: &BridgeSpec,
    source: &dyn BridgeEndpoint,
    target: &dyn BridgeEndpoint,
    ctx: &BridgeCtx,
) -> Result<()> {
    ctx.set_state(BridgeState::Hydrating);
    let items = source.snapshot_cache(&spec.source.cache_id)?;
    for chunk in items.chunks(spec.batch.max_items.max(1)) {
        target.bulk_upsert_cache(&spec.target.cache_id, chunk)?;
        ctx.status.lock().unwrap().hydrated += chunk.len() as u64;
    }
    tracing::info!(count = items.len(), "cache hydration complete");
    Ok(())
}

fn hydrate_counters(
    spec: &BridgeSpec,
    source: &dyn BridgeEndpoint,
    target: &dyn BridgeEndpoint,
    ctx: &BridgeCtx,
) -> Result<()> {
    ctx.set_state(BridgeState::Hydrating);
    let items = source.snapshot_counters(&spec.source.cache_id)?;
    for chunk in items.chunks(spec.batch.max_items.max(1)) {
        target.bulk_set_counters(&spec.target.cache_id, chunk)?;
        ctx.status.lock().unwrap().hydrated += chunk.len() as u64;
    }
    tracing::info!(count = items.len(), "counter hydration complete");
    Ok(())
}

/// Compare the source and target object-cache content hashes. Records both hashes and
/// the verdict on the status, then fails the bridge if they disagree.
fn verify_cache(
    spec: &BridgeSpec,
    source: &dyn BridgeEndpoint,
    target: &dyn BridgeEndpoint,
    ctx: &BridgeCtx,
) -> Result<()> {
    ctx.set_state(BridgeState::Verifying);
    let src = source.cache_hash(&spec.source.cache_id)?;
    let tgt = target.cache_hash(&spec.target.cache_id)?;
    ctx.record_verification(src, tgt);
    verdict(src, tgt, &spec.source.cache_id, &spec.target.cache_id)
}

/// Counter-cache equivalent of [`verify_cache`].
fn verify_counters(
    spec: &BridgeSpec,
    source: &dyn BridgeEndpoint,
    target: &dyn BridgeEndpoint,
    ctx: &BridgeCtx,
) -> Result<()> {
    ctx.set_state(BridgeState::Verifying);
    let src = source.counter_hash(&spec.source.cache_id)?;
    let tgt = target.counter_hash(&spec.target.cache_id)?;
    ctx.record_verification(src, tgt);
    verdict(src, tgt, &spec.source.cache_id, &spec.target.cache_id)
}

/// Succeed on a matching hash, otherwise fail with a descriptive error.
fn verdict(src: i64, tgt: i64, src_id: &str, tgt_id: &str) -> Result<()> {
    if src == tgt {
        tracing::info!(hash = src, "hash verification passed");
        Ok(())
    } else {
        anyhow::bail!(
            "hash verification failed: source {src_id} hash {src} != target {tgt_id} hash {tgt}"
        )
    }
}

fn cache_apply_handler(
    target: Arc<dyn BridgeEndpoint>,
    tgt_id: String,
    ctx: BridgeCtx,
) -> CacheEventHandler {
    Arc::new(
        move |ev: CacheEvent| match target.apply_cache_event(&tgt_id, &ev) {
            Ok(()) => ctx.status.lock().unwrap().applied += 1,
            Err(e) => {
                let mut s = ctx.status.lock().unwrap();
                s.errors += 1;
                s.last_error = Some(e.to_string());
            }
        },
    )
}

fn counter_apply_handler(
    target: Arc<dyn BridgeEndpoint>,
    tgt_id: String,
    ctx: BridgeCtx,
) -> CounterEventHandler {
    Arc::new(
        move |ev: CounterEvent| match target.apply_counter_event(&tgt_id, &ev) {
            Ok(()) => ctx.status.lock().unwrap().applied += 1,
            Err(e) => {
                let mut s = ctx.status.lock().unwrap();
                s.errors += 1;
                s.last_error = Some(e.to_string());
            }
        },
    )
}

/// Keep `sub` alive until the stop flag is set, then drop it (which unsubscribes).
fn park_until_stop(stop: &AtomicBool, sub: Subscription) {
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(sub);
}
