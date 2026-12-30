#!/usr/bin/env bash
# 이미지를 켜서 응답, 파일 권한, 병합용 ffmpeg, 종료를 확인합니다. 사용법: docker-check.sh [이미지]
set -euo pipefail

IMAGE="${1:-ghcr.io/acee90/mangogreen-downloader:latest}"
NAME="mangogreen-check-$$"
VOLUME="$NAME"
trap 'docker rm -fv "$NAME" "$NAME-login" >/dev/null 2>&1; docker volume rm "$VOLUME" >/dev/null 2>&1' EXIT

docker run -d --name "$NAME" -e PUID=1234 -e PGID=1234 -v "$VOLUME:/downloads" "$IMAGE" >/dev/null
for _ in $(seq 50); do
  docker exec "$NAME" wget -q -O /dev/null http://127.0.0.1:8081/version 2>/dev/null && break
  sleep 0.2
done

fail() { echo "실패: $1" >&2; docker logs "$NAME" >&2; exit 1; }
# 파이프로 넘기면 grep이 먼저 끝날 때 wget이 실패한 것으로 처리됩니다.
PAGE="$(docker exec "$NAME" wget -q -O - http://127.0.0.1:8081/)" || fail "응답하지 않음"
[[ "$PAGE" == *"<title>MangoGreen Downloader"* ]] || fail "웹 화면이 나오지 않음"
docker exec "$NAME" mangogreen-ffmpeg -version >/dev/null || fail "ffmpeg이 실행되지 않음"
[[ "$(docker exec "$NAME" stat -c %u:%g /downloads/.metube)" == "1234:1234" ]] || fail "폴더 소유자가 다름"
[[ "$(docker exec "$NAME" stat -c %u /proc/1)" == "1234" ]] || fail "root로 실행됨"
docker exec "$NAME" mangogreen-engine list >/dev/null || fail "명령으로 쓸 수 없음"

# 비밀번호를 정하면 로그인하지 않은 요청을 거절하고, 상태 확인과 명령은 계속 됩니다.
docker run -d --name "$NAME-login" -e MANGOGREEN_PASSWORD=correct-horse "$IMAGE" >/dev/null
for _ in $(seq 50); do
  docker exec "$NAME-login" wget -q -O /dev/null http://127.0.0.1:8081/version 2>/dev/null && break
  sleep 0.2
done
docker exec "$NAME-login" mangogreen-engine list >/dev/null || fail "비밀번호를 정하면 명령으로 쓸 수 없음"
! docker exec "$NAME-login" wget -q -O /dev/null http://127.0.0.1:8081/history 2>/dev/null || fail "로그인 없이 접속됨"

docker stop -t 8 "$NAME" >/dev/null
[[ "$(docker inspect -f '{{.State.ExitCode}}' "$NAME")" == "0" ]] || fail "정상 종료되지 않음"
echo "✓ $IMAGE 확인 완료"
