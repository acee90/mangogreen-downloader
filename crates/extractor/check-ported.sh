#!/usr/bin/env bash
# Shows how the yt-dlp files behind our extractors changed since we ported them.
# Prints a Markdown report, or nothing if they are unchanged.
#
#   check-ported.sh [PORTED.toml] [yt-dlp version, default: the newest]
set -euo pipefail
# Without this, a failed download inside $(release ...) would look like a removed file.
shopt -s inherit_errexit

LEDGER="${1:-$(dirname "${BASH_SOURCE[0]}")/PORTED.toml}"
# GitHub refuses issues over 65,536 characters.
MAX_LINES_PER_SITE=250
MAX_CHARACTERS=60000

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

pypi() {
  curl -fsSL --retry 3 --max-time 120 "$@"
}

# Unpacks a release's extractors to $work/<version> and prints that folder.
release() {
  local dir="$work/$1"
  if [[ ! -d "$dir" ]]; then
    local url
    url="$(pypi "https://pypi.org/pypi/yt-dlp/$1/json" |
      jq -er '.urls[] | select(.packagetype == "sdist") | .url')"
    pypi -o "$work/$1.tar.gz" "$url"
    mkdir "$dir"
    tar -xzf "$work/$1.tar.gz" -C "$dir" --strip-components=1 --wildcards '*/yt_dlp/extractor/*'
  fi
  echo "$dir"
}

newest="${2:-$(pypi https://pypi.org/pypi/yt-dlp/json | jq -er .info.version)}"

# One "name source version" line for each site.
sites="$(awk -F'"' '
  /^\[\[site\]\]/ { name = source = "" }
  /^name =/ { name = $2 }
  /^source =/ { source = $2 }
  /^version =/ { if (name == "" || source == "") exit 1; print name, source, $2 }
' "$LEDGER")"
[[ -n "$sites" ]] || { echo "no sites in $LEDGER" >&2; exit 1; }

report="$work/report.md"
touch "$report"
while read -r name source version; do
  [[ "$version" != "$newest" ]] || continue
  old="$(release "$version")"
  new="$(release "$newest")"
  [[ -f "$old/$source" ]] || { echo "$name: $source is not in yt-dlp $version" >&2; exit 1; }
  if [[ ! -f "$new/$source" ]]; then
    printf '## %s\n`%s` 파일이 yt-dlp %s에서 없어졌습니다.\n\n' "$name" "$source" "$newest" >>"$report"
    continue
  fi
  changes="$(diff -u --label "$version" --label "$newest" "$old/$source" "$new/$source" || true)"
  [[ -n "$changes" ]] || continue
  {
    printf '## %s\n`%s`, yt-dlp %s → %s\n\n~~~~diff\n' "$name" "$source" "$version" "$newest"
    head -n "$MAX_LINES_PER_SITE" <<<"$changes"
    printf '~~~~\n'
    total="$(wc -l <<<"$changes")"
    if ((total > MAX_LINES_PER_SITE)); then
      printf '차이 %s줄 중 %s줄만 표시했습니다.\n' "$total" "$MAX_LINES_PER_SITE"
    fi
    printf '\n'
  } >>"$report"
done <<<"$sites"

if (($(wc -m <"$report") > MAX_CHARACTERS)); then
  {
    printf '차이가 커서 목록만 표시합니다. `crates/extractor/check-ported.sh`로 전체를 볼 수 있습니다.\n\n'
    grep -A1 '^## ' "$report" | grep -v '^--$'
  } >"$work/short.md"
  report="$work/short.md"
fi
cat "$report"
