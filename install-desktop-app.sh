#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_SCRIPT="${REPO_ROOT}/tray/metube_app.sh"
TRAY_SCRIPT="${REPO_ROOT}/tray/metube_tray.py"
NATIVE_HOST_SCRIPT="${REPO_ROOT}/native-host/metube_native_host.py"
ICON_PATH="${REPO_ROOT}/extension-firefox/icon.svg"

chmod +x "$APP_SCRIPT" "$TRAY_SCRIPT" "$NATIVE_HOST_SCRIPT"

APPS_DIR="$HOME/.local/share/applications"
mkdir -p "$APPS_DIR"
cat > "${APPS_DIR}/metube.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=MeTube
GenericName=Video Downloader
Comment=MeTube 백그라운드 다운로더 및 웹 GUI 실행
Exec=${APP_SCRIPT}
Icon=${ICON_PATH}
Terminal=false
Categories=AudioVideo;Network;
StartupNotify=false
EOF

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

NM_DIR="$HOME/.mozilla/native-messaging-hosts"
mkdir -p "$NM_DIR"
cat > "${NM_DIR}/org.metube.engine.json" <<EOF
{
  "name": "org.metube.engine",
  "description": "Start MeTube background engine and system tray from Firefox",
  "path": "${NATIVE_HOST_SCRIPT}",
  "type": "stdio",
  "allowed_extensions": [
    "metube-sniffer@local"
  ]
}
EOF

echo "✓ 데스크톱 앱 등록 완료: ${APPS_DIR}/metube.desktop"
echo "✓ Firefox Native Messaging 등록 완료: ${NM_DIR}/org.metube.engine.json"
