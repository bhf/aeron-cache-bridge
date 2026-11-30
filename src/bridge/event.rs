//! Transport-neutral representation of cache/counter changes, plus mapping from the
//! library's wire events ([`CacheUpdateEvent`], [`CounterUpdateEvent`]).

use aeron_cache_embedded_client::{CacheUpdateEvent, CounterUpdateEvent};

/// A key/value pair in an object cache.
#[derive(Clone, Debug)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
}

/// A key/count pair in a counter cache.
#[derive(Clone, Debug)]
pub struct KeyCount {
    pub key: String,
    pub value: i64,
}

/// A change to an object cache, normalized across transports.
#[derive(Clone, Debug)]
pub enum CacheEvent {
    /// Full value for a key (`ADD_ITEM`).
    Upsert { key: String, value: String },
    /// RFC 7386 JSON merge fragment for a key (`PATCH_ITEM`).
    Patch { key: String, value: String },
    /// Key removed (`REMOVE_ITEM`).
    Remove { key: String },
    /// All entries cleared (`CLEAR_CACHE`).
    Clear,
    /// Cache deleted (`DELETE_CACHE`) — terminal signal for migrations.
    DeleteCache,
}

/// A change to a counter cache. Counters stream **absolute** values, so `Set` carries
/// the resulting value (idempotent to apply).
#[derive(Clone, Debug)]
pub enum CounterEvent {
    Set { key: String, value: i64 },
    Remove { key: String },
    Clear,
    DeleteCache,
}

/// Map a library cache event to a [`CacheEvent`]. Returns `None` for events the bridge
/// does not act on (e.g. unknown/null types).
pub fn map_cache_event(ev: &CacheUpdateEvent) -> Option<CacheEvent> {
    match ev.event_type.as_str() {
        "ADD_ITEM" => Some(CacheEvent::Upsert {
            key: ev.item_key.clone()?,
            value: ev.item_value.clone().unwrap_or_default(),
        }),
        "PATCH_ITEM" => Some(CacheEvent::Patch {
            key: ev.item_key.clone()?,
            value: ev.item_value.clone().unwrap_or_default(),
        }),
        "REMOVE_ITEM" => Some(CacheEvent::Remove {
            key: ev.item_key.clone()?,
        }),
        "CLEAR_CACHE" => Some(CacheEvent::Clear),
        "DELETE_CACHE" => Some(CacheEvent::DeleteCache),
        _ => None,
    }
}

/// Map a library counter event to a [`CounterEvent`].
pub fn map_counter_event(ev: &CounterUpdateEvent) -> Option<CounterEvent> {
    match ev.event_type.as_str() {
        "ADD_ITEM" => Some(CounterEvent::Set {
            key: ev.item_key.clone()?,
            value: ev.item_value.unwrap_or_default(),
        }),
        "REMOVE_ITEM" => Some(CounterEvent::Remove {
            key: ev.item_key.clone()?,
        }),
        "CLEAR_CACHE" => Some(CounterEvent::Clear),
        "DELETE_CACHE" => Some(CounterEvent::DeleteCache),
        _ => None,
    }
}
