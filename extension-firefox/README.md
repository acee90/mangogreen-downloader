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

엔진을 `./mangogreen setup`으로 설치했다면 더 할 일이 없습니다. 확장은 엔진을 켜지 않으므로 컨테이너를 켜 두세요. 컴퓨터를 다시 켜도 Docker와 함께 켜집니다. 포트를 바꿨다면 **설정 → 엔진 주소**만 맞추세요. 동시 다운로드 수는 엔진의 웹 화면에서 바꿉니다. 엔진에 비밀번호를 정했다면 사이드바에서 한 번 로그인합니다.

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

---

## 5. AMO 서명과 비밀키 (Infisical)

Firefox AMO 서명용 자격 증명(`FIREFOX_JWT_ISSUER`, `FIREFOX_JWT_SECRET`)은 `.gitignore`로 Git 추적에서 제외되어 있으며, **Infisical**의 `video-downloader` 프로젝트(`dev` 환경)에서 관리합니다.

```bash
# Infisical로 비밀키를 주입해 AMO 릴리스 스크립트 실행
# 채널은 unlisted(직접 배포) 또는 listed(AMO 공개) 중에서 선택
infisical run --env=dev -- ./extension-firefox/release-amo.sh --sign --channel unlisted
```
