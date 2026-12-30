//! Ported from yt-dlp 2026.12.12, `extractor/streamable.py`.

use async_trait::async_trait;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{
    Context, ExtractError, Extractor, Format, MediaInfo, Request, Result, page::with_scheme,
};

pub struct Streamable;

#[derive(Deserialize)]
struct Video {
    status: Option<i64>,
    reddit_title: Option<String>,
    title: Option<String>,
    thumbnail_url: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    files: BTreeMap<String, File>,
}

#[derive(Deserialize)]
struct File {
    url: Option<String>,
    width: Option<f64>,
    height: Option<f64>,
    bitrate: Option<f64>,
}

fn video_id(url: &Url) -> Option<&str> {
    id(r"streamable\.com/(?:[es]/)?(\w+)", url)
}

#[async_trait]
impl Extractor for Streamable {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let id = video_id(url).ok_or_else(|| ExtractError::missing("video id"))?;
        let api = parse(&format!("https://ajax.streamable.com/videos/{id}"));
        let video: Video = ctx.json(Request::get(api)).await?;
        // 0 and 1: still being uploaded or processed. 3: broken.
        if video.status != Some(2) {
            return Err(ExtractError::Unsupported("video not ready".to_string()));
        }
        let number = |n: Option<f64>| n.filter(|n| *n > 0.0);
        let formats = video
            .files
            .into_values()
            .filter_map(|file| {
                Some(Format {
                    url: with_scheme(file.url.as_deref().filter(|u| !u.is_empty())?).into_owned(),
                    width: number(file.width).map(|n| n as u32),
                    height: number(file.height).map(|n| n as u32),
                    bitrate: number(file.bitrate).map(|n| n as u64),
                    ..Format::default()
                })
            })
            .collect();
        Ok(MediaInfo {
            title: video
                .reddit_title
                .filter(|title| !title.is_empty())
                .or(video.title)
                .unwrap_or_default(),
            thumbnail: video.thumbnail_url.map(|u| with_scheme(&u).into_owned()),
            duration: number(video.duration).and_then(|d| Duration::try_from_secs_f64(d).ok()),
            formats,
            ..MediaInfo::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::extract;

    const PAGE: &str = "https://streamable.com/e/dnd1";
    const API: &str = "https://ajax.streamable.com/videos/dnd1";

    #[tokio::test]
    async fn finds_the_files() {
        let answer = r#"{"status": 2, "title": "Goal", "reddit_title": null, "duration": 61.5,
            "thumbnail_url": "//cdn.example/t.jpg", "files": {
              "mp4": {"url": "//cdn.example/a.mp4?k=1", "width": 1280, "height": 720,
                "bitrate": 2000000, "framerate": 30},
              "mp4-mobile": {"url": "https://cdn.example/m.mp4", "width": null},
              "original": {"url": null}}}"#;
        let info = extract(PAGE, &[(API, 200, answer)]).await.unwrap();
        assert_eq!(info.title, "Goal");
        assert_eq!(info.thumbnail.as_deref(), Some("https://cdn.example/t.jpg"));
        assert_eq!(info.duration, Some(Duration::from_millis(61_500)));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[0].url, "https://cdn.example/a.mp4?k=1");
        assert_eq!(info.formats[0].height, Some(720));
    }

    #[tokio::test]
    async fn missing_and_unfinished_videos() {
        assert_eq!(extract(PAGE, &[]).await, Err(ExtractError::NotFound));
        let busy = extract(PAGE, &[(API, 200, r#"{"status": 1}"#)]).await;
        assert!(matches!(busy, Err(ExtractError::Unsupported(_))));
    }
}
