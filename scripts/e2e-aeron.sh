#!/usr/bin/env bash
# End-to-end test for the cache bridge over the **aeron** transport (SBE-over-Aeron, UDP).
#
# Aeron is UDP and `kubectl port-forward` is TCP-only, so — unlike bidi/http — the client
# can't run on the host against a forwarded port. Instead this builds the e2e test into a
# container and runs it as a Job *inside* the cluster, dialing the aeron-gateway Service
# directly over the pod network (the same approach the patterns repo's own exerciser uses).
#
# Runs the same locally (minikube) and in CI (kind).
#
# Env:
#   CLUSTER       minikube | kind         (default minikube)
#   CACHE_TYPE    ephemeral | clustered   (default ephemeral)
#   PATTERNS_DIR  path to aeron-cache-patterns (default: sibling of this repo)
#   NAMESPACE     k8s namespace           (default aeroncache-patterns)
#   CLUSTER_NAME  minikube profile / kind cluster name (default aeroncache-patterns)
#   IMAGE         image tag to build/load (default aeron-cache-bridge-e2e:local)
#   KEEP          set to 1 to skip teardown
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLUSTER="${CLUSTER:-minikube}"
CACHE_TYPE="${CACHE_TYPE:-ephemeral}"
PATTERNS_DIR="${PATTERNS_DIR:-$REPO_ROOT/../aeron-cache-patterns}"
NAMESPACE="${NAMESPACE:-aeroncache-patterns}"
CLUSTER_NAME="${CLUSTER_NAME:-aeroncache-patterns}"
IMAGE="${IMAGE:-aeron-cache-bridge-e2e:local}"
JOB=aeron-cache-bridge-e2e
WAIT_SECONDS="${WAIT_SECONDS:-360}"

info() { echo "==> $*"; }
fail() { echo "E2E FAILED: $*" >&2; exit 1; }

# Bring a pattern up robustly (see scripts/e2e.sh): split `make up` so the readiness wait
# doesn't race pod creation on a fast (kind) control plane.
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

[ -d "$PATTERNS_DIR" ] || fail "aeron-cache-patterns not found at '$PATTERNS_DIR' (set PATTERNS_DIR)"

cleanup() {
  kubectl delete job "$JOB" -n "$NAMESPACE" --ignore-not-found >/dev/null 2>&1 || true
  if [ "${KEEP:-}" != "1" ]; then
    info "Tearing down the aeron-gateway pattern"
    make -C "$PATTERNS_DIR" down PATTERN=aeron-gateway CLUSTER="$CLUSTER" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

info "Building the e2e image ($IMAGE)"
docker build -f "$REPO_ROOT/docker/e2e-aeron.Dockerfile" -t "$IMAGE" "$REPO_ROOT"

info "Bringing up the 'aeron-gateway' pattern (CLUSTER=$CLUSTER CACHE_TYPE=$CACHE_TYPE)"
pattern_up aeron-gateway

info "Loading the image into the cluster"
case "$CLUSTER" in
  kind) kind load docker-image "$IMAGE" --name "$CLUSTER_NAME" ;;
  minikube) minikube image load "$IMAGE" -p "$CLUSTER_NAME" ;;
  *) fail "unknown CLUSTER '$CLUSTER' (expected minikube|kind)" ;;
esac

info "Launching the in-cluster e2e Job"
kubectl delete job "$JOB" -n "$NAMESPACE" --ignore-not-found >/dev/null 2>&1 || true
sed "s|__E2E_IMAGE__|$IMAGE|" "$REPO_ROOT/k8s/e2e-aeron-job.yaml" | kubectl apply -f -

info "Waiting for the Job to finish (up to ${WAIT_SECONDS}s)"
result=timeout
deadline=$((SECONDS + WAIT_SECONDS))
while [ "$SECONDS" -lt "$deadline" ]; do
  succeeded=$(kubectl get job "$JOB" -n "$NAMESPACE" -o jsonpath='{.status.succeeded}' 2>/dev/null || true)
  failed=$(kubectl get job "$JOB" -n "$NAMESPACE" -o jsonpath='{.status.failed}' 2>/dev/null || true)
  [ "$succeeded" = "1" ] && { result=pass; break; }
  [ -n "$failed" ] && [ "$failed" != "0" ] && { result=fail; break; }
  sleep 5
done

echo "----- e2e Job logs -----"
kubectl logs -n "$NAMESPACE" "job/$JOB" || true
echo "------------------------"

[ "$result" = pass ] || fail "aeron e2e Job result: $result"
info "E2E PASSED (aeron)"
