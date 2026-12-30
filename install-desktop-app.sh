#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_SCRIPT="${REPO_ROOT}/tray/metube_app.sh"
ENGINE_BIN="${REPO_ROOT}/target/release/mangogreen-engine"
ICON_PATH="${REPO_ROOT}/extension-firefox/icon.svg"

if [[ ! -x "$ENGINE_BIN" ]]; then
  echo "엔진 바이너리가 없습니다. 먼저 빌드하세요: (cd rust-engine && cargo build --release)" >&2
  exit 1
fi

chmod +x "$APP_SCRIPT"

APPS_DIR="$HOME/.local/share/applications"
mkdir -p "$APPS_DIR"
cat > "${APPS_DIR}/metube.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=MangoGreen Downloader
GenericName=Video Downloader
Comment=영상과 음악을 내 컴퓨터에 저장하는 다운로더
Exec=${APP_SCRIPT}
Icon=${ICON_PATH}
Terminal=false
Categories=AudioVideo;Network;
StartupNotify=false
DESKTOP

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

# 엔진 바이너리가 Native Messaging 호스트를 겸합니다. Firefox가 첫 인자로 넘기는
# 이 매니페스트 경로로 호스트 모드를 구분하므로 파일 이름을 바꾸면 안 됩니다.
NM_DIR="$HOME/.mozilla/native-messaging-hosts"
mkdir -p "$NM_DIR"
cat > "${NM_DIR}/org.metube.engine.json" <<MANIFEST
{
  "name": "org.metube.engine",
  "description": "Start the MangoGreen Downloader engine from Firefox",
  "path": "${ENGINE_BIN}",
  "type": "stdio",
  "allowed_extensions": [
    "metube-sniffer@local"
  ]
}
MANIFEST

echo "✓ 데스크톱 앱 등록 완료: ${APPS_DIR}/metube.desktop"
echo "✓ Firefox Native Messaging 등록 완료: ${NM_DIR}/org.metube.engine.json"

if [[ ! -x "$(dirname "$ENGINE_BIN")/mangogreen-ffmpeg" ]] && [[ ! -x "$(dirname "$ENGINE_BIN")/metube-ffmpeg" ]] && ! command -v ffmpeg >/dev/null 2>&1; then
  echo "! ffmpeg이 없어 HLS를 저장할 수 없습니다. rust-engine/build-ffmpeg.sh를 실행하세요."
fi

if pgrep -f metube-rust-engine >/dev/null 2>&1; then
  echo "! 이름을 바꾸기 전의 엔진이 아직 켜져 있습니다. 종료해야 새 엔진이 켜집니다: pkill -f metube-rust-engine"
fi

if [[ -d "${REPO_ROOT}/rust-engine/target" ]]; then
  echo "! 빌드 위치가 target/으로 바뀌었습니다. 이전 폴더는 지워도 됩니다: rm -r '${REPO_ROOT}/rust-engine/target'"
fi

# 삭제된 Python 버전이 등록해 둔 항목은 포트를 차지하거나 로그인할 때 실패합니다.
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
if [[ -e "${UNIT_DIR}/metube-engine.service" || -e "${UNIT_DIR}/metube-tray.service" ]]; then
  echo "! 이전 Python 서비스가 등록되어 있습니다. 해제하려면:"
  echo "    systemctl --user disable --now metube-engine.service metube-tray.service"
  echo "    rm -f '${UNIT_DIR}/metube-engine.service' '${UNIT_DIR}/metube-tray.service'"
fi
OLD_TRAY="$HOME/.config/autostart/metube-tray.desktop"
if [[ -e "$OLD_TRAY" ]]; then
  echo "! 이전 Python 트레이가 자동 시작에 등록되어 있습니다. 해제하려면: rm '${OLD_TRAY}'"
fi
