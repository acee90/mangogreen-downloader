#!/usr/bin/env bash
set -euo pipefail

EXT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${EXT_DIR}/.." && pwd)"

IGNORE_PATTERNS=(
  "tests/**"
  "desktop/**"
  "amo-source/**"
  "*.zip"
  "*.xpi"
  "*.sh"
  "*.py"
  "README.md"
  "web-ext-artifacts/**"
)

DO_SIGN=0
NEW_VERSION=""
CHANNEL="${AMO_CHANNEL:-unlisted}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bump)
      NEW_VERSION="${2:-}"
      if [[ -z "$NEW_VERSION" ]]; then
        echo "Error: --bump requires a version (e.g. 0.5.2)" >&2
        exit 1
      fi
      shift 2
      ;;
    --sign)
      DO_SIGN=1
      shift
      ;;
    --channel)
      CHANNEL="${2:-unlisted}"
      shift 2
      ;;
    *)
      echo "Unknown option: $1" >&2
      echo "Usage: $0 [--bump <version>] [--sign] [--channel unlisted|listed]" >&2
      exit 1
      ;;
  esac
done

if ! command -v web-ext >/dev/null 2>&1; then
  echo "Error: web-ext가 PATH에 없습니다. 'npm install -g web-ext'로 설치하세요." >&2
  exit 1
fi

cd "$EXT_DIR"

if [[ -n "$NEW_VERSION" ]]; then
  node -e '
    const fs = require("fs");
    const ver = process.argv[1];
    const m = JSON.parse(fs.readFileSync("manifest.json", "utf8"));
    m.version = ver;
    fs.writeFileSync("manifest.json", JSON.stringify(m, null, 2) + "\n");
    console.log("Updated manifest.json version ->", ver);
  ' "$NEW_VERSION"
fi

echo "=== 1. JS 문법 및 단위 테스트 ==="
node --check media_matcher.js
node --check background.js
node --check sidebar.js
node --test tests/media_matcher.test.cjs

echo "=== 2. web-ext lint ==="
web-ext lint --ignore-files "${IGNORE_PATTERNS[@]}"

echo "=== 3. web-ext build ==="
web-ext build --overwrite-dest --ignore-files "${IGNORE_PATTERNS[@]}"

if [[ "$DO_SIGN" == "1" ]]; then
  if [[ -f "${REPO_ROOT}/.env" ]]; then
    set -a
    # shellcheck disable=SC1091
    source "${REPO_ROOT}/.env"
    set +a
  fi
  API_KEY="${FIREFOX_JWT_ISSUER:-${AMO_JWT_ISSUER:-}}"
  API_SECRET="${FIREFOX_JWT_SECRET:-${AMO_JWT_SECRET:-}}"
  if [[ -z "$API_KEY" || -z "$API_SECRET" ]]; then
    echo "Error: .env에 FIREFOX_JWT_ISSUER / FIREFOX_JWT_SECRET가 없습니다." >&2
    exit 1
  fi
  echo "=== 4. web-ext sign (channel=${CHANNEL}) ==="
  web-ext sign \
    --channel="$CHANNEL" \
    --api-key="$API_KEY" \
    --api-secret="$API_SECRET" \
    --ignore-files "${IGNORE_PATTERNS[@]}"
fi
