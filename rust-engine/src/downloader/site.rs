//! Downloads from the address of a web page, by way of the website's extractor.

use metube_extractor::hls::MediaPlaylist;
use metube_extractor::{Codec, Context, Extractor, Format, MediaInfo, Protocol};
use reqwest::StatusCode;
use std::path::{Path, PathBuf};
use url::Url;

use super::error::{DownloadError, Result};
use super::progress::{Progress, Update};
use super::select::{Choice, is_webm, select};
use super::session::Session;
use super::workspace::Workspace;
use super::{direct, hls, mux};
use crate::models::{AddRequest, sanitize_filename_component, url_extension};

/// What ends up in the download folder.
pub struct Output {
    pub stem: String,
    pub ext: String,
}

/// Saves the page's video to the workspace's output file.
pub async fn download(
    progress: Progress<'_>,
    site: &dyn Extractor,
    page: &Url,
    session: &Session,
    req: &AddRequest,
    workspace: &Workspace,
) -> Result<Output> {
    let audio_only = req.download_type == "audio";
    let mut extracted_again = false;
    loop {
        progress
            .report(
                "extracting",
                Update {
                    percent: Some(0.0),
                    msg: Some("페이지 분석 중"),
                    ..Update::default()
                },
            )
            .await;
        // Only now, when the download starts: media addresses expire.
        let info = site.extract(&Context::new(session), page).await?;
        let stem = title(&info, &req.custom_name_prefix);
        progress.describe(&info, &stem).await;
        let choice = select(&info.formats, &req.quality, audio_only)
            .ok_or(DownloadError::NoPlayableStream)?;

        match save(progress, session, &choice, audio_only, workspace).await {
            Ok(ext) => return Ok(Output { stem, ext }),
            Err(DownloadError::Http(StatusCode::FORBIDDEN | StatusCode::GONE))
                if !extracted_again =>
            {
                extracted_again = true;
            }
            Err(e) => return Err(e),
        }
    }
}

fn title(info: &MediaInfo, prefix: &str) -> String {
    [prefix, &info.title]
        .iter()
        .map(|name| sanitize_filename_component(name, 90))
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "video".to_string())
}

/// Downloads and joins the formats. Returns the extension of the finished file.
pub async fn save(
    progress: Progress<'_>,
    session: &Session,
    choice: &Choice<'_>,
    audio_only: bool,
    workspace: &Workspace,
) -> Result<String> {
    let main = choice.main;
    if choice.audio.is_none()
        && main.protocol == Protocol::Http
        && let Some(ext) = finished_ext(main, audio_only)
    {
        let session = session.for_format(main);
        let resp = direct::open(&session, &main.url).await?;
        direct::download(progress, &session, &main.url, resp, workspace.part()).await?;
        return Ok(ext);
    }

    let tracks = fetch_tracks(progress, session, choice, audio_only, workspace).await?;
    progress
        .report(
            "postprocessing",
            Update {
                percent: Some(99.0),
                eta: Some(0.0),
                msg: Some("ffmpeg 병합 중"),
                ..Update::default()
            },
        )
        .await;
    let audio = tracks.get(1).map(PathBuf::as_path);
    if audio_only {
        mux::audio(&tracks[0], workspace.part()).await?;
        Ok("m4a".to_string())
    } else if is_webm(main, choice.audio) {
        mux::webm(&tracks[0], audio, workspace.part()).await?;
        Ok("webm".to_string())
    } else {
        mux::video(&tracks[0], audio, workspace.part()).await?;
        Ok("mp4".to_string())
    }
}

/// The extension for a plain file that needs no further work, or `None` if ffmpeg has to turn it
/// into something else.
fn finished_ext(format: &Format, audio_only: bool) -> Option<String> {
    let ext = Url::parse(&format.url)
        .ok()
        .and_then(|url| url_extension(&url));
    let is = |list: &[&str]| ext.clone().filter(|ext| list.contains(&ext.as_str()));
    if audio_only {
        return is(&["mp3", "ogg", "opus", "flac", "wav"]).filter(|_| format.video == Codec::None);
    }
    is(&["mp4", "webm", "mkv", "mov", "m4v", "flv", "ogv"]).or_else(|| {
        let ext = if is_webm(format, None) { "webm" } else { "mp4" };
        Some(ext.to_string())
    })
}

/// Downloads the chosen formats one after the other. The result is one file, or a video file and
/// a sound file.
pub(super) async fn fetch_tracks(
    progress: Progress<'_>,
    session: &Session,
    choice: &Choice<'_>,
    audio_only: bool,
    workspace: &Workspace,
) -> Result<Vec<PathBuf>> {
    let Some(audio) = choice.audio else {
        return fetch(progress, session, choice.main, audio_only, 0, workspace).await;
    };
    let share = match (choice.main.bitrate, audio.bitrate) {
        (Some(video), Some(audio)) if video > 0 => video as f64 / (video + audio) as f64,
        _ => 0.9,
    };
    let part = progress.part(0.0, share, 0);
    let mut files = fetch(part, session, choice.main, false, 0, workspace).await?;
    files.truncate(1);
    let part = progress.part(share, 1.0, size(&files[0]).await?);
    files.extend(
        fetch(part, session, audio, true, 1, workspace)
            .await?
            .into_iter()
            .take(1),
    );
    Ok(files)
}

async fn fetch(
    progress: Progress<'_>,
    session: &Session,
    format: &Format,
    audio_only: bool,
    index: usize,
    workspace: &Workspace,
) -> Result<Vec<PathBuf>> {
    let session = session.for_format(format);
    match &format.protocol {
        Protocol::Http => {
            let path = workspace.dir().await?.join(format!("{index}.media"));
            let resp = direct::open(&session, &format.url).await?;
            direct::download(progress, &session, &format.url, resp, &path).await?;
            Ok(vec![path])
        }
        Protocol::Segments(playlist) => {
            let playlists = vec![hls::usable(playlist.clone())?];
            hls::download_tracks(progress, &session, playlists, index * 2, workspace).await
        }
        Protocol::Hls => {
            let source = hls::Source {
                url: &format.url,
                quality: "best",
                audio_only,
            };
            let mut playlists = hls::load_playlists(&session, source).await?;
            for playlist in &mut playlists {
                add_query(playlist, &format.segment_query);
            }
            // The numbers of the two formats' files must not collide.
            hls::download_tracks(progress, &session, playlists, index * 2, workspace).await
        }
    }
}

fn add_query(playlist: &mut MediaPlaylist, query: &[(String, String)]) {
    if query.is_empty() {
        return;
    }
    let add = |address: &mut String| {
        if let Ok(mut url) = Url::parse(address) {
            url.query_pairs_mut().extend_pairs(query);
            *address = url.into();
        }
    };
    for segment in &mut playlist.segments {
        add(&mut segment.url);
        if let Some(init) = &mut segment.init {
            add(&mut init.url);
        }
    }
}

async fn size(path: &Path) -> Result<u64> {
    let meta = tokio::fs::metadata(path).await;
    Ok(meta.map_err(|e| DownloadError::Io("파일 확인", e))?.len())
}
