//! Ported from yt-dlp 2026.12.12, `extractor/vimeo.py`.
//!
//! Vimeo's own pages and interfaces want a login by now, so this asks the player that other
//! pages embed.

use async_trait::async_trait;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::http::referer;
use crate::{Context, ExtractError, Extractor, Format, MediaInfo, Request, Result, page};

pub struct Vimeo;

#[derive(Deserialize)]
struct Config {
    /// 4 asks for a password.
    view: Option<i64>,
    video: Option<Video>,
    #[serde(default)]
    request: Files,
}

#[derive(Deserialize)]
struct Video {
    title: Option<String>,
    duration: Option<f64>,
    live_event: Option<LiveEvent>,
    thumbnail_url: Option<String>,
    /// By width, and one called `base`.
    thumbs: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct LiveEvent {
    status: Option<String>,
}

#[derive(Default, Deserialize)]
struct Files {
    files: Option<Streams>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Streams {
    progressive: Vec<File>,
    hls: Option<Cdns>,
}

#[derive(Deserialize)]
struct File {
    url: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(Deserialize)]
struct Cdns {
    default_cdn: Option<String>,
    #[serde(default)]
    cdns: BTreeMap<String, Cdn>,
}

#[derive(Deserialize)]
struct Cdn {
    url: Option<String>,
}

impl Cdns {
    fn urls(&self) -> impl Iterator<Item = Url> {
        let is_other = |name: &String| Some(name) != self.default_cdn.as_ref();
        let mut cdns: Vec<_> = self.cdns.iter().collect();
        cdns.sort_by_key(|(name, _)| is_other(name));
        cdns.into_iter()
            .filter_map(|(_, cdn)| Url::parse(cdn.url.as_ref()?).ok())
    }
}

fn video_id(url: &Url) -> Option<&str> {
    id(
        r"(?:(?:www\.)?vimeo\.com/(?:channels/[^/]+/|groups/[^/]+/videos/|(?:album|showcase)/\d+/video/|videos?/)?|player\.vimeo\.com/video/)(\d+)(?:[/?#]|$)",
        url,
    )
}

/// The key of a video that only people with the link may see.
fn unlisted_hash(url: &Url, id: &str) -> Option<String> {
    let in_query = url.query_pairs().find(|(key, _)| key == "h");
    let in_path = || {
        let pattern = format!(r"/{id}/([\da-f]{{10}})(?:/|$)");
        page::search(&pattern, url.path()).map(str::to_string)
    };
    in_query.map(|(_, hash)| hash.into_owned()).or_else(in_path)
}

#[async_trait]
impl Extractor for Vimeo {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let id = video_id(url).ok_or_else(|| ExtractError::missing("video id"))?;
        let mut player = parse(&format!("https://player.vimeo.com/video/{id}"));
        if let Some(hash) = unlisted_hash(url, id) {
            player.query_pairs_mut().append_pair("h", &hash);
        }
        // Some videos only play on certain websites.
        let referer = referer(ctx.referer().unwrap_or(url), &player);
        let response = ctx
            .send(Request::get(player).header("Referer", &referer))
            .await?;
        let html = String::from_utf8_lossy(&response.body);
        match response.status {
            200 => {}
            403 if html.contains("privacy settings") => return Err(ExtractError::LoginRequired),
            403 | 429 => return Err(ExtractError::Blocked),
            status => return Err(ExtractError::from_status(status)),
        }
        let config: Config = page::json_after(r"\b(?:playerC|c)onfig\s*=", &html)
            .ok_or_else(|| ExtractError::missing("player settings"))?;
        if config.view == Some(4) {
            return Err(ExtractError::LoginRequired);
        }
        let video = config.video.ok_or_else(|| ExtractError::missing("video"))?;
        // The player says nothing more about videos that it may not show here.
        let files = config.request.files.ok_or(ExtractError::LoginRequired)?;
        let live = video.live_event.and_then(|event| event.status);
        if matches!(live.as_deref(), Some("pending" | "active" | "started")) {
            return Err(ExtractError::Live);
        }
        let thumbs = video.thumbs.unwrap_or_default().into_iter();
        let largest = thumbs.max_by_key(|(width, _)| width.parse::<u32>().unwrap_or(0));
        Ok(MediaInfo {
            title: video.title.unwrap_or_default(),
            thumbnail: largest.map(|(_, url)| url).or(video.thumbnail_url),
            duration: video
                .duration
                .and_then(|d| Duration::try_from_secs_f64(d).ok()),
            formats: formats(ctx, files).await?,
            ..MediaInfo::default()
        })
    }
}

async fn formats(ctx: &Context<'_>, files: Streams) -> Result<Vec<Format>> {
    let whole = files.progressive.into_iter().filter_map(|file| {
        Some(Format {
            url: file.url?,
            width: file.width,
            height: file.height,
            ..Format::default()
        })
    });
    let mut formats: Vec<Format> = whole.collect();
    // Every network offers the same, so the first that answers is enough.
    let mut error = ExtractError::missing("stream");
    for url in files.hls.iter().flat_map(Cdns::urls) {
        match ctx.hls_formats(Request::get(url)).await {
            Ok(found) if !found.is_empty() => {
                formats.extend(found);
                return Ok(formats);
            }
            Ok(_) => {}
            Err(e) => error = e,
        }
    }
    if formats.is_empty() {
        return Err(error);
    }
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://vimeo.com/76979871/0123456789?share=copy";
    const PLAYER: &str = "https://player.vimeo.com/video/76979871?h=0123456789";

    fn html(video: &str) -> String {
        format!(
            r#"<script>window.playerConfig = {{"view": 1, "video": {video}, "request": {{"files": {{
              "hls": {{"default_cdn": "fast", "cdns": {{
                "akfire": {{"url": "https://ak.example/a.m3u8", "avc_url": "x"}},
                "fast": {{"url": "https://fast.example/a.m3u8"}}}}}}}}}}}}</script>"#
        )
    }

    #[tokio::test]
    async fn finds_the_streams() {
        let page = html(
            r#"{"id": 76979871, "title": "New Player", "duration": 62, "live_event": null,
              "thumbs": {"640": "https://i.example/640", "1280": "https://i.example/1280"}}"#,
        );
        let master = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"hi\",DEFAULT=YES,URI=\"s.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\",\
            AUDIO=\"hi\"\n1080.m3u8\n";
        let answers = [
            (PLAYER, 200, page.as_str()),
            ("https://fast.example/a.m3u8", 200, master),
        ];
        let (info, requests) = extract_logged(PAGE, &answers).await;
        let info = info.unwrap();
        assert_eq!(info.title, "New Player");
        assert_eq!(info.thumbnail.as_deref(), Some("https://i.example/1280"));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[1].height, Some(1080));
        assert_eq!(requests.len(), 2);

        let other = [answers[0], ("https://ak.example/a.m3u8", 200, master)];
        assert_eq!(extract(PAGE, &other).await.unwrap().formats.len(), 2);
        assert_eq!(
            extract(PAGE, &answers[..1]).await,
            Err(ExtractError::NotFound)
        );
    }

    #[test]
    fn unlisted_videos() {
        let hash = |address: &str| {
            let url = parse(address);
            unlisted_hash(&url, video_id(&url).unwrap())
        };
        let key = Some("0123456789".to_string());
        assert_eq!(hash(PAGE), key);
        assert_eq!(hash(PLAYER), key);
        assert_eq!(hash("https://vimeo.com/channels/304506/1084537123"), None);
    }

    #[tokio::test]
    async fn refusals() {
        let privacy = "Because of its privacy settings, this video cannot be played here.";
        let live = html(r#"{"title": "x", "live_event": {"status": "started"}}"#);
        for (status, body, error) in [
            (403, privacy, ExtractError::LoginRequired),
            (
                403,
                "<title>Just a moment...</title>",
                ExtractError::Blocked,
            ),
            (404, "", ExtractError::NotFound),
            (
                200,
                "window.playerConfig = {\"view\": 4}",
                ExtractError::LoginRequired,
            ),
            (
                200,
                r#"window.playerConfig = {"view": 2, "video": {"id": 1}, "request": {}}"#,
                ExtractError::LoginRequired,
            ),
            (200, live.as_str(), ExtractError::Live),
        ] {
            let result = extract(PAGE, &[(PLAYER, status, body)]).await;
            assert_eq!(result, Err(error), "{body}");
        }
    }
}
