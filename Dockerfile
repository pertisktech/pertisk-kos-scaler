# syntax=docker/dockerfile:1.7
# Compile on BUILDPLATFORM (native rustc). The other arch is cross-built with
# cargo-zigbuild so CI does not run rustc under QEMU.

ARG RUST_IMAGE=rust:1-alpine
FROM --platform=$BUILDPLATFORM ${RUST_IMAGE} AS rust-builder

ARG TARGETARCH
ARG BUILDARCH
ARG CARGO_BUILD_JOBS

WORKDIR /app

RUN set -eux; \
    target_arch="${TARGETARCH:-}"; \
    build_arch="${BUILDARCH:-}"; \
    if [ -z "$target_arch" ] || [ -z "$build_arch" ]; then \
      case "$(uname -m)" in \
        x86_64|amd64) native=amd64 ;; \
        aarch64|arm64) native=arm64 ;; \
        *) echo "unsupported build arch $(uname -m)" >&2; exit 1 ;; \
      esac; \
      target_arch="${target_arch:-$native}"; \
      build_arch="${build_arch:-$native}"; \
    fi; \
    case "$target_arch" in \
      amd64) triple=x86_64-unknown-linux-musl ;; \
      arm64) triple=aarch64-unknown-linux-musl ;; \
      *) echo "unsupported TARGETARCH=${target_arch}" >&2; exit 1 ;; \
    esac; \
    apk add --no-cache musl-dev pkgconf gcc file; \
    rustup target add "$triple"; \
    printf '%s\n%s\n%s\n' "$triple" "$target_arch" "$build_arch" > /rust-target; \
    if [ "$target_arch" != "$build_arch" ]; then \
      apk add --no-cache zig; \
      cargo install cargo-zigbuild --locked; \
    fi

COPY Cargo.toml Cargo.lock ./
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked,id=pertisk-kos-scaler-registry \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked,id=pertisk-kos-scaler-git \
    set -eux; \
    triple="$(sed -n '1p' /rust-target)"; \
    target_arch="$(sed -n '2p' /rust-target)"; \
    build_arch="$(sed -n '3p' /rust-target)"; \
    mkdir src; \
    echo 'fn main() {}' > src/main.rs; \
    if [ -n "${CARGO_BUILD_JOBS:-}" ]; then export CARGO_BUILD_JOBS; fi; \
    if [ "$target_arch" != "$build_arch" ]; then \
      cargo zigbuild --release --locked --target "$triple"; \
    else \
      cargo build --release --locked --target "$triple"; \
    fi; \
    rm -rf src

COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked,id=pertisk-kos-scaler-registry \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked,id=pertisk-kos-scaler-git \
    set -eux; \
    triple="$(sed -n '1p' /rust-target)"; \
    target_arch="$(sed -n '2p' /rust-target)"; \
    build_arch="$(sed -n '3p' /rust-target)"; \
    if [ -n "${CARGO_BUILD_JOBS:-}" ]; then export CARGO_BUILD_JOBS; fi; \
    touch src/main.rs; \
    if [ "$target_arch" != "$build_arch" ]; then \
      cargo zigbuild --release --locked --target "$triple"; \
    else \
      cargo build --release --locked --target "$triple"; \
    fi; \
    cp "target/${triple}/release/pertisk-kos-scaler" /pertisk-kos-scaler; \
    file /pertisk-kos-scaler; \
    case "$target_arch" in \
      amd64) file /pertisk-kos-scaler | grep -Eq 'x86-64|Intel 80386' ;; \
      arm64) file /pertisk-kos-scaler | grep -Eq 'aarch64|ARM' ;; \
    esac

FROM alpine:3.20

RUN apk add --no-cache ca-certificates \
    && addgroup -g 101 -S appgroup \
    && adduser -u 100 -S -G appgroup -H -D appuser \
    && mkdir -p /var/lib/pertisk-kos-scaler \
    && chown appuser:appgroup /var/lib/pertisk-kos-scaler

COPY --from=rust-builder /pertisk-kos-scaler /usr/local/bin/pertisk-kos-scaler

USER appuser
ENV RUST_LOG=info
ENV PERTISK_KOS_SCALER_STATE_DIR=/var/lib/pertisk-kos-scaler
ENTRYPOINT ["/usr/local/bin/pertisk-kos-scaler"]
