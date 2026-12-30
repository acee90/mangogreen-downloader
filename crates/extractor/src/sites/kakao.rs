//! Ported from yt-dlp 2026.12.12, `extractor/kakao.py`.

use async_trait::async_trait;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{Context, ExtractError, Extractor, Format, MediaInfo, Request, Result};

pub struct KakaoTv;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    clip_link: ClipLink,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClipLink {
    display_title: Option<String>,
    clip: Clip,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Clip {
    title: Option<String>,
    thumbnail_url: Option<String>,
    duration: Option<u64>,
    video_output_list: Option<Vec<Output>>,
}

#[derive(Deserialize)]
struct Output {
    profile: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    kbps: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ready {
    code: Option<String>,
    video_location: Option<Location>,
}

#[derive(Deserialize)]
struct Location {
    url: Option<String>,
}

fn clip_id(url: &Url) -> Option<&str> {
    id(
        r"(?:play-)?tv\.kakao\.com/(?:channel/\d+|embed/player)/cliplink/(\d+|[^?#&/]+@my)",
        url,
    )
}

#[async_trait]
impl Extractor for KakaoTv {
    fn matches(&self, url: &Url) -> bool {
        clip_id(url).is_some()
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let id = clip_id(url).ok_or_else(|| ExtractError::missing("clip id"))?;
        let api = parse(&format!(
            "http://tv.kakao.com/api/v1/ft/playmeta/cliplink/{id}/"
        ));
        let meta: Meta = ctx.json(Request::get(api)).await?;
        let clip = meta.clip_link.clip;

        let mut formats = Vec::new();
        for output in clip.video_output_list.unwrap_or_default() {
            let Some(profile) = output.profile.filter(|p| !p.is_empty() && p != "AUDIO") else {
                continue;
            };
            let Some(address) = media_url(ctx, id, url, &profile).await? else {
                continue;
            };
            formats.push(Format {
                url: address,
                width: output.width,
                height: output.height,
                bitrate: output.kbps.map(|k| k * 1000),
                ..Format::default()
            });
        }
        Ok(MediaInfo {
            title: clip
                .title
                .filter(|title| !title.is_empty())
                .or(meta.clip_link.display_title)
                .unwrap_or_default(),
            thumbnail: clip.thumbnail_url,
            duration: clip.duration.map(Duration::from_secs),
            formats,
        })
    }
}

async fn media_url(
    ctx: &Context<'_>,
    id: &str,
    page: &Url,
    profile: &str,
) -> Result<Option<String>> {
    let api = parse(&format!(
        "https://tv.kakao.com/katz/v1/ft/cliplink/{id}/readyNplay"
    ));
    let request = Request::get(api).query(&[
        ("player", "monet_html5"),
        ("referer", page.as_str()),
        ("uuid", ""),
        ("service", "kakao_tv"),
        ("section", ""),
        ("dteType", "PC"),
        ("profile", profile),
        ("fields", "-*,code,message,url"),
    ]);
    let response = ctx.send(request).await?;
    let ready = serde_json::from_slice::<Ready>(&response.body);
    match response.status {
        200..=299 => {
            let ready = ready.map_err(|e| ExtractError::SiteChanged(format!("JSON: {e}")))?;
            Ok(ready.video_location.and_then(|location| location.url))
        }
        403 if ready.is_ok_and(|r| r.code.as_deref() == Some("GeoBlocked")) => {
            Err(ExtractError::GeoRestricted)
        }
        status => Err(ExtractError::from_status(status)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://tv.kakao.com/channel/1/cliplink/300103180";
    const META: &str = "http://tv.kakao.com/api/v1/ft/playmeta/cliplink/300103180/";
    const READY: &str = "https://tv.kakao.com/katz/v1/ft/cliplink/300103180/readyNplay?";
    const CLIP: &str = r#"{"clipLink": {"displayTitle": "표시 제목", "clip": {"title": "Destiny",
        "duration": 184, "thumbnailUrl": "http://t.example/thumb.png", "videoOutputList": [
          {"profile": "HIGH", "width": 1280, "height": 720, "kbps": 2000},
          {"profile": "AUDIO", "kbps": 128}]}}}"#;

    #[tokio::test]
    async fn asks_for_each_profile() {
        let ready = r#"{"videoLocation": {"url": "https://cdn.example/high.mp4"}}"#;
        let answers = [(META, 200, CLIP), (READY, 200, ready)];
        let (info, requests) = extract_logged(PAGE, &answers).await;
        let info = info.unwrap();
        assert_eq!(info.title, "Destiny");
        assert_eq!(info.duration, Some(Duration::from_secs(184)));
        assert_eq!(info.formats.len(), 1);
        assert_eq!(info.formats[0].url, "https://cdn.example/high.mp4");
        assert_eq!(info.formats[0].bitrate, Some(2_000_000));
        assert_eq!(requests.len(), 2);
        assert!(requests[1].as_str().contains("profile=HIGH"));
    }

    #[tokio::test]
    async fn blocked_and_deleted_clips() {
        assert_eq!(extract(PAGE, &[]).await, Err(ExtractError::NotFound));
        let blocked = [(META, 200, CLIP), (READY, 403, r#"{"code": "GeoBlocked"}"#)];
        let result = extract(PAGE, &blocked).await;
        assert_eq!(result, Err(ExtractError::GeoRestricted));
        let refused = [(META, 200, CLIP), (READY, 403, "{}")];
        let result = extract(PAGE, &refused).await;
        assert_eq!(result, Err(ExtractError::Http(403)));
    }
}
