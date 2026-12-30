#!/usr/bin/env bash
# 엔진이 쓰는 기능(HLS 병합, 오디오 추출)만 담은 작은 ffmpeg을 빌드합니다.
# 사용법: build-ffmpeg.sh [출력 폴더]   (기본: 엔진 바이너리 옆)
set -euo pipefail

VERSION="8.1.4"
SHA256="8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT_DIR="${1:-${SCRIPT_DIR}/../target/release}"
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
cd "$WORK_DIR"

curl -fsSL -o ffmpeg.tar.xz "https://ffmpeg.org/releases/ffmpeg-${VERSION}.tar.xz"
if command -v sha256sum >/dev/null 2>&1; then
  echo "${SHA256}  ffmpeg.tar.xz" | sha256sum -c - >/dev/null
else
  echo "${SHA256}  ffmpeg.tar.xz" | shasum -a 256 -c - >/dev/null
fi
mkdir src
tar xf ffmpeg.tar.xz -C src --strip-components=1
cd src

STATIC=()
if [[ "$(uname -s)" == "Linux" ]]; then
  STATIC=(--extra-ldflags=-static)
fi

# 디코더는 재생용이 아니라 샘플레이트나 픽셀 형식 같은 스트림 정보를 읽는 데 필요합니다.
# vp9가 없으면 VP9를 담은 MP4가 오류 없이 깨집니다.
echo "ffmpeg ${VERSION} 빌드 중..."
if ! { ./configure \
    --disable-everything --disable-autodetect --disable-network \
    --disable-doc --disable-debug --disable-ffplay --disable-ffprobe \
    --disable-avdevice --disable-x86asm --enable-small \
    --enable-protocol=file \
    --enable-demuxer=concat,mpegts,mov,matroska,aac,mp3,ac3,eac3 \
    --enable-muxer=mp4,ipod,mpegts,webm \
    --enable-parser=h264,hevc,vp8,vp9,av1,opus,vorbis,aac,aac_latm,mpegaudio,ac3 \
    --enable-decoder=vp9,aac,aac_latm,mp3,ac3,eac3 \
    --enable-bsf=aac_adtstoasc,extract_extradata,h264_mp4toannexb,hevc_mp4toannexb \
    "${STATIC[@]+"${STATIC[@]}"}" \
  && make -j"$(getconf _NPROCESSORS_ONLN)" ffmpeg; } >build.log 2>&1; then
  tail -n 30 build.log >&2
  exit 1
fi

install -m 755 ffmpeg "${OUT_DIR}/mangogreen-ffmpeg"
install -m 644 COPYING.LGPLv2.1 "${OUT_DIR}/mangogreen-ffmpeg.LICENSE"
echo "✓ ${OUT_DIR}/mangogreen-ffmpeg ($(du -k "${OUT_DIR}/mangogreen-ffmpeg" | cut -f1) KB)"
