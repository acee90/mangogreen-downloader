#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

# Once installed, opening the old launcher should use the same managed queue.
desktop_source="${XDG_CONFIG_HOME:-$HOME/.config}/metube-desktop/source"
if [[ $# == 0 && -L "$desktop_source" && "$desktop_source" -ef "$REPO_ROOT" ]]; then
  exec systemctl --user --no-block start metube-engine.service metube-tray.service
fi
if (( $# > 1 )) || [[ $# == 1 && "$1" != --foreground ]]; then
  echo "사용법: $0 [--foreground]" >&2
  exit 2
fi

export HOST="${HOST:-127.0.0.1}"
export PORT="${PORT:-8081}"
export DOWNLOAD_DIR="${DOWNLOAD_DIR:-$HOME/Downloads/metube}"
export TEMP_DIR="${TEMP_DIR:-$DOWNLOAD_DIR}"
export STATE_DIR="${STATE_DIR:-$DOWNLOAD_DIR/.metube}"
export ALLOW_YTDL_OPTIONS_OVERRIDES="${ALLOW_YTDL_OPTIONS_OVERRIDES:-true}"
export CORS_ALLOWED_ORIGINS="${CORS_ALLOWED_ORIGINS:-*}"

if [[ -L "$desktop_source" && "$desktop_source" -ef "$REPO_ROOT" ]]; then
  state="$(systemctl --user show metube-engine.service --property=ActiveState --value)"
  if [[ "$state" != inactive && "$state" != failed ]]; then
    echo "트레이에서 엔진을 중지한 뒤 포그라운드 모드를 실행하세요." >&2
    exit 1
  fi
fi

mkdir -p "$DOWNLOAD_DIR" "$STATE_DIR"

echo "Starting MeTube on http://${HOST}:${PORT}"
echo "  DOWNLOAD_DIR=${DOWNLOAD_DIR}"
echo "  STATE_DIR=${STATE_DIR}"
echo "  ALLOW_YTDL_OPTIONS_OVERRIDES=${ALLOW_YTDL_OPTIONS_OVERRIDES}"
echo "  CORS_ALLOWED_ORIGINS=${CORS_ALLOWED_ORIGINS}"
echo "Tip: 확장프로그램 설정의 Origin(moz-extension://...)을 복사해 CORS_ALLOWED_ORIGINS로 지정하면 더 안전합니다."

cd "$REPO_ROOT"
exec uv run python app/main.py
