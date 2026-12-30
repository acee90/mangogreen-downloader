# mangogreen-engine

MangoGreen Downloader의 다운로드 엔진과 웹 화면입니다.

Python/`yt-dlp` 없이 동작하는 초경량 다운로드 엔진입니다. 실행에 필요한 것은 엔진 바이너리와 작은 ffmpeg 파일 하나뿐입니다.

## 빌드 및 실행

보통은 저장소 루트의 `./mangogreen setup`으로 Docker에 설치합니다. 아래는 Docker 없이 실행하거나 개발할 때 씁니다.

```bash
cd rust-engine
cargo build --release
./build-ffmpeg.sh        # 시스템 ffmpeg을 쓴다면 생략 가능
./start-rust-engine.sh
```

## 환경 변수

| 변수 | 기본값 | 설명 |
| :

Docker로 설치했다면 이 값 대신 저장소 루트의 `.env`를 씁니다([예시](../.env.example)).

## ffmpeg

HLS와 DASH 조각이나 따로 받은 영상과 음성을 MP4, WebM, M4A로 합칠 때만 사용합니다. `build-ffmpeg.sh`는 필요한 부품만 담은 정적 ffmpeg(약 4MB)을 엔진 옆에 `mangogreen-ffmpeg`으로 만듭니다. C 컴파일러와 `make`가 필요합니다.

엔진은 `mangogreen-ffmpeg`을 먼저 쓰고, 없거나 처리하지 못하는 코덱이면 시스템 `ffmpeg`을 시도합니다. 오디오는 재인코딩하지 않고 그대로 추출합니다. 단, 원본이 MP3처럼 M4A에 담을 수 없는 코덱이면 시스템 `ffmpeg`으로 AAC 변환하며, 없으면 실패합니다.

바이너리를 배포할 때는 `mangogreen-ffmpeg.LICENSE`(LGPL 2.1)를 함께 넣고, 스크립트에 적힌 버전의 FFmpeg 소스도 제공해야 합니다.

## 지원 기능
* **HLS (`.m3u8`):** 마스터/미디어 플레이리스트 파싱, 화질 선택(`best`/`1080`/`720`/`480`/`worst`), 멀티스레드 세그먼트 병렬 다운로드(기본 8스레드, `HLS_CONCURRENCY`로 조정), AES-128-CBC 복호화, `#EXT-X-MAP`(fMP4)과 `#EXT-X-BYTERANGE` 지원, 별도 오디오 트랙 병합, `ffmpeg` 무손실 병합
* **DASH (`.mpd`):** 화질을 골라 영상과 음성 조각을 받아 합칩니다. VP9나 AV1에 Opus 음성이면 WebM으로, 그 밖에는 MP4로 저장합니다.
* **직접 스트림 (`.mp4`, `.webm`, `.m4a` 등):** `.part` 스트리밍 저장, 연결이 끊기면 `Range`로 이어받기, 실시간 진행률/속도/ETA 보고
* **헤더 전달:** 확장에서 보낸 `Referer`, `Origin`, `Cookie`, `User-Agent`, `Authorization` 자동 적용
* **페이지 주소:** `crates/extractor`가 아는 사이트는 페이지 주소를 그대로 추가할 수 있습니다. 다운로드를 시작할 때 영상을 찾고, 주소가 만료되면 한 번 다시 찾습니다. 로그인 쿠키는 그 사이트에만 보내고, 내부망 주소로는 연결하지 않습니다.
* **화질:** 해상도를 먼저 맞추고, 같은 해상도에서는 재생 호환이 좋은 H.264를 고릅니다. 영상과 음성이 따로 있으면 각각 받아 합칩니다.
* **미지원 응답:** 지원하지 않는 웹페이지(HTML), 진행 중인 라이브 방송, AES-128 외의 암호화(DRM 포함)는 파일로 저장하지 않고 오류로 표시합니다.
