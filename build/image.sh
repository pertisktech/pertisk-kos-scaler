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
#
# Harbor at registry.tools.thaidevops.co rejects BuildKit blob PUTs with
# digest_invalid. Push each platform through the Docker engine client, then
# publish the multi-arch manifest list.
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
CACHE_IMAGE="${CACHE_IMAGE:-${IMAGE}:buildcache}"
PROVENANCE="${PROVENANCE:-false}"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)}"
PUSH_RETRIES="${PUSH_RETRIES:-5}"

if [ -n "$PUSH" ] && [ -z "$PLATFORMS" ]; then
  PLATFORMS="$DEFAULT_PLATFORMS"
fi

export DOCKER_BUILDKIT=1
export BUILDX_NO_DEFAULT_ATTESTATIONS=1

if ! docker buildx inspect "$BUILDER_NAME" >/dev/null 2>&1; then
  echo "Creating buildx builder '$BUILDER_NAME'..."
  docker buildx create --name "$BUILDER_NAME" --driver docker-container --bootstrap
fi
docker buildx use "$BUILDER_NAME" >/dev/null

cache_from_args=(
  --cache-from "type=registry,ref=${CACHE_IMAGE}"
  --cache-from "type=registry,ref=${IMAGE}:latest"
)

build_args=(
  --build-arg "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}"
)

retry() {
  local attempt=1
  local delay=2
  until "$@"; do
    if [ "$attempt" -ge "$PUSH_RETRIES" ]; then
      echo "Command failed after ${PUSH_RETRIES} attempts: $*" >&2
      return 1
    fi
    echo "Attempt ${attempt}/${PUSH_RETRIES} failed: $*"
    sleep "$delay"
    attempt=$((attempt + 1))
    delay=$((delay * 2))
  done
}

push_platform() {
  local platform="$1"
  platform="${platform// /}"
  local arch="${platform#linux/}"
  local ref="${IMAGE}:${VERSION}-${arch}"
  local tmp load_out image_ref

  tmp="$(mktemp -d)"
  echo "Building ${platform} -> docker archive -> ${ref}"
  docker buildx build --builder "$BUILDER_NAME" --platform "$platform" -f "$DOCKERFILE" \
    "${cache_from_args[@]}" \
    "${build_args[@]}" \
    --provenance="$PROVENANCE" \
    --sbom=false \
    -t "$ref" \
    --output "type=docker,dest=${tmp}/image.tar" \
    .

  load_out="$(docker load -i "${tmp}/image.tar")"
  echo "$load_out"
  rm -rf "$tmp"

  image_ref="$(printf '%s\n' "$load_out" | sed -n 's/^Loaded image: //p' | tail -n1)"
  if [ -z "$image_ref" ]; then
    image_ref="$(printf '%s\n' "$load_out" | sed -n 's/^Loaded image ID: //p' | tail -n1)"
  fi
  if [ -z "$image_ref" ]; then
    echo "docker load did not report an image for ${ref}" >&2
    return 1
  fi
  if [ "$image_ref" != "$ref" ]; then
    docker tag "$image_ref" "$ref"
  fi
  retry docker push "$ref"
}

publish_manifest() {
  local tag="$1"
  shift
  retry docker buildx imagetools create -t "${IMAGE}:${tag}" "$@"
}

echo "Building ${IMAGE}:${VERSION} platforms='${PLATFORMS:-native}' push=${PUSH:-0} cargo_jobs=${CARGO_BUILD_JOBS}"

if [ -n "$PLATFORMS" ]; then
  if [ -z "$PUSH" ]; then
    echo "Error: multi-arch build requires PUSH=1 (manifest cannot be loaded locally)." >&2
    exit 1
  fi

  IFS=',' read -r -a PLATFORM_LIST <<< "$PLATFORMS"
  arch_refs=()
  for platform in "${PLATFORM_LIST[@]}"; do
    platform="${platform// /}"
    arch="${platform#linux/}"
    push_platform "$platform"
    arch_refs+=("${IMAGE}:${VERSION}-${arch}")
  done

  publish_manifest "$VERSION" "${arch_refs[@]}"
  publish_manifest "v${VERSION}" "${arch_refs[@]}"
  publish_manifest "latest" "${arch_refs[@]}"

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
    retry docker push "${IMAGE}:${VERSION}"
    retry docker push "${IMAGE}:latest"
    echo "Pushed: ${IMAGE}:${VERSION}"
  else
    echo "Built locally: ${IMAGE}:${VERSION}"
  fi
fi
