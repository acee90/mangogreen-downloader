#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
AUTOSTART_DIR="$HOME/.config/autostart"
mkdir -p "$AUTOSTART_DIR"

cat > "${AUTOSTART_DIR}/metube-tray.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=MeTube Tray
Comment=MeTube 다운로드 진행 상태 트레이 아이콘
Exec=/usr/bin/python3 ${SCRIPT_DIR}/metube_tray.py
Terminal=false
X-GNOME-Autostart-enabled=true
EOF

chmod +x "${SCRIPT_DIR}/metube_tray.py"
echo "등록 완료: ${AUTOSTART_DIR}/metube-tray.desktop"
echo "지금 바로 실행하려면:"
echo "  nohup /usr/bin/python3 ${SCRIPT_DIR}/metube_tray.py >/tmp/metube-tray.log 2>&1 &"
