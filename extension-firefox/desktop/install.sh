#!/usr/bin/env bash
set -euo pipefail

desktop_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo_dir="$(cd "$desktop_dir/../.." && pwd -P)"
config_home="${XDG_CONFIG_HOME:-$HOME/.config}"
desktop_config="$config_home/metube-desktop"
unit_dir="$config_home/systemd/user"
origin="${1:-}"
uuid_pattern='[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}'
if (( $# > 1 )) || [[ -n "$origin" && ! "$origin" =~ ^moz-extension://${uuid_pattern}$ ]]; then
  echo "사용법: bash $0 [moz-extension://확장-UUID]" >&2
  exit 2
fi
if [[ ! -x "$repo_dir/.venv/bin/python" || ! -f "$repo_dir/ui/dist/metube/browser/index.html" ]]; then
  echo "먼저 저장소에서 uv sync --frozen, ui 폴더에서 pnpm install --frozen-lockfile과 pnpm run build를 실행하세요." >&2
  exit 1
fi
if ! /usr/bin/python3 -c 'import gi; gi.require_version("Dbusmenu", "0.4"); from gi.repository import Dbusmenu, Gio'; then
  echo "트레이에 필요한 Ubuntu 패키지: python3-gi, gir1.2-dbusmenu-glib-0.4" >&2
  exit 1
fi
systemctl --user show --property=Version --value >/dev/null

mkdir -p "$desktop_config" "$unit_dir"
ln -sfnT "$repo_dir" "$desktop_config/source"
if [[ -n "$origin" ]]; then
  origin_file="$(mktemp "$desktop_config/.firefox.env.XXXXXX")"
  printf 'CORS_ALLOWED_ORIGINS=%s\n' "$origin" > "$origin_file"
  mv -fT "$origin_file" "$desktop_config/firefox.env"
fi
install -m 644 "$desktop_dir"/metube-{engine,tray}.service "$unit_dir/"
"$desktop_dir/native_host.py" --install
systemctl --user daemon-reload
systemctl --user enable metube-engine.service
# Move existing installations off graphical-session.target when upgrading.
systemctl --user reenable metube-tray.service
systemctl --user --no-block start metube-engine.service
systemctl --user --no-block restart metube-tray.service
echo "MeTube를 등록했습니다. 로컬 엔진이 실행되는 동안 시스템 트레이에 표시됩니다."
