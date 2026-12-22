//! [`BridgeEndpoint`] over the bidirectional WebSocket client (`AeronBidiClient`).
//!
//! The bidi client does not implement the library's `CacheTransport` trait, so every
//! operation uses its inherent, synchronous API.

use aeron_cache_embedded_client::{AeronBidiClient, CacheUpdateEvent, CounterUpdateEvent};
use anyhow::Result;

use super::http::{bulk_set_counters_request, bulk_upsert_request};
use super::{lib, BridgeEndpoint, CacheEventHandler, CounterEventHandler, Subscription};
use crate::bridge::event::{
    map_cache_event, map_counter_event, CacheEvent, CounterEvent, KeyCount, KeyValue,
};

pub struct BidiEndpoint {
    client: AeronBidiClient,
}

impl BidiEndpoint {
    pub fn connect(ws_url: &str) -> Result<Self> {
        let client = lib(AeronBidiClient::connect(ws_url))?;
        Ok(Self { client })
    }
}

impl BridgeEndpoint for BidiEndpoint {
    fn transport_label(&self) -> &'static str {
        "bidi"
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
        let sub = lib(self.client.subscribe_with(
            cache_id,
            hydrate,
            None,
            None,
            move |ev: CacheUpdateEvent| {
                if let Some(mapped) = map_cache_event(&ev) {
                    handler(mapped);
                }
            },
        ))?;
        Ok(Subscription::new(sub))
    }

    fn create_counter_cache(&self, cache_id: &str) -> Result<()> {
        lib(self.client.create_counter_cache(cache_id)).map(|_| ())
    }

    fn snapshot_counters(&self, cache_id: &str) -> Result<Vec<KeyCount>> {
        let resp = lib(self.client.get_counter_items(cache_id))?;
        Ok(resp
            .items
            .into_iter()
            .map(|i| KeyCount {
                key: i.key,
                value: i.value,
            })
            .collect())
    }

    fn counter_hash(&self, cache_id: &str) -> Result<i64> {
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
            CounterEvent::Clear => lib(self.client.clear_counter_cache(cache_id)).map(|_| ()),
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
        let sub = lib(self.client.subscribe_counter_with(
            cache_id,
            hydrate,
            None,
            move |ev: CounterUpdateEvent| {
                if let Some(mapped) = map_counter_event(&ev) {
                    handler(mapped);
                }
            },
        ))?;
        Ok(Subscription::new(sub))
    }
}
