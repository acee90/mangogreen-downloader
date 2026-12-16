# metube-rust-engine (순수 Rust HLS/MP4 백그라운드 엔진)

Python/`yt-dlp` 없이 `tokio` + `axum` + `reqwest` + `ffmpeg`만으로 동작하는 초경량 다운로드 엔진입니다.  
기존 Firefox 확장프로그램([extension-firefox](file:///home/junhee/projects/video-downloader/extension-firefox))과 우분투 트레이([tray/metube_tray.py](file:///home/junhee/projects/video-downloader/tray/metube_tray.py))가 사용하는 HTTP API(`GET /version`, `GET /history`, `POST /add`, `POST /delete`)와 100% 호환됩니다.

## 빌드 및 실행

```bash
cd /home/junhee/projects/video-downloader/rust-engine
cargo build --release
./start-rust-engine.sh
```

## 지원 기능
* **HLS (`.m3u8`):** 마스터/미디어 플레이리스트 파싱, 화질 선택(`best`/`1080`/`720`/`480`/`worst`), 멀티스레드 세그먼트 병렬 다운로드(기본 8스레드, `HLS_CONCURRENCY`로 조정), AES-128-CBC 복호화, `#EXT-X-MAP`(fMP4) 지원, `ffmpeg` 무손실 병합
* **직접 스트림 (`.mp4`, `.webm`, `.m4a` 등):** `.part` 스트리밍 저장 및 실시간 진행률/속도/ETA 보고
* **헤더 전달:** 확장에서 보낸 `Referer`, `Origin`, `Cookie`, `User-Agent`, `Authorization` 자동 적용
* **참고:** 유튜브 등 일반 웹페이지 URL 파싱(`yt-dlp` extractor)은 포함하지 않으며, 브라우저 확장이 추출한 스트림 URL(`.m3u8`/`.mp4`) 전용입니다.
