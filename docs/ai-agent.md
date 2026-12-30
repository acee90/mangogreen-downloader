# AI 에이전트용 설치, 설정, 문제 해결 안내

이 문서는 사용자를 대신해 MangoGreen Downloader를 설치하고 돌보는 AI 에이전트를 위한 것입니다. 영상을 받고 목록을 관리하는 일은 사용자가 웹 화면에서 합니다.

저장소 루트의 `./mangogreen`으로 작업합니다. 질문을 하지 않고, 여러 번 실행해도 안전합니다. 성공하면 종료 코드 0이고, 실패하면 이유와 해결 방법을 출력합니다.

| 명령 | 하는 일 |
|---|---|
| `./mangogreen setup` | 설치, 업데이트, 바꾼 설정 적용 |
| `./mangogreen doctor` | 상태 진단. 아무것도 바꾸지 않음 |
| `./mangogreen get '<주소>'` | 영상 하나를 받아 동작 확인. 저장된 파일의 경로를 출력 |
| `./mangogreen list` | 받는 중이거나 받은 영상과 오류 내용 |
| `./mangogreen stop` | 끄기 |

## 설치
필요한 것은 Linux나 macOS(Windows는 WSL2)와 실행 중인 Docker(Compose v2 포함)뿐입니다.

1. `./mangogreen setup`을 실행합니다. 약 10MB의 이미지를 내려받습니다. 이미지를 받을 수 없거나 `crates/`나 `rust-engine/`의 코드를 고쳤다면 직접 빌드하며, **이때는 5~15분 걸립니다.** 명령 시간 제한이 짧으면 백그라운드로 실행하거나 제한을 늘리세요. 중간에 끊겨도 다시 실행하면 끝난 단계는 건너뜁니다.
2. `./mangogreen doctor`로 확인합니다.
3. 사용자에게 웹 화면 주소와 저장 폴더를 알려 줍니다. 기본 설정에서는 비밀번호가 없고 이 컴퓨터에서만 열립니다.

업데이트는 `git pull && ./mangogreen setup`입니다. 예전 기본 폴더인 `~/Downloads/metube`가 있으면 `~/Downloads/mangogreen`으로 이름을 바꿔 파일과 기록을 이어 씁니다. 바꿨다고 출력되면 사용자에게 알려 주세요. Firefox 확장은 사용자가 브라우저에서 직접 설치합니다(`extension-firefox/README.md`).

## 설정 바꾸기
저장소 루트의 `.env`를 고치고 `./mangogreen setup`을 실행하면 적용됩니다. 전체 목록은 `README.md`에, 설명이 있는 예시는 `.env.example`에 있습니다. 이미 있는 `.env`를 예시로 덮어쓰지 마세요.

| 하고 싶은 일 | `.env` |
|---|---|
| 저장 폴더 바꾸기 (기본 `~/Downloads/mangogreen`) | `MANGOGREEN_DIR=/절대/경로` (`~`는 풀어서 적기). 아래 순서를 따르세요. |
| 포트 바꾸기 (기본 `8081`) | `MANGOGREEN_PORT=8091`. Firefox 확장 설정의 엔진 주소도 바꿔야 합니다. |
| 다른 기기에서 접속 | `MANGOGREEN_BIND=0.0.0.0`과 `MANGOGREEN_PASSWORD`(8자 이상). **먼저 사용자에게 확인받으세요.** 비밀번호는 사용자가 `.env`에 직접 적게 하고, 대화에 출력하지 마세요. 다른 기기에서는 `http://<이 컴퓨터의 내부 IP>:<포트>`로 접속하고, 안 되면 방화벽을 확인합니다. 다른 기기의 Firefox 확장은 https가 아니면 로그인 정보를 보내지 않습니다. |
| Firefox 로그인 쓰기 | `COMPOSE_FILE=compose.yaml:compose.firefox.yaml`. **먼저 사용자에게 물어보세요.** Firefox 폴더가 `~/.mozilla/firefox`가 아니면 `FIREFOX_DIR`도 적습니다(`README.md`의 표). 적용한 뒤 사용자가 웹 화면 설정에서 "Firefox 쿠키 사용"을 켜야 합니다. |

저장 폴더를 바꾸는 순서:
1. 받는 중인 영상이 없는지 `./mangogreen list`로 확인하고 `./mangogreen stop`
2. 새 폴더를 만들고, 이전 폴더의 `.metube`(기록과 설정)를 복사
3. `.env`를 고치고 `./mangogreen setup`
4. 받아 둔 영상도 옮길지 사용자에게 물어보기. 옮기지 않으면 목록의 이전 영상은 파일을 찾지 못합니다.

동시 다운로드 수, 속도 제한과 완료 목록 처리는 웹 화면의 설정에서 바꿉니다.

## 문제 해결
1. `./mangogreen doctor`를 실행하고, ✗ 아래에 나온 방법대로 고칩니다.
2. 환경에 문제가 없는데 받지 못하면 오류 내용을 봅니다. 오류는 `doctor`와 `list`에 나옵니다.
3. 오래된 버전이면 `git pull && ./mangogreen setup`으로 업데이트하고 `./mangogreen get '<같은 주소>'`로 다시 확인합니다. 주소는 작은따옴표로 감싸세요. 확인하느라 받은 파일은 저장 폴더에 남으니 사용자에게 알려 주세요.
4. 그래도 안 되면 아래 표에서 원인을 찾습니다.

| 오류 | 뜻과 할 일 |
|---|---|
| 파일 저장이나 생성 실패, Permission denied | 저장 폴더의 권한 문제입니다. `doctor`가 알려 주는 방법대로 고칩니다. |
| 업데이트한 뒤 생긴 문제 | `setup`이 출력한 이전 버전이나 [버전 목록](https://github.com/acee90/mangogreen-downloader/pkgs/container/mangogreen-downloader)의 `sha-…`를 `.env`의 `MANGOGREEN_VERSION`에 적고 `./mangogreen setup`. 모든 커밋에 이미지가 있지는 않습니다. 해결되면 지우라고 사용자에게 알려 주세요. |
| 비밀번호를 잊음, 다른 기기를 모두 로그아웃 | `.env`의 `MANGOGREEN_PASSWORD`를 바꾸고 `./mangogreen setup`. 기록과 파일은 남습니다. |
| 로그인이 필요하거나 볼 권한이 없음 | 사용자가 Firefox 확장으로 받는 것이 가장 안전합니다. |
| 일시정지된 다운로드 | 사용자가 멈춘 것입니다. 웹 화면의 **재개**를 누를지 물어보세요. |
| 연령 확인이 필요함 | 받을 수 없습니다. |
| 받을 수 있는 영상을 찾지 못함 | 지원하지 않는 페이지입니다. 사용자가 Firefox 확장으로 영상을 재생해 감지된 항목을 받으면 될 수 있습니다. 지원 사이트는 `crates/extractor/README.md`에 있습니다. |
| 자동 접속으로 보고 막음, HTTP 429 | 사이트가 이 컴퓨터의 접속을 막은 것입니다. 반복하지 말고 사용자에게 알리세요. VPN을 끄면 풀리기도 합니다. |
| 지원하지 않는 암호화(DRM), 라이브 방송 | 받을 수 없습니다. 우회하지 마세요. |
| 페이지를 분석하지 못함, 사이트 구조가 바뀜 | 업데이트해도 같으면 코드를 고쳐야 합니다. |
| 주소가 만료됨, HTTP 403·404 | 페이지를 새로 열어 다시 추가합니다. |

재생목록과 채널 주소, 자막은 지원하지 않습니다. 고장이 아닙니다.

"완료 시 자동 제거" 설정에서는 `get`이 결과를 확인할 수 없어 받지 않습니다. 사용자가 고른 설정이니 바꾸지 말고 `--no-wait`로 추가한 뒤 저장 폴더에서 확인하세요.

## 코드 고치기
설정으로 해결되지 않고 사용자가 원하면 고칩니다.

1. `AGENTS.md`를 읽습니다. 사이트별 추출기는 `crates/extractor/README.md`를 따릅니다.
2. 고친 뒤 `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`를 통과시킵니다. Rust가 없으면 설치해도 되는지 물어보세요.
3. `./mangogreen setup`으로 적용하고(고친 코드를 빌드합니다. `.git`이 없는 폴더라면 `docker compose up -d --build`, `MANGOGREEN_VERSION`을 적었다면 먼저 지우세요), 실패했던 주소를 `./mangogreen get`으로 확인합니다.
4. 사용자가 시키기 전에는 커밋하거나 푸시하지 않습니다. 고친 파일이 있으면 다음 `git pull`이 막힐 수 있다고 알려 주세요.

## 사용자에게 먼저 물어볼 것
- **`MANGOGREEN_BIND`를 바꾸는 일.** 비밀번호를 정하지 않으면 같은 네트워크의 누구나 파일을 받거나 지울 수 있습니다. 인터넷에 바로 열지 말고, 밖에서 쓰려면 VPN을 권하세요.
- **`compose.firefox.yaml`을 켜는 일.** 사용자의 모든 로그인 쿠키와 저장된 비밀번호 파일이 컨테이너에 보입니다.
- `sudo`가 필요한 명령, 다른 프로그램을 끄는 일, 받은 파일이나 저장 폴더 안의 `.metube`(기록과 설정)를 지우는 일.

## 지우기
`docker compose down --rmi all`. 받은 파일은 저장 폴더에 그대로 남습니다.
