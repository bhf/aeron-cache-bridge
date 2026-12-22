# Aeron Cache Bridge

![img.png](https://raw.githubusercontent.com/bhf/aeron-cache/refs/heads/main/docs/images/header.png)

[![CI](https://github.com/bhf/aeron-cache-bridge/actions/workflows/ci.yml/badge.svg)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/ci.yml)
[![E2E (bidi)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/e2e-bidi.yml/badge.svg)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/e2e-bidi.yml)
[![E2E (http)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/e2e-http.yml/badge.svg)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/e2e-http.yml)
[![E2E (aeron)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/e2e-aeron.yml/badge.svg)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/e2e-aeron.yml)
[![Release](https://github.com/bhf/aeron-cache-bridge/actions/workflows/release.yml/badge.svg)](https://github.com/bhf/aeron-cache-bridge/actions/workflows/release.yml)

Bridge and migrate data between Aeron caches across any supported gateway transport.
A single process runs **many bridges** concurrently, driven by a **REST API**, a
**YAML config**, or **CLI one-shots**. It connects through the
[`aeron-cache-embedded`](https://github.com/bhf/aeron-cache-embedded) Rust client, so
the backends may be clustered, ephemeral, or near-caches — it only speaks the gateways.

## What it does

- **One-shot hydration** — copy a source cache into a target, once.
- **Continuous bridging** — hydrate, then keep the target in sync with the live stream.
- **Migration** — hydrate, then optionally delete the source (completion is observable
  via the source's `DELETE_CACHE` event).
- **Hash verification** — set `verify: true` on a one-shot or migration bridge to compare
  the source and target cache **content hashes** after hydration. A mismatch fails the
  bridge; in migration mode the check runs **before** any source delete, so a bad copy
  never costs the source data. The hashes and verdict appear in the bridge status
  (`sourceHash` / `targetHash` / `verified`).
- **Caches and counters**, over **HTTP+WS**, **bidi WS**, or **Aeron** (UDP/IPC) —
  source and target chosen independently.

## Build

> **Prerequisite:** the Aeron client is built from C, so you need a **C compiler**,
> **CMake**, and **libclang** (for bindgen) on the build host — required even without
> the Aeron transport, because the underlying client always builds it.

```bash
cargo build --release
```

## Run

Daemon (REST API + config-defined bridges):

```bash
aeron-cache-bridge serve --config bridges.yaml
```

Single one-off bridge or migration from a spec file:

```bash
aeron-cache-bridge run --spec examples/migrate-cache.yaml
```

## Container image

Published to **`ghcr.io/bhf/aeron-cache-bridge`** (built with `--features aeron`, so all
transports work) by [`release.yml`](.github/workflows/release.yml): push a `v*` tag to cut a
release (`vX.Y.Z`, `X.Y`, `latest`), or run the workflow manually for an on-demand build.

```bash
docker run --rm -p 8080:8080 \
  -v "$PWD/bridges.yaml:/etc/aeron-cache-bridge/bridges.yaml:ro" \
  ghcr.io/bhf/aeron-cache-bridge:latest
# default CMD: serve --config /etc/aeron-cache-bridge/bridges.yaml
```

In Kubernetes (e.g. an `aeron-cache-patterns` pattern): mount the config from a ConfigMap and
expose port 8080. The **http/bidi** transports need nothing else. The **aeron** transport needs
an Aeron **media driver** reachable at its `aeronDir` — run one as a sidecar sharing that
directory (an `emptyDir`), exactly as the gateway pods do.

## REST API

```
POST   /api/v1/bridges        # create + start a bridge (body = BridgeSpec) → { id }
GET    /api/v1/bridges        # list bridges with state + metrics
GET    /api/v1/bridges/:id    # one bridge's status
DELETE /api/v1/bridges/:id    # stop + remove
POST   /api/v1/migrations     # convenience: a bridge with mode = migrate
GET    /healthz  /metrics
GET    /openapi.json  /openapi.yaml   # OpenAPI 3.1 spec
```

The `BridgeSpec` JSON body is the same shape as one entry under `bridges:` in the
config file — see [`bridges.yaml`](bridges.yaml) and
[`examples/`](examples/).

The API is described by an **OpenAPI 3.1** document generated from the handlers and types
(so it can't drift): committed at [`docs/openapi.yaml`](docs/openapi.yaml), served live at
`/openapi.json` and `/openapi.yaml`, and dumpable with `aeron-cache-bridge openapi [--format json]`.

## Testing

Unit/lint builds run in [CI](.github/workflows/ci.yml) (pure Rust, plus an `--features aeron`
build). Each **transport** has its own end-to-end job that stands up a real gateway from
[`aeron-cache-patterns`](https://github.com/bhf/aeron-cache-patterns) (public images; minikube
locally, kind in CI) and bridges `src → dst`, asserting one-shot and continuous both converge:

| Transport | Workflow | Pattern | How |
|---|---|---|---|
| bidi  | [`e2e-bidi.yml`](.github/workflows/e2e-bidi.yml)   | `ws`           | port-forward + host test |
| http  | [`e2e-http.yml`](.github/workflows/e2e-http.yml)   | `full-stack`   | port-forward + host test |
| aeron | [`e2e-aeron.yml`](.github/workflows/e2e-aeron.yml) | `aeron-gateway`| in-cluster Job over UDP\* |

\* Aeron is UDP and `kubectl port-forward` is TCP-only, so the aeron e2e builds the test into
a container ([`docker/e2e-aeron.Dockerfile`](docker/e2e-aeron.Dockerfile)) and runs it as a
[Job](k8s/e2e-aeron-job.yaml) inside the cluster, dialing the gateway over the pod network.

Run locally (needs minikube/kubectl/helm, and a sibling `../aeron-cache-patterns` checkout):

```bash
TRANSPORT=bidi bash scripts/e2e.sh     # or TRANSPORT=http
bash scripts/e2e-aeron.sh              # aeron (also needs docker)
```

The `tests/e2e.rs` tests themselves are gated by `BRIDGE_E2E=1`, so a normal `cargo test`
compiles but skips them.
