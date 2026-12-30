<div align="center">

<img src="rust-engine/static/icon.svg" alt="" width="72" height="72" />

# MangoGreen Downloader

**영상과 음악을 내 컴퓨터에 저장하는 다운로더**

[설치](#설치) · [사용 방법](#사용-방법) · [설정](#설정) · [업데이트와 관리](#업데이트와-관리) · [문제 해결](#문제-해결)

<img src="docs/screenshot.png" alt="MangoGreen Downloader 웹 화면" width="720" />

</div>

브라우저에서 페이지 주소를 붙여 넣으면 영상을 찾아 받습니다. Docker로 설치하며, 파이썬이나 `yt-dlp`는 필요 없습니다.

- **지원 사이트:** 유튜브, X, TikTok, Facebook, Reddit, Vimeo, Dailymotion, Twitch, CHZZK, SOOP, SoundCloud, Streamable. 그 밖의 페이지에서도 영상을 찾아봅니다. ([사이트별 제한](crates/extractor/README.md))
- **화질 선택:** 최고 화질부터 360p까지, 또는 소리만
- **여러 기기:** 휴대폰에서도 같은 화면으로 영상을 추가하고 받은 파일을 내려받을 수 있습니다.
- **Firefox 확장:** 로그인해야 보이는 영상이나 주소만으로 찾지 못한 영상은 브라우저에서 재생해 받습니다.

받을 수 없는 것: 재생목록과 채널 전체, 자막, 라이브 방송, DRM으로 보호된 영상. 받을 권리가 있는 영상에만 사용하세요.

받은 영상의 자막은 형제 프로젝트 [MangoGreen Subtitle](https://subtitle.mangogreen.xyz)로 만들 수 있습니다.

## 설치

### 1. 준비
- **Linux:** [Docker Engine](https://docs.docker.com/engine/install/)
- **macOS:** [Docker Desktop](https://docs.docker.com/desktop/setup/install/mac-install/)
- **Windows:** [WSL2](https://learn.microsoft.com/windows/wsl/install)와 [Docker Desktop](https://docs.docker.com/desktop/setup/install/windows-install/). 아래 명령은 WSL 터미널에서 실행합니다.

Docker Desktop은 설치한 뒤 한 번 실행하세요. Windows에서는 Docker Desktop의 **Settings → Resources → WSL integration**에서 쓰는 배포판(예: Ubuntu)도 켭니다.

터미널에서 `docker compose version`을 입력해 버전이 나오면 준비가 끝난 것입니다. `git`도 필요합니다.

### 2. 내려받고 켜기
```bash
git clone https://github.com/acee90/mangogreen-downloader ~/mangogreen-downloader
cd ~/mangogreen-downloader
./mangogreen setup
```
약 10MB의 이미지를 내려받아 켭니다. 끝나면 웹 화면 주소와 저장 폴더가 나옵니다. 일반 PC(amd64)와 애플 실리콘 맥, 라즈베리파이(arm64)에서 쓸 수 있습니다.

### 3. 열기
브라우저에서 **<http://127.0.0.1:8081>** 을 엽니다. 받은 파일은 내 컴퓨터의 `~/Downloads/mangogreen`에 저장됩니다. 컴퓨터를 다시 켜면 Docker와 함께 저절로 켜집니다. Docker Desktop은 설정에서 로그인할 때 시작하도록 켜 두세요.

> **Windows:** 이 폴더는 Windows의 다운로드 폴더가 아니라 WSL 안에 있습니다. WSL 터미널에서 `cd ~/Downloads/mangogreen && explorer.exe .`을 실행하면 탐색기로 열립니다. Windows 폴더에 저장하려면 [설정](#설정)에서 `MANGOGREEN_DIR="/mnt/c/Users/내이름/Downloads/mangogreen"`처럼 적으세요.

<details>
<summary><b>AI 에이전트에게 설치 맡기기</b></summary>

Claude Code, Codex, Cursor처럼 터미널을 쓸 수 있는 AI 에이전트에 붙여 넣으세요.

```text
https://github.com/acee90/mangogreen-downloader 를 ~/mangogreen-downloader 에 클론하고, docs/ai-agent.md 를 읽은 뒤 그대로 설치해 줘. 끝나면 웹 화면 주소와 저장 폴더를 알려 줘.
```

설정을 바꾸거나 문제가 생겼을 때는 이렇게 시킵니다. 웹 화면의 **에러 로그 복사**로 복사한 내용을 함께 붙이면 더 정확합니다.

```text
~/mangogreen-downloader 의 docs/ai-agent.md 를 읽고 문제를 찾아 고쳐 줘. 증상: (겪은 일)
```
</details>

<details>
<summary><b>NAS처럼 저장소를 클론하기 어려운 곳에 설치하기</b></summary>

아래 내용을 `compose.yaml`로 저장하고 `docker compose up -d`를 실행합니다. `/path/to/downloads` 두 곳은 미리 만들어 둔 저장 폴더로, `PUID`와 `PGID`는 그 폴더 주인의 번호로 바꾸세요. 업데이트는 `docker compose pull && docker compose up -d`입니다.

```yaml
services:
  downloader:
    image: ghcr.io/acee90/mangogreen-downloader:latest
    container_name: mangogreen-downloader
    restart: unless-stopped
    ports:
      - "8081:8081"
    volumes:
      - /path/to/downloads:/downloads
    environment:
      HOST_DOWNLOAD_DIR: /path/to/downloads   # 웹 화면에 보여 줄 폴더 위치
      PUID: 1000
      PGID: 1000
      MANGOGREEN_PASSWORD: 'CHANGE'   # 8자 이상으로 바꿔야 켜집니다. $는 $$로 적으세요
```
</details>

## 사용 방법

### 주소로 받기
1. 영상 페이지의 주소를 복사해 웹 화면의 맨 위 칸에 붙여 넣습니다.
2. 화질을 고르고 **다운로드 추가**를 누릅니다. 소리만 받으려면 **소리만**을 고릅니다.
3. 받은 파일은 저장 폴더에 있습니다. 휴대폰 같은 다른 기기에서는 **내려받기**를 눌러 가져옵니다.

동시에 받을 개수, 속도 제한, 완료 목록 처리는 **설정** 탭에서 바꿉니다.

### 로그인이 필요한 영상
[Firefox 확장](extension-firefox)을 쓰세요. 페이지에 로그인해 영상을 재생하면 사이드바에 나타나고, **MangoGreen으로 받기**를 누르면 로그인 정보와 함께 엔진으로 보냅니다. 설치 방법은 웹 화면의 **Firefox 확장** 탭에 있습니다.

확장 없이 이 컴퓨터의 Firefox 로그인을 쓰는 방법도 있지만, 되지 않는 사이트가 많고 **모든 사이트의 쿠키와 저장된 비밀번호 파일이 컨테이너에 보입니다.** 필요하면 `.env`에서 `COMPOSE_FILE`을 켜고 적용한 뒤, 웹 화면의 **설정 → Firefox 쿠키 사용**을 켜세요.

## 설정

바꿀 것이 없으면 건너뛰어도 됩니다. 설정은 저장소 폴더의 `.env` 파일에 적습니다. `setup`이 처음 실행될 때 설명이 달린 [예시](.env.example)로 만들어 둡니다.

```bash
cd ~/mangogreen-downloader
nano .env              # 바꿀 줄의 맨 앞 #을 지우고 값을 고칩니다. 저장은 Ctrl+O와 Enter, 끝내기는 Ctrl+X
./mangogreen setup     # 적용
```

이 예시가 생기기 전에 설치했다면 `.env`에 설명이 없습니다. 아래 표나 예시에서 필요한 줄만 옮겨 적으세요.

| 변수 | 기본값 | 설명 |
| :--- | :--- | :--- |
| `MANGOGREEN_DIR` | `~/Downloads/mangogreen` | 파일을 저장할 폴더. 전체 경로로 적음 |
| `MANGOGREEN_PORT` | `8081` | 접속할 포트. 바꾸면 Firefox 확장의 엔진 주소도 바꿔야 함 |
| `MANGOGREEN_BIND` | `127.0.0.1` | 다른 기기에서도 쓰려면 `0.0.0.0`. **비밀번호를 함께 정하세요** |
| `MANGOGREEN_PASSWORD` | (없음) | 웹 화면과 확장에 로그인을 요구함. 8자 이상, 작은따옴표로 감싸기 |
| `PUID` / `PGID` | `1000` | 받은 파일의 주인 (`id -u`, `id -g`). `setup`이 필요하면 적어 줌 |
| `MANGOGREEN_VERSION` | `latest` | 새 버전에 문제가 있을 때 되돌릴 버전. 예: `sha-1a2b3c4` ([버전 목록](https://github.com/acee90/mangogreen-downloader/pkgs/container/mangogreen-downloader)) |
| `CORS_ALLOWED_ORIGINS` | (없음) | 도메인 이름(리버스 프록시 등)으로 접속할 때 그 주소. 쉼표로 구분 |
| `COMPOSE_FILE` | `compose.yaml` | `compose.yaml:compose.firefox.yaml`이면 이 컴퓨터의 Firefox 쿠키를 쓸 수 있음. `MANGOGREEN_BIND`를 바꿨다면 쓰지 마세요 |
| `FIREFOX_DIR` | `~/.mozilla/firefox` | 위 설정에서 쓸 Firefox 폴더. Snap은 `~/snap/firefox/common/.mozilla/firefox`, 새로 설치한 Firefox 147 이상은 `~/.config/mozilla/firefox`를 전체 경로로 적음 |

### 휴대폰이나 다른 컴퓨터에서 쓰기
`.env`에서 두 줄을 켜고 비밀번호를 바꾼 뒤 `./mangogreen setup`을 실행합니다.

```bash
MANGOGREEN_BIND=0.0.0.0
MANGOGREEN_PASSWORD='CHANGE'
```

같은 와이파이의 다른 기기에서 `http://<이 컴퓨터의 IP>:8081`을 열고 로그인합니다. IP는 Linux에서 `hostname -I`, macOS에서 `ipconfig getifaddr en0`으로 확인합니다. Windows에서는 WSL이 아니라 PowerShell에서 `ipconfig`를 실행해 Wi-Fi의 IPv4 주소를 봅니다.

- 로그인은 1년 동안 유지되고, 비밀번호를 바꾸면 모든 기기에서 로그아웃됩니다. 다섯 번 틀리면 1분 동안 로그인할 수 없습니다.
- 다른 기기의 Firefox 확장은 엔진 주소가 https일 때만 로그인 정보를 보냅니다.
- **집 밖에서는 Tailscale 같은 VPN으로 접속하세요.** 공유기에서 포트를 바로 열면 비밀번호가 암호화되지 않은 채 전송됩니다.

### 저장 폴더 바꾸기
받은 파일과 기록은 자동으로 옮겨지지 않습니다. 이어서 쓰려면 엔진을 끄고(`./mangogreen stop`) 이전 폴더의 내용을 숨김 폴더 `.metube`(기록과 설정)까지 새 폴더로 옮긴 뒤, `MANGOGREEN_DIR`를 바꾸고 `./mangogreen setup`을 실행하세요.

<details>
<summary>외장 디스크나 추가 디스크에 저장할 때 (Linux)</summary>

`/media`나 `/run/media` 아래의 디스크는 보통 로그인한 뒤에 연결됩니다. 컨테이너가 먼저 켜지면 Docker가 그 자리에 빈 폴더를 만들어 파일이 다른 디스크에 저장되고, `/run/media`라면 재부팅할 때 사라집니다. `/etc/fstab`에 고정 경로로 등록하세요. UUID는 `lsblk -f`로 확인합니다.

```text
UUID=<디스크 UUID> /mnt/data ext4 defaults,nofail,x-systemd.before=docker.service 0 2
```
</details>

## 업데이트와 관리

저장소 폴더(`~/mangogreen-downloader`)에서 실행합니다.

| 하고 싶은 일 | 명령 |
| :--- | :--- |
| 업데이트 | `git pull && ./mangogreen setup` |
| 문제 확인 | `./mangogreen doctor` |
| 끄기 / 다시 켜기 | `./mangogreen stop` / `./mangogreen setup` |
| 터미널에서 받기 | `./mangogreen get '<주소>'` |
| 지우기 (받은 파일은 남음) | `docker compose down --rmi all` |

`./mangogreen`을 쓰지 않고 `docker compose pull && docker compose up -d`로 켜도 됩니다. 이때는 저장 폴더를 먼저 만들고 `PUID`와 `PGID`를 확인하세요.

예전 데스크톱 앱이나 `metube`라는 이름으로 설치했다면 [이전 버전에서 옮기기](docs/upgrade.md)를 먼저 읽으세요.

## 문제 해결

먼저 `./mangogreen doctor`를 실행하세요. 문제와 고치는 방법을 알려 줍니다.

| 증상 | 해결 |
| :--- | :--- |
| `docker`를 찾을 수 없음 | Docker를 설치했는지 확인. Docker Desktop이면 실행하고, Windows는 WSL integration도 켜기 |
| 웹 화면이 열리지 않음 | Docker가 켜져 있는지 확인하고 `./mangogreen setup` |
| `permission denied` (Docker) | `sudo usermod -aG docker $USER`를 실행하고 다시 로그인 |
| 포트를 다른 프로그램이 쓰고 있음 | `.env`에 `MANGOGREEN_PORT=8091` |
| 갑자기 한 사이트만 안 됨 | 사이트가 바뀐 것일 수 있으니 업데이트 |
| 로그인이 필요하거나 영상을 찾지 못함 | Firefox 확장으로 재생해서 받기 |
| 자동 접속으로 보고 막음 | VPN을 끄고 잠시 뒤 다시 시도 |
| 비밀번호를 잊음 | `.env`에서 바꾸고 `./mangogreen setup` |

## 개발

| 경로 | 역할 |
| :--- | :--- |
| [`rust-engine/`](rust-engine) | 다운로드 엔진, 웹 화면, Docker 이미지. Docker 없이 실행하는 방법 |
| [`crates/extractor/`](crates/extractor) | 페이지 주소에서 영상을 찾는 사이트별 추출기 |
| [`extension-firefox/`](extension-firefox) | Firefox 확장 |
| [`docs/ai-agent.md`](docs/ai-agent.md) | AI 에이전트용 설치와 문제 해결 안내 |

코드를 고치기 전에 [AGENTS.md](AGENTS.md)를 읽으세요. [alexta69/metube](https://github.com/alexta69/metube)에서 출발해 Rust로 새로 만들었고, 사이트별 추출기는 [yt-dlp](https://github.com/yt-dlp/yt-dlp)를 옮긴 것입니다. 라이선스는 [AGPL-3.0](LICENSE)입니다.
