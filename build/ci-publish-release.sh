#!/usr/bin/env bash
# Create or update a GitHub Release and upload the Helm chart tarball.
set -euo pipefail

: "${VERSION:?VERSION required}"
: "${TAG:?TAG required}"
: "${GITHUB_TOKEN:?GITHUB_TOKEN required}"

CHART_TGZ="${CHART_TGZ:-helm/dist/pertisk-kos-scaler-${VERSION}.tgz}"
IMAGE="${IMAGE:-registry.tools.thaidevops.co/pertisksoft/pertisk-kos-scaler}"
HELM_CHART_REPO_URL="${HELM_CHART_REPO_URL:-https://charts.tools.thaidevops.co}"

export GH_TOKEN="$GITHUB_TOKEN"

# shellcheck source=ci-install-gh.sh
source "$(dirname "$0")/ci-install-gh.sh"
ensure_gh

if ! command -v gh >/dev/null 2>&1; then
  echo "::error::GitHub CLI (gh) is required to publish the release" >&2
  exit 1
fi

if [ ! -f "$CHART_TGZ" ]; then
  echo "::error::Chart package not found: $CHART_TGZ" >&2
  exit 1
fi

NOTES="$(cat <<EOF
pertisk-kos-scaler ${VERSION}

Image: \`${IMAGE}:${VERSION}\`
Chart: \`$(basename "$CHART_TGZ")\`
Helm repo: ${HELM_CHART_REPO_URL}
EOF
)"

TITLE="${TAG}"
if gh release view "$TAG" >/dev/null 2>&1; then
  echo "Updating existing release ${TAG}"
  gh release edit "$TAG" --title "$TITLE" --notes "$NOTES"
else
  echo "Creating release ${TAG}"
  gh release create "$TAG" --title "$TITLE" --notes "$NOTES"
fi

gh release upload "$TAG" "$CHART_TGZ" --clobber

echo "=== Published release ${TAG} ==="
gh release view "$TAG" --json name,tagName,url --jq '"\(.name) \(.tagName) \(.url)"'
