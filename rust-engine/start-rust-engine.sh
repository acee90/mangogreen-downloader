#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_PATH="${SCRIPT_DIR}/../target/release/mangogreen-engine"

export HOST="${HOST:-127.0.0.1}"
export PORT="${PORT:-8081}"
URL="http://${HOST}:${PORT}"
export DOWNLOAD_DIR="${DOWNLOAD_DIR:-$HOME/Downloads/mangogreen}"
export STATE_DIR="${STATE_DIR:-$DOWNLOAD_DIR/.metube}"
export MAX_CONCURRENT_DOWNLOADS="${MAX_CONCURRENT_DOWNLOADS:-3}"
export HLS_CONCURRENCY="${HLS_CONCURRENCY:-8}"

mkdir -p "$DOWNLOAD_DIR" "$STATE_DIR"

if [[ ! -x "$BIN_PATH" ]]; then
  echo "Release 바이너리가 없어 빌드합니다..."
  (cd "$SCRIPT_DIR" && cargo build --release)
fi

if [[ ! -x "$(dirname "$BIN_PATH")/mangogreen-ffmpeg" ]] && [[ ! -x "$(dirname "$BIN_PATH")/metube-ffmpeg" ]] && ! command -v ffmpeg >/dev/null 2>&1; then
  echo "! ffmpeg이 없어 HLS를 저장할 수 없습니다. ${SCRIPT_DIR}/build-ffmpeg.sh를 실행하세요."
fi

echo "✓ 웹 GUI / API 대기 중: ${URL} (종료하려면 Ctrl+C)"
exec "$BIN_PATH"
