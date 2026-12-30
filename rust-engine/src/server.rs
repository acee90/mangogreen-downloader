use axum::extract::State;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Semaphore;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use url::Url;

use crate::downloader;
use crate::models::{
    AddRequest, AppState, DeleteRequest, DownloadEntry, HistoryResponse, UpdateSettingsRequest,
    derive_base_name_and_ext, expand_tilde_path, normalize_retention_mode, now_nanos,
};

const INDEX_HTML: &str = include_str!("../static/index.html");

pub fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(&state.config.cors_allowed_origins);

    Router::new()
        .route("/", get(get_index))
        .route("/version", get(get_version))
        .route("/history", get(get_history))
        .route("/add", post(post_add))
        .route("/delete", post(post_delete))
        .route("/settings", get(get_settings).post(post_settings))
        .route("/open-folder", post(post_open_folder))
        .with_state(state)
        .layer(cors)
}

async fn get_index() -> impl IntoResponse {
    Html(INDEX_HTML)
}

fn build_cors_layer(origins_raw: &str) -> CorsLayer {
    let items: Vec<String> = origins_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let base = CorsLayer::new().allow_methods([Method::GET, Method::POST, Method::OPTIONS]);

    if items.is_empty() || items.iter().any(|o| o == "*") {
        base.allow_origin(Any).allow_headers(Any)
    } else {
        let parsed: Vec<HeaderValue> = items
            .iter()
            .filter_map(|o| HeaderValue::from_str(o).ok())
            .collect();
        base.allow_origin(AllowOrigin::list(parsed))
            .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
            .allow_credentials(true)
    }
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
    done.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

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
                    if req.delete_files {
                        if let Some(fname) = entry.filename {
                            let path = download_dir.join(fname);
                            let _ = tokio::fs::remove_file(path).await;
                        }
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
        let mut sem_guard = state.semaphore.write().await;
        *sem_guard = Arc::new(Semaphore::new(new_max));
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
