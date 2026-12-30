use futures::StreamExt;
use futures::stream;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{Mutex, watch};
use url::Url;

use crate::hls::{
    decrypt_aes128_cbc, is_master_playlist, parse_media_playlist, select_variant_url,
    sequence_to_iv,
};
use crate::models::{
    AddRequest, AppState, derive_base_name_and_ext, now_nanos, unique_output_path,
};

const MAX_RETRIES: usize = 3;
const DASH_UNSUPPORTED: &str = "DASH(.mpd) 스트림은 아직 지원하지 않습니다.";

pub async fn run_download_job(
    state: AppState,
    url: String,
    req: AddRequest,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let sem = state.semaphore.read().await.clone();
    let _permit = tokio::select! {
        res = sem.acquire_owned() => match res {
            Ok(p) => p,
            Err(_) => return,
        },
        _ = wait_cancelled(&mut cancel_rx) => {
            return;
        }
    };

    if *cancel_rx.borrow() {
        return;
    }

    let mut cancel_watch = cancel_rx.clone();
    let result = tokio::select! {
        res = execute_download(&state, &url, &req, &cancel_rx) => res,
        _ = wait_cancelled(&mut cancel_watch) => {
            Err("사용자에 의해 취소됨".to_string())
        }
    };

    if *cancel_rx.borrow() {
        let mut guard = state.store.write().await;
        guard.queue.remove(&url);
        guard.cancel_txs.remove(&url);
        return;
    }

    let retention_mode = state.settings.read().await.done_retention_mode.clone();
    {
        let mut guard = state.store.write().await;
        guard.cancel_txs.remove(&url);
        if let Some(mut entry) = guard.queue.remove(&url) {
            entry.timestamp = now_nanos();
            entry.speed = None;
            entry.eta = None;
            let mut should_keep = true;
            match result {
                Ok((final_name, size)) => {
                    entry.status = "finished".to_string();
                    entry.percent = Some(100.0);
                    entry.filename = Some(final_name);
                    entry.size = Some(size);
                    entry.downloaded_bytes = Some(size);
                    entry.estimated_size = Some(size);
                    entry.msg = Some("완료".to_string());
                    entry.error = None;
                    if retention_mode == "auto_clear_on_finish" {
                        should_keep = false;
                    }
                }
                Err(err_msg) => {
                    entry.status = "error".to_string();
                    entry.error = Some(err_msg.clone());
                    entry.msg = Some(err_msg);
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
    }

    state.persist_done().await;
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

fn build_header_map(req: &AddRequest) -> HeaderMap {
    let mut map = HeaderMap::new();
    if let Some(overrides) = &req.ytdl_options_overrides {
        for (k, v) in &overrides.http_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                map.insert(name, val);
            }
        }
    }
    map
}

#[allow(clippy::too_many_arguments)]
async fn update_progress(
    state: &AppState,
    url: &str,
    status: &str,
    percent: Option<f64>,
    speed: Option<f64>,
    eta: Option<f64>,
    downloaded_bytes: Option<u64>,
    estimated_size: Option<u64>,
    msg: Option<String>,
) {
    let mut guard = state.store.write().await;
    if let Some(entry) = guard.queue.get_mut(url) {
        entry.status = status.to_string();
        if percent.is_some() {
            entry.percent = percent;
        }
        entry.speed = speed;
        entry.eta = eta;
        if downloaded_bytes.is_some() {
            entry.downloaded_bytes = downloaded_bytes;
        }
        if estimated_size.is_some() {
            entry.estimated_size = estimated_size;
            entry.size = estimated_size;
        }
        if msg.is_some() {
            entry.msg = msg;
        }
    }
}

async fn execute_download(
    state: &AppState,
    url: &str,
    req: &AddRequest,
    cancel_rx: &watch::Receiver<bool>,
) -> Result<(String, u64), String> {
    let download_dir = state.settings.read().await.download_path();
    tokio::fs::create_dir_all(&download_dir)
        .await
        .map_err(|e| format!("다운로드 폴더 생성 실패: {e}"))?;
    tokio::fs::create_dir_all(&state.config.state_dir)
        .await
        .map_err(|e| format!("상태 폴더 생성 실패: {e}"))?;

    let headers = build_header_map(req);
    let parsed_url = Url::parse(url).map_err(|e| format!("잘못된 URL: {e}"))?;
    let is_hls_ext = parsed_url.path().to_ascii_lowercase().ends_with(".m3u8");

    if parsed_url.path().to_ascii_lowercase().ends_with(".mpd") {
        return Err(DASH_UNSUPPORTED.to_string());
    }

    if is_hls_ext {
        return download_hls(state, url, req, &headers, cancel_rx).await;
    }

    // Probe content-type if not clearly .m3u8
    let head_resp = state
        .client
        .get(url)
        .headers(headers.clone())
        .send()
        .await
        .map_err(|e| format!("연결 실패: {e}"))?;

    if !head_resp.status().is_success() {
        return Err(format!("HTTP 오류: {}", head_resp.status()));
    }

    let content_type = head_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if let Some(reason) = unsupported_content(&content_type) {
        return Err(reason.to_string());
    }

    if content_type.contains("mpegurl") {
        drop(head_resp);
        return download_hls(state, url, req, &headers, cancel_rx).await;
    }

    download_direct_stream(state, url, req, head_resp).await
}

/// Responses that would otherwise be saved as a broken "video" file.
fn unsupported_content(content_type: &str) -> Option<&'static str> {
    if content_type.contains("text/html") || content_type.contains("application/xhtml") {
        Some(
            "영상 파일이 아니라 웹페이지 주소입니다. 브라우저 확장이 감지한 스트림 주소를 사용하세요.",
        )
    } else if content_type.contains("dash+xml") {
        Some(DASH_UNSUPPORTED)
    } else {
        None
    }
}

async fn download_direct_stream(
    state: &AppState,
    url: &str,
    req: &AddRequest,
    resp: reqwest::Response,
) -> Result<(String, u64), String> {
    let total_size = resp.content_length();
    let download_dir = state.settings.read().await.download_path();
    let (title, ext) = derive_base_name_and_ext(url, &req.custom_name_prefix, &req.download_type);
    let (final_path, final_name) = unique_output_path(&download_dir, &title, &ext);
    let part_path = final_path.with_extension(format!("{ext}.part"));

    let mut file = tokio::fs::File::create(&part_path)
        .await
        .map_err(|e| format!("임시 파일 생성 실패: {e}"))?;

    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let start = Instant::now();
    let mut last_report = Instant::now();

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| {
            let _ = std::fs::remove_file(&part_path);
            format!("스트림 수신 오류: {e}")
        })?;
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("파일 쓰기 오류: {e}"))?;
        downloaded += chunk.len() as u64;

        if last_report.elapsed() >= Duration::from_millis(400) {
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
            let speed = downloaded as f64 / elapsed;
            let (pct, eta) = match total_size {
                Some(total) if total > 0 => {
                    let p = (downloaded as f64 / total as f64) * 100.0;
                    let rem = total.saturating_sub(downloaded) as f64 / speed.max(1.0);
                    (Some(p.min(99.9)), Some(rem))
                }
                _ => (None, None),
            };
            update_progress(
                state,
                url,
                "downloading",
                pct,
                Some(speed),
                eta,
                Some(downloaded),
                total_size,
                None,
            )
            .await;
            last_report = Instant::now();
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("파일 flush 오류: {e}"))?;
    drop(file);

    tokio::fs::rename(&part_path, &final_path)
        .await
        .map_err(|e| format!("파일 저장 실패: {e}"))?;

    Ok((final_name, downloaded))
}

async fn fetch_text_with_retry(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 0..MAX_RETRIES {
        match client.get(url).headers(headers.clone()).send().await {
            Ok(resp) if resp.status().is_success() => {
                return resp
                    .text()
                    .await
                    .map_err(|e| format!("텍스트 읽기 실패: {e}"));
            }
            Ok(resp) => {
                last_err = format!("HTTP {}", resp.status());
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
        tokio::time::sleep(Duration::from_millis(300 * (attempt as u64 + 1))).await;
    }
    Err(format!("플레이리스트 요청 실패 ({url}): {last_err}"))
}

async fn fetch_bytes_with_retry(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
) -> Result<Vec<u8>, String> {
    let mut last_err = String::new();
    for attempt in 0..MAX_RETRIES {
        match client.get(url).headers(headers.clone()).send().await {
            Ok(resp) if resp.status().is_success() => {
                return resp
                    .bytes()
                    .await
                    .map(|b| b.to_vec())
                    .map_err(|e| format!("바이트 읽기 실패: {e}"));
            }
            Ok(resp) => {
                last_err = format!("HTTP {}", resp.status());
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
        tokio::time::sleep(Duration::from_millis(300 * (attempt as u64 + 1))).await;
    }
    Err(format!("세그먼트 다운로드 실패 ({url}): {last_err}"))
}

async fn download_hls(
    state: &AppState,
    url: &str,
    req: &AddRequest,
    headers: &HeaderMap,
    cancel_rx: &watch::Receiver<bool>,
) -> Result<(String, u64), String> {
    update_progress(
        state,
        url,
        "preparing",
        Some(0.0),
        None,
        None,
        None,
        None,
        Some("플레이리스트 분석 중".to_string()),
    )
    .await;

    let mut playlist_url = Url::parse(url).map_err(|e| format!("URL 파싱 오류: {e}"))?;
    let mut playlist_text =
        fetch_text_with_retry(&state.client, playlist_url.as_str(), headers).await?;

    if is_master_playlist(&playlist_text) {
        let chosen = select_variant_url(&playlist_text, &playlist_url, &req.quality)
            .ok_or_else(|| "재생 가능한 HLS 스트림을 찾지 못했습니다.".to_string())?;
        playlist_url = Url::parse(&chosen).map_err(|e| format!("변형 URL 오류: {e}"))?;
        playlist_text =
            fetch_text_with_retry(&state.client, playlist_url.as_str(), headers).await?;
    }

    let media = parse_media_playlist(&playlist_text, &playlist_url);
    if media.segments.is_empty() {
        return Err("HLS 세그먼트가 비어 있습니다.".to_string());
    }

    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let hash_hex = hex::encode(hasher.finalize());
    let temp_dir = state.config.state_dir.join("tmp").join(&hash_hex[..16]);
    tokio::fs::create_dir_all(&temp_dir)
        .await
        .map_err(|e| format!("임시 디렉토리 생성 실패: {e}"))?;

    let res = download_hls_segments_and_mux(
        state,
        url,
        req,
        headers,
        &media.init_map_url,
        &media.segments,
        &temp_dir,
        cancel_rx,
    )
    .await;

    let _ = tokio::fs::remove_dir_all(&temp_dir).await;
    res
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_segments_and_mux(
    state: &AppState,
    url: &str,
    req: &AddRequest,
    headers: &HeaderMap,
    init_map_url: &Option<String>,
    segments: &[crate::hls::Segment],
    temp_dir: &Path,
    cancel_rx: &watch::Receiver<bool>,
) -> Result<(String, u64), String> {
    let total_segs = segments.len();
    let completed_segs = Arc::new(AtomicU64::new(0));
    let downloaded_bytes = Arc::new(AtomicU64::new(0));
    let key_cache: Arc<Mutex<HashMap<String, [u8; 16]>>> = Arc::new(Mutex::new(HashMap::new()));
    let start = Instant::now();

    let mut init_path: Option<PathBuf> = None;
    if let Some(map_url) = init_map_url {
        let bytes = fetch_bytes_with_retry(&state.client, map_url, headers).await?;
        downloaded_bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        let p = temp_dir.join("init.mp4");
        tokio::fs::write(&p, &bytes)
            .await
            .map_err(|e| format!("init 세그먼트 저장 실패: {e}"))?;
        init_path = Some(p);
    }

    let client = state.client.clone();
    let concurrency = state.settings.read().await.hls_concurrency;

    let seg_results: Vec<Result<(usize, PathBuf), String>> =
        stream::iter(segments.iter().cloned().enumerate())
            .map(|(idx, seg)| {
                let client = client.clone();
                let headers = headers.clone();
                let key_cache = Arc::clone(&key_cache);
                let completed_segs = Arc::clone(&completed_segs);
                let downloaded_bytes = Arc::clone(&downloaded_bytes);
                let state = state.clone();
                let url = url.to_string();
                let cancel_rx = cancel_rx.clone();
                let temp_dir = temp_dir.to_path_buf();

                async move {
                    if *cancel_rx.borrow() {
                        return Err("취소됨".to_string());
                    }

                    let raw = fetch_bytes_with_retry(&client, &seg.url, &headers).await?;
                    let payload = if let Some(key_spec) = seg.key {
                        let key_bytes = {
                            let mut cache = key_cache.lock().await;
                            if let Some(cached) = cache.get(&key_spec.uri) {
                                *cached
                            } else {
                                let fetched =
                                    fetch_bytes_with_retry(&client, &key_spec.uri, &headers)
                                        .await?;
                                let arr: [u8; 16] =
                                    fetched.as_slice().try_into().map_err(|_| {
                                        "AES-128 키 길이가 16바이트가 아닙니다.".to_string()
                                    })?;
                                cache.insert(key_spec.uri.clone(), arr);
                                arr
                            }
                        };
                        let iv = key_spec.iv.unwrap_or_else(|| sequence_to_iv(seg.sequence));
                        decrypt_aes128_cbc(&raw, &key_bytes, &iv)?
                    } else {
                        raw
                    };

                    let seg_path = temp_dir.join(format!("seg_{idx:06}.bin"));
                    tokio::fs::write(&seg_path, &payload)
                        .await
                        .map_err(|e| format!("세그먼트 쓰기 실패: {e}"))?;

                    let done = completed_segs.fetch_add(1, Ordering::Relaxed) + 1;
                    let total_b = downloaded_bytes
                        .fetch_add(payload.len() as u64, Ordering::Relaxed)
                        + payload.len() as u64;

                    if done == 1 || done.is_multiple_of(4) || done as usize == total_segs {
                        let elapsed = start.elapsed().as_secs_f64().max(0.001);
                        let speed = total_b as f64 / elapsed;
                        let pct = (done as f64 / total_segs as f64) * 98.0;
                        let seg_rate = done as f64 / elapsed;
                        let eta = (total_segs as f64 - done as f64) / seg_rate.max(0.01);
                        let est_total = ((total_b as f64 / done as f64) * total_segs as f64) as u64;
                        update_progress(
                            &state,
                            &url,
                            "downloading",
                            Some(pct),
                            Some(speed),
                            Some(eta),
                            Some(total_b),
                            Some(est_total),
                            None,
                        )
                        .await;
                    }

                    Ok((idx, seg_path))
                }
            })
            .buffer_unordered(concurrency)
            .collect()
            .await;

    let mut ordered_paths = vec![PathBuf::new(); total_segs];
    for res in seg_results {
        let (idx, path) = res?;
        ordered_paths[idx] = path;
    }

    update_progress(
        state,
        url,
        "postprocessing",
        Some(99.0),
        None,
        Some(0.0),
        Some(downloaded_bytes.load(Ordering::Relaxed)),
        Some(downloaded_bytes.load(Ordering::Relaxed)),
        Some("ffmpeg 병합 중".to_string()),
    )
    .await;

    let (title, ext) = derive_base_name_and_ext(url, &req.custom_name_prefix, &req.download_type);
    let out_ext = if req.download_type == "audio" {
        "m4a"
    } else {
        ext.as_str()
    };
    let download_dir = state.settings.read().await.download_path();
    let (final_path, final_name) = unique_output_path(&download_dir, &title, out_ext);

    let raw_concat = temp_dir.join("combined.raw");
    {
        let mut out = tokio::fs::File::create(&raw_concat)
            .await
            .map_err(|e| format!("병합 파일 생성 실패: {e}"))?;
        if let Some(init_p) = init_path {
            let bytes = tokio::fs::read(&init_p)
                .await
                .map_err(|e| format!("init 읽기 실패: {e}"))?;
            out.write_all(&bytes)
                .await
                .map_err(|e| format!("init 쓰기 실패: {e}"))?;
        }
        for p in &ordered_paths {
            let bytes = tokio::fs::read(p)
                .await
                .map_err(|e| format!("세그먼트 읽기 실패: {e}"))?;
            out.write_all(&bytes)
                .await
                .map_err(|e| format!("세그먼트 병합 실패: {e}"))?;
            let _ = tokio::fs::remove_file(p).await;
        }
        out.flush()
            .await
            .map_err(|e| format!("병합 flush 실패: {e}"))?;
    }

    if let Err(e) = mux(&raw_concat, &final_path, req.download_type == "audio").await {
        let _ = tokio::fs::remove_file(&final_path).await;
        return Err(e);
    }

    let final_size = tokio::fs::metadata(&final_path)
        .await
        .map(|m| m.len())
        .unwrap_or_else(|_| downloaded_bytes.load(Ordering::Relaxed));

    Ok((final_name, final_size))
}

/// The small ffmpeg shipped beside the engine, if it is there.
fn bundled_ffmpeg() -> Option<PathBuf> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("metube-ffmpeg");
    path.is_file().then_some(path)
}

/// Remuxes the joined segments. The bundled ffmpeg only knows common formats and has no
/// encoder, so a system ffmpeg, where installed, is the fallback for everything else.
async fn mux(input: &Path, output: &Path, audio_only: bool) -> Result<(), String> {
    const VIDEO: &[&str] = &["-c", "copy", "-movflags", "+faststart"];
    const AUDIO_COPY: &[&str] = &["-vn", "-c:a", "copy"];
    const AUDIO_ENCODE: &[&str] = &["-vn", "-c:a", "aac"];

    let copy = if audio_only { AUDIO_COPY } else { VIDEO };
    let system = PathBuf::from("ffmpeg");
    let mut attempts: Vec<(PathBuf, &[&str])> = Vec::new();
    attempts.extend(bundled_ffmpeg().map(|p| (p, copy)));
    attempts.push((system.clone(), copy));
    if audio_only {
        attempts.push((system, AUDIO_ENCODE));
    }

    let mut last_err = None;
    for (program, args) in attempts {
        match run_ffmpeg(&program, input, args, output).await {
            Ok(()) => return Ok(()),
            Err(FfmpegError::Failed(e)) => last_err = Some(e),
            // A missing fallback says nothing about why the earlier attempt failed.
            Err(FfmpegError::NotFound) => {}
        }
    }
    Err(match last_err {
        Some(e) => format!("ffmpeg 병합 실패: {e}"),
        None => "ffmpeg을 찾을 수 없습니다. rust-engine/build-ffmpeg.sh를 실행하세요.".to_string(),
    })
}

enum FfmpegError {
    NotFound,
    Failed(String),
}

async fn run_ffmpeg(
    program: &Path,
    input: &Path,
    args: &[&str],
    output: &Path,
) -> Result<(), FfmpegError> {
    let result = Command::new(program)
        .args(["-nostdin", "-y", "-i"])
        .arg(input)
        .args(args)
        .arg(output)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => FfmpegError::NotFound,
            _ => FfmpegError::Failed(e.to_string()),
        })?;
    if result.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&result.stderr);
    Err(FfmpegError::Failed(
        stderr.lines().last().unwrap_or("unknown error").to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_pages_and_dash_are_rejected() {
        assert!(unsupported_content("text/html; charset=utf-8").is_some());
        assert!(unsupported_content("application/dash+xml").is_some());
        assert!(unsupported_content("video/mp4").is_none());
        assert!(unsupported_content("application/octet-stream").is_none());
        assert!(unsupported_content("").is_none());
    }
}
