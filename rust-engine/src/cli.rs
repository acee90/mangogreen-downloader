//! `get` and `list`: lets scripts and AI agents use the engine that is already running.
//!
//! Only the result goes to stdout, so that it can be used as it is. Everything else goes to stderr.

use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

use crate::auth::Password;

const USAGE: &str = "사용법:
  get [옵션] <주소>   영상을 받고, 끝나면 저장된 파일의 경로를 출력합니다.
                      이미 받는 중이거나 받아 둔 영상이면 그 결과를 출력합니다.
    --quality <값>    best(기본값), worst, 또는 1080 같은 최대 세로 해상도
    --audio           소리만 받기
    --name <이름>     파일 이름 (확장자 제외)
    --again           받아 둔 영상도 다시 받기
    --no-wait         추가만 하고 바로 끝내기
  list                받는 중이거나 받은 영상을 '상태, 파일이나 설명, 주소'로 출력합니다.";

#[derive(Debug, PartialEq)]
enum Command {
    Get(Get),
    List,
    Help,
}

#[derive(Debug, PartialEq)]
struct Get {
    url: String,
    quality: String,
    audio: bool,
    name: String,
    again: bool,
    wait: bool,
}

/// The exit code, or nothing if the arguments ask for the engine itself.
pub async fn run(args: &[String]) -> Option<i32> {
    let result = match parse(args)? {
        Ok(Command::Get(get)) => with_engine(async |engine| engine.get(get).await).await,
        Ok(Command::List) => with_engine(async |engine| engine.list().await).await,
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Err(msg) => {
            eprintln!("{msg}\n\n{USAGE}");
            return Some(2);
        }
    };
    Some(match result {
        Ok(()) => 0,
        Err(msg) => {
            eprintln!("실패: {msg}");
            1
        }
    })
}

fn parse(args: &[String]) -> Option<Result<Command, String>> {
    let (command, rest) = args.split_first()?;
    Some(match command.as_str() {
        "get" => parse_get(rest),
        "list" => Ok(Command::List),
        "help" | "--help" | "-h" => Ok(Command::Help),
        other => Err(format!("모르는 명령입니다: {other}")),
    })
}

fn parse_get(args: &[String]) -> Result<Command, String> {
    let mut get = Get {
        url: String::new(),
        quality: "best".to_string(),
        audio: false,
        name: String::new(),
        again: false,
        wait: true,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{arg} 뒤에 값이 필요합니다."))
        };
        match arg.as_str() {
            "--quality" => get.quality = value()?,
            "--name" => get.name = value()?,
            "--audio" => get.audio = true,
            "--again" => get.again = true,
            "--no-wait" => get.wait = false,
            "--help" | "-h" => return Ok(Command::Help),
            option if option.starts_with('-') => {
                return Err(format!("모르는 옵션입니다: {option}"));
            }
            url if get.url.is_empty() => get.url = url.trim().to_string(),
            _ => return Err("주소는 하나만 넣을 수 있습니다.".to_string()),
        }
    }
    if get.url.is_empty() {
        return Err("받을 주소가 필요합니다.".to_string());
    }
    // The engine takes anything else as `best`.
    let known = matches!(get.quality.as_str(), "best" | "worst");
    if !known && !get.quality.parse::<u32>().is_ok_and(|height| height > 0) {
        return Err(format!("모르는 화질입니다: {}", get.quality));
    }
    Ok(Command::Get(get))
}

async fn with_engine(run: impl AsyncFnOnce(Engine) -> Result<(), String>) -> Result<(), String> {
    let mut engine = Engine::new();
    engine.log_in(&Password::from_env()).await?;
    run(engine).await
}

struct Engine {
    client: Client,
    base: String,
    token: String,
    /// What the download folder is called outside the container.
    host_dir: Option<PathBuf>,
}

impl Engine {
    fn new() -> Self {
        let port = std::env::var("PORT").unwrap_or_else(|_| "8081".to_string());
        Self::at(
            format!("http://127.0.0.1:{port}"),
            std::env::var_os("MANGOGREEN_HOST_DIR")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
        )
    }

    fn at(base: String, host_dir: Option<PathBuf>) -> Self {
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("HTTP client");
        Self {
            client,
            base,
            token: String::new(),
            host_dir,
        }
    }

    async fn log_in(&mut self, password: &Password) -> Result<(), String> {
        if !password.is_set() {
            return Ok(());
        }
        let body = json!({ "password": password.reveal(), "want_token": true });
        let request = self.client.post(format!("{}/login", self.base)).json(&body);
        let reply = self.send(request).await?;
        self.token = text(&reply, "token").to_string();
        Ok(())
    }

    async fn send(&self, request: RequestBuilder) -> Result<Value, String> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| format!("엔진({})이 응답하지 않습니다.", self.base))?;
        let refused = response.status().is_client_error();
        let reply: Value = response
            .json()
            .await
            .map_err(|_| "엔진의 응답을 읽을 수 없습니다.".to_string())?;
        if refused || text(&reply, "status") == "error" {
            return Err(text(&reply, "msg").to_string());
        }
        Ok(reply)
    }

    async fn history(&self) -> Result<Value, String> {
        self.read("history").await
    }

    async fn read(&self, what: &str) -> Result<Value, String> {
        self.send(self.client.get(format!("{}/{what}", self.base)))
            .await
    }

    async fn add(&self, get: &Get) -> Result<(), String> {
        let request = self.client.post(format!("{}/add", self.base)).json(&json!({
            "url": get.url,
            "quality": get.quality,
            "download_type": kind(get),
            "custom_name_prefix": get.name,
        }));
        self.send(request).await.map(drop)
    }

    async fn get(&self, get: Get) -> Result<(), String> {
        let path = self.fetch(&get).await?;
        match path {
            Some(path) => println!("{path}"),
            None => eprintln!(
                "추가했습니다. 같은 명령을 --no-wait 없이 실행하면 끝날 때까지 기다립니다."
            ),
        }
        Ok(())
    }

    /// The finished file, or nothing if it was not waited for.
    async fn fetch(&self, get: &Get) -> Result<Option<String>, String> {
        // Checked first: a download whose result cannot be told looks failed and is repeated.
        if get.wait
            && text(&self.read("settings").await?, "done_retention_mode") == "auto_clear_on_finish"
        {
            return Err("설정이 '완료 시 자동 제거'라 결과를 확인할 수 없어 받지 않았습니다. 웹 화면의 설정에서 '유지'로 바꾸거나, --no-wait로 추가하고 저장 폴더에서 확인하세요.".to_string());
        }
        let history = self.history().await?;
        // Commands that were cut off are run again, which must not download everything again.
        if let Some(entry) = find(&history, "queue", &get.url) {
            if !same_kind(entry, get) {
                return Err(
                    "같은 주소를 다른 화질이나 형식으로 받는 중입니다. 끝난 뒤 다시 실행하세요."
                        .to_string(),
                );
            }
            if text(entry, "status") != "paused" {
                eprintln!("이미 받는 중입니다.");
            }
        } else {
            if !get.again
                && let Some(entry) = find(&history, "done", &get.url)
                && text(entry, "status") == "finished"
                && same_kind(entry, get)
                && self.exists(&get.url).await
            {
                eprintln!("이미 받아 둔 영상입니다. 다시 받으려면 --again을 붙이세요.");
                return Ok(Some(self.path(entry)));
            }
            self.add(get).await?;
        }
        if !get.wait {
            return Ok(None);
        }

        let mut shown = -1;
        loop {
            let history = self.history().await?;
            if let Some(entry) = find(&history, "queue", &get.url) {
                // Only a person can end a pause, so waiting could take forever.
                if text(entry, "status") == "paused" {
                    return Err(
                        "일시정지된 다운로드입니다. 웹 화면에서 재개를 누른 뒤 다시 실행하세요."
                            .to_string(),
                    );
                }
                let tens = entry["percent"].as_f64().unwrap_or(0.0) as i32 / 10;
                if tens > shown {
                    shown = tens;
                    eprintln!("{}% {}", tens * 10, text(entry, "title"));
                }
            } else if let Some(entry) = find(&history, "done", &get.url) {
                if text(entry, "status") == "finished" {
                    return Ok(Some(self.path(entry)));
                }
                return Err(text(entry, "error").to_string());
            } else {
                return Err(
                    "목록에서 사라졌습니다. 취소했거나 엔진이 다시 시작되었습니다.".to_string(),
                );
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn list(&self) -> Result<(), String> {
        let history = self.history().await?;
        for line in self.lines(&history) {
            println!("{line}");
        }
        Ok(())
    }

    fn lines(&self, history: &Value) -> Vec<String> {
        let entries = |list: &str| history[list].as_array().cloned().unwrap_or_default();
        entries("queue")
            .iter()
            .chain(&entries("done"))
            .map(|entry| {
                let (status, detail) = match text(entry, "status") {
                    "finished" => ("완료".to_string(), self.path(entry)),
                    "error" => ("오류".to_string(), text(entry, "error").to_string()),
                    "paused" => ("일시정지".to_string(), text(entry, "title").to_string()),
                    _ => (
                        format!("{:.0}%", entry["percent"].as_f64().unwrap_or(0.0)),
                        text(entry, "title").to_string(),
                    ),
                };
                // One line each, whatever a website put into the title.
                let detail: String = detail
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                format!("{status}\t{detail}\t{}", text(entry, "url"))
            })
            .collect()
    }

    /// Whether the file of a finished entry is still there.
    async fn exists(&self, url: &str) -> bool {
        self.client
            .head(format!("{}/file", self.base))
            .query(&[("id", url)])
            .bearer_auth(&self.token)
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
    }

    fn path(&self, entry: &Value) -> String {
        let dir = self
            .host_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(text(entry, "dir")));
        dir.join(text(entry, "filename")).display().to_string()
    }
}

fn kind(get: &Get) -> &'static str {
    if get.audio { "audio" } else { "video" }
}

fn same_kind(entry: &Value, get: &Get) -> bool {
    text(entry, "quality") == get.quality && text(entry, "download_type") == kind(get)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn find<'a>(history: &'a Value, list: &str, url: &str) -> Option<&'a Value> {
    history[list]
        .as_array()?
        .iter()
        .find(|entry| text(entry, "url") == url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AppState, Config};
    use axum::{Router, routing::get};

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    fn request(line: &str) -> Get {
        match parse(&args(line)) {
            Some(Ok(Command::Get(get))) => get,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reads_arguments() {
        assert!(parse(&[]).is_none());
        let get = request("get --quality 720 https://v.example/a --name clip --no-wait");
        assert_eq!(
            (get.url.as_str(), get.quality.as_str(), get.name.as_str()),
            ("https://v.example/a", "720", "clip")
        );
        assert!(!get.wait && !get.audio && !get.again);
        assert_eq!(parse(&args("list")), Some(Ok(Command::List)));
        for wrong in [
            "get",
            "get --quality",
            "get --quality hd https://v.example/a",
            "get --fast https://v.example/a",
            "get https://v.example/a https://v.example/b",
            "download https://v.example/a",
        ] {
            assert!(matches!(parse(&args(wrong)), Some(Err(_))), "{wrong}");
        }
    }

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        base
    }

    #[tokio::test]
    async fn downloads_once_and_reports_the_outside_path() {
        let root = std::env::temp_dir().join(format!("mangogreen-cli-{}", std::process::id()));
        let never = || async { std::future::pending::<String>().await };
        let site = Router::new()
            .route("/a.mp4", get(|| async { "video" }))
            .route("/slow.mp4", get(never));
        let files = serve(site).await;
        let mut config = Config::from_env();
        config.host = "127.0.0.1".to_string();
        config.cors_allowed_origins = String::new();
        config.password = Password::new("correct horse");
        config.download_dir = root.join("in");
        config.state_dir = root.join("state");
        std::fs::create_dir_all(&config.state_dir).unwrap();
        let base = serve(crate::server::build_router(AppState::new(config))).await;
        let mut engine = Engine::at(base, Some(PathBuf::from("/home/me/영상")));
        assert_eq!(engine.list().await, Err("로그인이 필요합니다.".to_string()));
        let wrong = engine.log_in(&Password::new("wrong")).await;
        assert_eq!(wrong, Err("비밀번호가 다릅니다.".to_string()));
        engine
            .log_in(&Password::new("correct horse"))
            .await
            .unwrap();

        let line = format!("get {files}/a.mp4");
        let path = engine.fetch(&request(&line)).await;
        assert_eq!(path, Ok(Some("/home/me/영상/a.mp4".to_string())));
        // Running it again gives the same file, unless the file is gone or a new one is wanted.
        assert_eq!(engine.fetch(&request(&line)).await, path);
        let again = engine.fetch(&request(&format!("{line} --again"))).await;
        assert_eq!(again, Ok(Some("/home/me/영상/a (1).mp4".to_string())));
        std::fs::remove_file(root.join("in/a (1).mp4")).unwrap();
        std::fs::remove_file(root.join("in/a.mp4")).unwrap();
        assert_eq!(engine.fetch(&request(&line)).await, path);

        let missing = engine
            .fetch(&request(&format!("get {files}/none.mp4")))
            .await;
        assert!(missing.is_err_and(|msg| msg.contains("404")));
        let lines = engine.lines(&engine.history().await.unwrap());
        assert!(lines[0].starts_with("오류\t"), "{lines:?}");
        assert_eq!(
            lines[1],
            format!("완료\t/home/me/영상/a.mp4\t{files}/a.mp4")
        );

        let paused = json!({ "status": "paused", "percent": 40, "title": "a", "url": "u" });
        let lines = engine.lines(&json!({ "queue": [paused] }));
        assert_eq!(lines, ["일시정지\ta\tu"]);

        let slow = format!("get {files}/slow.mp4 --no-wait");
        assert_eq!(engine.fetch(&request(&slow)).await, Ok(None));
        assert_eq!(engine.fetch(&request(&slow)).await, Ok(None));
        let other = engine.fetch(&request(&format!("{slow} --audio"))).await;
        assert!(other.is_err_and(|msg| msg.contains("다른 화질")));

        let pause = engine
            .client
            .post(format!("{}/pause", engine.base))
            .bearer_auth(&engine.token);
        let id = json!({ "id": format!("{files}/slow.mp4") });
        assert!(pause.json(&id).send().await.unwrap().status().is_success());
        let waited = request(&format!("get {files}/slow.mp4"));
        let waiting = engine.fetch(&waited);
        let waiting = tokio::time::timeout(Duration::from_secs(10), waiting).await;
        assert!(waiting.unwrap().is_err_and(|msg| msg.contains("일시정지")));

        let settings = json!({ "done_retention_mode": "auto_clear_on_finish" });
        let post = engine
            .client
            .post(format!("{}/settings", engine.base))
            .bearer_auth(&engine.token);
        post.json(&settings).send().await.unwrap();
        let hidden = engine.fetch(&request(&format!("{line} --again"))).await;
        assert!(hidden.is_err_and(|msg| msg.contains("자동 제거")));
        assert!(!root.join("in/a (1).mp4").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
