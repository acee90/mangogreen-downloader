//! Runs queued downloads from the URL to the finished file.

mod control;
mod direct;
mod error;
mod fetch;
mod hls;
mod limiter;
mod mux;
mod progress;
mod select;
mod session;
mod site;
#[cfg(test)]
mod tests;
mod throttle;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;
use url::Url;

use crate::firefox::{self, Jar};
use crate::models::{AddRequest, AppState, derive_base_name_and_ext, now_nanos, url_extension};
use crate::net::Web;
use control::{Gate, hold_place, wait_open, wait_until};
pub use control::{JobControl, JobSignals, job_control};
use error::{DownloadError, Result};
pub use limiter::JobLimiter;
pub use progress::PAUSED;
use progress::Progress;
use session::Session;
pub use throttle::Throttle;
use workspace::Workspace;

pub async fn run_download_job(state: AppState, url: String, req: AddRequest, signals: JobSignals) {
    let JobSignals {
        mut cancel,
        mut pause,
    } = signals;
    let (gate_tx, gate) = watch::channel(Gate::default());
    let place = hold_place(&state.limiter, &mut pause, gate_tx);
    tokio::pin!(place);
    tokio::select! {
        _ = wait_open(&gate) => {}
        _ = &mut place => return,
        _ = wait_until(&mut cancel, true) => return,
    }

    let download_dir = state.settings.read().await.download_path();
    let workspace = Workspace::new(&state.config.state_dir, &download_dir);
    let result = tokio::select! {
        result = download_with_login(&state, &url, &req, &download_dir, &workspace, &gate) => Some(result),
        _ = &mut place => None,
        _ = wait_until(&mut cancel, true) => None,
    };
    workspace.clean().await;
    if let Some(result) = result {
        finish(&state, url, result, &cancel).await;
    }
}

/// Moves the entry from the queue to the finished list.
async fn finish(
    state: &AppState,
    url: String,
    result: Result<(PathBuf, u64)>,
    cancel_rx: &watch::Receiver<bool>,
) {
    let retention_mode = state.settings.read().await.done_retention_mode.clone();
    {
        let mut guard = state.store.write().await;
        // Cancelling happens under the same lock and has already removed the entry. The URL may
        // have been added again since, so the queue must not be touched.
        if *cancel_rx.borrow() {
            if let Ok((path, _)) = result {
                let _ = tokio::fs::remove_file(path).await;
            }
            return;
        }
        guard.jobs.remove(&url);
        let Some(mut entry) = guard.queue.remove(&url) else {
            return;
        };
        entry.timestamp = now_nanos();
        entry.speed = None;
        entry.eta = None;
        let mut should_keep = true;
        match result {
            Ok((path, size)) => {
                entry.status = "finished".to_string();
                entry.percent = Some(100.0);
                entry.filename = path.file_name().map(|n| n.to_string_lossy().into_owned());
                entry.dir = path.parent().map(PathBuf::from);
                entry.size = Some(size);
                entry.downloaded_bytes = Some(size);
                entry.estimated_size = Some(size);
                entry.msg = Some("완료".to_string());
                entry.error = None;
                should_keep = retention_mode != "auto_clear_on_finish";
            }
            Err(e) => {
                let msg = e.to_string();
                entry.status = "error".to_string();
                entry.error = Some(msg.clone());
                entry.msg = Some(msg);
            }
        }
        if should_keep {
            guard.done.insert(url, entry);
            if retention_mode == "keep_last_20" && guard.done.len() > 20 {
                let mut items: Vec<(String, u64)> = guard
                    .done
                    .iter()
                    .map(|(k, v)| (k.clone(), v.timestamp))
                    .collect();
                items.sort_by_key(|item| std::cmp::Reverse(item.1));
                for (old_key, _) in items.into_iter().skip(20) {
                    guard.done.remove(&old_key);
                }
            }
        }
    }
    state.persist_done().await;
}

/// Uses the cookies of Firefox, if the user allows that, for what cannot be had without a login.
async fn download_with_login(
    state: &AppState,
    url: &str,
    req: &AddRequest,
    download_dir: &std::path::Path,
    workspace: &Workspace,
    gate: &watch::Receiver<Gate>,
) -> Result<(PathBuf, u64)> {
    let progress = Progress::new(state, url, gate);
    let first = match download(progress, req, download_dir, workspace, None).await {
        Err(e) if e.may_need_login() && !session::has_cookies(req) => e,
        result => return result,
    };
    if !state.settings.read().await.firefox_cookies {
        return Err(first);
    }
    let page = Url::parse(url).map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let page = (state.find_site)(&page).map_or(page.clone(), |site| site.login_page(&page));
    let read = state.firefox_cookies;
    let jar = tokio::task::spawn_blocking(move || read(&page))
        .await
        .unwrap_or_else(|e| Err(firefox::CookieError::Unreadable(e.to_string())));
    let failed = |note: String| Err(DownloadError::LoginFailed(Box::new(first), note));
    let jar = match jar {
        Ok(jar) => Arc::new(jar),
        Err(e) => return failed(e.to_string()),
    };
    match download(progress, req, download_dir, workspace, Some(&jar)).await {
        // The page for users who are logged in can differ, so the first error says more.
        Err(e) if e.may_need_login() => failed(if jar.was_used() {
            "Firefox의 로그인으로도 받지 못했습니다.".to_string()
        } else {
            "이 사이트는 아직 Firefox의 로그인을 쓸 수 없습니다.".to_string()
        }),
        result => result,
    }
}

/// Downloads the URL and returns the finished file and its size.
async fn download(
    progress: Progress<'_>,
    req: &AddRequest,
    download_dir: &std::path::Path,
    workspace: &Workspace,
    jar: Option<&Arc<Jar>>,
) -> Result<(PathBuf, u64)> {
    tokio::fs::create_dir_all(download_dir)
        .await
        .map_err(|e| DownloadError::Io("다운로드 폴더 생성", e))?;

    let audio_only = req.download_type == "audio";
    let (state, url) = (progress.state, progress.id);
    let parsed = Url::parse(url).map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let media = url_extension(&parsed).filter(|ext| is_media_extension(ext));

    if media.is_none()
        && let Some(site) = (state.find_site)(&parsed)
    {
        let session =
            Session::for_page(state.public_web.clone(), req, &parsed).with_jar(jar.cloned());
        let output = site::download(progress, site, &parsed, &session, req, workspace).await?;
        return publish(workspace, download_dir, &output.stem, &output.ext).await;
    }

    let (stem, ext) = derive_base_name_and_ext(url, &req.custom_name_prefix, &req.download_type);
    let web = Web::for_stream(&state.public_web, &state.web, &parsed).await;
    let session = Session::for_stream(web, req, &parsed).with_jar(jar.cloned());
    let mut kind = media;
    let mut response = None;
    if !matches!(kind.as_deref(), Some("m3u8" | "mpd")) {
        let resp = match direct::open(&session, url).await {
            // Not for files, whose address would have led to the file, and not for pages on this
            // computer or its network.
            Err(DownloadError::WebPage) if kind.is_none() && state.public_web.allows(&parsed) => {
                let session = Session::for_page(state.public_web.clone(), req, &parsed)
                    .with_jar(jar.cloned());
                let site = mangogreen_extractor::ANY_PAGE;
                let output =
                    match site::download(progress, site, &parsed, &session, req, workspace).await {
                        // The page's name turned out to be a local one.
                        Err(DownloadError::Network(e))
                            if e == DownloadError::InternalAddress.to_string() =>
                        {
                            return Err(DownloadError::WebPage);
                        }
                        output => output?,
                    };
                return publish(workspace, download_dir, &output.stem, &output.ext).await;
            }
            other => other?,
        };
        if direct::is_dash(&direct::content_type(&resp)) {
            kind = Some("mpd".to_string());
        } else if !direct::is_playlist(&resp) {
            response = Some(resp);
        }
    }

    let ext = match response {
        Some(resp) if audio_only && is_video(&parsed, &direct::content_type(&resp)) => {
            let file = workspace.dir().await?.join("video");
            direct::download(progress, &session, url, resp, &file).await?;
            mux::audio(&file, workspace.part()).await?;
            "m4a".to_string()
        }
        Some(resp) => {
            direct::download(progress, &session, url, resp, workspace.part()).await?;
            ext
        }
        None if kind.as_deref() == Some("mpd") => {
            let (text, base) = fetch::text(&session, url).await?;
            let formats = mangogreen_extractor::dash::formats(&text, &base)?;
            let choice = select::select(&formats, &req.quality, audio_only)
                .ok_or(DownloadError::NoPlayableStream)?;
            site::save(progress, &session, &choice, audio_only, workspace).await?
        }
        None => {
            let source = hls::Source {
                url,
                quality: &req.quality,
                audio_only,
            };
            hls::download(progress, &session, source, workspace).await?;
            if audio_only { "m4a" } else { "mp4" }.to_string()
        }
    };
    publish(workspace, download_dir, &stem, &ext).await
}

async fn publish(
    workspace: &Workspace,
    dir: &std::path::Path,
    stem: &str,
    ext: &str,
) -> Result<(PathBuf, u64)> {
    let meta = tokio::fs::metadata(workspace.part())
        .await
        .map_err(|e| DownloadError::Io("파일 확인", e))?;
    let file = workspace.publish(dir, stem, ext).await?;
    Ok((file, meta.len()))
}

/// Whether the file holds a video, going by its address first: servers often label sound files
/// as `video/mp4`.
fn is_video(url: &Url, content_type: &str) -> bool {
    match url_extension(url).as_deref() {
        Some("mp4" | "webm" | "mkv" | "mov" | "m4v" | "flv" | "ogv" | "ts") => true,
        Some(ext) if is_media_extension(ext) => false,
        _ => content_type.starts_with("video/"),
    }
}

/// Whether the address is a stream or a file itself, so that no website has to be asked.
fn is_media_extension(ext: &str) -> bool {
    matches!(
        ext,
        "m3u8"
            | "mpd"
            | "mp4"
            | "webm"
            | "mkv"
            | "mov"
            | "m4v"
            | "flv"
            | "ogv"
            | "ts"
            | "mp3"
            | "m4a"
            | "aac"
            | "ogg"
            | "opus"
            | "flac"
            | "wav"
    )
}
