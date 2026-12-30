//! Ported from yt-dlp 2026.12.12, `extractor/chzzk.py`.

use async_trait::async_trait;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{Context, ExtractError, Extractor, MediaInfo, Request, Result};

pub struct Chzzk;

#[derive(Deserialize)]
struct Answer {
    content: Option<Video>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Video {
    video_title: Option<String>,
    thumbnail_image_url: Option<String>,
    duration: Option<u64>,
    #[serde(default)]
    adult: bool,
    vod_status: Option<String>,
    video_id: Option<String>,
    in_key: Option<String>,
    /// JSON inside the JSON.
    live_rewind_playback_json: Option<String>,
}

#[derive(Deserialize)]
struct Playback {
    #[serde(default)]
    media: Vec<Media>,
}

#[derive(Deserialize)]
struct Media {
    path: Option<String>,
}

fn video_id(url: &Url) -> Option<&str> {
    id(r"chzzk\.naver\.com/video/(\d+)", url)
}

fn is_live(url: &Url) -> bool {
    id(r"chzzk\.naver\.com/live/([\da-f]+)", url).is_some()
}

#[async_trait]
impl Extractor for Chzzk {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some() || is_live(url)
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let Some(id) = video_id(url) else {
            return Err(ExtractError::Live);
        };
        let api = parse(&format!(
            "https://api.chzzk.naver.com/service/v3/videos/{id}"
        ));
        let answer: Answer = ctx.json(Request::get(api)).await?;
        let video = answer.content.ok_or(ExtractError::NotFound)?;
        let hidden = |what: &str| {
            if video.adult {
                ExtractError::LoginRequired
            } else {
                ExtractError::missing(what)
            }
        };

        let formats = if video.vod_status.as_deref() == Some("ABR_HLS") {
            let media_id = video.video_id.as_deref().ok_or_else(|| hidden("videoId"))?;
            let key = video.in_key.as_deref().ok_or_else(|| hidden("inKey"))?;
            let mut api = parse("https://apis.naver.com/neonplayer/vodplay/v1/playback/");
            api.path_segments_mut()
                .expect("the address has a path")
                .pop_if_empty()
                .push(media_id);
            let request = Request::get(api)
                .query(&[
                    ("key", key),
                    ("env", "real"),
                    ("lc", "en_US"),
                    ("cpl", "en_US"),
                ])
                // The same address also answers with JSON.
                .header("Accept", "application/dash+xml,application/xml;q=0.9");
            ctx.dash_formats(request).await?
        } else {
            let playback = video
                .live_rewind_playback_json
                .as_deref()
                .and_then(|json| serde_json::from_str::<Playback>(json).ok());
            let path = playback
                .and_then(|playback| playback.media.into_iter().next()?.path)
                .and_then(|path| Url::parse(&path).ok())
                .ok_or_else(|| hidden("liveRewindPlaybackJson"))?;
            ctx.hls_formats(Request::get(path)).await?
        };
        Ok(MediaInfo {
            title: video.video_title.unwrap_or_default(),
            thumbnail: video.thumbnail_image_url,
            duration: video.duration.map(Duration::from_secs),
            formats,
            ..MediaInfo::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://chzzk.naver.com/video/1980";
    const API: &str = "https://api.chzzk.naver.com/service/v3/videos/1980";

    #[tokio::test]
    async fn an_uploaded_video_is_a_dash_manifest() {
        let video = r#"{"code": 200, "content": {"videoTitle": "첫 방송", "duration": 95,
            "adult": false, "vodStatus": "ABR_HLS", "videoId": "AB12", "inKey": "V1&2",
            "thumbnailImageUrl": "https://t.example/1.jpg", "liveRewindPlaybackJson": null}}"#;
        let manifest = r#"<?xml version="1.0"?>
            <MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:nvod="urn:naver:vod:2020"><Period>
              <AdaptationSet mimeType="video/mp4"><Representation id="1" bandwidth="100"
                width="1280" height="720" codecs="avc1.64001f,mp4a.40.2">
                <nvod:Label kind="resolution">720</nvod:Label>
                <BaseURL>https://cdn.example/720.mp4?t=1&amp;u=2</BaseURL>
              </Representation></AdaptationSet></Period></MPD>"#;
        let playback = "https://apis.naver.com/neonplayer/vodplay/v1/playback/AB12?";
        let answers = [(API, 200, video), (playback, 200, manifest)];
        let (info, requests) = extract_logged(PAGE, &answers).await;
        let info = info.unwrap();
        assert_eq!(info.title, "첫 방송");
        assert_eq!(info.duration, Some(Duration::from_secs(95)));
        assert_eq!(info.formats.len(), 1);
        assert_eq!(info.formats[0].url, "https://cdn.example/720.mp4?t=1&u=2");
        assert_eq!(info.formats[0].height, Some(720));
        assert!(requests[1].query().unwrap().starts_with("key=V1%262&env="));
    }

    #[tokio::test]
    async fn a_recent_broadcast_is_an_hls_playlist() {
        let video = r#"{"content": {"videoTitle": "다시보기", "vodStatus": "NONE",
            "liveRewindPlaybackJson": "{\"media\": [{\"path\": \"https://cdn.example/m.m3u8\"}]}"}}"#;
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=1920x1080\n1080.m3u8\n";
        let answers = [
            (API, 200, video),
            ("https://cdn.example/m.m3u8", 200, master),
        ];
        let info = extract(PAGE, &answers).await.unwrap();
        assert_eq!(info.formats[0].url, "https://cdn.example/1080.m3u8");
    }

    #[tokio::test]
    async fn videos_that_cannot_be_had() {
        assert_eq!(extract(PAGE, &[]).await, Err(ExtractError::NotFound));
        let empty = [(API, 200, r#"{"content": null}"#)];
        assert_eq!(extract(PAGE, &empty).await, Err(ExtractError::NotFound));
        let adult = r#"{"content": {"adult": true, "vodStatus": "ABR_HLS", "videoId": null}}"#;
        let result = extract(PAGE, &[(API, 200, adult)]).await;
        assert_eq!(result, Err(ExtractError::LoginRequired));
        let live = "https://chzzk.naver.com/live/c68b8ef525fb3d2fa146344d84991753";
        assert_eq!(extract(live, &[]).await, Err(ExtractError::Live));
    }
}
