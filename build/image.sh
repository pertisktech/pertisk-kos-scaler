#!/usr/bin/env bash
# Build and optionally push the pertisk-kos-scaler image (single- or multi-arch).
#
# Usage:
#   ./build/image.sh [VERSION]
#   PUSH=1 ./build/image.sh 1.2.5
#   PLATFORMS=linux/amd64,linux/arm64 PUSH=1 ./build/image.sh
#
# PUSH=1 defaults to linux/amd64,linux/arm64 so registry tags stay multi-arch.
# The Dockerfile compiles on BUILDPLATFORM and cross-builds the other arch, so
# rustc does not run under QEMU.
# Image: ${IMAGE}:${VERSION}

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

VERSION="${VERSION:-${1:-0.1.0}}"
IMAGE="${IMAGE:-registry.tools.thaidevops.co/pertisksoft/pertisk-kos-scaler}"
DOCKERFILE="${DOCKERFILE:-Dockerfile}"
DEFAULT_PLATFORMS="${DEFAULT_PLATFORMS:-linux/amd64,linux/arm64}"
PLATFORMS="${PLATFORMS:-}"
PUSH="${PUSH:-${BUILD_PUSH:-}}"
BUILDER_NAME="${BUILDER_NAME:-pertisk-kos-scaler}"
CACHE_DIR="${CACHE_DIR:-.buildx-cache/image}"
CACHE_IMAGE="${CACHE_IMAGE:-${IMAGE}:buildcache}"
PROVENANCE="${PROVENANCE:-false}"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)}"

if [ -n "$PUSH" ] && [ -z "$PLATFORMS" ]; then
  PLATFORMS="$DEFAULT_PLATFORMS"
fi

export DOCKER_BUILDKIT=1

if ! docker buildx inspect "$BUILDER_NAME" >/dev/null 2>&1; then
  echo "Creating buildx builder '$BUILDER_NAME'..."
  docker buildx create --name "$BUILDER_NAME" --driver docker-container --bootstrap
fi
docker buildx use "$BUILDER_NAME" >/dev/null

cache_args=(
  --cache-from "type=registry,ref=${CACHE_IMAGE}"
  --cache-from "type=registry,ref=${IMAGE}:latest"
  --cache-to "type=registry,ref=${CACHE_IMAGE},mode=max,ignore-error=true"
)

build_args=(
  --build-arg "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}"
)

echo "Building ${IMAGE}:${VERSION} platforms='${PLATFORMS:-native}' push=${PUSH:-0} cargo_jobs=${CARGO_BUILD_JOBS}"

if [ -n "$PLATFORMS" ]; then
  if [ -z "$PUSH" ]; then
    echo "Error: multi-arch build requires PUSH=1 (manifest cannot be loaded locally)." >&2
    exit 1
  fi
  docker buildx build --builder "$BUILDER_NAME" --platform "$PLATFORMS" -f "$DOCKERFILE" \
    "${cache_args[@]}" \
    "${build_args[@]}" \
    --provenance="$PROVENANCE" \
    -t "${IMAGE}:${VERSION}" \
    -t "${IMAGE}:v${VERSION}" \
    -t "${IMAGE}:latest" \
    --push \
    .
  echo "Pushed multi-arch (${PLATFORMS}): ${IMAGE}:${VERSION}"
  docker buildx imagetools inspect "${IMAGE}:${VERSION}" || true
else
  case "$(uname -m)" in
    x86_64|amd64) NATIVE_PLATFORM=linux/amd64 ;;
    aarch64|arm64) NATIVE_PLATFORM=linux/arm64 ;;
    *) echo "Error: unsupported native arch: $(uname -m)" >&2; exit 1 ;;
  esac
  docker buildx build --builder "$BUILDER_NAME" --platform "$NATIVE_PLATFORM" --load -f "$DOCKERFILE" \
    "${build_args[@]}" \
    --provenance="$PROVENANCE" \
    -t "${IMAGE}:${VERSION}" \
    -t "${IMAGE}:latest" \
    .
  if [ -n "$PUSH" ]; then
    docker push "${IMAGE}:${VERSION}"
    docker push "${IMAGE}:latest"
    echo "Pushed: ${IMAGE}:${VERSION}"
  else
    echo "Built locally: ${IMAGE}:${VERSION}"
  fi
fi
