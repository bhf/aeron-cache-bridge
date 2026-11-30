# Image for the aeron-transport e2e: the bridge e2e test built with `e2e-aeron`
# (the Aeron SBE client + an in-process Aeron media driver). The Aeron transport is
# UDP and cannot be port-forwarded, so this runs as a Job inside the cluster, dialing
# the gateway Service directly over the pod network.
#
# Build from the repo root:
#   docker build -f docker/e2e-aeron.Dockerfile -t aeron-cache-bridge-e2e:local .
FROM rust:1-bookworm

# rusteron builds the Aeron C client + media driver via cmake and bindgen (libclang).
# The Aeron C build requires CMake >= 3.30, but Debian bookworm's apt ships 3.25, so we
# install an upstream CMake binary instead. (make/gcc/curl come from the rust base image.)
ARG CMAKE_VERSION=3.30.5
RUN apt-get update \
 && apt-get install -y --no-install-recommends clang libclang-dev libbsd-dev uuid-dev \
 && rm -rf /var/lib/apt/lists/* \
 && curl -fsSL "https://github.com/Kitware/CMake/releases/download/v${CMAKE_VERSION}/cmake-${CMAKE_VERSION}-linux-x86_64.tar.gz" \
    | tar -xz -C /opt \
 && ln -sf "/opt/cmake-${CMAKE_VERSION}-linux-x86_64/bin/cmake" /usr/local/bin/cmake \
 && cmake --version

# rusteron's codegen runs rustfmt over the generated bindings.
RUN rustup component add rustfmt

WORKDIR /app
COPY . .

# Pre-compile the e2e test (and the Aeron C client + media driver) so the Job starts
# quickly and needs no network at run time.
RUN cargo test --no-run --features e2e-aeron --test e2e

ENV BRIDGE_E2E=1 \
    BRIDGE_E2E_TRANSPORT=aeron

# Reruns the already-built test binary.
ENTRYPOINT ["cargo", "test", "--features", "e2e-aeron", "--test", "e2e", "--", "--test-threads=1", "--nocapture"]
