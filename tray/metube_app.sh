#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
BIN_PATH="${REPO_ROOT}/rust-engine/target/release/metube-rust-engine"
TAURI_BIN="${REPO_ROOT}/desktop-tauri/target/release/metube-desktop"
TRAY_SCRIPT="${SCRIPT_DIR}/metube_tray.py"

export HOST="${HOST:-127.0.0.1}"
export PORT="${PORT:-8081}"
export METUBE_URL="${METUBE_URL:-http://${HOST}:${PORT}}"
export DOWNLOAD_DIR="${DOWNLOAD_DIR:-$HOME/Downloads/metube}"
export STATE_DIR="${STATE_DIR:-$DOWNLOAD_DIR/.metube}"
export CORS_ALLOWED_ORIGINS="${CORS_ALLOWED_ORIGINS:-*}"

OPEN_GUI=1
if [[ "${1:-}" == "--no-gui" ]]; then
  OPEN_GUI=0
fi

mkdir -p "$DOWNLOAD_DIR" "$STATE_DIR"

if ! curl -fsS --max-time 1 "${METUBE_URL}/version" >/dev/null 2>&1; then
  if [[ -x "$BIN_PATH" ]]; then
    setsid "$BIN_PATH" </dev/null >/tmp/metube-engine.log 2>&1 &
  fi
fi

if [[ -x "$TAURI_BIN" ]]; then
  pkill -f "^/usr/bin/python3 .*metube_tray" >/dev/null 2>&1 || true
  if ! pgrep -x "metube-desktop" >/dev/null 2>&1; then
    if [[ "$OPEN_GUI" == "1" ]]; then
      setsid "$TAURI_BIN" </dev/null >/tmp/metube-desktop.log 2>&1 &
    else
      setsid "$TAURI_BIN" --minimized </dev/null >/tmp/metube-desktop.log 2>&1 &
    fi
  fi
  exit 0
fi

if [[ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]] && [[ -f "$TRAY_SCRIPT" ]]; then
  if ! pgrep -f "^/usr/bin/python3 .*metube_tray" >/dev/null 2>&1; then
    setsid /usr/bin/python3 "$TRAY_SCRIPT" </dev/null >/tmp/metube-tray.log 2>&1 &
  fi
fi

for _ in $(seq 1 30); do
  if curl -fsS --max-time 1 "${METUBE_URL}/version" >/dev/null 2>&1; then
    break
  fi
  sleep 0.1
done

if [[ "$OPEN_GUI" == "1" ]]; then
  xdg-open "${METUBE_URL}" >/dev/null 2>&1 &
fi
