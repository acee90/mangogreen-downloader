use mangogreen_extractor::Extractor;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;
use url::Url;

use crate::auth::{Auth, Password};
use crate::downloader::{JobControl, JobLimiter, Throttle};
use crate::firefox::{CookieError, Jar};
use crate::net::Web;

#[derive(Clone, Debug)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub download_dir: PathBuf,
    /// Always use `download_dir`: in a container, only the mounted folder outlives it.
    pub download_dir_fixed: bool,
    /// What the user calls `download_dir` outside the container. Only for display.
    pub host_download_dir: Option<String>,
    pub state_dir: PathBuf,
    pub cors_allowed_origins: String,
    pub password: Password,
    /// Whether the setting `firefox_cookies` may be used. Without a password, everyone who can
    /// reach the engine could turn it on and use the owner's logins.
    pub firefox_allowed: bool,
    pub max_concurrent_downloads: usize,
    pub hls_concurrency: usize,
}

/// Only for an engine that nobody but the user can reach, or if they named the folder on purpose.
/// Listed origins can be a proxy that opens the engine to others.
fn may_use_firefox(host: &str, origins: &str, firefox_dir: &str) -> bool {
    let is_own = |origin: &str| {
        url::Url::parse(origin)
            .is_ok_and(|url| url.host_str().is_some_and(crate::server::is_loopback))
    };
    let mut origins = origins.split(',').map(str::trim).filter(|o| !o.is_empty());
    !firefox_dir.is_empty() || (crate::server::is_loopback(host) && origins.all(is_own))
}

impl Config {
    pub fn from_env() -> Self {
        let download_dir = std::env::var("DOWNLOAD_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
                PathBuf::from(home).join("Downloads").join("mangogreen")
            });

        let download_dir_fixed =
            std::env::var("DOWNLOAD_DIR_FIXED").is_ok_and(|v| matches!(v.trim(), "1" | "true"));

        let host_download_dir = std::env::var("HOST_DOWNLOAD_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let state_dir = std::env::var("STATE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| download_dir.join(".metube"));

        let host = std::env::var("HOST")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "127.0.0.1".to_string());

        let port = std::env::var("PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8081);

        let cors_allowed_origins = std::env::var("CORS_ALLOWED_ORIGINS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_default();

        let firefox_dir = std::env::var("FIREFOX_DIR").unwrap_or_default();
        let firefox_allowed = may_use_firefox(&host, &cors_allowed_origins, &firefox_dir);

        let max_concurrent_downloads = std::env::var("MAX_CONCURRENT_DOWNLOADS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(3);

        let hls_concurrency = std::env::var("HLS_CONCURRENCY")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(8);

        Self {
            host,
            port,
            download_dir,
            download_dir_fixed,
            host_download_dir,
            state_dir,
            cors_allowed_origins,
            password: Password::from_env(),
            firefox_allowed,
            max_concurrent_downloads,
            hls_concurrency,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct YtdlOverrides {
    #[serde(default)]
    pub http_headers: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
pub struct AddRequest {
    pub url: String,
    #[serde(default = "default_download_type")]
    pub download_type: String,
    #[serde(default = "default_quality")]
    pub quality: String,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default)]
    pub custom_name_prefix: String,
    #[serde(default)]
    pub ytdl_options_overrides: Option<YtdlOverrides>,
}

fn default_download_type() -> String {
    "video".to_string()
}
fn default_quality() -> String {
    "best".to_string()
}
fn default_format() -> String {
    "any".to_string()
}

#[derive(Debug, Deserialize)]
pub struct JobRequest {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct DeleteRequest {
    pub ids: Vec<String>,
    #[serde(rename = "where")]
    pub location: String,
    #[serde(default)]
    pub delete_files: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadEntry {
    pub id: String,
    pub title: String,
    pub url: String,
    pub quality: String,
    pub download_type: String,
    pub format: String,
    pub status: String,
    pub percent: Option<f64>,
    pub speed: Option<f64>,
    pub eta: Option<f64>,
    pub size: Option<u64>,
    #[serde(default)]
    pub downloaded_bytes: Option<u64>,
    #[serde(default)]
    pub estimated_size: Option<u64>,
    pub filename: Option<String>,
    /// The folder that the finished file is in. The setting may have changed since.
    #[serde(default)]
    pub dir: Option<PathBuf>,
    #[serde(default)]
    pub thumbnail: Option<String>,
    pub msg: Option<String>,
    pub error: Option<String>,
    pub timestamp: u64,
}

impl DownloadEntry {
    /// The finished file. Looked for in `current_dir` if the entry is from before `dir` existed,
    /// or if that folder is gone, such as after it was renamed or mounted elsewhere.
    pub fn file_path(&self, current_dir: &Path) -> Option<PathBuf> {
        if self.status != "finished" {
            return None;
        }
        let name = Path::new(self.filename.as_ref()?);
        // Only a plain name, so that nothing outside the folder is served or deleted.
        if name.file_name() != Some(name.as_os_str()) {
            return None;
        }
        let dir = self.dir.as_deref().filter(|dir| dir.is_dir());
        Some(dir.unwrap_or(current_dir).join(name))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeSettings {
    pub download_dir: String,
    pub max_concurrent_downloads: usize,
    pub hls_concurrency: usize,
    pub done_retention_mode: String,
    /// Whether downloads that need a login may use the one in Firefox.
    #[serde(default)]
    pub firefox_cookies: bool,
    /// For all downloads together, in KB/s. 0 means no limit.
    #[serde(default)]
    pub speed_limit_kbps: u64,
}

/// Slower connections are often given up by the server.
pub const MIN_SPEED_LIMIT_KBPS: u64 = 50;

pub fn is_speed_limit(kbps: u64) -> bool {
    kbps == 0 || (MIN_SPEED_LIMIT_KBPS..=1_000_000).contains(&kbps)
}

#[derive(Debug, Deserialize)]
pub struct UpdateSettingsRequest {
    pub download_dir: Option<String>,
    pub max_concurrent_downloads: Option<usize>,
    pub hls_concurrency: Option<usize>,
    pub done_retention_mode: Option<String>,
    pub firefox_cookies: Option<bool>,
    pub speed_limit_kbps: Option<u64>,
}

impl RuntimeSettings {
    pub fn from_config(config: &Config) -> Self {
        Self {
            download_dir: config.download_dir.to_string_lossy().to_string(),
            max_concurrent_downloads: config.max_concurrent_downloads,
            hls_concurrency: config.hls_concurrency,
            done_retention_mode: "keep".to_string(),
            firefox_cookies: false,
            speed_limit_kbps: 0,
        }
    }

    pub fn download_path(&self) -> PathBuf {
        expand_tilde_path(&self.download_dir)
    }
}

pub fn expand_tilde_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = trimmed.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(trimmed)
}

pub fn normalize_retention_mode(mode: &str) -> Option<&'static str> {
    match mode.trim() {
        "keep" => Some("keep"),
        "auto_clear_on_finish" => Some("auto_clear_on_finish"),
        "keep_last_20" => Some("keep_last_20"),
        _ => None,
    }
}

#[derive(Debug, Serialize)]
pub struct HistoryResponse {
    pub queue: Vec<DownloadEntry>,
    pub pending: Vec<DownloadEntry>,
    pub done: Vec<DownloadEntry>,
}

pub struct QueueStore {
    pub queue: HashMap<String, DownloadEntry>,
    pub done: HashMap<String, DownloadEntry>,
    pub jobs: HashMap<String, JobControl>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub auth: Arc<Auth>,
    /// For streams of servers in the local network.
    pub web: Web,
    /// For everything on the internet and where it leads.
    pub public_web: Web,
    /// Replaced in tests.
    pub find_site: fn(&Url) -> Option<&'static dyn Extractor>,
    /// Replaced in tests.
    pub firefox_cookies: fn(&Url) -> Result<Jar, CookieError>,
    pub limiter: JobLimiter,
    pub throttle: Throttle,
    pub settings: Arc<RwLock<RuntimeSettings>>,
    pub store: Arc<RwLock<QueueStore>>,
}

impl AppState {
    pub fn new(config: Config) -> Self {
        let done = load_done_history(&config.state_dir);
        let settings = load_runtime_settings(&config);
        let max_concurrent = settings.max_concurrent_downloads;

        Self {
            limiter: JobLimiter::new(max_concurrent),
            throttle: Throttle::new(settings.speed_limit_kbps),
            settings: Arc::new(RwLock::new(settings)),
            auth: Arc::new(Auth::new(config.password.clone(), &config.state_dir)),
            config,
            web: Web::unrestricted(),
            public_web: Web::public_only(),
            find_site: mangogreen_extractor::find,
            firefox_cookies: crate::firefox::cookies_for,
            store: Arc::new(RwLock::new(QueueStore {
                queue: HashMap::new(),
                done,
                jobs: HashMap::new(),
            })),
        }
    }

    pub async fn persist_done(&self) {
        let done_list: Vec<DownloadEntry> = {
            let guard = self.store.read().await;
            guard.done.values().cloned().collect()
        };
        let path = self.config.state_dir.join("rust_history.json");
        if let Ok(json) = serde_json::to_string_pretty(&done_list) {
            let tmp = path.with_extension("json.tmp");
            if tokio::fs::write(&tmp, json).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, &path).await;
            }
        }
    }

    pub async fn persist_settings(&self) {
        let mut snapshot = self.settings.read().await.clone();
        if self.config.download_dir_fixed {
            // It means nothing to an engine that uses the same settings outside the container.
            snapshot.download_dir.clear();
        }
        let _ = save_runtime_settings(&self.config.state_dir, &snapshot);
    }
}

pub fn save_runtime_settings(state_dir: &Path, settings: &RuntimeSettings) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let path = state_dir.join("rust_settings.json");
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(settings)?)?;
    std::fs::rename(&tmp, &path)
}

pub fn load_runtime_settings(config: &Config) -> RuntimeSettings {
    let mut settings = RuntimeSettings::from_config(config);
    let path = config.state_dir.join("rust_settings.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return settings;
    };
    let Ok(saved) = serde_json::from_str::<RuntimeSettings>(&raw) else {
        return settings;
    };
    if !saved.download_dir.trim().is_empty() && !config.download_dir_fixed {
        settings.download_dir = saved.download_dir;
    }
    if (1..=10).contains(&saved.max_concurrent_downloads) {
        settings.max_concurrent_downloads = saved.max_concurrent_downloads;
    }
    if (1..=32).contains(&saved.hls_concurrency) {
        settings.hls_concurrency = saved.hls_concurrency;
    }
    if let Some(mode) = normalize_retention_mode(&saved.done_retention_mode) {
        settings.done_retention_mode = mode.to_string();
    }
    if is_speed_limit(saved.speed_limit_kbps) {
        settings.speed_limit_kbps = saved.speed_limit_kbps;
    }
    settings.firefox_cookies = saved.firefox_cookies && config.firefox_allowed;
    settings
}

fn load_done_history(state_dir: &Path) -> HashMap<String, DownloadEntry> {
    let path = state_dir.join("rust_history.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<DownloadEntry>>(&raw) else {
        return HashMap::new();
    };
    items
        .into_iter()
        .map(|item| (item.url.clone(), item))
        .collect()
}

pub fn now_nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Leaves room for a number and the extension.
const MAX_STEM_BYTES: usize = 230;

pub fn sanitize_filename_component(raw: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        let unsafe_char = ch.is_control()
            || matches!(
                ch,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '%'
            );
        if unsafe_char || ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    let trimmed = out.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let mut truncated: String = trimmed.chars().take(max_len).collect();
    // File names are limited to 255 bytes, and one character can take four.
    while truncated.len() > MAX_STEM_BYTES {
        truncated.pop();
    }
    truncated
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string()
}

/// The extension of the file in the address, in lower case.
pub fn url_extension(url: &Url) -> Option<String> {
    let name = url.path_segments()?.next_back()?;
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then(|| ext.to_ascii_lowercase())
}

pub fn derive_base_name_and_ext(
    url_str: &str,
    prefix: &str,
    download_type: &str,
) -> (String, String) {
    let parsed = Url::parse(url_str).ok();
    let tail = parsed
        .as_ref()
        .and_then(|u| u.path_segments())
        .and_then(|mut segs| segs.next_back())
        .unwrap_or("");

    let (stem, raw_ext) = match tail.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, e.to_ascii_lowercase()),
        _ => (tail, String::new()),
    };

    let clean_prefix = sanitize_filename_component(prefix, 90);
    let clean_stem = sanitize_filename_component(stem, 60);

    let title = if !clean_prefix.is_empty() {
        clean_prefix
    } else if !clean_stem.is_empty() {
        clean_stem
    } else {
        format!("video_{}", now_nanos() / 1_000_000_000)
    };

    let ext = if download_type == "audio" {
        if matches!(
            raw_ext.as_str(),
            "mp3" | "m4a" | "aac" | "ogg" | "opus" | "flac" | "wav"
        ) {
            raw_ext
        } else {
            "m4a".to_string()
        }
    } else if matches!(
        raw_ext.as_str(),
        "mp4" | "webm" | "mkv" | "mov" | "m4v" | "flv" | "ogv"
    ) {
        raw_ext
    } else {
        "mp4".to_string()
    };

    (title, ext)
}

pub fn unique_output_path(dir: &Path, stem: &str, ext: &str) -> (PathBuf, String) {
    let safe_stem = if stem.is_empty() { "video" } else { stem };
    let candidate_name = format!("{safe_stem}.{ext}");
    let candidate_path = dir.join(&candidate_name);
    if !candidate_path.exists() {
        return (candidate_path, candidate_name);
    }

    for idx in 1..=9999 {
        let name = format!("{safe_stem} ({idx}).{ext}");
        let path = dir.join(&name);
        if !path.exists() {
            return (path, name);
        }
    }
    let fallback = format!("{safe_stem}_{}.{ext}", now_nanos());
    (dir.join(&fallback), fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_container_and_the_app_can_share_settings() {
        let root = std::env::temp_dir().join(format!("mangogreen-settings-{}", std::process::id()));
        let mut app = Config::from_env();
        app.state_dir = root.clone();
        app.download_dir = PathBuf::from("/default");
        app.download_dir_fixed = false;
        let mut saved = RuntimeSettings::from_config(&app);
        saved.download_dir = "/home/me/videos".to_string();
        saved.max_concurrent_downloads = 5;
        save_runtime_settings(&root, &saved).unwrap();

        let mut container = app.clone();
        container.download_dir = PathBuf::from("/downloads");
        container.download_dir_fixed = true;
        let state = AppState::new(container);
        let settings = state.settings.read().await.clone();
        assert_eq!(settings.download_dir, "/downloads");
        assert_eq!(settings.max_concurrent_downloads, 5);

        state.persist_settings().await;
        assert_eq!(load_runtime_settings(&app).download_dir, "/default");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn test_sanitize_and_derive_filename() {
        assert_eq!(
            sanitize_filename_component("  ../Test: %100 <Video> | ok  ", 50),
            "Test 100 Video ok"
        );
        let long = sanitize_filename_component(&"🎬".repeat(90), 90);
        assert_eq!(long.len(), 228);
        let (title, ext) = derive_base_name_and_ext(
            "https://cdn.example.com/1080p/video.m3u8?token=abc",
            "My Show: Ep 1",
            "video",
        );
        assert_eq!(title, "My Show Ep 1");
        assert_eq!(ext, "mp4");

        let (_audio_title, audio_ext) =
            derive_base_name_and_ext("https://cdn.example.com/stream.m3u8", "Track 1", "audio");
        assert_eq!(audio_ext, "m4a");
    }

    #[test]
    fn firefox_is_only_for_private_engines() {
        assert!(may_use_firefox("127.0.0.1", "", ""));
        assert!(may_use_firefox(
            "localhost",
            "http://127.0.0.1:3000, http://[::1]",
            ""
        ));
        assert!(!may_use_firefox("0.0.0.0", "", ""));
        assert!(!may_use_firefox("127.0.0.1", "*", ""));
        assert!(!may_use_firefox("127.0.0.1", "https://videos.example", ""));
        assert!(may_use_firefox("0.0.0.0", "", "/firefox"));
    }
}
