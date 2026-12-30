#!/bin/sh
# 폴더를 준비하고, root가 아닌 PUID:PGID 사용자로 엔진을 실행합니다.
set -eu

# docker run --user로 실행하면 이미 일반 사용자입니다.
if [ "$(id -u)" -ne 0 ]; then
  exec metube-rust-engine "$@"
fi

for dir in "$DOWNLOAD_DIR" "$STATE_DIR"; do
  mkdir -p "$dir"
  # Docker가 새로 만든 폴더는 root 소유입니다. 이미 쓸 수 있는 폴더는 건드리지 않습니다.
  if ! su-exec "$PUID:$PGID" test -w "$dir"; then
    chown "$PUID:$PGID" "$dir" || echo "경고: $dir 폴더의 소유자를 $PUID:$PGID(으)로 바꾸지 못했습니다." >&2
  fi
done
exec su-exec "$PUID:$PGID" metube-rust-engine "$@"
