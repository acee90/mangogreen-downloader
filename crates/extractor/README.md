# mangogreen-extractor

페이지 주소에서 받을 수 있는 영상을 찾습니다. yt-dlp의 사이트별 추출기를 필요한 만큼만 Rust로 옮긴 것입니다.

지원 사이트:
- 유튜브: 일반 영상과 Shorts 중 로그인 없이 볼 수 있는 것
- Vimeo: 다른 페이지에 넣을 수 있게 공개된 영상. DRM이 걸린 영상은 받을 수 없습니다.
- Reddit: 게시물의 영상, 지원 사이트로 연결된 게시물
- Twitch: 다시보기, 업로드 영상, 클립
- SOOP: 로그인 없이 볼 수 있는 다시보기. 여러 파일로 나뉜 영상은 받을 수 없습니다.
- SoundCloud: 단일 곡. M4A나 MP3로 저장합니다.
- X: 공개 게시물의 첫 영상. 주소가 `/video/2`처럼 끝나면 그 영상을 받습니다. 연령 제한 게시물은 받을 수 없습니다.
- TikTok: 로그인 없이 볼 수 있는 영상. 사진 게시물은 받을 수 없습니다.
- Facebook: 로그인 없이 볼 수 있는 동영상과 릴스. 일반 게시물 주소(`/posts/`)는 받을 수 없습니다.
- Dailymotion, Streamable, CHZZK(다시보기와 업로드 영상)

그 밖의 페이지에서는 `<video>` 태그, JSON-LD, 플레이어 설정, `og:video`, 위 사이트의 임베드를 찾아 첫 영상을 받습니다.

## 사이트 추가
1. `src/sites/`에 파일을 하나 만들고 `src/sites/mod.rs`에 등록합니다. 구조는 `tests/example.rs`를 참고하세요.
2. 파일 첫 줄에 옮겨 온 yt-dlp 파일과 버전을 적습니다.
3. `PORTED.toml`에 같은 내용과 확인용 공개 영상 주소를 추가합니다.
4. 정상, 삭제된 영상, 로그인 필요 응답을 테스트합니다. 테스트는 네트워크를 쓰지 않습니다.

## yt-dlp 변경 따라가기
- 매주 월요일 `yt-dlp-changes` 작업이 `PORTED.toml`의 버전과 최신 yt-dlp를 비교합니다. 옮긴 파일이 바뀌었을 때만 이슈를 만듭니다. 직접 볼 때는 `./check-ported.sh`를 실행합니다.
- 유튜브는 바뀔 때마다 검토하고, 나머지는 사이트가 깨졌을 때 검토합니다. 검토가 끝나면 고칠 것이 없었어도 `version`을 올립니다.
- 실제로 받아지는지는 `rust-engine/check-sites.sh`로 확인합니다. 사이트가 서버 IP를 막는 일이 많아 집에서 실행하는 것을 기준으로 합니다.
- 두 달 넘게 깨져 있는 사이트는 등록을 빼고 지원 목록에서 지웁니다.

## 수정 배포
추출기는 엔진 바이너리에 들어 있어서, 고치면 엔진을 다시 빌드해야 합니다. `rust-engine/build-ffmpeg.sh`가 바뀌었을 때만 그 스크립트도 다시 실행합니다.

```bash
git pull
(cd rust-engine && cargo build --release && ./check-sites.sh)
pkill mangogreen-engi   # 다음 다운로드 때 새 엔진이 켜집니다
```
