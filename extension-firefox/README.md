# MangoGreen Downloader Firefox 확장

Firefox 사이드바(`sidebar_action`)에서 현재 탭의 동영상/오디오 스트림(`.m3u8`, `.mpd`, `.mp4`, `.webm`, `.m4a` 등)과 인증 헤더(`Referer`, `Origin`, `Cookie`, `User-Agent`, `Authorization`)를 실시간으로 감지하고, **자동 썸네일·해상도·재생시간**을 보고 원하는 영상을 골라 로컬 **엔진**로 전송하는 확장프로그램입니다.

브라우저가 종료되어도 다운로드는 엔진에서 끝까지 이어집니다.

---

## 1. Firefox에 확장프로그램 로드하기

1. Firefox 주소창에 `about:debugging#/runtime/this-firefox` 입력
2. **임시 부가 기능 로드… (Load Temporary Add-on…)** 클릭
3. 이 저장소의 `extension-firefox/manifest.json` 선택
4. 설치 직후 Firefox 왼쪽 사이드바가 열립니다. 툴바의 **MangoGreen Downloader** 아이콘 클릭 또는 `Alt+Shift+M`으로 언제든 사이드바를 열고 닫을 수 있습니다.

---

## 2. 엔진 연결하기

### Docker로 설치했을 때
`./mangogreen setup`으로 설치했다면 더 할 일이 없습니다. 포트를 바꿨다면 **설정 → 엔진 주소**만 맞추세요. 동시 다운로드 수는 엔진의 웹 화면에서 바꿉니다. 아래의 데스크톱 등록까지 하면 두 엔진이 같은 포트를 두고 부딪힙니다.

### Docker 없이 쓸 때
저장소 루트에서 한 번만 실행합니다. Python은 필요하지 않습니다.

```bash
(cd rust-engine && cargo build --release && ./build-ffmpeg.sh)
./install-desktop-app.sh
```

이후 **MangoGreen으로 받기**를 누르면 로컬 엔진이 자동으로 켜집니다. Firefox를 닫아도 다운로드는 끝까지 이어집니다. `desktop-tauri`를 빌드해 두었다면 트레이 아이콘도 함께 나타납니다.

- Firefox가 로컬 앱 연결을 물으면 `org.metube.engine`을 허용하세요.
- **설정 → 로컬 엔진**에서 최대 동시 다운로드 수를 바꿀 수 있습니다. 엔진이 꺼져 있어도 저장됩니다.
- 엔진은 스스로 종료되지 않습니다. 트레이의 **종료**를 누르거나 `pkill mangogreen-engi`를 실행하세요.
- 저장소를 옮기거나 이름을 바꾸기 전(`metube-rust-engine`)에 설치했다면 `./install-desktop-app.sh`를 다시 실행하세요. 켜져 있는 이전 엔진은 `pkill -f metube-rust-engine`으로 끕니다.

기본 주소는 `http://127.0.0.1:8081`, 저장 폴더는 `~/Downloads/mangogreen`입니다.

---

## 3. 사용 방법

1. 사이드바를 연 상태에서 동영상이 있는 웹페이지를 탐색하거나 **영상을 재생(▶)** 합니다.
2. 현재 탭에서 스트림이 감지되면 **실시간으로 카드가 추가**되며, `.m3u8` / `.mp4` 영상은 자동으로 첫 프레임 **썸네일·해상도·재생시간**을 추출해 표시합니다. (핫링크/쿠키 보호가 있는 스트림도 감지된 헤더를 사용해 썸네일을 가져옵니다.)
3. 한 페이지에 영상이 여러 개일 때 썸네일을 보고 원하는 항목을 선택한 뒤:
   - **`MangoGreen으로 받기`**: 스트림 URL과 요청 헤더를 로컬 엔진로 전송합니다. 전송 후에는 **Firefox를 닫아도 다운로드가 계속 진행**됩니다.
   - **`직접 받기`**: `.mp4`/`.webm` 같은 단일 파일에 한해 브라우저 기본 다운로드로 즉시 내려받습니다. (`.m3u8`/`.mpd`는 엔진 전용)
   - **`복사`**: 스트림 URL을 클립보드에 복사합니다.
4. 우측 상단 **설정**에서 엔진 주소, 기본 화질(`best`/`1080`/`720`/`480`), 포맷(`any`/`mp4`), 페이지 제목 파일명 접두사, **자동 썸네일 추출** 여부를 바꿀 수 있습니다.
5. **다운로드 현황**에서 진행 중인 작업과 대기열을 볼 수 있습니다. 한도에 도달하면 다음 영상은 **순서 대기**로 표시되고, 자리가 나면 자동으로 시작합니다. 대기 중에도 취소할 수 있습니다. **직접 받기**는 Firefox 다운로드 창에서 관리합니다.

---

## 4. 테스트 실행

```bash
node --test extension-firefox/tests/*.test.cjs
```
