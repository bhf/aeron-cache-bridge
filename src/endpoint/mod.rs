//! Transport-agnostic endpoint abstraction used by the bridge engine.
//!
//! The library's own `CacheTransport` trait is not sufficient: it omits snapshot and
//! bulk operations and is not implemented for the bidi client. [`BridgeEndpoint`]
//! wraps each concrete client and exposes exactly what hydration, streaming, and
//! migration need.

#[cfg(feature = "aeron")]
pub mod aeron;
pub mod bidi;
pub mod http;

use std::sync::Arc;

use anyhow::Result;

use crate::bridge::event::{CacheEvent, CounterEvent, KeyCount, KeyValue};
use crate::bridge::TransportSpec;

/// Callback invoked (on a background thread) for each normalized cache event.
pub type CacheEventHandler = Arc<dyn Fn(CacheEvent) + Send + Sync>;
/// Callback invoked (on a background thread) for each normalized counter event.
pub type CounterEventHandler = Arc<dyn Fn(CounterEvent) + Send + Sync>;

/// An opaque handle keeping a subscription alive. Dropping it unsubscribes / stops the
/// underlying reader. Held on the engine thread for the lifetime of a continuous bridge.
pub struct Subscription(#[allow(dead_code)] Box<dyn Send>);

impl Subscription {
    pub fn new<T: Send + 'static>(inner: T) -> Self {
        Subscription(Box::new(inner))
    }
}

/// Everything the bridge engine needs from a backend, independent of transport.
pub trait BridgeEndpoint: Send + Sync {
    fn transport_label(&self) -> &'static str;

    // ---- object cache ----
    fn create_cache(&self, cache_id: &str) -> Result<()>;
    fn snapshot_cache(&self, cache_id: &str) -> Result<Vec<KeyValue>>;
    /// The backend's content hash for an object cache. Used to verify a hydration or
    /// migration: a matching source and target hash confirms the copy is complete.
    fn cache_hash(&self, cache_id: &str) -> Result<i64>;
    fn bulk_upsert_cache(&self, cache_id: &str, items: &[KeyValue]) -> Result<()>;
    fn apply_cache_event(&self, cache_id: &str, ev: &CacheEvent) -> Result<()>;
    fn delete_cache(&self, cache_id: &str) -> Result<()>;
    fn subscribe_cache(
        &self,
        cache_id: &str,
        hydrate: bool,
        handler: CacheEventHandler,
    ) -> Result<Subscription>;

    // ---- counter cache ----
    fn create_counter_cache(&self, cache_id: &str) -> Result<()>;
    /// Full counter snapshot. Not available on every transport (the Aeron gateway has
    /// no snapshot RPC); returns an error there — use continuous mode instead.
    fn snapshot_counters(&self, cache_id: &str) -> Result<Vec<KeyCount>>;
    /// The backend's content hash for a counter cache. Unlike the counter snapshot, the
    /// Aeron gateway does support this, so it is available on every transport.
    fn counter_hash(&self, cache_id: &str) -> Result<i64>;
    fn bulk_set_counters(&self, cache_id: &str, items: &[KeyCount]) -> Result<()>;
    fn apply_counter_event(&self, cache_id: &str, ev: &CounterEvent) -> Result<()>;
    fn delete_counter_cache(&self, cache_id: &str) -> Result<()>;
    fn subscribe_counters(
        &self,
        cache_id: &str,
        hydrate: bool,
        handler: CounterEventHandler,
    ) -> Result<Subscription>;
}

/// Convert a library `Result<T, Box<dyn Error>>` into an `anyhow::Result<T>`.
///
/// The library's boxed error is neither `Send` nor `Sync`, so we flatten it to a
/// string message immediately.
pub(crate) fn lib<T>(r: std::result::Result<T, Box<dyn std::error::Error>>) -> Result<T> {
    r.map_err(|e| anyhow::anyhow!("{e}"))
}

/// Build a boxed endpoint for the given transport spec.
pub fn build_endpoint(spec: &TransportSpec) -> Result<Arc<dyn BridgeEndpoint>> {
    match spec {
        TransportSpec::Http { base_url, ws_url } => {
            Ok(Arc::new(http::HttpEndpoint::new(base_url, ws_url)))
        }
        TransportSpec::Bidi { ws_url } => Ok(Arc::new(bidi::BidiEndpoint::connect(ws_url)?)),
        #[cfg(feature = "aeron")]
        TransportSpec::Aeron {
            media,
            aeron_dir,
            host,
            request_stream,
            response_stream,
        } => Ok(Arc::new(aeron::AeronEndpoint::connect(
            *media,
            aeron_dir,
            host.as_deref(),
            *request_stream,
            *response_stream,
        )?)),
        #[cfg(not(feature = "aeron"))]
        TransportSpec::Aeron { .. } => {
            anyhow::bail!("aeron transport requested but the `aeron` feature is disabled")
        }
    }
}
