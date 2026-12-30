# 이전 버전에서 옮기기

## 이전 데스크톱 앱 지우기
데스크톱 앱과 트레이는 없어졌습니다. `install-desktop-app.sh`로 설치했다면 받는 중인 영상이 없을 때 앱과 엔진을 끄고 등록한 파일을 지운 뒤 `./mangogreen setup`을 실행하세요. 받은 파일과 기록은 그대로 이어집니다.

```bash
pkill -x metube-desktop; pkill -f 'release/(mangogreen|metube-rust)-engine'
rm -f ~/.local/share/applications/metube.desktop ~/.mozilla/native-messaging-hosts/org.metube.engine.json
```

앱에서 저장 폴더를 바꿨다면 `.env`에 `MANGOGREEN_DIR=그 폴더`를 먼저 적으세요. 저장소의 `desktop-tauri/target`에 남은 빌드 파일(몇 GB)은 지워도 됩니다.

## 이름을 바꾸기 전에 설치했다면
이름을 바꾸기 전에 `~/Downloads/metube`에 받았다면 한 번은 `./mangogreen setup`으로 업데이트하세요. 폴더 이름을 `~/Downloads/mangogreen`으로 바꿔 파일과 기록을 이어 쓰고, 이전 컨테이너(`metube-engine`)도 정리합니다. Docker 없이 쓴다면 엔진을 끄고 `mv ~/Downloads/metube ~/Downloads/mangogreen`을 실행한 뒤, 웹 화면 설정의 저장 폴더를 확인하세요. `.env`의 `METUBE_*` 값은 계속 쓸 수 있습니다.

## 파이썬 MeTube를 쓰고 있었다면
파이썬 서버와 그 웹 화면은 없어졌습니다. 채널 구독, 재생목록, 자막, 코덱 선택, 쿠키 파일 업로드는 MangoGreen Downloader에 없습니다. 필요하면 원본 [MeTube](https://github.com/alexta69/metube)를 쓰세요.

받은 파일은 그대로 남습니다. 저장소에 남은 `app/`, `ui/`, `.venv/` 폴더는 지워도 됩니다.

## 내 컴퓨터에서 빌드한 이미지를 썼다면
이제 GitHub에서 완성된 이미지를 받습니다. `./mangogreen setup`으로 업데이트한 뒤, 남은 이전 이미지는 `docker image rm mangogreen-downloader`로 지워도 됩니다.
