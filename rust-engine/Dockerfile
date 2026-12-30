# Rust 엔진 이미지. 저장소 루트의 compose.yaml로 빌드하고 실행합니다: docker compose up -d

# .github/workflows/rust.yml의 RUST_VERSION과 맞춥니다.
FROM rust:1.100.1-alpine AS ffmpeg
RUN apk add --no-cache bash curl make musl-dev perl tar xz
COPY rust-engine/build-ffmpeg.sh /build/rust-engine/
RUN /build/rust-engine/build-ffmpeg.sh /out

FROM rust:1.100.1-alpine AS engine
RUN apk add --no-cache musl-dev
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY rust-engine rust-engine
RUN cargo build --release --locked -p mangogreen-engine

FROM alpine:3.23
LABEL org.opencontainers.image.source=https://github.com/acee90/mangogreen-downloader \
      org.opencontainers.image.description="MangoGreen Downloader: 영상과 음악을 내 컴퓨터에 저장하는 다운로더" \
      org.opencontainers.image.licenses=AGPL-3.0-only
RUN apk add --no-cache su-exec
COPY --from=ffmpeg /out/ /usr/local/bin/
COPY --from=engine /build/target/release/mangogreen-engine /usr/local/bin/
COPY rust-engine/docker-entrypoint.sh /usr/local/bin/

ENV HOST=0.0.0.0 \
    PORT=8081 \
    DOWNLOAD_DIR=/downloads \
    DOWNLOAD_DIR_FIXED=true \
    STATE_DIR=/downloads/.metube \
    PUID=1000 \
    PGID=1000
VOLUME /downloads
EXPOSE 8081
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s \
  CMD wget -q -O /dev/null "http://127.0.0.1:${PORT}/version" || exit 1
ENTRYPOINT ["docker-entrypoint.sh"]
