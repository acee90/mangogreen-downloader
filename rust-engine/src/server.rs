use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::net::IpAddr;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use url::Url;

use crate::downloader;
use crate::models::{
    AddRequest, AppState, Config, DeleteRequest, DownloadEntry, HistoryResponse,
    UpdateSettingsRequest, derive_base_name_and_ext, expand_tilde_path, normalize_retention_mode,
    now_nanos,
};

const INDEX_HTML: &str = include_str!("../static/index.html");

pub fn build_router(state: AppState) -> Router {
    let access = Access::new(&state.config);
    let cors = access.cors_layer();

    Router::new()
        .route("/", get(get_index))
        .route("/version", get(get_version))
        .route("/history", get(get_history))
        .route("/add", post(post_add))
        .route("/delete", post(post_delete))
        .route("/settings", get(get_settings).post(post_settings))
        .route("/open-folder", post(post_open_folder))
        .with_state(state)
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
        if self.loopback && !host.is_empty() && !is_loopback(host_name(host)) && !listed(host) {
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

fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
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
            "msg": "허용되지 않은 웹사이트의 요청입니다. 필요하면 CORS_ALLOWED_ORIGINS에 추가하세요."
        })),
    )
        .into_response()
}

async fn get_version() -> impl IntoResponse {
    Json(json!({
        "version": "rust-0.1.0",
        "yt-dlp": "rust-hls"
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
        thumbnail: None,
        msg: Some("대기 중".to_string()),
        error: None,
        timestamp: now_nanos(),
    };

    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    {
        let mut guard = state.store.write().await;
        guard.done.remove(&url_trimmed);
        guard.queue.insert(url_trimmed.clone(), entry);
        guard.cancel_txs.insert(url_trimmed.clone(), cancel_tx);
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
        downloader::run_download_job(bg_state, url_trimmed, req, cancel_rx).await;
    });

    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

async fn post_delete(
    State(state): State<AppState>,
    Json(req): Json<DeleteRequest>,
) -> impl IntoResponse {
    let mut removed_done = false;
    let download_dir = state.settings.read().await.download_path();

    {
        let mut guard = state.store.write().await;
        if req.location == "queue" {
            for id in &req.ids {
                if let Some(tx) = guard.cancel_txs.remove(id) {
                    let _ = tx.send(true);
                }
                guard.queue.remove(id);
            }
        } else if req.location == "done" {
            for id in &req.ids {
                if let Some(entry) = guard.done.remove(id) {
                    removed_done = true;
                    if req.delete_files
                        && let Some(fname) = entry.filename
                    {
                        let path = download_dir.join(fname);
                        let _ = tokio::fs::remove_file(path).await;
                    }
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

    (StatusCode::OK, Json(json!({ "status": "ok" })))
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
        if let Some(dir) = req.download_dir {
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
        assert!(allows("*", "127.0.0.1", own, Some("https://c.example")));
    }
}
