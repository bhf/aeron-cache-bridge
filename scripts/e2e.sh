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
#   CLUSTER       minikube | kind         (default minikube)
#   CACHE_TYPE    ephemeral | clustered   (default ephemeral)
#   PATTERNS_DIR  path to aeron-cache-patterns (default: sibling of this repo)
#   NAMESPACE     k8s namespace           (default aeroncache-patterns)
#   KEEP          set to 1 to skip teardown
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TRANSPORT="${TRANSPORT:-bidi}"
CLUSTER="${CLUSTER:-minikube}"
CACHE_TYPE="${CACHE_TYPE:-ephemeral}"
PATTERNS_DIR="${PATTERNS_DIR:-$REPO_ROOT/../aeron-cache-patterns}"
NAMESPACE="${NAMESPACE:-aeroncache-patterns}"

info() { echo "==> $*"; }
fail() { echo "E2E FAILED: $*" >&2; exit 1; }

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
make -C "$PATTERNS_DIR" up PATTERN="$PATTERN" CACHE_TYPE="$CACHE_TYPE" CLUSTER="$CLUSTER"

for f in "${FORWARDS[@]}"; do
  svc="${f%%:*}"; rest="${f#*:}"; local_port="${rest%%:*}"; remote_port="${rest#*:}"
  info "Port-forwarding $svc $local_port:$remote_port"
  kubectl port-forward -n "$NAMESPACE" "$svc" "$local_port:$remote_port" >/dev/null 2>&1 &
  PF_PIDS+=($!)
done

info "Waiting for the gateway to answer ($READY_URL)"
curl --fail --silent --show-error --retry 20 --retry-delay 2 --retry-connrefused \
  "$READY_URL" >/dev/null || fail "gateway readiness never came up"

info "Running the bridge e2e tests ($TRANSPORT)"
cd "$REPO_ROOT"
env BRIDGE_E2E=1 "${TEST_ENV[@]}" \
  cargo test --test e2e -- --nocapture --test-threads=1

info "E2E PASSED ($TRANSPORT)"
