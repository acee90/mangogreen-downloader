<div align="center">

<img src="rust-engine/static/icon.svg" alt="" width="72" height="72" />

# MangoGreen Downloader

**영상과 음악을 내 컴퓨터에 저장하는 다운로더**

페이지 주소를 넣거나 브라우저에서 재생 중인 영상을 골라 받습니다. 받은 영상의 자막은 형제 프로젝트 [MangoGreen Subtitle](https://subtitle.mangogreen.xyz)로 만들 수 있습니다. [alexta69/metube](https://github.com/alexta69/metube)에서 출발했습니다.

<p>
  <img src="https://img.shields.io/badge/Engine-Rust%20%2B%20Axum%20%2B%20Reqwest-orange?style=flat-square" alt="Rust Engine" />
  <img src="https://img.shields.io/badge/Desktop-Tauri-24C8DB?style=flat-square" alt="Tauri" />
  <img src="https://img.shields.io/badge/Extension-Firefox%20MV2-FF7139?style=flat-square" alt="Firefox Extension" />
  <img src="https://img.shields.io/badge/Secrets-Infisical-7C3AED?style=flat-square" alt="Infisical" />
</p>

[핵심 기능](#-핵심-기능) · [동작 구조](#-동작-구조) · [구성 요소](#-구성-요소) · [빠른 시작](#-빠른-시작) · [비밀키 관리](#-비밀키-관리-infisical)

</div>

---

## ✨ 핵심 기능

| 기능 | 설명 |
| :--- | :--- |
| **🔍 실시간 스트림 스니핑** | Firefox 사이드바(`MangoGreen Downloader 확장`)가 탭에서 재생 중인 HLS(`.m3u8`), DASH(`.mpd`), MP4/WebM, 오디오 스트림을 자동 감지합니다. |
| **🖼️ 썸네일 & 메타데이터 미리보기** | 감지된 스트림의 썸네일, 해상도, 재생 시간, 용량 및 전달될 헤더(`Referer`, `Cookie`, `Auth`)를 사이드바에서 바로 확인합니다. |
| **⚡ 초경량 Rust HLS 엔진** | Python/`yt-dlp` 설치 없이 엔진과 약 4MB짜리 전용 `ffmpeg`만으로 동작하며, 멀티스레드 세그먼트 병렬 다운로드, AES-128-CBC 복호화, `#EXT-X-MAP`(fMP4) 무손실 병합을 지원합니다. |
| **🛡️ 헤더 자동 전달 & CDN 호환** | 브라우저 요청의 `Referer`, `Origin`, `Cookie`, `User-Agent`, `Authorization`을 엔진에 전달하며, HTTP/1.1 Title-Case 헤더 직렬화로 Cloudflare 등 CDN 차단을 회피합니다. |
| **🖥️ 네이티브 데스크톱 통합** | Tauri 데스크톱 앱(`metube-desktop`), 시스템 트레이, Firefox Native Messaging 연동을 통해 브라우저에서 클릭 시 백그라운드 엔진을 자동 기동합니다. |

---

## 🔄 동작 구조

```mermaid
flowchart LR
  FF["Firefox 브라우저\n(MangoGreen Downloader 확장)"] -->|"스트림 감지 + 헤더 추출"| NM["Native Messaging\n(org.metube.engine)"]
  NM -->|"미실행 시 자동 기동"| RE["Rust 다운로드 엔진\n(127.0.0.1:8081)"]
  FF -->|"POST /add (URL + Headers)"| RE
  RE -->|"병렬 세그먼트 수신 & 복호화"| FFmpeg["ffmpeg 무손실 병합"]
  FFmpeg -->|"MP4 / M4A 저장"| DL["~/Downloads/mangogreen"]
  DT["Tauri 데스크톱 / 트레이\n(metube-desktop)"] --- RE
```

---

## 📦 구성 요소

| 경로 | 역할 |
| :--- | :--- |
| [`rust-engine/`](rust-engine) | 순수 Rust(`axum` + `tokio` + `reqwest`) 기반 HLS/직접 스트림 다운로드 엔진, 내장 웹 GUI (`127.0.0.1:8081`), Firefox Native Messaging 호스트 |
| [`crates/extractor/`](crates/extractor) | 웹페이지 주소에서 영상 스트림을 찾는 추출기 크레이트 (유튜브, Vimeo, Dailymotion, Reddit 등) |
| [`desktop-tauri/`](desktop-tauri) | 로컬 엔진 수명 주기와 시스템 트레이를 관리하는 Tauri 데스크톱 앱 (`metube-desktop`) |
| [`extension-firefox/`](extension-firefox) | Firefox 사이드바 미디어 스니퍼 확장(`manifest.json` MV2) 및 AMO 서명/배포 스크립트(`release-amo.sh`) |
| [`tray/`](tray) | 데스크톱 런처(`tray/metube_app.sh`) |
| [`install-desktop-app.sh`](install-desktop-app.sh) | `~/.local/share/applications/metube.desktop` 및 Firefox Native Messaging 매니페스트 등록 스크립트 |
| [`app/`](app) · [`ui/`](ui) | 업스트림 MeTube(`alexta69/metube`) Python/Angular 원본 및 데스크톱 서비스 연동 수정분 |

---

## 🚀 빠른 시작

### AI 에이전트에게 맡기기
Claude Code, Codex, Cursor처럼 터미널을 쓸 수 있는 AI 에이전트에 아래 문장을 붙여 넣으세요. Docker가 있으면 설치와 환경 구성을 알아서 합니다. 다운로드는 설치가 끝난 뒤 웹 화면에서 하면 됩니다.

```text
https://github.com/acee90/video-downloader 를 ~/mangogreen-downloader 에 클론하고, docs/ai-agent.md 를 읽은 뒤 그대로 설치해 줘. 끝나면 웹 화면 주소와 저장 폴더를 알려 줘.
```

저장 폴더나 포트를 바꾸거나 문제가 생겼을 때는 이렇게 시키세요. 웹 화면의 **에러 로그 복사**로 복사한 내용을 함께 붙이면 더 정확합니다.

```text
~/mangogreen-downloader 의 docs/ai-agent.md 를 읽고 문제를 찾아 고쳐 줘. 증상: (겪은 일)
```

직접 할 때도 명령은 같습니다.

```bash
./mangogreen setup     # 설치, 업데이트, 바꾼 설정 적용. 처음에는 5~15분 걸립니다
./mangogreen doctor    # 문제가 있는지 확인
```

### 1. Rust 다운로드 엔진 빌드
```bash
cd rust-engine
cargo build --release
./build-ffmpeg.sh   # 전용 ffmpeg 빌드 (시스템 ffmpeg이 있으면 생략 가능)
```

### 2. Tauri 데스크톱 앱 빌드 (선택)
```bash
cd desktop-tauri
cargo build --release
```

### 3. 데스크톱 앱 & Firefox Native Messaging 등록
```bash
./install-desktop-app.sh
```

### 4. 단독 실행 (웹 GUI / API)
```bash
./rust-engine/start-rust-engine.sh
```
이름을 바꾸기 전(`metube-rust-engine`)에 설치했다면 `pkill -f metube-rust-engine`으로 이전 엔진을 끄고 1~3을 한 번 다시 실행하세요.

실행 후 `http://127.0.0.1:8081` 또는 Firefox 사이드바(`Alt+Shift+M`)에서 바로 사용할 수 있습니다.

### 5. Docker로 실행 (앱 대신)
```bash
docker compose up -d            # 처음 한 번은 빌드하느라 몇 분 걸립니다
```
`http://127.0.0.1:8081`과 Firefox 확장에서 바로 사용할 수 있고, 파일은 `~/Downloads/mangogreen`에 저장됩니다. 업데이트는 `git pull && ./mangogreen setup`입니다.

값은 저장소 루트의 `.env` 파일로 바꿉니다.

| 변수 | 기본값 | 설명 |
| :--- | :--- | :--- |
| `MANGOGREEN_DIR` | `~/Downloads/mangogreen` | 파일을 저장할 폴더 |
| `MANGOGREEN_PORT` | `8081` | 접속할 포트 |
| `MANGOGREEN_BIND` | `127.0.0.1` | 휴대폰 등 다른 기기에서도 쓰려면 `0.0.0.0`. **아래 비밀번호를 함께 정하세요** |
| `MANGOGREEN_PASSWORD` | (없음) | 웹 화면, 확장, API에 로그인을 요구함. 8자 이상. `$`나 `#`이 들어가면 작은따옴표로 감싸기 |
| `PUID` / `PGID` | `1000` | 파일 소유자 번호 (`id -u`, `id -g`) |
| `COMPOSE_FILE` | `compose.yaml` | `compose.yaml:compose.firefox.yaml`이면 설정 화면의 "Firefox 쿠키 사용"을 쓸 수 있음. **컨테이너에 Firefox 프로필(모든 사이트의 쿠키와 저장된 비밀번호 파일)이 보이므로 `MANGOGREEN_BIND`를 바꾸지 않았을 때만 쓰세요** |
| `FIREFOX_DIR` | `~/.mozilla/firefox` | 위 설정에서 연결할 Firefox 폴더. Snap은 `~/snap/firefox/common/.mozilla/firefox`, 새로 설치한 Firefox 147 이상은 `~/.config/mozilla/firefox` |

#### 다른 기기에서 접속하기

`.env`에 두 값을 적고 `./mangogreen setup`을 다시 실행합니다. 다른 기기에서는 `http://<엔진이 있는 컴퓨터의 IP>:8081`을 열고 로그인합니다.

```bash
MANGOGREEN_BIND=0.0.0.0
MANGOGREEN_PASSWORD='여덟 글자 이상의 비밀번호'
```

- 로그인은 1년 동안 유지됩니다. 비밀번호를 바꾸면 모든 기기에서 로그아웃됩니다. 다섯 번 틀리면 그 기기는 1분 동안 로그인할 수 없습니다. Docker Desktop이나 리버스 프록시에서는 기기를 구별할 수 없어, 이때 다른 기기도 새로 로그인할 수 없습니다.
- **집 밖에서 쓰려면 Tailscale 같은 VPN을 쓰세요.** http에서는 비밀번호가 암호화되지 않으므로 공유기에서 포트를 바로 열면 안 됩니다. https 리버스 프록시를 쓴다면 그 주소를 `CORS_ALLOWED_ORIGINS`에 적으세요.

#### 로그인이 필요한 영상은 Firefox 확장으로

주소만으로 안 받아지거나 로그인해야 보이는 영상은 Firefox 쿠키 설정보다 [확장](extension-firefox)을 권합니다. 재생 중인 영상을 찾아 로그인 정보와 함께 엔진으로 보냅니다. 엔진이 다른 컴퓨터에 있으면 https일 때만 로그인 정보를 보냅니다. 설치 방법은 웹 화면의 **Firefox 확장** 탭에 있습니다. 컨테이너가 켜져 있으면 데스크톱 앱 등록(`install-desktop-app.sh`)은 필요 없습니다.

#### 저장 폴더 바꾸기

`.env`에 전체 경로를 적고 `./mangogreen setup`을 다시 실행합니다. 웹 화면에서는 바꿀 수 없습니다.

```bash
MANGOGREEN_DIR="/home/me/Videos/mangogreen"
```

- 받은 파일은 옮겨지지 않습니다. 기록과 설정은 저장 폴더 안의 `.metube`에 있으므로, 이어서 쓰려면 이 폴더도 새 위치로 복사하세요.
- **외장·추가 디스크는 부팅할 때 연결되도록 설정한 뒤 쓰세요.** `/media`나 `/run/media` 아래의 디스크는 보통 로그인한 뒤에 연결됩니다. 컨테이너가 먼저 켜지면 Docker가 그 자리에 빈 폴더를 만들어 파일이 다른 디스크에 저장되고, `/run/media`라면 재부팅할 때 사라집니다. `/etc/fstab`에 고정 경로로 등록하고, 디스크보다 먼저 켜지지 않도록 `x-systemd.before=docker.service` 옵션을 넣으세요. UUID는 `lsblk -f`로 확인합니다.

```text
UUID=<디스크 UUID> /mnt/data ext4 defaults,nofail,x-systemd.before=docker.service 0 2
```

데스크톱 앱으로 켠 엔진이 있으면 같은 포트를 쓰므로 먼저 종료하세요. 이름을 바꾸기 전에 `~/Downloads/metube`에 받았다면 한 번은 `./mangogreen setup`으로 업데이트하세요. 폴더 이름을 `~/Downloads/mangogreen`으로 바꿔 파일과 기록을 이어 쓰고, 이전 컨테이너(`metube-engine`)도 정리합니다. Docker 없이 쓴다면 엔진을 끄고 `mv ~/Downloads/metube ~/Downloads/mangogreen`을 실행한 뒤, 웹 화면 설정의 저장 폴더를 확인하세요. `.env`의 `METUBE_*` 값은 계속 쓸 수 있습니다.

---

## ⚙️ Rust 엔진 주요 환경 변수

| 변수 | 기본값 | 설명 |
| :--- | :--- | :--- |
| `HOST` | `127.0.0.1` | 엔진 바인딩 호스트 |
| `PORT` | `8081` | 엔진 리스닝 포트 |
| `DOWNLOAD_DIR` | `~/Downloads/mangogreen` | 다운로드 파일 저장 경로 |
| `DOWNLOAD_DIR_FIXED` | (없음) | `true`면 화면에서 저장 폴더를 바꿀 수 없음. Docker 이미지의 기본값 |
| `HOST_DOWNLOAD_DIR` | (없음) | 화면에 표시할 저장 폴더의 실제 경로. `compose.yaml`이 `MANGOGREEN_DIR` 값으로 채움 |
| `STATE_DIR` | `$DOWNLOAD_DIR/.metube` | 기록(`rust_history.json`)·설정(`rust_settings.json`)·임시 세그먼트 경로 |
| `FIREFOX_DIR` | (자동) | 쿠키를 읽을 Firefox 폴더. 비워 두면 일반, Snap, Flatpak 설치 위치에서 최근에 쓴 프로필을 찾음. `HOST`나 `CORS_ALLOWED_ORIGINS`로 다른 곳에서도 접속할 수 있게 한 엔진에서는 이 값을 지정해야만 쿠키를 쓸 수 있는데, **접속할 수 있는 누구나 내 로그인으로 받을 수 있게 되므로** 권장하지 않음 |
| `MAX_CONCURRENT_DOWNLOADS` | `3` | 동시 다운로드 작업 수 (`1`~`10`) |
| `HLS_CONCURRENCY` | `8` | HLS 세그먼트 병렬 다운로드 스레드 수 (`1`~`32`) |
| `CORS_ALLOWED_ORIGINS` | (없음) | 엔진을 호출할 수 있는 다른 웹사이트의 Origin 목록(쉼표로 구분). 엔진 화면과 브라우저 확장은 항상 허용되며, 도메인 이름(리버스 프록시 등)으로 접속할 때도 그 주소를 등록해야 함. `*`는 모든 웹사이트를 허용하므로 권장하지 않음 |

---

## 🔐 비밀키 관리 (Infisical)

Firefox AMO 서명용 자격 증명(`FIREFOX_JWT_ISSUER`, `FIREFOX_JWT_SECRET`)은 `.gitignore`로 Git 추적에서 제외되어 있으며, **Infisical**의 `video-downloader` 프로젝트(`dev` 환경)에서 관리합니다.

```bash
# Infisical로 비밀키를 주입해 AMO 릴리스 스크립트 실행
# 채널은 unlisted(직접 배포) 또는 listed(AMO 공개) 중에서 선택
infisical run --env=dev -- ./extension-firefox/release-amo.sh --sign --channel unlisted
```

---

## 📚 업스트림 MeTube 참고 문서 (원본)

이 저장소는 [`alexta69/metube`](https://github.com/alexta69/metube)를 `upstream`으로 두고 있습니다. Docker 기반 원본 MeTube 실행 및 전체 `yt-dlp` 환경 변수 레퍼런스는 아래 접힌 영역에서 확인할 수 있습니다.

<details>
<summary>원본 MeTube (Docker / yt-dlp) 문서 펼치기</summary>

### Quick start (Docker)

```bash
docker run -d -p 8081:8081 -v /path/to/downloads:/downloads ghcr.io/alexta69/metube
```

```yaml
services:
  metube:
    image: ghcr.io/alexta69/metube
    container_name: metube
    restart: unless-stopped
    ports:
      - "8081:8081"
    volumes:
      - /path/to/downloads:/downloads
```

### Runtime and permissions

| Variable | Default | Description |
| :--- | :--- | :--- |
| `PUID` / `PGID` | `1000` | User and group MeTube runs as and writes files with. Legacy `UID`/`GID` also work. |
| `UMASK` | `022` | Umask for the files MeTube creates. |
| `CHOWN_DIRS` | `true` | Make `PUID:PGID` the owner of the download, state and temp directories at startup. |
| `LOGLEVEL` | `INFO` | `DEBUG`, `INFO`, `WARNING`, `ERROR`, `CRITICAL` or `NONE`. |
| `ENABLE_ACCESSLOG` | `false` | Log every HTTP request. |
| `DEFAULT_THEME` | `auto` | UI theme: `light`, `dark`, or `auto` to follow the system. |

### Downloads & Directories

| Variable | Default | Description |
| :--- | :--- | :--- |
| `MAX_CONCURRENT_DOWNLOADS` | `3` | Downloads that run at once; the rest wait their turn. |
| `DOWNLOAD_DIR` | `/downloads` | Where downloads are saved. |
| `AUDIO_DOWNLOAD_DIR` | same as `DOWNLOAD_DIR` | Where audio-only downloads are saved. |
| `TEMP_DIR` | `/downloads` | Where files are written while downloading. |
| `STATE_DIR` | `/downloads/.metube` | Where MeTube keeps its queue, history, subscriptions and uploaded cookies. |
| `YTDL_OPTIONS` | `{}` | Options for every download, as a JSON object. |
| `ALLOW_YTDL_OPTIONS_OVERRIDES` | `false` | Show a field for per-download yt-dlp options in the UI. |
| `CORS_ALLOWED_ORIGINS` | | Comma-separated origins allowed to call MeTube from other sites. |

자세한 가이드는 [MeTube Wiki](https://github.com/alexta69/metube/wiki)를 참고하세요.

</details>
