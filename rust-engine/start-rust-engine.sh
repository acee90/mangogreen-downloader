#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
BIN_PATH="${SCRIPT_DIR}/target/release/metube-rust-engine"
TRAY_SCRIPT="${REPO_ROOT}/tray/metube_tray.py"

export HOST="${HOST:-127.0.0.1}"
export PORT="${PORT:-8081}"
export METUBE_URL="${METUBE_URL:-http://${HOST}:${PORT}}"
export DOWNLOAD_DIR="${DOWNLOAD_DIR:-$HOME/Downloads/metube}"
export STATE_DIR="${STATE_DIR:-$DOWNLOAD_DIR/.metube}"
export CORS_ALLOWED_ORIGINS="${CORS_ALLOWED_ORIGINS:-*}"
export MAX_CONCURRENT_DOWNLOADS="${MAX_CONCURRENT_DOWNLOADS:-3}"
export HLS_CONCURRENCY="${HLS_CONCURRENCY:-8}"
export ENABLE_TRAY="${ENABLE_TRAY:-1}"

mkdir -p "$DOWNLOAD_DIR" "$STATE_DIR"

if [[ ! -x "$BIN_PATH" ]]; then
  echo "Release 바이너리가 없어 빌드합니다..."
  (cd "$SCRIPT_DIR" && cargo build --release)
fi

TRAY_PID=""
cleanup() {
  if [[ -n "$TRAY_PID" ]] && kill -0 "$TRAY_PID" 2>/dev/null; then
    kill "$TRAY_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

if [[ "$ENABLE_TRAY" == "1" ]] && [[ -f "$TRAY_SCRIPT" ]] && [[ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]]; then
  if ! pgrep -f "tray/metube_tray.py" >/dev/null 2>&1; then
    /usr/bin/python3 "$TRAY_SCRIPT" >/tmp/metube-tray.log 2>&1 &
    TRAY_PID=$!
    echo "✓ 시스템 트레이 실행됨 (PID: $TRAY_PID)"
  fi
fi

echo "✓ 웹 GUI / API 대기 중: ${METUBE_URL} (종료하려면 Ctrl+C)"
"$BIN_PATH"
