//! End-to-end tests that drive the compiled `aeron-cache-bridge` **binary** — i.e. the
//! CLI surface (`run --spec`, `serve --config`, `openapi`) rather than the in-process
//! [`BridgeRegistry`] exercised by `tests/e2e.rs`.
//!
//! The binary path is injected by Cargo as `CARGO_BIN_EXE_aeron-cache-bridge`.
//!
//! **Gating**: the two gateway-backed tests no-op unless `BRIDGE_E2E=1`, exactly like
//! `tests/e2e.rs`, so the normal `cargo test` compiles them but skips execution. The
//! `openapi` test needs no gateway and always runs, giving the pure-Rust CI job basic
//! CLI coverage. These use the pure-Rust **bidi** transport (port-forwardable, no C
//! toolchain); the per-transport correctness matrix lives in `tests/e2e.rs`.
//!
//! Config via env (shared with `tests/e2e.rs`):
//!   BRIDGE_E2E          `1` to actually run the gateway-backed tests
//!   BRIDGE_E2E_WS_URL   bidi gateway URL (default ws://localhost:7071)

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use aeron_cache_bridge::bridge::event::KeyValue;
use aeron_cache_bridge::bridge::{
    BridgeMode, BridgeSpec, CacheKind, DeleteWhen, EndpointSpec, MigrateSpec, TransportSpec,
};
use aeron_cache_bridge::endpoint::{build_endpoint, BridgeEndpoint};

/// The binary under test, as built by Cargo for this integration test.
const BIN: &str = env!("CARGO_BIN_EXE_aeron-cache-bridge");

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

fn ws_url() -> String {
    env_or("BRIDGE_E2E_WS_URL", "ws://localhost:7071")
}

fn bidi() -> TransportSpec {
    TransportSpec::Bidi { ws_url: ws_url() }
}

fn seed_items() -> Vec<KeyValue> {
    SEED.iter()
        .map(|(k, v)| KeyValue {
            key: k.to_string(),
            value: v.to_string(),
        })
        .collect()
}

/// Seed a fresh source cache over bidi with [`SEED`].
fn seed_source(src: &str) {
    let ep = build_endpoint(&bidi()).expect("build seed endpoint");
    ep.create_cache(src).expect("create source cache");
    ep.bulk_upsert_cache(src, &seed_items())
        .expect("seed source items");
}

/// Assert a target cache holds every seeded item, polling until it converges.
fn assert_target_converged(dst: &str) {
    let ep = build_endpoint(&bidi()).expect("build assert endpoint");
    for (k, v) in SEED {
        assert_eq!(
            &wait_for_key(&*ep, dst, k, Duration::from_secs(30)),
            v,
            "value mismatch for {k} in target {dst}"
        );
    }
}

/// Assert a migrated source cache no longer holds the seeded keys (it was dropped). A
/// deleted cache may snapshot as empty or as an error; both count as drained.
fn assert_source_drained(src: &str) {
    let ep = build_endpoint(&bidi()).expect("build drain-check endpoint");
    let start = Instant::now();
    loop {
        let drained = match ep.snapshot_cache(src) {
            Ok(items) => !items.iter().any(|i| SEED.iter().any(|(k, _)| i.key == *k)),
            Err(_) => true,
        };
        if drained {
            return;
        }
        if start.elapsed() > Duration::from_secs(30) {
            panic!("source cache '{src}' still holds data after migration");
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

/// A per-test temp directory that cleans itself up on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(unique("cli-e2e"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }
    fn file(&self, name: &str, contents: &str) -> std::path::PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, contents).expect("write temp file");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A bidi `source -> target` bridge spec, built from the real domain types so the JSON
/// we POST to the REST API is exactly what the server deserializes.
fn bridge_spec(name: &str, src: &str, dst: &str, mode: BridgeMode) -> BridgeSpec {
    let endpoint = |cache_id: &str| EndpointSpec {
        transport: bidi(),
        cache_id: cache_id.to_string(),
    };
    BridgeSpec {
        name: Some(name.to_string()),
        kind: CacheKind::Cache,
        source: endpoint(src),
        target: endpoint(dst),
        mode,
        migrate: None,
        filter: None,
        batch: Default::default(),
        verify: false,
    }
}

/// Serialize a spec to the JSON request body the REST API expects.
fn spec_json(spec: &BridgeSpec) -> String {
    serde_json::to_string(spec).expect("serialize bridge spec")
}

/// A bidi `source -> target` bridge spec as YAML, for `run --spec` / `serve --config`.
fn bridge_yaml(name: &str, src: &str, dst: &str) -> String {
    let url = ws_url();
    format!(
        "name: {name}\n\
         kind: cache\n\
         mode: one_shot\n\
         source:\n\
         \x20 transport: {{ type: bidi, wsUrl: {url} }}\n\
         \x20 cacheId: {src}\n\
         target:\n\
         \x20 transport: {{ type: bidi, wsUrl: {url} }}\n\
         \x20 cacheId: {dst}\n"
    )
}

// ---- openapi: no gateway needed, always runs ----

#[test]
fn openapi_subcommand_emits_valid_docs() {
    // JSON: parses, is OpenAPI 3.x, and exposes the bridges path.
    let out = Command::new(BIN)
        .args(["openapi", "--format", "json"])
        .output()
        .expect("run `openapi --format json`");
    assert!(out.status.success(), "openapi json exited {:?}", out.status);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("stdout is valid JSON");
    assert!(
        doc["openapi"].as_str().is_some_and(|s| s.starts_with("3.")),
        "expected OpenAPI 3.x, got {:?}",
        doc["openapi"]
    );
    assert!(
        doc["paths"]["/api/v1/bridges"].is_object(),
        "missing /api/v1/bridges path in: {doc}"
    );

    // YAML is the default format and parses.
    let out = Command::new(BIN)
        .arg("openapi")
        .output()
        .expect("run `openapi` (yaml default)");
    assert!(out.status.success(), "openapi yaml exited {:?}", out.status);
    let doc: serde_yaml::Value = serde_yaml::from_slice(&out.stdout).expect("stdout is valid YAML");
    assert!(doc["paths"]["/api/v1/bridges"].is_mapping());

    // An unknown format is a usage error.
    let out = Command::new(BIN)
        .args(["openapi", "--format", "toml"])
        .output()
        .expect("run `openapi --format toml`");
    assert!(!out.status.success(), "unknown format should exit non-zero");
}

// ---- run --spec: one-shot copy via the CLI, against a real gateway ----

#[test]
fn run_spec_one_shot_copies_cache() {
    if !enabled() {
        eprintln!("skipping CLI e2e (set BRIDGE_E2E=1 and run a gateway)");
        return;
    }
    let src = unique("cli-run-src");
    let dst = unique("cli-run-dst");
    seed_source(&src);

    let tmp = TempDir::new();
    let spec = tmp.file("spec.yaml", &bridge_yaml("cli-one-shot", &src, &dst));

    let out = Command::new(BIN)
        .arg("run")
        .arg("--spec")
        .arg(&spec)
        .output()
        .expect("run `run --spec`");
    assert!(
        out.status.success(),
        "`run --spec` failed: status={:?}\nstdout=\n{}\nstderr=\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    // The one-shot path prints the terminal BridgeInfo to stdout (alongside logs).
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\"state\": \"completed\""),
        "expected a completed status in stdout, got:\n{stdout}"
    );

    // The authoritative check: the target cache holds every seeded item.
    assert_target_converged(&dst);
}

// ---- serve --config: boot config bridges + serve the live REST API ----

#[test]
fn serve_boots_config_bridges_and_serves_rest() {
    if !enabled() {
        eprintln!("skipping CLI e2e (set BRIDGE_E2E=1 and run a gateway)");
        return;
    }
    let src = unique("cli-serve-src");
    let dst = unique("cli-serve-dst");
    seed_source(&src);

    // A config that auto-starts one bridge at boot.
    let bridges = format!(
        "bridges:\n{}",
        indent(&bridge_yaml("cli-serve", &src, &dst), "  - ", "    ")
    );
    let mut serve = Serve::start(&bridges);

    // The config-declared bridge ran to completion and copied the data.
    assert_target_converged(&dst);

    // REST surface is live and reflects the bridge.
    let (code, body) = http_get(serve.addr(), "/api/v1/bridges").expect("GET /api/v1/bridges");
    assert_eq!(code, 200, "bridges list status");
    assert!(body.contains("cli-serve"), "bridge not listed: {body}");

    let (code, body) = http_get(serve.addr(), "/metrics").expect("GET /metrics");
    assert_eq!(code, 200, "metrics status");
    assert!(body.contains("cli-serve"), "metrics missing bridge: {body}");

    // Graceful shutdown on SIGINT.
    assert!(
        serve.shutdown(),
        "`serve` did not exit within 10s of SIGINT"
    );
}

/// Drive the full bridge lifecycle *through the live REST API*: create, poll, list,
/// delete (and 404 after), plus the migrations endpoint — none of which the
/// `serve --config` boot path touches.
#[test]
fn rest_api_drives_full_bridge_lifecycle() {
    if !enabled() {
        eprintln!("skipping CLI e2e (set BRIDGE_E2E=1 and run a gateway)");
        return;
    }
    // No config bridges: everything here is created over HTTP.
    let serve = Serve::start("");
    let addr = serve.addr();

    // POST /api/v1/bridges creates and starts a one-shot bridge.
    let src = unique("cli-rest-src");
    let dst = unique("cli-rest-dst");
    seed_source(&src);
    let body = spec_json(&bridge_spec(
        "rest-one-shot",
        &src,
        &dst,
        BridgeMode::OneShot,
    ));
    let (code, resp) =
        http_request(addr, "POST", "/api/v1/bridges", Some(&body)).expect("POST bridge");
    assert_eq!(code, 201, "create bridge: {resp}");
    let id = json_field(&resp, "id");

    // GET /api/v1/bridges/{id} reports it reaching `completed`.
    wait_rest_state(addr, &id, "completed", Duration::from_secs(60));
    assert_target_converged(&dst);

    // GET /api/v1/bridges lists it.
    let (code, body) = http_get(addr, "/api/v1/bridges").expect("list bridges");
    assert_eq!(code, 200);
    assert!(body.contains(&id), "created bridge not in list: {body}");

    // DELETE /api/v1/bridges/{id} removes it; a second GET is 404.
    let (code, _) = http_request(addr, "DELETE", &format!("/api/v1/bridges/{id}"), None)
        .expect("DELETE bridge");
    assert_eq!(code, 204, "delete should be 204");
    let (code, _) = http_get(addr, &format!("/api/v1/bridges/{id}")).expect("GET after delete");
    assert_eq!(code, 404, "deleted bridge should be gone");

    // POST /api/v1/migrations runs a bridge with mode forced to `migrate`. We send
    // deleteSource so the migrate path (copy, then drop the source) is exercised.
    let msrc = unique("cli-rest-msrc");
    let mdst = unique("cli-rest-mdst");
    seed_source(&msrc);
    let mut spec = bridge_spec("rest-migrate", &msrc, &mdst, BridgeMode::OneShot);
    spec.migrate = Some(MigrateSpec {
        delete_source: true,
        delete_when: DeleteWhen::OnComplete,
    });
    let (code, resp) = http_request(addr, "POST", "/api/v1/migrations", Some(&spec_json(&spec)))
        .expect("POST migration");
    assert_eq!(code, 201, "create migration: {resp}");
    let mid = json_field(&resp, "id");

    wait_rest_state(addr, &mid, "completed", Duration::from_secs(60));
    assert_target_converged(&mdst);
    assert_source_drained(&msrc);

    // `serve` is stopped by the Serve guard's Drop.
}

// ---- helpers: raw HTTP over TCP (no HTTP-client dependency) + process control ----

/// Reserve a free loopback address by binding to port 0 and releasing it.
fn free_local_addr() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").to_string()
}

/// Re-indent a YAML block so it nests under a list item: the first line gets
/// `first`, the rest get `rest`.
fn indent(block: &str, first: &str, rest: &str) -> String {
    let mut out = String::new();
    for (i, line) in block.lines().enumerate() {
        let prefix = if i == 0 { first } else { rest };
        out.push_str(prefix);
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Minimal HTTP/1.1 request over raw TCP: returns (status code, body). A JSON `body` is
/// sent with matching headers; `Connection: close` lets us read to EOF without parsing
/// `Content-Length`. Keeps the test free of an HTTP-client dependency.
fn http_request(
    addr: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream.write_all(req.as_bytes())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let code = raw
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let resp_body = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Ok((code, resp_body))
}

/// Convenience wrapper for a bodyless GET.
fn http_get(addr: &str, path: &str) -> std::io::Result<(u16, String)> {
    http_request(addr, "GET", path, None)
}

/// Pull a required string field out of a small JSON response body.
fn json_field(body: &str, field: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v[field].as_str().map(str::to_string))
        .unwrap_or_else(|| panic!("missing `{field}` in response body: {body}"))
}

/// Poll `GET /api/v1/bridges/{id}` until `status.state` equals `want`, failing fast on a
/// `failed` state or on timeout.
fn wait_rest_state(addr: &str, id: &str, want: &str, timeout: Duration) {
    let start = Instant::now();
    loop {
        if let Ok((200, body)) = http_get(addr, &format!("/api/v1/bridges/{id}")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                let state = v["status"]["state"].as_str().unwrap_or("");
                if state == want {
                    return;
                }
                assert_ne!(state, "failed", "bridge {id} failed: {body}");
            }
        }
        if start.elapsed() > timeout {
            panic!("timed out waiting for bridge {id} to reach {want}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Poll an endpoint until it answers 200, or panic on timeout.
fn wait_http_ok(addr: &str, path: &str, timeout: Duration) {
    let start = Instant::now();
    loop {
        if let Ok((200, _)) = http_get(addr, path) {
            return;
        }
        if start.elapsed() > timeout {
            panic!("timed out waiting for 200 from {addr}{path}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Wait up to `timeout` for a child to exit; `true` if it did.
fn wait_child(child: &mut Child, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {}
            Err(_) => return false,
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A running `serve` process on a fresh loopback port, torn down on drop.
struct Serve {
    child: Child,
    addr: String,
    reaped: bool,
    // Holds the config file on disk for the process's lifetime; dropped after shutdown.
    _tmp: TempDir,
}

impl Serve {
    /// Spawn `serve` with the given `bridges:` YAML section (may be empty) under a fresh
    /// `restAddr`, then wait until `/healthz` answers.
    fn start(bridges_yaml: &str) -> Self {
        let addr = free_local_addr();
        let tmp = TempDir::new();
        let config = format!("server:\n  restAddr: \"{addr}\"\n{bridges_yaml}");
        let config_path = tmp.file("bridges.yaml", &config);
        let child = Command::new(BIN)
            .arg("serve")
            .arg("--config")
            .arg(&config_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn `serve`");
        let serve = Serve {
            child,
            addr,
            reaped: false,
            _tmp: tmp,
        };
        wait_http_ok(&serve.addr, "/healthz", Duration::from_secs(30));
        serve
    }

    fn addr(&self) -> &str {
        &self.addr
    }

    /// Send SIGINT and wait for a clean exit; returns whether it exited in time. Any
    /// straggler is force-killed. Idempotent, and also run from `Drop`.
    fn shutdown(&mut self) -> bool {
        if self.reaped {
            return true;
        }
        let _ = Command::new("kill")
            .arg("-INT")
            .arg(self.child.id().to_string())
            .status();
        let exited = wait_child(&mut self.child, Duration::from_secs(10));
        if !exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        self.reaped = true;
        exited
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        self.shutdown();
    }
}
