#!/usr/bin/env bash
set -euo pipefail

EXT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${EXT_DIR}/.." && pwd)"

IGNORE_PATTERNS=(
  "tests/**"
  "amo-source/**"
  "*.zip"
  "*.xpi"
  "*.sh"
  "README.md"
  "web-ext-artifacts/**"
  "desktop/**"
  "__pycache__/**"
)

DO_SIGN=0
NEW_VERSION=""
CHANNEL="${AMO_CHANNEL:-}"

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
      CHANNEL="${2:-}"
      if [[ -z "$CHANNEL" ]]; then
        echo "Error: --channel requires listed or unlisted" >&2
        exit 1
      fi
      shift 2
      ;;
    *)
      echo "Unknown option: $1" >&2
      echo "Usage: $0 [--bump <version>] [--sign --channel unlisted|listed]" >&2
      exit 1
      ;;
  esac
done

# 잘못된 채널로 제출하면 되돌리기 어려우므로 기본값을 두지 않습니다.
if [[ "$DO_SIGN" == "1" && "$CHANNEL" != "listed" && "$CHANNEL" != "unlisted" ]]; then
  echo "Error: --sign에는 --channel listed 또는 --channel unlisted가 필요합니다." >&2
  exit 1
fi

# 첫 공개 제출에는 소개 문구가 필요합니다. 심사용 엔진 주소를 채우기 전에는 제출하지 않습니다.
METADATA="amo-source/amo-metadata.json"
if [[ "$DO_SIGN" == "1" && "$CHANNEL" == "listed" ]] && grep -q 'TODO_ENGINE_URL' "${EXT_DIR}/${METADATA}"; then
  echo "Error: ${METADATA}의 TODO_ENGINE_URL을 심사자가 엔진을 받을 수 있는 주소로 바꾸세요." >&2
  exit 1
fi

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
node --test tests/*.test.cjs

echo "=== 2. web-ext lint ==="
web-ext lint --ignore-files "${IGNORE_PATTERNS[@]}"

VERSION="$(node -p 'require("./manifest.json").version')"
SOURCE_ZIP="mangogreen-downloader-${VERSION}-source.zip"
echo "=== 소스 묶음: ${SOURCE_ZIP} ==="
rm -f "$SOURCE_ZIP"
zip -qr "$SOURCE_ZIP" manifest.json background.js media_matcher.js sidebar.html sidebar.css sidebar.js icon.svg vendor
zip -qj "$SOURCE_ZIP" amo-source/README.md

echo "=== 3. web-ext build ==="
web-ext build --overwrite-dest --ignore-files "${IGNORE_PATTERNS[@]}"

if [[ "$DO_SIGN" == "1" ]]; then
  for env_file in "${REPO_ROOT}/.env" "${EXT_DIR}/.env"; do
    if [[ -f "$env_file" ]]; then
      set -a
      # shellcheck disable=SC1090
      source "$env_file"
      set +a
    fi
  done
  API_KEY="${FIREFOX_JWT_ISSUER:-${AMO_JWT_ISSUER:-}}"
  API_SECRET="${FIREFOX_JWT_SECRET:-${AMO_JWT_SECRET:-}}"
  if [[ -z "$API_KEY" || -z "$API_SECRET" ]]; then
    echo "Error: .env에 FIREFOX_JWT_ISSUER / FIREFOX_JWT_SECRET가 없습니다." >&2
    exit 1
  fi
  # 압축된 vendor/hls.light.min.js가 있어 AMO 심사에 소스가 필요할 수 있습니다.
  SIGN_ARGS=(--upload-source-code "$SOURCE_ZIP")
  # 공개 채널은 사람이 심사할 수 있으므로 승인을 기다리지 않고 제출만 합니다.
  if [[ "$CHANNEL" == "listed" ]]; then
    SIGN_ARGS+=(--approval-timeout 0 --amo-metadata "$METADATA")
  fi
  echo "=== 4. web-ext sign (channel=${CHANNEL}) ==="
  web-ext sign \
    --channel="$CHANNEL" \
    --api-key="$API_KEY" \
    --api-secret="$API_SECRET" \
    "${SIGN_ARGS[@]+"${SIGN_ARGS[@]}"}" \
    --ignore-files "${IGNORE_PATTERNS[@]}"
fi
