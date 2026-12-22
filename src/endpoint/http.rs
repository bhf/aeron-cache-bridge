//! [`BridgeEndpoint`] over the HTTP + WebSocket client (`AeronCacheClient`).

use std::sync::Arc;

use aeron_cache_embedded_client::{
    AeronCacheClient, BulkCacheOpsRequest, BulkOperationType, CacheOperationRequest,
    CacheTransport, CacheUpdateEvent, CounterUpdateEvent,
};
use anyhow::Result;
use uuid::Uuid;

use super::{lib, BridgeEndpoint, CacheEventHandler, CounterEventHandler, Subscription};
use crate::bridge::event::{
    map_cache_event, map_counter_event, CacheEvent, CounterEvent, KeyCount, KeyValue,
};

pub struct HttpEndpoint {
    client: AeronCacheClient,
}

impl HttpEndpoint {
    pub fn new(base_url: &str, ws_url: &str) -> Self {
        Self {
            client: AeronCacheClient::new(base_url.to_string(), ws_url.to_string()),
        }
    }
}

impl BridgeEndpoint for HttpEndpoint {
    fn transport_label(&self) -> &'static str {
        "http"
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
        let req = bulk_upsert_request(cache_id, items);
        lib(self.client.bulk_ops(&req)).map(|_| ())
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
        let adapter: aeron_cache_embedded_client::transport::CacheHandler =
            Arc::new(move |ev: CacheUpdateEvent| {
                if let Some(mapped) = map_cache_event(&ev) {
                    handler(mapped);
                }
            });
        let sub = lib(self
            .client
            .subscribe_cache_updates(cache_id, hydrate, adapter))?;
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
        let req = bulk_set_counters_request(cache_id, items);
        lib(self.client.bulk_ops(&req)).map(|_| ())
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
        let adapter: aeron_cache_embedded_client::transport::CounterHandler =
            Arc::new(move |ev: CounterUpdateEvent| {
                if let Some(mapped) = map_counter_event(&ev) {
                    handler(mapped);
                }
            });
        let sub = lib(self
            .client
            .subscribe_counter_updates(cache_id, hydrate, adapter))?;
        Ok(Subscription::new(sub))
    }
}

/// Build a bulk `AddItem` request for an object cache.
pub(crate) fn bulk_upsert_request(cache_id: &str, items: &[KeyValue]) -> BulkCacheOpsRequest {
    let operations = items
        .iter()
        .map(|kv| CacheOperationRequest {
            operation_type: BulkOperationType::AddItem,
            request_id: Uuid::new_v4().to_string(),
            cache_id: cache_id.to_string(),
            key: Some(kv.key.clone()),
            value: Some(kv.value.clone()),
            ttl: None,
            counter_value: None,
        })
        .collect();
    BulkCacheOpsRequest {
        request_id: Uuid::new_v4().to_string(),
        operations,
    }
}

/// Build a bulk `SetCounter` request (absolute values) for a counter cache.
pub(crate) fn bulk_set_counters_request(cache_id: &str, items: &[KeyCount]) -> BulkCacheOpsRequest {
    let operations = items
        .iter()
        .map(|kc| CacheOperationRequest {
            operation_type: BulkOperationType::SetCounter,
            request_id: Uuid::new_v4().to_string(),
            cache_id: cache_id.to_string(),
            key: Some(kc.key.clone()),
            value: None,
            ttl: None,
            counter_value: Some(kc.value),
        })
        .collect();
    BulkCacheOpsRequest {
        request_id: Uuid::new_v4().to_string(),
        operations,
    }
}
