//! Ported from yt-dlp 2026.12.12, `extractor/facebook.py`.

use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{
    Context, ExtractError, Extractor, Format, MediaInfo, Page, Request, Result, dash, page,
};

pub struct Facebook;

fn video_id(url: &Url) -> Option<&str> {
    const HOST: &str = r"(?:[\w-]+\.)?facebook\.com/";
    static PATTERN: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            r"{HOST}(?:(?:watch(?:/live)?/?|video\.php|video/video\.php|video/embed)\?(?:[^#]*&)?(?:v|video_id)=|reel/|[^/?#]+/videos/(?:[^/?#]+/)?)(\d+)"
        )
    });
    id(PATTERN.as_str(), url)
}

/// Links that lead to a video.
fn short_id(url: &Url) -> Option<&str> {
    id(
        r"(?:fb\.watch|(?:(?:www|m)\.)?facebook\.com/share/[vr])/([\w-]+)",
        url,
    )
}

/// The video in a player for other pages.
fn embedded(url: &Url) -> Option<Url> {
    id(r"(?:[\w-]+\.)?facebook\.com/(plugins/video\.php)\?", url)?;
    let (_, href) = url.query_pairs().find(|(key, _)| key == "href")?;
    Url::parse(&href).ok().filter(|url| video_id(url).is_some())
}

#[async_trait]
impl Extractor for Facebook {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).or(short_id(url)).is_some() || embedded(url).is_some()
    }

    fn login_page(&self, _: &Url) -> Url {
        parse("https://www.facebook.com/")
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let mut address = embedded(url).unwrap_or_else(|| url.clone());
        // Older kinds of addresses lead to a login or an old player, though the video is public.
        if let Some(id) = video_id(&address)
            && !address.path().starts_with("/reel/")
        {
            address = parse(&format!("https://www.facebook.com/watch/?v={id}"));
        }
        let request = Request::get(address.clone())
            // Without these there is only an error page.
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Sec-Fetch-Mode", "navigate");
        let page = match ctx.page(request).await {
            Err(ExtractError::Http(403 | 429)) => return Err(ExtractError::Blocked),
            page => page?,
        };
        if page.url.path().starts_with("/login") {
            return Err(ExtractError::LoginRequired);
        }
        let id = video_id(&address)
            .or(video_id(&page.url))
            .ok_or(ExtractError::NotFound)?;
        let Some(video) = find_video(&page.text, id) else {
            return Err(if page.text.contains(r#""is_age_gated":true"#) {
                ExtractError::AgeRestricted
            } else if page.text.contains("VideoNotFound") {
                ExtractError::NotFound
            } else if page.text.contains(r#"id="login_form""#) {
                ExtractError::LoginRequired
            } else {
                ExtractError::missing("video")
            });
        };
        if video["is_live_streaming"] == true {
            return Err(ExtractError::Live);
        }
        let seconds = video["length_in_second"].as_f64();
        let seconds = seconds.or_else(|| Some(video["playable_duration_in_ms"].as_f64()? / 1000.0));
        let thumbnail = [
            &video["preferred_thumbnail"]["image"]["uri"],
            &video["thumbnailImage"]["uri"],
        ];
        Ok(MediaInfo {
            title: title(&page),
            thumbnail: thumbnail
                .iter()
                .find_map(|url| url.as_str())
                .map(str::to_string),
            duration: seconds.and_then(|s| Duration::try_from_secs_f64(s).ok()),
            formats: formats(&video, &page.url)?,
            ..MediaInfo::default()
        })
    }
}

/// The page also holds other videos, as suggestions.
fn find_video(html: &str, id: &str) -> Option<Value> {
    let start = Regex::new(r"<script[^>]*\sdata-sjs[^>]*>").expect("valid");
    start.find_iter(html).find_map(|tag| {
        let script = html[tag.end()..].split("</script>").next()?;
        if !script.contains("\"videoDelivery") || !script.contains(id) {
            return None;
        }
        find(serde_json::from_str(script).ok()?, id)
    })
}

fn find(value: Value, id: &str) -> Option<Value> {
    let is_it = |key: &str| value[key] == id;
    if (is_it("id") || is_it("videoId"))
        && (value["videoDeliveryLegacyFields"].is_object()
            || value["videoDeliveryResponseFragment"].is_object())
    {
        return Some(value);
    }
    match value {
        Value::Array(items) => items.into_iter().find_map(|item| find(item, id)),
        Value::Object(fields) => fields.into_iter().find_map(|(_, field)| find(field, id)),
        _ => None,
    }
}

/// The text of the post. The page's own title begins with the number of views.
fn title(page: &Page) -> String {
    let text = page::meta(&page.text, "og:description")
        .or_else(|| page::meta(&page.text, "og:title"))
        .or_else(|| page::title(&page.text))
        .unwrap_or_default();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn formats(video: &Value, page: &Url) -> Result<Vec<Format>> {
    let old = &video["videoDeliveryLegacyFields"];
    let new = &video["videoDeliveryResponseFragment"]["videoDeliveryResponseResult"];
    let list = |list: &'static str| new[list].as_array().into_iter().flatten();

    // Complete files, the better one first.
    let good = |file: &&Value| file["metadata"]["quality"] == "HD";
    let (hd, sd): (Vec<&Value>, Vec<&Value>) = list("progressive_urls").partition(good);
    let files = [&old["browser_native_hd_url"], &old["browser_native_sd_url"]];
    let files = files
        .into_iter()
        .chain(
            hd.into_iter()
                .chain(sd)
                .map(|file| &file["progressive_url"]),
        )
        .filter_map(|url| url.as_str())
        .take(1);
    let mut formats: Vec<Format> = files
        .map(|url| Format {
            url: url.to_string(),
            ..Format::default()
        })
        .collect();

    let mut error = ExtractError::missing("video file");
    let manifests = std::iter::once(&old["dash_manifest_xml_string"])
        .chain(list("dash_manifests").map(|manifest| &manifest["manifest_xml"]));
    for manifest in manifests.filter_map(|manifest| manifest.as_str()) {
        match dash::formats(manifest, page) {
            Ok(found) => {
                formats.extend(found);
                break;
            }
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
    use crate::Codec;
    use crate::testing::{extract, extract_logged};
    use serde_json::json;

    const PAGE: &str = "https://www.facebook.com/cnn/videos/vb.3/12/";
    const WATCH: &str = "https://www.facebook.com/watch/?v=12";

    const MANIFEST: &str = r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011"
        type="static"><Period><AdaptationSet><Representation codecs="vp09.00.40.08"
        mimeType="video/mp4" width="1080" height="1920" bandwidth="9">
        <BaseURL>https://v.example/video.mp4?a=1&amp;b=2</BaseURL>
        <SegmentBase indexRange="799-938"><Initialization range="0-798"/></SegmentBase>
        </Representation></AdaptationSet><AdaptationSet><Representation codecs="mp4a.40.5"
        mimeType="audio/mp4" bandwidth="3"><BaseURL>https://v.example/audio.mp4</BaseURL>
        </Representation></AdaptationSet></Period></MPD>"#;

    /// A page with a suggestion before the video itself.
    fn html(video: Value) -> String {
        let other = json!({"id": "99", "videoDeliveryLegacyFields": {
            "browser_native_sd_url": "https://v.example/other.mp4"}});
        let data =
            json!({"require": [["x", null, [{"__bbox": {"edges": [other, {"media": video}]}}]]]});
        format!(
            r#"<meta property="og:title" content="7 views | Hi"><meta property="og:description"
              content="Hi &amp; bye"><script type="application/json" data-sjs>{{"a": 12}}</script>
              <script type="application/json" data-content-len="1" data-sjs>{data}</script>"#
        )
    }

    #[tokio::test]
    async fn finds_the_right_video() {
        let page = html(json!({
            "id": "12", "is_live_streaming": false, "playable_duration_in_ms": 1500,
            "preferred_thumbnail": {"image": {"uri": "https://i.example/1.jpg"}},
            "videoDeliveryLegacyFields": {
                "browser_native_hd_url": "https://v.example/hd.mp4",
                "browser_native_sd_url": "https://v.example/sd.mp4",
                "dash_manifest_xml_string": MANIFEST},
        }));
        let info = extract(PAGE, &[(WATCH, 200, &page)]).await.unwrap();
        assert_eq!(info.title, "Hi & bye");
        assert_eq!(info.duration, Some(Duration::from_millis(1500)));
        assert_eq!(info.thumbnail.as_deref(), Some("https://i.example/1.jpg"));
        let urls: Vec<_> = info.formats.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://v.example/hd.mp4",
                "https://v.example/video.mp4?a=1&b=2",
                "https://v.example/audio.mp4"
            ]
        );
        assert_eq!(info.formats[1].audio, Codec::None);
        assert_eq!(info.formats[2].video, Codec::None);
    }

    #[tokio::test]
    async fn newer_fields_and_players() {
        let page = html(json!({
            "videoId": "12", "length_in_second": 2.5,
            "videoDeliveryResponseFragment": {"videoDeliveryResponseResult": {
                "progressive_urls": [
                    {"progressive_url": "https://v.example/sd.mp4", "metadata": {"quality": "SD"}},
                    {"progressive_url": null, "metadata": {"quality": "HD"}},
                    {"progressive_url": "https://v.example/hd.mp4", "metadata": {"quality": "HD"}}],
                "dash_manifests": [{"manifest_xml": "broken"}]}},
        }));
        let player = "https://www.facebook.com/plugins/video.php?href=https%3A%2F%2Fm.facebook.com%2Fcnn%2Fvideos%2F12%2F";
        let (info, requests) = extract_logged(player, &[(WATCH, 200, &page)]).await;
        let info = info.unwrap();
        assert_eq!(requests[0].as_str(), WATCH);
        assert_eq!(info.formats.len(), 1);
        assert_eq!(info.formats[0].url, "https://v.example/hd.mp4");
    }

    #[tokio::test]
    async fn refusals() {
        let live =
            html(json!({"id": "12", "is_live_streaming": true, "videoDeliveryLegacyFields": {}}));
        for (status, page, error) in [
            (200, live.as_str(), ExtractError::Live),
            (200, r#"{"is_age_gated":true}"#, ExtractError::AgeRestricted),
            (
                200,
                r#"VideoNotFoundRoot <form id="login_form">"#,
                ExtractError::NotFound,
            ),
            (
                200,
                r#"<form id="login_form">"#,
                ExtractError::LoginRequired,
            ),
            (200, "", ExtractError::missing("video")),
            (429, "", ExtractError::Blocked),
        ] {
            let result = extract(PAGE, &[(WATCH, status, page)]).await;
            assert_eq!(result, Err(error), "{page}");
        }
        let short = "https://fb.watch/abc/";
        assert_eq!(
            extract(short, &[(short, 200, "")]).await,
            Err(ExtractError::NotFound)
        );
    }
}
