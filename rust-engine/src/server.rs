use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::net::IpAddr;
use tower::ServiceExt;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::services::ServeFile;
use url::Url;

use crate::auth;
use crate::downloader::{self, PAUSED};
use crate::models::{
    AddRequest, AppState, Config, DeleteRequest, DownloadEntry, HistoryResponse, JobRequest,
    QueueStore, UpdateSettingsRequest, derive_base_name_and_ext, expand_tilde_path, is_speed_limit,
    normalize_retention_mode, now_nanos,
};

const INDEX_HTML: &str = include_str!("../static/index.html");
const ICON_SVG: &str = include_str!("../static/icon.svg");

pub fn build_router(state: AppState) -> Router {
    let access = Access::new(&state.config);
    let cors = access.cors_layer();
    let login = Router::new()
        .route("/login", post(auth::post_login))
        .with_state(state.auth.clone());

    Router::new()
        .route("/", get(get_index))
        .route(
            "/icon.svg",
            get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], ICON_SVG) }),
        )
        .route("/version", get(get_version))
        .route("/logout", post(auth::post_logout))
        .route("/history", get(get_history))
        .route("/add", post(post_add))
        .route("/delete", post(post_delete))
        .route("/pause", post(post_pause))
        .route("/resume", post(post_resume))
        .route("/settings", get(get_settings).post(post_settings))
        .route("/file", get(get_file))
        .route("/open-folder", post(post_open_folder))
        .with_state(state.clone())
        .merge(login)
        .layer(middleware::from_fn_with_state(
            state.auth,
            auth::require_login,
        ))
        .layer(middleware::from_fn_with_state(access, refuse_other_sites))
        .layer(cors)
}

async fn get_index() -> impl IntoResponse {
    Html(INDEX_HTML)
}

/// Who may call the engine from a browser.
#[derive(Clone)]
struct Access {
    anyone: bool,
    origins: Vec<String>,
    /// The engine only listens on this computer.
    loopback: bool,
}

impl Access {
    fn new(config: &Config) -> Self {
        let origins: Vec<String> = config
            .cors_allowed_origins
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .collect();
        Self {
            anyone: origins.iter().any(|o| o == "*"),
            origins,
            loopback: is_loopback(&config.host),
        }
    }

    /// Browsers name the calling page in `Origin`. Other programs send none and are let in.
    fn allows(&self, headers: &HeaderMap) -> bool {
        if self.anyone {
            return true;
        }
        let text = |name| headers.get(name).map(|v| v.to_str().unwrap_or(""));
        let host = text(header::HOST).unwrap_or("");
        let listed = |authority: &str| self.origins.iter().any(|o| authority_of(o) == authority);
        // A website can point its own name to 127.0.0.1 and would then look like this engine.
        let expected = if self.loopback {
            is_loopback(host_name(host))
        } else {
            is_local_name(host_name(host))
        };
        if !host.is_empty() && !expected && !listed(host) {
            return false;
        }
        match text(header::ORIGIN) {
            None => true,
            Some(origin) => {
                origin.starts_with("moz-extension://")
                    || origin.starts_with("chrome-extension://")
                    || self.origins.iter().any(|o| o == origin)
                    || (origin.starts_with("http") && authority_of(origin) == host)
            }
        }
    }

    fn cors_layer(&self) -> CorsLayer {
        let base = CorsLayer::new().allow_methods([Method::GET, Method::POST, Method::OPTIONS]);
        if self.anyone {
            return base.allow_origin(Any).allow_headers(Any);
        }
        let access = self.clone();
        base.allow_origin(AllowOrigin::predicate(move |_, request| {
            access.allows(&request.headers)
        }))
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
        .allow_credentials(true)
    }
}

fn authority_of(origin: &str) -> &str {
    origin.split_once("://").map_or(origin, |(_, rest)| rest)
}

/// Removes the port.
fn host_name(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

pub fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// An IP address or a name that only exists on a local network, so not one a website can own.
fn is_local_name(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let name = bare.trim_end_matches('.').to_ascii_lowercase();
    bare.parse::<IpAddr>().is_ok()
        || !name.contains('.')
        || [".localhost", ".local", ".lan", ".internal", ".home.arpa"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

/// CORS alone only hides the answer: the request itself would still be carried out.
async fn refuse_other_sites(
    State(access): State<Access>,
    request: Request,
    next: Next,
) -> Response {
    if access.allows(request.headers()) {
        return next.run(request).await;
    }
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "status": "error",
            "msg": "허용되지 않은 주소나 웹사이트의 요청입니다. 필요하면 CORS_ALLOWED_ORIGINS에 추가하세요."
        })),
    )
        .into_response()
}

async fn get_version(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    const VERSION: &str = "rust-0.1.0";
    if !state.auth.allows(&headers) {
        return Json(json!({ "version": VERSION, "login_required": true }));
    }
    Json(json!({
        "version": VERSION,
        "has_password": state.auth.is_on(),
        "yt-dlp": "rust-hls",
        "can_open_folder": can_open_folder(),
        "download_dir_fixed": state.config.download_dir_fixed,
        "host_download_dir": state.config.host_download_dir,
    }))
}

async fn get_history(State(state): State<AppState>) -> impl IntoResponse {
    let guard = state.store.read().await;
    let mut queue: Vec<DownloadEntry> = guard.queue.values().cloned().collect();
    queue.sort_by_key(|e| e.timestamp);

    let mut done: Vec<DownloadEntry> = guard.done.values().cloned().collect();
    done.sort_by_key(|entry| std::cmp::Reverse(entry.timestamp));

    Json(HistoryResponse {
        queue,
        pending: Vec::new(),
        done,
    })
}

async fn post_add(State(state): State<AppState>, Json(req): Json<AddRequest>) -> impl IntoResponse {
    let url_trimmed = req.url.trim().to_string();
    let parsed = match Url::parse(&url_trimmed) {
        Ok(u) if u.scheme() == "http" || u.scheme() == "https" => u,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "status": "error", "msg": "유효한 http/https URL이 아닙니다." })),
            );
        }
    };

    {
        let guard = state.store.read().await;
        if guard.queue.contains_key(&url_trimmed) {
            return (
                StatusCode::OK,
                Json(json!({ "status": "error", "msg": "이미 다운로드 큐에 있는 URL입니다." })),
            );
        }
    }

    let (title, ext) =
        derive_base_name_and_ext(parsed.as_str(), &req.custom_name_prefix, &req.download_type);

    let entry = DownloadEntry {
        id: url_trimmed.clone(),
        title: title.clone(),
        url: url_trimmed.clone(),
        quality: req.quality.clone(),
        download_type: req.download_type.clone(),
        format: req.format.clone(),
        status: "preparing".to_string(),
        percent: Some(0.0),
        speed: None,
        eta: None,
        size: None,
        downloaded_bytes: None,
        estimated_size: None,
        filename: Some(format!("{title}.{ext}")),
        dir: None,
        thumbnail: None,
        msg: Some("대기 중".to_string()),
        error: None,
        timestamp: now_nanos(),
    };

    let (control, signals) = downloader::job_control();
    {
        let mut guard = state.store.write().await;
        guard.done.remove(&url_trimmed);
        guard.queue.insert(url_trimmed.clone(), entry);
        guard.jobs.insert(url_trimmed.clone(), control);
    }

    let header_keys: Vec<&String> = req
        .ytdl_options_overrides
        .as_ref()
        .map(|o| o.http_headers.keys().collect())
        .unwrap_or_default();
    tracing::info!(
        "Queued download: {} (headers: {:?})",
        url_trimmed,
        header_keys
    );

    let bg_state = state.clone();
    tokio::spawn(async move {
        downloader::run_download_job(bg_state, url_trimmed, req, signals).await;
    });

    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

async fn post_delete(
    State(state): State<AppState>,
    Json(req): Json<DeleteRequest>,
) -> impl IntoResponse {
    let mut removed_done = false;
    let mut failed = None;
    let download_dir = state.settings.read().await.download_path();

    {
        let mut guard = state.store.write().await;
        if req.location == "queue" {
            for id in &req.ids {
                if let Some(job) = guard.jobs.remove(id) {
                    let _ = job.cancel.send(true);
                }
                guard.queue.remove(id);
            }
        } else if req.location == "done" {
            for id in &req.ids {
                if let Some(entry) = guard.done.remove(id) {
                    if req.delete_files
                        && let Some(path) = entry.file_path(&download_dir)
                        && let Err(e) = tokio::fs::remove_file(path).await
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        failed = Some(format!("파일 삭제 실패: {e}"));
                        guard.done.insert(id.clone(), entry);
                        continue;
                    }
                    removed_done = true;
                }
            }
        } else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "status": "error", "msg": "invalid 'where' value" })),
            );
        }
    }

    if removed_done {
        state.persist_done().await;
    }
    if let Some(msg) = failed {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "status": "error", "msg": msg })),
        );
    }

    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

async fn post_pause(State(state): State<AppState>, Json(req): Json<JobRequest>) -> Response {
    set_paused(&state, &req.id, true).await
}

async fn post_resume(State(state): State<AppState>, Json(req): Json<JobRequest>) -> Response {
    set_paused(&state, &req.id, false).await
}

async fn set_paused(state: &AppState, id: &str, paused: bool) -> Response {
    let refuse = |status, msg| (status, Json(json!({ "status": "error", "msg": msg })));
    let mut guard = state.store.write().await;
    let QueueStore { queue, jobs, .. } = &mut *guard;
    let (Some(entry), Some(job)) = (queue.get_mut(id), jobs.get(id)) else {
        return refuse(StatusCode::NOT_FOUND, "진행 중인 다운로드가 아닙니다.").into_response();
    };
    if paused && entry.status == "postprocessing" {
        let msg = "파일로 합치는 중이라 일시정지할 수 없습니다.";
        return refuse(StatusCode::CONFLICT, msg).into_response();
    }
    if paused != (entry.status == PAUSED) {
        // Changed together with the switch, under one lock. The job reports the rest.
        let (status, msg) = if paused {
            (PAUSED, "일시정지됨")
        } else {
            ("preparing", "대기 중")
        };
        entry.status = status.to_string();
        entry.msg = Some(msg.to_string());
        entry.speed = None;
        entry.eta = None;
        job.pause.send_replace(paused);
    }
    Json(json!({ "status": "ok" })).into_response()
}

async fn get_settings(State(state): State<AppState>) -> impl IntoResponse {
    let settings = state.settings.read().await.clone();
    Json(settings)
}

async fn post_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> impl IntoResponse {
    let mut updated_concurrency: Option<usize> = None;

    {
        let mut guard = state.settings.write().await;
        // Checked before anything is changed. Saving other settings must not depend on Firefox.
        if req.firefox_cookies == Some(true) && !guard.firefox_cookies {
            let refusal = if state.config.firefox_allowed {
                crate::firefox::check().err().map(|e| e.to_string())
            } else {
                let how = if state.config.download_dir_fixed {
                    "Docker에서는 .env에 COMPOSE_FILE=compose.yaml:compose.firefox.yaml을 적고 다시 켜세요."
                } else {
                    "다른 기기에서도 접속할 수 있게 연 엔진에서는 FIREFOX_DIR를 지정해야 합니다."
                };
                Some(format!("이 엔진은 Firefox 쿠키를 쓸 수 없습니다. {how}"))
            };
            if let Some(msg) = refusal {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "status": "error", "msg": msg })),
                );
            }
        }
        // The page sends all settings at once, also when this one cannot be changed.
        if let Some(dir) = req.download_dir
            && !state.config.download_dir_fixed
        {
            let trimmed = dir.trim().to_string();
            if trimmed.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "status": "error", "msg": "저장 폴더 경로가 비어 있습니다." })),
                );
            }
            let expanded = expand_tilde_path(&trimmed);
            if let Err(e) = tokio::fs::create_dir_all(&expanded).await {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "status": "error", "msg": format!("폴더 생성 실패: {e}") })),
                );
            }
            guard.download_dir = expanded.to_string_lossy().to_string();
        }

        if let Some(limit) = req.speed_limit_kbps {
            if !is_speed_limit(limit) {
                let msg = "속도 제한은 0(무제한) 또는 50~1000000 KB/s여야 합니다.";
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "status": "error", "msg": msg })),
                );
            }
            if guard.speed_limit_kbps != limit {
                guard.speed_limit_kbps = limit;
                state.throttle.set(limit);
            }
        }

        if let Some(max_c) = req.max_concurrent_downloads {
            if !(1..=10).contains(&max_c) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({ "status": "error", "msg": "동시 다운로드 수는 1~10 사이여야 합니다." }),
                    ),
                );
            }
            if guard.max_concurrent_downloads != max_c {
                guard.max_concurrent_downloads = max_c;
                updated_concurrency = Some(max_c);
            }
        }

        if let Some(hls_c) = req.hls_concurrency {
            if !(1..=32).contains(&hls_c) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({ "status": "error", "msg": "HLS 병렬 스레드 수는 1~32 사이여야 합니다." }),
                    ),
                );
            }
            guard.hls_concurrency = hls_c;
        }

        if let Some(mode) = req.done_retention_mode {
            let Some(valid) = normalize_retention_mode(&mode) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({ "status": "error", "msg": "지원하지 않는 완료 목록 유지 옵션입니다." }),
                    ),
                );
            };
            guard.done_retention_mode = valid.to_string();
        }

        if let Some(enabled) = req.firefox_cookies {
            guard.firefox_cookies = enabled;
        }
    }

    if let Some(new_max) = updated_concurrency {
        state.limiter.set_max(new_max);
    }

    state.persist_settings().await;
    let snapshot = state.settings.read().await.clone();
    (
        StatusCode::OK,
        Json(json!({ "status": "ok", "settings": snapshot })),
    )
}

#[derive(Deserialize)]
struct FileQuery {
    id: String,
}

/// Sends a finished file to the browser, which can be on another device.
async fn get_file(
    State(state): State<AppState>,
    Query(query): Query<FileQuery>,
    request: Request,
) -> Response {
    // Another website could load the address as a video, and learn from whether that works
    // what was downloaded.
    let site = request.headers().get("sec-fetch-site");
    let mut response = if site.is_some_and(|site| site == "cross-site" || site == "same-site") {
        StatusCode::FORBIDDEN.into_response()
    } else {
        send_file(&state, &query.id, request).await
    };
    let headers = response.headers_mut();
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    // The same address leads to another file once the video has been downloaded again.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

async fn send_file(state: &AppState, id: &str, mut request: Request) -> Response {
    let current_dir = state.settings.read().await.download_path();
    let path = {
        let guard = state.store.read().await;
        guard
            .done
            .get(id)
            .and_then(|entry| entry.file_path(&current_dir))
    };
    let not_found = || {
        (
            StatusCode::NOT_FOUND,
            "파일을 찾을 수 없습니다. 옮기거나 지웠을 수 있습니다.",
        )
            .into_response()
    };
    let Some(path) = path else {
        return not_found();
    };
    // `ServeFile` ignores `If-Range`. Without it, the rest of another file would be sent.
    if let Some(expected) = request.headers_mut().remove(header::IF_RANGE) {
        let head = Request::head("/").body(Body::empty()).unwrap_or_default();
        let Ok(current) = ServeFile::new(&path).oneshot(head).await;
        if current.headers().get(header::LAST_MODIFIED) != Some(&expected) {
            request.headers_mut().remove(header::RANGE);
        }
    }
    // Answers range requests, so that browsers can continue a download that was cut off.
    let Ok(response) = ServeFile::new(&path).oneshot(request).await;
    if response.status() == StatusCode::NOT_FOUND {
        return not_found();
    }
    let mut response = response.map(Body::new);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&content_disposition(&name)) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// Header values are ASCII only, so the name is percent-encoded (RFC 6266).
fn content_disposition(name: &str) -> String {
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename*=UTF-8''{encoded}")
}

/// False in a container or on a server, where there is no desktop to show a folder on.
fn can_open_folder() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("xdg-open").is_file()))
}

async fn post_open_folder(State(state): State<AppState>) -> impl IntoResponse {
    let dir = state.settings.read().await.download_path();
    let _ = tokio::fs::create_dir_all(&dir).await;
    match tokio::process::Command::new("xdg-open").arg(&dir).spawn() {
        Ok(_) => (StatusCode::OK, Json(json!({ "status": "ok" }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "status": "error", "msg": format!("폴더 열기 실패: {e}") })),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allows(origins: &str, listen: &str, host: &str, origin: Option<&str>) -> bool {
        let mut config = Config::from_env();
        config.cors_allowed_origins = origins.to_string();
        config.host = listen.to_string();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, host.parse().unwrap());
        if let Some(origin) = origin {
            headers.insert(header::ORIGIN, origin.parse().unwrap());
        }
        Access::new(&config).allows(&headers)
    }

    #[test]
    fn only_this_computer_and_extensions_may_call_by_default() {
        let local = |host, origin| allows("", "127.0.0.1", host, origin);
        assert!(local("127.0.0.1:8081", None));
        assert!(local("127.0.0.1:8081", Some("http://127.0.0.1:8081")));
        assert!(local("localhost:8081", Some("http://localhost:8081")));
        assert!(local("[::1]:8081", None));
        assert!(local("127.0.0.1:8081", Some("moz-extension://1234")));
        assert!(!local("127.0.0.1:8081", Some("https://evil.example")));
        assert!(!local("127.0.0.1:8081", Some("http://127.0.0.1:3000")));
        assert!(!local("127.0.0.1:8081", Some("null")));
        // DNS rebinding.
        assert!(!local(
            "evil.example:8081",
            Some("http://evil.example:8081")
        ));
        assert!(!local("evil.example:8081", None));
    }

    #[tokio::test]
    async fn firefox_cookies_stay_off_in_an_open_engine() {
        let root =
            std::env::temp_dir().join(format!("mangogreen-open-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = Config::from_env();
        config.host = "0.0.0.0".to_string();
        config.firefox_allowed = false;
        config.state_dir = root.clone();
        let state = AppState::new(config);
        let request = Request::post("/settings")
            .header("host", "192.168.0.2")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"firefox_cookies": true, "hls_concurrency": 2}"#,
            ))
            .unwrap();
        let response = build_router(state.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 1000).await;
        assert!(String::from_utf8_lossy(&body.unwrap()).contains("이 엔진은"));
        let settings = state.settings.read().await;
        assert!(!settings.firefox_cookies);
        assert_ne!(settings.hls_concurrency, 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn the_speed_limit_is_checked_and_kept() {
        let root =
            std::env::temp_dir().join(format!("mangogreen-speed-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = Config::from_env();
        config.host = "127.0.0.1".to_string();
        config.state_dir = root.clone();
        let app = build_router(AppState::new(config.clone()));
        for (limit, expected) in [
            (2048, StatusCode::OK),
            (49, StatusCode::BAD_REQUEST),
            (1_000_001, StatusCode::BAD_REQUEST),
        ] {
            let request = Request::post("/settings")
                .header("host", "127.0.0.1")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "speed_limit_kbps": limit }).to_string()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{limit}");
        }
        let settings = crate::models::load_runtime_settings(&config);
        assert_eq!(settings.speed_limit_kbps, 2048);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn finished_files_can_be_fetched_and_deleted() {
        let root =
            std::env::temp_dir().join(format!("mangogreen-file-test-{}", std::process::id()));
        let old_dir = root.join("old");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(root.join("state")).unwrap();
        std::fs::write(root.join("secret.mp4"), "secret").unwrap();
        std::fs::write(old_dir.join("영상 #1.mp4"), "0123456789").unwrap();

        let mut config = Config::from_env();
        config.host = "127.0.0.1".to_string();
        // The setting was changed after the download.
        config.download_dir = root.join("new");
        std::fs::create_dir_all(root.join("new")).unwrap();
        std::fs::write(root.join("new/moved.mp4"), "moved").unwrap();
        config.state_dir = root.join("state");
        let state = AppState::new(config);
        for (id, status, filename) in [
            ("http://a/?x=1&y=2", "finished", "영상 #1.mp4"),
            ("http://a/up", "finished", "../secret.mp4"),
            ("http://a/err", "error", "영상 #1.mp4"),
            ("http://a/gone", "finished", "gone.mp4"),
            ("http://a/moved", "finished", "moved.mp4"),
        ] {
            let dir = if id == "http://a/moved" {
                root.join("renamed")
            } else {
                old_dir.clone()
            };
            let entry = serde_json::from_value(json!({
                "id": id, "title": "", "url": id, "quality": "best", "download_type": "video",
                "format": "any", "status": status, "filename": filename, "dir": dir,
                "timestamp": 0,
            }))
            .unwrap();
            state.store.write().await.done.insert(id.to_string(), entry);
        }
        let app = build_router(state);
        let get_with = async |id: &str, extra: &[(&str, &str)]| {
            let id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
            let mut request = Request::get(format!("/file?id={id}")).header("host", "127.0.0.1");
            for (name, value) in extra {
                request = request.header(*name, *value);
            }
            let request = request.body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let (parts, body) = response.into_parts();
            let body = axum::body::to_bytes(body, 1000).await.unwrap();
            (parts.status, parts.headers, body)
        };
        let get = async |id: &str| get_with(id, &[]).await;

        let (status, headers, body) = get("http://a/?x=1&y=2").await;
        assert_eq!((status, &body[..]), (StatusCode::OK, &b"0123456789"[..]));
        assert_eq!(
            headers["content-disposition"],
            "attachment; filename*=UTF-8''%EC%98%81%EC%83%81%20%231.mp4"
        );
        let modified = headers["last-modified"].to_str().unwrap();
        let old = "Thu, 01 Jan 2015 00:00:00 GMT";
        for (if_range, expected) in [
            (None, &b"456789"[..]),
            (Some(modified), b"456789"),
            (Some(old), b"0123456789"),
        ] {
            let mut extra = vec![("range", "bytes=4-")];
            extra.extend(if_range.map(|value| ("if-range", value)));
            let (_, _, body) = get_with("http://a/?x=1&y=2", &extra).await;
            assert_eq!(&body[..], expected, "{if_range:?}");
        }
        for (site, expected) in [
            ("same-origin", StatusCode::OK),
            ("none", StatusCode::OK),
            ("cross-site", StatusCode::FORBIDDEN),
        ] {
            let (status, ..) = get_with("http://a/?x=1&y=2", &[("sec-fetch-site", site)]).await;
            assert_eq!(status, expected, "{site}");
        }
        for id in ["http://a/up", "http://a/err", "http://a/gone", "unknown"] {
            assert_eq!(get(id).await.0, StatusCode::NOT_FOUND, "{id}");
        }

        assert_eq!(&get("http://a/moved").await.2[..], b"moved");

        let delete = json!({
            "ids": ["http://a/?x=1&y=2", "http://a/up"], "where": "done", "delete_files": true,
        });
        let request = Request::post("/delete")
            .header("host", "127.0.0.1")
            .header("content-type", "application/json")
            .body(Body::from(delete.to_string()))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::OK
        );
        assert!(!old_dir.join("영상 #1.mp4").exists());
        assert!(root.join("secret.mp4").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn a_password_closes_everything_but_the_login() {
        let root = std::env::temp_dir().join(format!("mangogreen-login-{}", std::process::id()));
        let mut config = Config::from_env();
        config.password = crate::auth::Password::new("correct horse");
        config.host_download_dir = Some("/home/me/videos".to_string());
        config.state_dir = root.clone();
        let app = build_router(AppState::new(config));
        let send = async |method: &str, path: &str, cookie: &str, body: &str| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "127.0.0.1:8081")
                .header("content-type", "application/json")
                .header("cookie", cookie)
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let cookie = response.headers().get("set-cookie").cloned();
            let cookie = cookie.map(|value| value.to_str().unwrap().to_string());
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
            let body = String::from_utf8(body.unwrap().to_vec()).unwrap();
            (status, body, cookie)
        };

        for (method, path) in [
            ("GET", "/history"),
            ("GET", "/settings"),
            ("GET", "/file?id=a"),
            ("GET", "//history"),
            ("GET", "/version/"),
            ("POST", "/add"),
            ("POST", "/delete"),
            ("POST", "/pause"),
            ("POST", "/resume"),
            ("POST", "/settings"),
            ("POST", "/open-folder"),
            ("POST", "/logout"),
        ] {
            let (status, ..) = send(method, path, "", "{}").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        }
        assert_eq!(send("GET", "/", "", "").await.0, StatusCode::OK);
        let (_, version, _) = send("GET", "/version", "", "").await;
        assert!(version.contains(r#""login_required":true"#) && !version.contains("/home/me"));

        let wrong = send("POST", "/login", "", r#"{"password":"no"}"#).await;
        assert_eq!((wrong.0, wrong.2), (StatusCode::UNAUTHORIZED, None));
        let right = r#"{"password":"correct horse"}"#;
        let (status, body, cookie) = send("POST", "/login", "", right).await;
        let cookie = cookie.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert!(cookie.contains("HttpOnly; SameSite=Strict"));
        let cookie = cookie.split(';').next().unwrap();
        assert!(!body.contains(cookie.split_once('=').unwrap().1));
        assert_eq!(send("GET", "/history", cookie, "").await.0, StatusCode::OK);
        let (_, version, _) = send("GET", "/version", cookie, "").await;
        assert!(version.contains("/home/me"));
        let (_, _, cleared) = send("POST", "/logout", cookie, "").await;
        assert!(cleared.unwrap().contains("Max-Age=0"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn more_can_be_allowed() {
        let list = "https://a.example/, http://b.example";
        let own = "127.0.0.1:8081";
        assert!(allows(list, "127.0.0.1", own, Some("https://a.example")));
        assert!(!allows(list, "127.0.0.1", own, Some("https://c.example")));
        // Behind a reverse proxy, or on the local network.
        assert!(allows(list, "127.0.0.1", "a.example", None));
        assert!(allows("", "0.0.0.0", "nas:8081", Some("http://nas:8081")));
        assert!(!allows(
            "",
            "0.0.0.0",
            "nas:8081",
            Some("https://c.example")
        ));
        // A website that points its own name to this network.
        let site = Some("http://evil.example:8081");
        assert!(!allows("", "0.0.0.0", "evil.example:8081", site));
        assert!(!allows("", "0.0.0.0", "evil.example:8081", None));
        assert!(allows(
            "http://my.example:8081",
            "0.0.0.0",
            "my.example:8081",
            Some("http://my.example:8081")
        ));
        for host in [
            "192.168.0.5:8081",
            "127.0.0.1:8081",
            "[fd00::1]:8081",
            "NAS.local:8081",
            "nas",
        ] {
            let origin = format!("http://{host}");
            assert!(allows("", "0.0.0.0", host, Some(&origin)), "{host}");
        }
        assert!(allows("*", "127.0.0.1", own, Some("https://c.example")));
    }
}
