//! End-to-end tests against a real Aeron Cache gateway, parameterized by transport.
//!
//! **Gated**: they no-op unless `BRIDGE_E2E=1`, so the normal `cargo test` (and the
//! pure-Rust CI job) compiles them but skips execution. The per-transport e2e CI jobs
//! stand up the matching `aeron-cache-patterns` pattern and run these against it.
//!
//! Seeding and assertions go through the crate's own [`build_endpoint`] /
//! [`BridgeEndpoint`], so one code path covers every transport.
//!
//! Config via env:
//!   BRIDGE_E2E            `1` to actually run (otherwise the tests return early)
//!   BRIDGE_E2E_TRANSPORT  `http` | `bidi` | `aeron`   (default `bidi`)
//!   http:  BRIDGE_E2E_HTTP_URL (default http://localhost:7070)
//!          BRIDGE_E2E_WS_URL   (default ws://localhost:7071)
//!   bidi:  BRIDGE_E2E_WS_URL   (default ws://localhost:7071)
//!   aeron: BRIDGE_E2E_AERON_HOST (default 127.0.0.1); needs the `e2e-aeron` feature,
//!          which adds an in-process Aeron media driver. Runs in-cluster (UDP).

use std::sync::Arc;
use std::time::{Duration, Instant};

use aeron_cache_bridge::bridge::event::{CacheEvent, KeyValue};
use aeron_cache_bridge::bridge::registry::BridgeRegistry;
use aeron_cache_bridge::bridge::{
    BridgeMode, BridgeSpec, BridgeState, CacheKind, EndpointSpec, TransportSpec,
};
use aeron_cache_bridge::endpoint::{build_endpoint, BridgeEndpoint};

const SEED: &[(&str, &str)] = &[("alpha", "1"), ("bravo", "2"), ("charlie", "3")];

fn enabled() -> bool {
    std::env::var("BRIDGE_E2E").ok().as_deref() == Some("1")
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", &uuid::Uuid::new_v4().to_string()[..8])
}

/// The transport under test plus any resources that must outlive it (the embedded Aeron
/// media driver, for the aeron transport).
struct Fixture {
    transport: TransportSpec,
    #[cfg(feature = "e2e-aeron")]
    _driver: rusteron_media_driver::testing::EmbeddedDriver,
}

fn fixture() -> Fixture {
    match env_or("BRIDGE_E2E_TRANSPORT", "bidi").as_str() {
        "bidi" => plain(TransportSpec::Bidi {
            ws_url: env_or("BRIDGE_E2E_WS_URL", "ws://localhost:7071"),
        }),
        "http" => plain(TransportSpec::Http {
            base_url: env_or("BRIDGE_E2E_HTTP_URL", "http://localhost:7070"),
            ws_url: env_or("BRIDGE_E2E_WS_URL", "ws://localhost:7071"),
        }),
        "aeron" => aeron_fixture(),
        other => panic!("unknown BRIDGE_E2E_TRANSPORT '{other}' (expected http|bidi|aeron)"),
    }
}

#[cfg(feature = "e2e-aeron")]
fn plain(transport: TransportSpec) -> Fixture {
    Fixture {
        transport,
        _driver: rusteron_media_driver::testing::EmbeddedDriver::launch()
            .expect("launch embedded media driver"),
    }
}

#[cfg(not(feature = "e2e-aeron"))]
fn plain(transport: TransportSpec) -> Fixture {
    Fixture { transport }
}

#[cfg(feature = "e2e-aeron")]
fn aeron_fixture() -> Fixture {
    use aeron_cache_bridge::bridge::AeronMedia;
    let driver = rusteron_media_driver::testing::EmbeddedDriver::launch()
        .expect("launch embedded media driver");
    let transport = TransportSpec::Aeron {
        media: AeronMedia::Udp,
        aeron_dir: driver.dir().to_string(),
        host: Some(env_or("BRIDGE_E2E_AERON_HOST", "127.0.0.1")),
        request_stream: None,
        response_stream: None,
    };
    Fixture {
        transport,
        _driver: driver,
    }
}

#[cfg(not(feature = "e2e-aeron"))]
fn aeron_fixture() -> Fixture {
    panic!("aeron transport requested but the crate was built without the `e2e-aeron` feature");
}

fn endpoint(t: &TransportSpec) -> Arc<dyn BridgeEndpoint> {
    build_endpoint(t).expect("build endpoint")
}

fn make_spec(src: &str, dst: &str, mode: BridgeMode, t: &TransportSpec) -> BridgeSpec {
    let ep = |cache_id: &str| EndpointSpec {
        transport: t.clone(),
        cache_id: cache_id.to_string(),
    };
    BridgeSpec {
        name: Some(format!("e2e-{mode:?}")),
        kind: CacheKind::Cache,
        source: ep(src),
        target: ep(dst),
        mode,
        migrate: None,
        filter: None,
        batch: Default::default(),
        verify: false,
    }
}

fn wait_for_state(reg: &BridgeRegistry, id: &str, want: BridgeState, timeout: Duration) {
    let start = Instant::now();
    loop {
        let info = reg.get(id).expect("bridge should exist");
        if info.status.state == want {
            return;
        }
        if info.status.state == BridgeState::Failed {
            panic!("bridge failed: {:?}", info.status.last_error);
        }
        if start.elapsed() > timeout {
            panic!(
                "timed out waiting for {want:?}; last status = {:?}",
                info.status
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn wait_for_key(ep: &dyn BridgeEndpoint, cache_id: &str, key: &str, timeout: Duration) -> String {
    let start = Instant::now();
    loop {
        if let Ok(items) = ep.snapshot_cache(cache_id) {
            if let Some(kv) = items.iter().find(|i| i.key == key) {
                return kv.value.clone();
            }
        }
        if start.elapsed() > timeout {
            panic!("timed out waiting for key '{key}' in cache '{cache_id}'");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn one_shot_copies_cache() {
    if !enabled() {
        eprintln!("skipping e2e (set BRIDGE_E2E=1 and run a gateway)");
        return;
    }
    let fx = fixture();
    let t = &fx.transport;
    let src = unique("e2e-src");
    let dst = unique("e2e-dst");

    // Seed the source.
    let seed = endpoint(t);
    seed.create_cache(&src).expect("create source");
    let items: Vec<KeyValue> = SEED
        .iter()
        .map(|(k, v)| KeyValue {
            key: k.to_string(),
            value: v.to_string(),
        })
        .collect();
    seed.bulk_upsert_cache(&src, &items).expect("seed items");

    // One-shot bridge src -> dst.
    let reg = BridgeRegistry::new();
    let id = reg.create(make_spec(&src, &dst, BridgeMode::OneShot, t));
    wait_for_state(&reg, &id, BridgeState::Completed, Duration::from_secs(60));

    // Target must hold every seeded item.
    let got = endpoint(t).snapshot_cache(&dst).expect("read target");
    for (k, v) in SEED {
        let kv = got
            .iter()
            .find(|i| &i.key == k)
            .unwrap_or_else(|| panic!("missing key {k} in target"));
        assert_eq!(&kv.value, v, "value mismatch for {k}");
    }
    reg.remove(&id);
}

#[test]
fn one_shot_with_verify_passes_and_records_hashes() {
    if !enabled() {
        eprintln!("skipping e2e (set BRIDGE_E2E=1 and run a gateway)");
        return;
    }
    let fx = fixture();
    let t = &fx.transport;
    let src = unique("e2e-verify-src");
    let dst = unique("e2e-verify-dst");

    // Seed the source.
    let seed = endpoint(t);
    seed.create_cache(&src).expect("create source");
    let items: Vec<KeyValue> = SEED
        .iter()
        .map(|(k, v)| KeyValue {
            key: k.to_string(),
            value: v.to_string(),
        })
        .collect();
    seed.bulk_upsert_cache(&src, &items).expect("seed items");

    // The standalone hash endpoint must agree with the hash the getAll stream carries,
    // across whichever transport is under test. (Both are 0 while the backend hasher is
    // a no-op; this still proves the plumbing, and holds once a real hasher ships.)
    let standalone = seed.cache_hash(&src).expect("standalone cache hash");
    let _ = seed.snapshot_cache(&src).expect("snapshot carries a hash");

    // One-shot bridge with verification enabled must reach Completed, and the recorded
    // source/target hashes must match (verified = true).
    let mut spec = make_spec(&src, &dst, BridgeMode::OneShot, t);
    spec.verify = true;
    let reg = BridgeRegistry::new();
    let id = reg.create(spec);
    wait_for_state(&reg, &id, BridgeState::Completed, Duration::from_secs(60));

    let status = reg.get(&id).expect("bridge exists").status;
    assert_eq!(status.verified, Some(true), "verification should pass");
    assert_eq!(
        status.source_hash, status.target_hash,
        "source and target hashes must agree"
    );
    assert_eq!(
        status.source_hash,
        Some(standalone),
        "recorded source hash must match the standalone hash endpoint"
    );
    reg.remove(&id);
}

#[test]
fn continuous_streams_live_updates() {
    if !enabled() {
        eprintln!("skipping e2e (set BRIDGE_E2E=1 and run a gateway)");
        return;
    }
    let fx = fixture();
    let t = &fx.transport;
    let src = unique("e2e-src");
    let dst = unique("e2e-dst");

    // Seed one item before the bridge starts, to exercise hydration.
    let seed = endpoint(t);
    seed.create_cache(&src).expect("create source");
    seed.apply_cache_event(
        &src,
        &CacheEvent::Upsert {
            key: "seeded".to_string(),
            value: "before".to_string(),
        },
    )
    .expect("seed put");

    // Continuous bridge: hydrate + stream.
    let reg = BridgeRegistry::new();
    let id = reg.create(make_spec(&src, &dst, BridgeMode::Continuous, t));
    wait_for_state(&reg, &id, BridgeState::Streaming, Duration::from_secs(60));

    let assert_ep = endpoint(t);
    // Hydration carried the pre-existing item across.
    assert_eq!(
        wait_for_key(&*assert_ep, &dst, "seeded", Duration::from_secs(30)),
        "before"
    );

    // A live write to the source streams through to the target.
    seed.apply_cache_event(
        &src,
        &CacheEvent::Upsert {
            key: "live".to_string(),
            value: "after".to_string(),
        },
    )
    .expect("live put");
    assert_eq!(
        wait_for_key(&*assert_ep, &dst, "live", Duration::from_secs(30)),
        "after"
    );

    reg.remove(&id); // stops the subscription
}
