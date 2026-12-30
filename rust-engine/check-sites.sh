#!/usr/bin/env bash
# Downloads one real video from every supported website and reports which ones still work.
# Meant for a home connection: websites often block the addresses of CI servers.
#
#   check-sites.sh [site name...]
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="$HERE/../target/release/metube-rust-engine"
LEDGER="$HERE/../crates/extractor/PORTED.toml"
PORT="${PORT:-18081}"
API="http://127.0.0.1:$PORT"
TIMEOUT_SECONDS=300

[[ -x "$BIN" ]] || { echo "먼저 엔진을 빌드하세요: (cd rust-engine && cargo build --release)" >&2; exit 1; }
command -v jq >/dev/null || { echo "jq가 필요합니다." >&2; exit 1; }

work="$(mktemp -d)"
HOST=127.0.0.1 PORT="$PORT" DOWNLOAD_DIR="$work" STATE_DIR="$work/.metube" "$BIN" >"$work/engine.log" 2>&1 &
engine=$!
trap 'kill "$engine" 2>/dev/null || true; wait "$engine" 2>/dev/null || true; rm -rf "$work"' EXIT
curl -fs --noproxy '*' --retry 20 --retry-connrefused --retry-delay 1 "$API/version" >/dev/null

failed=0
while read -r name url; do
  if (($# > 0)) && [[ " $* " != *" $name "* ]]; then
    continue
  fi
  jq -n --arg url "$url" '{url: $url, quality: "worst"}' |
    curl -fsS --noproxy '*' -H 'Content-Type: application/json' -d @- "$API/add" >/dev/null
  result=""
  for ((i = 0; i < TIMEOUT_SECONDS; i++)); do
    result="$(curl -fsS --noproxy '*' "$API/history" |
      jq -r --arg url "$url" '.done[] | select(.url == $url) |
        if .status == "finished" then "✓ \(.filename) (\(.size) bytes)" else "✗ \(.error)" end')"
    [[ -z "$result" ]] || break
    sleep 1
  done
  result="${result:-✗ ${TIMEOUT_SECONDS}초 안에 끝나지 않음}"
  echo "$name: $result"
  [[ "$result" == ✓* ]] || failed=1
done < <(awk -F'"' '/^name =/ { name = $2 } /^check =/ { print name, $2 }' "$LEDGER")
exit "$failed"
