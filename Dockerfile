# syntax=docker/dockerfile:1.7
# MonitorLab hub image: web console + hub + bundled agents (Linux x86-64 and ARM64 static musl, Windows x64).
# Multi-arch (amd64 + arm64): docker buildx build --platform linux/amd64,linux/arm64 -t monitorlab-hub .
# Build:  docker build -t monitorlab-hub .
# Behind a registry mirror: docker build --build-arg REGISTRY=mirror.gcr.io/library -t monitorlab-hub .
ARG REGISTRY=docker.io/library

# ---------------------------------------------------------------- web console
FROM --platform=$BUILDPLATFORM ${REGISTRY}/node:22-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# ---------------------------------------------------------------- agents (built once, shipped in every image)
# Linux x86-64 + ARM64 (static musl) and Windows x64. Cross compilers for the "other" CPU are installed so this
# works on an x86 or an ARM build machine.
FROM --platform=$BUILDPLATFORM ${REGISTRY}/rust:1-bookworm AS agents
ARG GIT_SHA=""
ENV MONITORLAB_BUILD=${GIT_SHA}
RUN apt-get update \
 && apt-get install -y --no-install-recommends musl-tools gcc-mingw-w64-x86-64 \
      gcc-aarch64-linux-gnu libc6-dev-arm64-cross gcc-x86-64-linux-gnu libc6-dev-amd64-cross \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnu
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=monitorlab-agents \
    set -e; \
    if [ "$(uname -m)" = "x86_64" ]; then \
      export CC_aarch64_unknown_linux_musl=aarch64-linux-gnu-gcc CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=aarch64-linux-gnu-gcc; \
    else \
      export CC_x86_64_unknown_linux_musl=x86_64-linux-gnu-gcc CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=x86_64-linux-gnu-gcc; \
    fi; \
    cargo build --release --locked -p monitorlab-agent --target x86_64-unknown-linux-musl; \
    cargo build --release --locked -p monitorlab-agent --target aarch64-unknown-linux-musl; \
    cargo build --release --locked -p monitorlab-agent --target x86_64-pc-windows-gnu; \
    mkdir -p /out/agents; \
    cp target/x86_64-unknown-linux-musl/release/monitorlab-agent /out/agents/monitorlab-agent-linux-amd64; \
    cp target/aarch64-unknown-linux-musl/release/monitorlab-agent /out/agents/monitorlab-agent-linux-arm64; \
    cp target/x86_64-pc-windows-gnu/release/monitorlab-agent.exe /out/agents/monitorlab-agent-windows-amd64.exe

# ---------------------------------------------------------------- hub (one build per target CPU, cross-compiled when needed)
FROM --platform=$BUILDPLATFORM ${REGISTRY}/rust:1-bookworm AS hub
ARG TARGETARCH
ARG GIT_SHA=""
ENV MONITORLAB_BUILD=${GIT_SHA}
RUN apt-get update \
 && apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross gcc-x86-64-linux-gnu libc6-dev-amd64-cross \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY deploy ./deploy
COPY --from=web /src/web/dist ./web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=monitorlab-hub-${TARGETARCH} \
    set -e; \
    case "$TARGETARCH" in arm64) T=aarch64-unknown-linux-gnu; X=aarch64-linux-gnu-gcc;; *) T=x86_64-unknown-linux-gnu; X=x86_64-linux-gnu-gcc;; esac; \
    case "$(uname -m)" in aarch64) H=arm64;; *) H=amd64;; esac; \
    if [ "$H" != "${TARGETARCH:-$H}" ]; then \
      export CC_$(echo $T | tr - _)=$X CARGO_TARGET_$(echo $T | tr a-z- A-Z_)_LINKER=$X; \
    fi; \
    cargo build --release --locked -p monitorlab-hub --target "$T"; \
    mkdir -p /out; cp "target/$T/release/monitorlab-hub" /out/monitorlab-hub

# ---------------------------------------------------------------- helm (chart install, upgrade and rollback from the console)
FROM --platform=$BUILDPLATFORM ${REGISTRY}/debian:bookworm-slim AS helm
ARG TARGETARCH
ARG HELM_VERSION=v3.22.2
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
RUN set -e; \
    case "$TARGETARCH" in \
      arm64) A=arm64; S=1206981b10ab2ec836a94c9b9041712baf465d58bf89841d57366d4e04c80e7d;; \
      *) A=amd64; S=ceb5ab7ba9f8e973a79c23fe68b5932dbf4f943cb2de0679aaf54e68794a9ffd;; \
    esac; \
    curl -fsSL --retry 5 -o /tmp/helm.tgz "https://get.helm.sh/helm-${HELM_VERSION}-linux-$A.tar.gz"; \
    echo "$S  /tmp/helm.tgz" | sha256sum -c -; \
    mkdir -p /out; tar -xzf /tmp/helm.tgz -C /out --strip-components=1 "linux-$A/helm"

# ---------------------------------------------------------------- runtime
FROM ${REGISTRY}/debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates tzdata \
 && rm -rf /var/lib/apt/lists/*
COPY --from=helm /out/helm /usr/local/bin/helm
COPY --from=hub /out/monitorlab-hub /usr/local/bin/monitorlab-hub
COPY --from=agents /out/agents /opt/monitorlab/agents
# macOS agents are built by CI on a Mac runner and dropped into extra-agents/ (empty for local builds).
COPY extra-agents/ /opt/monitorlab/agents/
ENV MONITORLAB_DATA_DIR=/data \
    MONITORLAB_LISTEN=0.0.0.0:8443 \
    MONITORLAB_AGENTS_DIR=/opt/monitorlab/agents
VOLUME ["/data"]
EXPOSE 8443
HEALTHCHECK --interval=30s --timeout=8s --start-period=30s --start-interval=2s --retries=3 \
  CMD ["/usr/local/bin/monitorlab-hub", "healthcheck"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/monitorlab-hub"]
