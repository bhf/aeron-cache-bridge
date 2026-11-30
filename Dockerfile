# Production image for the Aeron Cache Bridge daemon.
#
# Built with `--features aeron`, so it supports every transport (http, bidi, aeron).
# Published to ghcr.io/bhf/aeron-cache-bridge by .github/workflows/release.yml.
#
#   docker build -t ghcr.io/bhf/aeron-cache-bridge:dev .
#
# http/bidi need no extra infrastructure. For the aeron transport the client needs an
# Aeron media driver reachable at its configured aeron-dir — run one as a sidecar
# sharing that directory (e.g. the aeroncache media-driver image + an emptyDir).

# ---- builder ----
FROM rust:1-bookworm AS builder
# rusteron builds the Aeron C client via cmake + bindgen. The Aeron C build needs
# CMake >= 3.30 (bookworm apt ships 3.25), rustfmt (codegen), and libbsd/libuuid.
ARG CMAKE_VERSION=3.30.5
RUN apt-get update \
 && apt-get install -y --no-install-recommends clang libclang-dev libbsd-dev uuid-dev \
 && rm -rf /var/lib/apt/lists/* \
 && curl -fsSL "https://github.com/Kitware/CMake/releases/download/v${CMAKE_VERSION}/cmake-${CMAKE_VERSION}-linux-x86_64.tar.gz" \
    | tar -xz -C /opt \
 && ln -sf "/opt/cmake-${CMAKE_VERSION}-linux-x86_64/bin/cmake" /usr/local/bin/cmake \
 && rustup component add rustfmt

WORKDIR /app
COPY . .
RUN cargo build --release --features aeron \
 && mkdir -p /out/lib \
 && find target/release -name 'libaeron*.so*' -exec cp -av {} /out/lib/ \;

# ---- runtime ----
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libbsd0 libuuid1 \
 && rm -rf /var/lib/apt/lists/*
# The aeron client links libaeron.so (built by rusteron) by SONAME, so ship it on the
# library path.
COPY --from=builder /out/lib/ /usr/local/lib/
COPY --from=builder /app/target/release/aeron-cache-bridge /usr/local/bin/aeron-cache-bridge
RUN ldconfig

# REST API (default rest_addr is 0.0.0.0:8080).
EXPOSE 8080
ENTRYPOINT ["aeron-cache-bridge"]
CMD ["serve", "--config", "/etc/aeron-cache-bridge/bridges.yaml"]
