# metube-rust-engine (순수 Rust HLS/MP4 백그라운드 엔진)

Python/`yt-dlp` 없이 동작하는 초경량 다운로드 엔진입니다. 실행에 필요한 것은 엔진 바이너리와 작은 ffmpeg 파일 하나뿐입니다.

## 빌드 및 실행

```bash
cd rust-engine
cargo build --release
./build-ffmpeg.sh        # 시스템 ffmpeg을 쓴다면 생략 가능
./start-rust-engine.sh
```

## ffmpeg

HLS 조각을 MP4/M4A로 합칠 때만 사용합니다. `build-ffmpeg.sh`는 필요한 부품만 담은 정적 ffmpeg(약 3MB)을 엔진 옆에 `metube-ffmpeg`으로 만듭니다. C 컴파일러와 `make`가 필요합니다.

엔진은 `metube-ffmpeg`을 먼저 쓰고, 없거나 처리하지 못하는 코덱이면 시스템 `ffmpeg`을 시도합니다. 오디오는 재인코딩하지 않고 그대로 추출합니다. 단, 원본이 MP3처럼 M4A에 담을 수 없는 코덱이면 시스템 `ffmpeg`으로 AAC 변환하며, 없으면 실패합니다.

바이너리를 배포할 때는 `metube-ffmpeg.LICENSE`(LGPL 2.1)를 함께 넣고, 스크립트에 적힌 버전의 FFmpeg 소스도 제공해야 합니다.

## Firefox 연동

엔진 바이너리가 Firefox Native Messaging 호스트(`org.metube.engine`)를 겸합니다. 저장소 루트의 `install-desktop-app.sh`로 등록합니다.

## 지원 기능
* **HLS (`.m3u8`):** 마스터/미디어 플레이리스트 파싱, 화질 선택(`best`/`1080`/`720`/`480`/`worst`), 멀티스레드 세그먼트 병렬 다운로드(기본 8스레드, `HLS_CONCURRENCY`로 조정), AES-128-CBC 복호화, `#EXT-X-MAP`(fMP4)과 `#EXT-X-BYTERANGE` 지원, 별도 오디오 트랙 병합, `ffmpeg` 무손실 병합
* **직접 스트림 (`.mp4`, `.webm`, `.m4a` 등):** `.part` 스트리밍 저장, 연결이 끊기면 `Range`로 이어받기, 실시간 진행률/속도/ETA 보고
* **헤더 전달:** 확장에서 보낸 `Referer`, `Origin`, `Cookie`, `User-Agent`, `Authorization` 자동 적용
* **참고:** 유튜브 등 일반 웹페이지 URL 파싱(`yt-dlp` extractor)은 포함하지 않으며, 브라우저 확장이 추출한 스트림 URL(`.m3u8`/`.mp4`) 전용입니다.
* **미지원 응답:** 웹페이지(HTML), DASH(`.mpd`), 진행 중인 라이브 방송, AES-128 외의 암호화는 파일로 저장하지 않고 오류로 표시합니다.
