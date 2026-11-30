#!/usr/bin/env bash
# End-to-end test for the cache bridge against a real Aeron Cache gateway, over a
# port-forwardable (TCP) transport: `bidi` or `http`.
#
# Stands up the matching aeron-cache-patterns pattern, port-forwards its interface(s),
# and runs the gated `tests/e2e.rs` against it. Runs the same locally (minikube, the
# default) and in CI (kind). Pure Rust: no C toolchain, no `aeron` feature.
#
# The `aeron` transport is UDP and cannot be port-forwarded (kubectl port-forward is
# TCP-only), so it runs in-cluster instead — see scripts/e2e-aeron.sh.
#
# Env:
#   TRANSPORT     bidi | http             (default bidi)
#   E2E_TEST      cargo integration test target: `e2e` (transport matrix, default) or
#                 `cli_e2e` (drives the compiled binary's CLI)
#   CLUSTER       minikube | kind         (default minikube)
#   CACHE_TYPE    ephemeral | clustered   (default ephemeral)
#   PATTERNS_DIR  path to aeron-cache-patterns (default: sibling of this repo)
#   NAMESPACE     k8s namespace           (default aeroncache-patterns)
#   KEEP          set to 1 to skip teardown
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TRANSPORT="${TRANSPORT:-bidi}"
E2E_TEST="${E2E_TEST:-e2e}"
CLUSTER="${CLUSTER:-minikube}"
CACHE_TYPE="${CACHE_TYPE:-ephemeral}"
PATTERNS_DIR="${PATTERNS_DIR:-$REPO_ROOT/../aeron-cache-patterns}"
NAMESPACE="${NAMESPACE:-aeroncache-patterns}"

info() { echo "==> $*"; }
fail() { echo "E2E FAILED: $*" >&2; exit 1; }

# Bring a pattern up robustly. `make up` bundles deploy + a `kubectl wait --all` that
# races pod creation on a fast (kind) control plane ("no matching resources found"), so
# we split it: create the cluster, deploy, then wait for pods to exist before Ready.
pattern_up() {
  local pattern="$1"
  info "Creating the cluster (CLUSTER=$CLUSTER)"
  make -C "$PATTERNS_DIR" cluster-up PATTERN="$pattern" CLUSTER="$CLUSTER"
  info "Deploying '$pattern' (CACHE_TYPE=$CACHE_TYPE)"
  make -C "$PATTERNS_DIR" deploy PATTERN="$pattern" CACHE_TYPE="$CACHE_TYPE"
  info "Waiting for pods to be created"
  for _ in $(seq 1 30); do
    [ "$(kubectl get pods -n "$NAMESPACE" --no-headers 2>/dev/null | grep -c .)" -gt 0 ] && break
    sleep 2
  done
  info "Waiting for pods to be Ready"
  kubectl wait -n "$NAMESPACE" --for=condition=ready pod --all --timeout=300s
}

# Pattern + port-forwards per transport.
#   bidi: the `ws` pattern (svc/aeroncache-ws:7071 serves /api/ws/v1/bidi).
#   http: the `full-stack` pattern (http commands on 7070 + ws streaming on 7071).
case "$TRANSPORT" in
  bidi)
    PATTERN=ws
    FORWARDS=("svc/aeroncache-ws:7071:7071")
    TEST_ENV=(BRIDGE_E2E_TRANSPORT=bidi BRIDGE_E2E_WS_URL=ws://localhost:7071)
    READY_URL="http://localhost:7071/readiness/"
    ;;
  http)
    PATTERN=full-stack
    FORWARDS=("svc/aeroncache-http:7070:7070" "svc/aeroncache-ws:7071:7071")
    TEST_ENV=(BRIDGE_E2E_TRANSPORT=http BRIDGE_E2E_HTTP_URL=http://localhost:7070 BRIDGE_E2E_WS_URL=ws://localhost:7071)
    READY_URL="http://localhost:7070/readiness/"
    ;;
  aeron)
    fail "the aeron transport is UDP and cannot be port-forwarded; use scripts/e2e-aeron.sh"
    ;;
  *)
    fail "unknown TRANSPORT '$TRANSPORT' (expected bidi|http)"
    ;;
esac

[ -d "$PATTERNS_DIR" ] || fail "aeron-cache-patterns not found at '$PATTERNS_DIR' (set PATTERNS_DIR)"

PF_PIDS=()
cleanup() {
  for p in "${PF_PIDS[@]:-}"; do kill "$p" >/dev/null 2>&1 || true; done
  if [ "${KEEP:-}" != "1" ]; then
    info "Tearing down the $PATTERN pattern"
    make -C "$PATTERNS_DIR" down PATTERN="$PATTERN" CLUSTER="$CLUSTER" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

info "Bringing up '$PATTERN' (TRANSPORT=$TRANSPORT CLUSTER=$CLUSTER CACHE_TYPE=$CACHE_TYPE)"
pattern_up "$PATTERN"

for f in "${FORWARDS[@]}"; do
  svc="${f%%:*}"; rest="${f#*:}"; local_port="${rest%%:*}"; remote_port="${rest#*:}"
  info "Port-forwarding $svc $local_port:$remote_port"
  kubectl port-forward -n "$NAMESPACE" "$svc" "$local_port:$remote_port" >/dev/null 2>&1 &
  PF_PIDS+=($!)
done

info "Waiting for the gateway to answer ($READY_URL)"
curl --fail --silent --show-error --retry 20 --retry-delay 2 --retry-connrefused \
  "$READY_URL" >/dev/null || fail "gateway readiness never came up"

info "Running the bridge e2e tests (test=$E2E_TEST, $TRANSPORT)"
cd "$REPO_ROOT"
env BRIDGE_E2E=1 "${TEST_ENV[@]}" \
  cargo test --test "$E2E_TEST" -- --nocapture --test-threads=1

info "E2E PASSED (test=$E2E_TEST, $TRANSPORT)"
