//! [`BridgeEndpoint`] over the Aeron SBE gateway client (`AeronGatewayClient`).
//!
//! Compiled only with the `aeron` feature. Note the transport asymmetries: the
//! gateway has no counter snapshot RPC and no `clear_counter_cache`, so those
//! operations return an "unsupported" error here (use HTTP/bidi, or continuous mode,
//! for counter hydration from an Aeron source).

use std::time::Duration;

use aeron_cache_embedded_client::{AeronGatewayClient, CacheUpdateEvent, CounterUpdateEvent};
use anyhow::{bail, Result};

use super::http::{bulk_set_counters_request, bulk_upsert_request};
use super::{lib, BridgeEndpoint, CacheEventHandler, CounterEventHandler, Subscription};
use crate::bridge::event::{
    map_cache_event, map_counter_event, CacheEvent, CounterEvent, KeyCount, KeyValue,
};
use crate::bridge::AeronMedia;

/// How long to wait for the gateway connection to come up before failing.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub struct AeronEndpoint {
    client: AeronGatewayClient,
}

impl AeronEndpoint {
    pub fn connect(
        media: AeronMedia,
        aeron_dir: &str,
        host: Option<&str>,
        request_stream: Option<i32>,
        response_stream: Option<i32>,
    ) -> Result<Self> {
        let client = match media {
            AeronMedia::Udp => {
                let host = host.unwrap_or("127.0.0.1");
                // Custom UDP stream ids are not wired in the scaffold; defaults are used.
                let _ = (request_stream, response_stream);
                lib(AeronGatewayClient::connect(aeron_dir, host))?
            }
            AeronMedia::Ipc => match (request_stream, response_stream) {
                (Some(req), Some(resp)) => {
                    lib(AeronGatewayClient::connect_ipc_with(aeron_dir, req, resp))?
                }
                _ => lib(AeronGatewayClient::connect_ipc(aeron_dir))?,
            },
        };
        if !client.await_connected(CONNECT_TIMEOUT) {
            bail!("aeron gateway did not connect within {:?}", CONNECT_TIMEOUT);
        }
        Ok(Self { client })
    }
}

impl BridgeEndpoint for AeronEndpoint {
    fn transport_label(&self) -> &'static str {
        "aeron"
    }

    fn create_cache(&self, cache_id: &str) -> Result<()> {
        lib(self.client.create_cache(cache_id)).map(|_| ())
    }

    fn snapshot_cache(&self, cache_id: &str) -> Result<Vec<KeyValue>> {
        let resp = lib(self.client.get_cache_items(cache_id))?;
        Ok(resp
            .items
            .into_iter()
            .map(|i| KeyValue {
                key: i.key,
                value: i.value,
            })
            .collect())
    }

    fn cache_hash(&self, cache_id: &str) -> Result<i64> {
        Ok(lib(self.client.get_cache_hash(cache_id))?.hash)
    }

    fn bulk_upsert_cache(&self, cache_id: &str, items: &[KeyValue]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        lib(self.client.bulk_ops(&bulk_upsert_request(cache_id, items))).map(|_| ())
    }

    fn apply_cache_event(&self, cache_id: &str, ev: &CacheEvent) -> Result<()> {
        match ev {
            CacheEvent::Upsert { key, value } => {
                lib(self.client.put_item(cache_id, key, value)).map(|_| ())
            }
            CacheEvent::Patch { key, value } => {
                lib(self.client.patch_item(cache_id, key, value)).map(|_| ())
            }
            CacheEvent::Remove { key } => lib(self.client.delete_item(cache_id, key)).map(|_| ()),
            CacheEvent::Clear => lib(self.client.clear_cache(cache_id)).map(|_| ()),
            CacheEvent::DeleteCache => lib(self.client.delete_cache(cache_id)).map(|_| ()),
        }
    }

    fn delete_cache(&self, cache_id: &str) -> Result<()> {
        lib(self.client.delete_cache(cache_id)).map(|_| ())
    }

    fn subscribe_cache(
        &self,
        cache_id: &str,
        hydrate: bool,
        handler: CacheEventHandler,
    ) -> Result<Subscription> {
        let sub =
            lib(self
                .client
                .subscribe_ext(cache_id, hydrate, move |ev: CacheUpdateEvent| {
                    if let Some(mapped) = map_cache_event(&ev) {
                        handler(mapped);
                    }
                }))?;
        Ok(Subscription::new(sub))
    }

    fn create_counter_cache(&self, cache_id: &str) -> Result<()> {
        lib(self.client.create_counter_cache(cache_id)).map(|_| ())
    }

    fn snapshot_counters(&self, _cache_id: &str) -> Result<Vec<KeyCount>> {
        bail!("counter snapshot (one-shot hydration) is not supported over the Aeron transport; use continuous mode or an HTTP/bidi source")
    }

    fn counter_hash(&self, cache_id: &str) -> Result<i64> {
        // The gateway lacks a counter *snapshot* RPC but does carry the counter cache
        // hash, so verification works here even though one-shot counter hydration cannot.
        Ok(lib(self.client.get_counter_cache_hash(cache_id))?.hash)
    }

    fn bulk_set_counters(&self, cache_id: &str, items: &[KeyCount]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        lib(self
            .client
            .bulk_ops(&bulk_set_counters_request(cache_id, items)))
        .map(|_| ())
    }

    fn apply_counter_event(&self, cache_id: &str, ev: &CounterEvent) -> Result<()> {
        match ev {
            CounterEvent::Set { key, value } => {
                lib(self.client.set_counter(cache_id, key, *value)).map(|_| ())
            }
            CounterEvent::Remove { key } => {
                lib(self.client.delete_counter(cache_id, key)).map(|_| ())
            }
            CounterEvent::Clear => {
                bail!("CLEAR_CACHE for counters is not supported over the Aeron transport target")
            }
            CounterEvent::DeleteCache => {
                lib(self.client.delete_counter_cache(cache_id)).map(|_| ())
            }
        }
    }

    fn delete_counter_cache(&self, cache_id: &str) -> Result<()> {
        lib(self.client.delete_counter_cache(cache_id)).map(|_| ())
    }

    fn subscribe_counters(
        &self,
        cache_id: &str,
        hydrate: bool,
        handler: CounterEventHandler,
    ) -> Result<Subscription> {
        let sub = lib(self.client.subscribe_counter_ext(
            cache_id,
            hydrate,
            move |ev: CounterUpdateEvent| {
                if let Some(mapped) = map_counter_event(&ev) {
                    handler(mapped);
                }
            },
        ))?;
        Ok(Subscription::new(sub))
    }
}
