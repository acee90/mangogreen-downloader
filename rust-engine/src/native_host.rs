//! Firefox Native Messaging host: starts the engine and edits its settings.
//!
//! Firefox runs the binary named in the manifest and cannot pass custom flags,
//! so the mode is recognised by the manifest path Firefox gives as the first argument.

use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use crate::models::{Config, load_runtime_settings, save_runtime_settings};

const MANIFEST_NAME: &str = "org.metube.engine.json";
const MAX_MESSAGE_BYTES: usize = 4096;

pub fn is_native_host_call(first_arg: Option<&str>) -> bool {
    first_arg.is_some_and(|arg| {
        arg == "--native-host"
            || Path::new(arg)
                .file_name()
                .is_some_and(|n| n == MANIFEST_NAME)
    })
}

pub async fn run() -> io::Result<()> {
    let reply = match read_message(&mut io::stdin().lock()) {
        Ok(message) => handle(&message, &Config::from_env()).await,
        Err(e) => Err(format!("메시지를 읽지 못했습니다: {e}")),
    }
    .unwrap_or_else(|error| json!({ "ok": false, "error": error }));
    write_message(&mut io::stdout().lock(), &reply)
}

fn read_message(input: &mut impl Read) -> io::Result<Value> {
    let mut len = [0u8; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_ne_bytes(len) as usize;
    if len == 0 || len > MAX_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid message size",
        ));
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    output.write_all(&(body.len() as u32).to_ne_bytes())?;
    output.write_all(&body)?;
    output.flush()
}

async fn handle(message: &Value, config: &Config) -> Result<Value, String> {
    let engine = EngineClient::new(config)?;
    match message["action"].as_str() {
        Some("start" | "ensureStarted") => {
            engine.ensure_started().await?;
            start_desktop_app();
            Ok(json!({ "ok": true }))
        }
        Some("getSettings") => Ok(settings_reply(config)),
        Some("setSetting") => {
            let limit = match (message["key"].as_str(), message["value"].as_u64()) {
                (Some("max_concurrent_downloads"), Some(n @ 1..=10)) => n as usize,
                _ => return Err("지원하지 않는 설정입니다.".to_string()),
            };
            // A running engine holds the settings in memory, so it must make the change itself.
            if engine.is_alive().await {
                engine.set_max_concurrent(limit).await?;
            } else {
                let mut settings = load_runtime_settings(config);
                settings.max_concurrent_downloads = limit;
                save_runtime_settings(&config.state_dir, &settings)
                    .map_err(|e| format!("설정 저장 실패: {e}"))?;
            }
            Ok(settings_reply(config))
        }
        _ => Err("지원하지 않는 요청입니다.".to_string()),
    }
}

fn settings_reply(config: &Config) -> Value {
    let settings = load_runtime_settings(config);
    json!({
        "ok": true,
        "settings": { "max_concurrent_downloads": settings.max_concurrent_downloads },
    })
}

struct EngineClient {
    http: reqwest::Client,
    base: String,
}

impl EngineClient {
    fn new(config: &Config) -> Result<Self, String> {
        let host = match config.host.as_str() {
            "0.0.0.0" | "::" => "127.0.0.1",
            host => host,
        };
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(1))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            base: format!("http://{host}:{}", config.port),
        })
    }

    async fn is_alive(&self) -> bool {
        let resp = self.http.get(format!("{}/version", self.base)).send().await;
        resp.is_ok_and(|r| r.status().is_success())
    }

    async fn ensure_started(&self) -> Result<(), String> {
        if self.is_alive().await {
            return Ok(());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        spawn_detached(&mut Command::new(exe)).map_err(|e| format!("엔진 실행 실패: {e}"))?;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.is_alive().await {
                return Ok(());
            }
        }
        Err("로컬 엔진이 응답하지 않습니다.".to_string())
    }

    async fn set_max_concurrent(&self, limit: usize) -> Result<(), String> {
        self.http
            .post(format!("{}/settings", self.base))
            .json(&json!({ "max_concurrent_downloads": limit }))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map(|_| ())
            .map_err(|e| format!("설정 저장 실패: {e}"))
    }
}

/// Shows the optional desktop app in the tray; the engine works without it.
fn start_desktop_app() {
    let Some(app) = find_desktop_app() else {
        return;
    };
    let running = Command::new("pgrep")
        .args(["-x", "metube-desktop"])
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !running {
        let _ = spawn_detached(Command::new(app).arg("--minimized"));
    }
}

fn find_desktop_app() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let beside = exe.with_file_name("metube-desktop");
    // <repo>/rust-engine/target/release/metube-rust-engine
    let in_repo = exe
        .ancestors()
        .nth(4)
        .map(|repo| repo.join("desktop-tauri/target/release/metube-desktop"));
    std::iter::once(beside).chain(in_repo).find(|p| p.is_file())
}

/// Runs in its own process group with no inherited stdio, so it outlives this helper and Firefox.
fn spawn_detached(cmd: &mut Command) -> io::Result<()> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_firefox_invocation() {
        assert!(is_native_host_call(Some(
            "/home/u/.mozilla/native-messaging-hosts/org.metube.engine.json"
        )));
        assert!(is_native_host_call(Some("--native-host")));
        assert!(!is_native_host_call(Some("--help")));
        assert!(!is_native_host_call(None));
    }

    #[test]
    fn messages_round_trip_and_reject_bad_sizes() {
        let mut buf = Vec::new();
        write_message(&mut buf, &json!({ "action": "start" })).unwrap();
        assert_eq!(
            read_message(&mut buf.as_slice()).unwrap()["action"],
            "start"
        );

        assert!(read_message(&mut 0u32.to_ne_bytes().as_slice()).is_err());
        assert!(read_message(&mut u32::MAX.to_ne_bytes().as_slice()).is_err());
    }
}
