# Aeron Cache Bridge — Design

**Status:** draft · **Audience:** engineers building and operating this service.

Aeron Cache Bridge replicates data between two Aeron caches reached through the
aeron-cache gateways. It does not care whether either backend is clustered,
ephemeral, or a near-cache — it speaks only the gateway protocols via the
[`aeron-cache-embedded-client`](https://github.com/bhf/aeron-cache-embedded) Rust
library. One process runs **many bridges concurrently**, driven by a **REST API**
(primary), a **YAML config file** (bootstrap), or **CLI one-shots**.

---

## 1. Capabilities

| Capability | Meaning |
|---|---|
| **One-shot hydration** | Copy the current contents of a source cache into a target, once, then stop. |
| **Continuous bridging** | Hydrate, then keep the target in sync with a live stream of source changes. |
| **Migration** | Hydrate source → target, then optionally delete the source cache. Completion is observable by watching for the source's `DELETE_CACHE` event. |
| **Caches *and* counters** | Both cache kinds are first-class (`kind: cache | counter`). |
| **Any transport, per endpoint** | Source and target independently pick HTTP+WS, bidi WS, or Aeron (UDP/IPC). |
| **Multi-bridge** | Many bridges per process/pod, created and torn down at runtime over REST. |

---

## 2. What the embedded client gives us (and its asymmetries)

Three interchangeable clients, each with the same *logical* operations:

| Transport | Type | Constructor | Build |
|---|---|---|---|
| HTTP + WebSocket | `AeronCacheClient` | `new(base_url, ws_url)` | pure Rust |
| Bidirectional WS | `AeronBidiClient` | `connect(ws_url)` | pure Rust |
| Aeron SBE gateway | `AeronGatewayClient` | `connect(aeron_dir, host)` / `connect_ipc(aeron_dir)` | **C toolchain** |

Primitives the bridge is built on:

- **Snapshot:** `get_cache_items(cache_id) -> Vec<CacheItem>` (all three transports).
- **Streaming:** `subscribe*(cache_id, hydrate, listener)` → a background subscription
  handle that unsubscribes on drop. With `hydrate = true` the server **replays the
  current contents as `ADD_ITEM` events, then continues streaming** live changes.
  The library auto-reconnects and replays the subscription.
- **Events** (`UpdateEventType`): `ADD_ITEM`, `REMOVE_ITEM`, `PATCH_ITEM`
  (RFC 7386 JSON merge), `CLEAR_CACHE`, `DELETE_CACHE`.
- **Batched writes:** `bulk_ops(BulkCacheOpsRequest{ operations })` with
  `AddItem` / `SetCounter` / … — the efficient hydration path.

### 2.1 Asymmetries we must design around

These are **verified against the library source**, not assumed:

1. **`CacheTransport` (the library's unifying trait) is insufficient alone.** It
   covers writes + subscriptions and is implemented for `AeronCacheClient` and
   `AeronGatewayClient` — **but not `AeronBidiClient`**, and it does **not** expose
   `get_cache_items` (snapshot) or `bulk_ops`. So we define our **own**
   `BridgeEndpoint` trait and implement it per concrete client.
2. **Counters carry absolute values on the stream, not deltas.** The library's own
   counter mirror applies every `ADD_ITEM` as `map.insert(key, value)` (overwrite).
   So `increment`/`decrement`/`set` all emit the *resulting absolute value* →
   the bridge mirrors counters with `set_counter(target, key, value)`, which is
   **idempotent and reconnect-safe**. No double-counting.
3. **The Aeron gateway has no counter snapshot and no `clear_counter_cache`.**
   `get_counter_items` and `clear_counter_cache` exist on HTTP + bidi only.
   Consequences:
   - **One-shot counter hydration from an Aeron source is not supported** (no
     snapshot RPC). Use **continuous** mode (hydrate-subscribe streams the snapshot),
     or put HTTP/bidi on the source endpoint. `snapshot_counters` on the Aeron
     endpoint returns a clear `Unsupported` error.
   - A `CLEAR_CACHE` counter event applied to an **Aeron target** is unsupported and
     surfaces as a per-event error (does not silently succeed).

---

## 3. Domain model

```
Bridge    = { id, name?, kind, source, target, mode, migrate?, filter?, batch }
kind      = cache | counter
mode      = one_shot | continuous | migrate
Endpoint  = { transport, cacheId }
transport = http  { baseUrl, wsUrl }
          | bidi  { wsUrl }
          | aeron { media: udp|ipc, aeronDir, host?, requestStream?, responseStream? }
migrate   = { deleteSource: bool, deleteWhen: on_complete }
filter    = { keys?: [...], keyPrefix?: ... }      # optional; maps to subscribe key filter
batch     = { maxItems: 500, maxDelayMs: 50 }
```

Source and target choose transports **independently**. The REST `BridgeSpec` body
is the JSON twin of one `bridges:` entry in the YAML config — one schema everywhere.

---

## 4. Bridge semantics

**One-shot (`one_shot`).** `source.snapshot()` → chunk into `bulk_ops(AddItem…)` on
the target. Ordering-free, idempotent (put-by-key). *(Counter source over Aeron:
unsupported — see §2.1.3.)*

**Continuous (`continuous`).** `source.subscribe(hydrate = true, …)`. Each event maps
to a target op:

| Source event | Cache target op | Counter target op |
|---|---|---|
| `ADD_ITEM`    | `put_item`    | `set_counter` (absolute) |
| `PATCH_ITEM`  | `patch_item`  | — |
| `REMOVE_ITEM` | `delete_item` | `delete_counter` |
| `CLEAR_CACHE` | `clear_cache` | `clear_counter_cache` (HTTP/bidi only) |
| `DELETE_CACHE`| `delete_cache` + terminal signal | `delete_counter_cache` + signal |

Per-key ordering is preserved by a single ordered apply path. **On reconnect the
bridge re-hydrates** (snapshot) to re-converge, because the gateway replicates
*state*, not a replayable log. *(Scaffold: per-event apply; coalescing writes into
`bulk_ops` and re-hydrate-on-reconnect are the first planned optimizations — see §9.)*

**Migrate (`migrate`).** Hydrate (one-shot, or continuous drain to catch late
writes) → optionally `delete_cache(source)`. Completion is observable exactly as a
monitor subscribed to the source sees the `DELETE_CACHE` event; the bridge surfaces
it as the terminal `Completed` state.

---

## 5. Architecture

```
            ┌──────────── REST API (axum / tokio) ───────────┐
CLI ──────► │  POST/GET/DELETE /api/v1/bridges  + /migrations │
YAML ─────► └───────────────────────┬─────────────────────────┘
                                     ▼
                           BridgeRegistry   (many bridges, in-memory)
                                     │  create (spawn) / remove (stop+join) / status
                 ┌───────────────────┼───────────────────┐
                 ▼                   ▼                   ▼
            Bridge engine       Bridge engine        Bridge engine   (one OS thread each)
          ┌──────────────────────────────────────┐
          │ hydrate (snapshot → bulk)             │
          │ subscribe(source) ─► apply(target)    │
          └───────────────────┬──────────────────┘
                              ▼
               BridgeEndpoint (trait)  ── http | bidi | aeron(feature)
                               wraps aeron-cache-embedded-client
```

**Runtime model.** The REST server runs on tokio. Each bridge owns an **OS thread**
(the library's subscriptions are synchronous and thread-based) that connects, runs
the hydrate/stream loop, and parks until a stop flag is set. Status/metrics are
`Arc<Mutex<BridgeStatus>>`; teardown sets the stop flag and joins.

**State is ephemeral.** The registry is in-memory. `serve` re-creates `config.bridges`
at boot; REST-created bridges are lost on restart (by decision — stateless pod).

### 5.1 Crate layout

```
src/
  main.rs            # clap entry: serve | run
  config.rs          # YAML config model (+ env), validation
  lib.rs             # module wiring
  endpoint/
    mod.rs           # BridgeEndpoint trait, Subscription, build_endpoint() factory
    http.rs          # impl over AeronCacheClient
    bidi.rs          # impl over AeronBidiClient
    aeron.rs         # impl over AeronGatewayClient   (feature = "aeron")
  bridge/
    mod.rs           # BridgeSpec, EndpointSpec, TransportSpec, enums, BridgeStatus
    event.rs         # unified CacheEvent/CounterEvent + mapping from library events
    engine.rs        # run_bridge: hydrate + stream-apply
    registry.rs      # BridgeRegistry (spawn/stop/list/status)
  api/
    mod.rs           # axum router + State
    routes.rs        # handlers
    models.rs        # request/response DTOs, ApiError
  telemetry.rs       # tracing init, /healthz, /metrics (text)
```

**Aeron is a cargo feature**, and the default build is **pure Rust** (`default = []`):
the HTTP+WS and bidi endpoints only, no C toolchain. Enabling `--features aeron`
turns on the client lib's own `aeron` feature (`rusteron-client` + the Aeron C
client) and the `aeron.rs` endpoint; that path needs a C toolchain (`cmake`,
`libclang`, a C compiler) **and** a `rusteron` release that builds on stable.

> The client lib originally depended on `rusteron-client` *unconditionally*, forcing
> the Aeron C-binding chain on every consumer. That is fixed upstream by gating it
> behind an `aeron` feature (aeron-cache-embedded PR #31); this crate consumes it with
> `default-features = false`. The Aeron path itself builds fine on stable against
> `rusteron-client 0.2.5` (what the lib's own lock/CI use); a fresh consumer resolve
> otherwise pulls `0.2.22`, where `rusteron-code-gen` uses the nightly-only
> `std::hint::cold_path`. We therefore pin `rusteron-client = 0.2.5` in our `Cargo.lock`;
> the lib should constrain its `rusteron-client` version to match (tracked on PR #31).

---

## 6. REST API

```
POST   /api/v1/bridges            # create + start; body = BridgeSpec; 201 → { id }
GET    /api/v1/bridges            # list: spec + state + metrics
GET    /api/v1/bridges/{id}       # status: state, hydrated, applied, errors, lastError
DELETE /api/v1/bridges/{id}       # stop + remove
POST   /api/v1/migrations         # convenience = bridge{ mode: migrate }; 201 → { id }
GET    /healthz                   # liveness
GET    /metrics                   # per-bridge counters (text)
```

Create returns immediately with an `id`; the bridge connects on its worker thread,
so connection failures surface as `state = failed` + `lastError` rather than a slow
HTTP call. State machine: `Pending → Connecting → Hydrating → Streaming →
(Completed | Failed | Stopped)`.

---

## 7. CLI + config

```
aeron-cache-bridge serve --config bridges.yaml     # daemon: REST + config-defined bridges
aeron-cache-bridge run   --spec one-bridge.yaml    # run ONE bridge spec to completion / until Ctrl-C
```

`run` executes any single spec, so it covers one-shot copies **and** migrations
(the spec's `mode` decides); one-shot/migrate exit on completion, continuous runs
until Ctrl-C. (Flag-based `--source/--target` URI shorthands are a planned nicety;
the spec file reuses the exact config types, so there is one schema to learn.)

Example `bridges.yaml`:

```yaml
server:
  restAddr: "0.0.0.0:8080"
bridges:
  - name: orders-hot-to-warm
    kind: cache
    mode: continuous
    source: { transport: { type: aeron, media: ipc, aeronDir: /dev/shm/aeron }, cacheId: orders }
    target: { transport: { type: http, baseUrl: http://warm:7070, wsUrl: ws://warm:7071 }, cacheId: orders }
```

---

## 8. Cross-cutting concerns

- **Backpressure / throughput.** One-shot writes are chunked `bulk_ops`. Continuous
  apply is per-event in the scaffold; coalescing bursts into `bulk_ops` (size/time
  triggered via a bounded channel) is the first optimization (§9).
- **Idempotency / at-least-once.** put / delete / patch-merge are retry-safe; counter
  mirroring uses absolute `set` (also retry-safe). Increments are never replayed.
- **Resilience.** Library auto-reconnects subscriptions; planned: re-hydrate on
  reconnect to re-converge; retry-with-backoff on target write failure.
- **Observability.** `tracing` logs + `/metrics` (hydrated, applied, errors, state)
  per bridge. A Prometheus exposition format is a later addition.
- **Security.** TLS/auth are terminated at the gateways / a proxy; the bridge holds
  no credentials of its own in v1. Revisit if gateways require per-connection auth.

---

## 9. Roadmap (post-scaffold)

1. Coalesce continuous writes into `bulk_ops` (bounded channel + size/time trigger).
2. Re-hydrate-on-reconnect for convergence after a stream gap.
3. Key filtering wired through to `subscribe` key filters and snapshot filtering.
4. Retry-with-backoff + dead-letter accounting on target write failures.
5. Prometheus `/metrics`, structured per-bridge spans.
6. Flag-based `bridge` / `migrate` CLI shorthands with endpoint URIs.
7. Optional continuous-drain phase for migrations (catch late writes before delete).
```

