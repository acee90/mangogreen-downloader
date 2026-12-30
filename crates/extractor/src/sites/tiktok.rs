//! Ported from yt-dlp 2026.12.12, `extractor/tiktok.py`.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::page::{self, with_scheme};
use crate::{Codec, Context, ExtractError, Extractor, Format, MediaInfo, Request, Result};

pub struct TikTok;

#[derive(Deserialize)]
struct Item {
    desc: Option<String>,
    /// An object, or on some pages only the name.
    author: Option<Value>,
    video: Option<Video>,
    /// Set for a series of pictures with music.
    #[serde(rename = "imagePost")]
    pictures: Option<Value>,
    #[serde(rename = "isContentClassified")]
    is_for_adults: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Video {
    width: Option<u32>,
    height: Option<u32>,
    duration: Option<u64>,
    cover: Option<String>,
    play_addr: Option<Value>,
    codec_type: Option<String>,
    bitrate_info: Option<Vec<Version>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Version {
    bitrate: Option<u64>,
    codec_type: Option<String>,
    play_addr: Option<Address>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Address {
    width: Option<u32>,
    height: Option<u32>,
    url_list: Option<Vec<String>>,
}

fn video_id(url: &Url) -> Option<&str> {
    id(
        r"(?:(?:www|m)\.)?tiktokv?\.com/(?:embed(?:/v\d)?|player/v\d|(?:share|@[\w.-]*)/video)/(\d+)",
        url,
    )
}

/// Links that lead to a video.
fn short_id(url: &Url) -> Option<&str> {
    id(r"(?:v[mt]\.tiktok\.com|(?:www\.)?tiktok\.com/t)/(\w+)", url)
}

#[async_trait]
impl Extractor for TikTok {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).or(short_id(url)).is_some()
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let target;
        let id = match video_id(url) {
            Some(id) => id,
            None => {
                target = ctx.page(Request::get(url.clone()).anonymous()).await?.url;
                if target.path().contains("/photo/") {
                    return Err(pictures());
                }
                // Dead links lead to the home page.
                video_id(&target).ok_or(ExtractError::NotFound)?
            }
        };
        let page = parse(&format!("https://www.tiktok.com/@/video/{id}"));
        // The media server wants the cookies that come with this page, and not the browser's.
        let response = ctx.send(Request::get(page).anonymous()).await?;
        match response.status {
            200 => {}
            403 | 429 => return Err(ExtractError::Blocked),
            status => return Err(ExtractError::from_status(status)),
        }
        if response.url.path() == "/login" {
            return Err(ExtractError::LoginRequired);
        }
        let html = String::from_utf8_lossy(&response.body);
        let data: Value = page::json_after(
            r#"<script[^>]+\bid="__UNIVERSAL_DATA_FOR_REHYDRATION__"[^>]*>"#,
            &html,
        )
        .ok_or_else(|| {
            // A page that first wants the browser to calculate something.
            if html.contains("Please wait...") {
                ExtractError::Blocked
            } else {
                ExtractError::missing("page data")
            }
        })?;
        let detail = &data["__DEFAULT_SCOPE__"]["webapp.video-detail"];
        let message = detail["statusMsg"].as_str().unwrap_or("");
        match detail["statusCode"].as_i64() {
            None | Some(0) => {}
            Some(10216 | 10222) => return Err(ExtractError::LoginRequired),
            Some(10204) if message == "status_self_see" => {
                return Err(ExtractError::LoginRequired);
            }
            Some(10204) if !message.contains("exist") => return Err(ExtractError::GeoRestricted),
            Some(_) => return Err(ExtractError::NotFound),
        }
        let item = &detail["itemInfo"]["itemStruct"];
        if item.is_null() {
            return Err(ExtractError::missing("video details"));
        }
        let item =
            Item::deserialize(item).map_err(|e| ExtractError::SiteChanged(format!("JSON: {e}")))?;
        if item.pictures.is_some() {
            return Err(pictures());
        }
        let Some(video) = item.video else {
            return Err(if item.is_for_adults == Some(true) {
                ExtractError::AgeRestricted
            } else {
                ExtractError::missing("video")
            });
        };
        Ok(MediaInfo {
            title: title(item.desc, item.author, id),
            thumbnail: video.cover.clone().filter(|url| !url.is_empty()),
            duration: video.duration.map(Duration::from_secs),
            formats: formats(video, &response.cookies)?,
            ..MediaInfo::default()
        })
    }
}

/// Many videos have no text.
fn title(text: Option<String>, author: Option<Value>, id: &str) -> String {
    let author = author.unwrap_or_default();
    let name = author["uniqueId"].as_str().or(author.as_str());
    text.filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| format!("{} {id}", name.unwrap_or("TikTok")))
}

fn pictures() -> ExtractError {
    ExtractError::Unsupported("TikTok pictures".to_string())
}

fn formats(video: Video, cookies: &[String]) -> Result<Vec<Format>> {
    let versions = video.bitrate_info.into_iter().flatten();
    let versions = versions.filter_map(|version| {
        let file = version.play_addr?;
        let url = file.url_list?.into_iter().find_map(|url| usable(&url))?;
        Some(Format {
            width: file.width,
            height: file.height,
            bitrate: version.bitrate,
            video: codec(version.codec_type.as_deref())?,
            ..format(url, cookies)
        })
    });
    let mut formats: Vec<Format> = versions.collect();
    // The main file is one of the versions, unless those are missing or silent. It is given as
    // one address or a list.
    let main = video.play_addr.unwrap_or_default();
    let main = main.as_str().or_else(|| main[0]["src"].as_str());
    if formats.iter().all(|format| format.audio == Codec::None)
        && let Some(url) = main.and_then(usable)
        && let Some(video_codec) = codec(video.codec_type.as_deref())
    {
        formats.push(Format {
            width: video.width,
            height: video.height,
            video: video_codec,
            ..format(url, cookies)
        });
    }
    if formats.is_empty() {
        return Err(ExtractError::missing("video file"));
    }
    Ok(formats)
}

/// The website's own host answers these requests with errors.
fn usable(url: &str) -> Option<Url> {
    let url = Url::parse(&with_scheme(url)).ok()?;
    (url.host_str() != Some("www.tiktok.com")).then_some(url)
}

/// `None` for TikTok's own codec, which nothing else plays.
fn codec(name: Option<&str>) -> Option<Codec> {
    let name = name.unwrap_or("");
    if name.starts_with("bytevc2") || name.starts_with("h266") {
        None
    } else if name.starts_with("h265") || name.starts_with("bytevc1") {
        Some(Codec::Known("hvc1".to_string()))
    } else if name.starts_with("h264") {
        Some(Codec::Known("avc1".to_string()))
    } else {
        Some(Codec::Unknown)
    }
}

fn format(url: Url, cookies: &[String]) -> Format {
    let mut headers = vec![("Referer".to_string(), "https://www.tiktok.com/".to_string())];
    let host = url.host_str().unwrap_or("");
    if host.ends_with(".tiktok.com") && !cookies.is_empty() {
        headers.push(("Cookie".to_string(), cookies.join("; ")));
    }
    let is_silent = url.path().ends_with("/media-video-hvc1/");
    Format {
        audio: if is_silent {
            Codec::None
        } else {
            Codec::Unknown
        },
        url: url.into(),
        headers,
        ..Format::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://www.tiktok.com/@a.b/video/7047596209028074758?lang=ko";

    fn html(detail: &str) -> String {
        format!(
            r#"<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">
              {{"__DEFAULT_SCOPE__": {{"webapp.video-detail": {detail}}}}}</script>"#
        )
    }

    fn item(item: &str) -> String {
        html(&format!(
            r#"{{"statusCode": 0, "itemInfo": {{"itemStruct": {item}}}}}"#
        ))
    }

    #[tokio::test]
    async fn finds_the_versions() {
        let page = item(
            r#"{"desc": "Hi", "video": {"width": 576, "height": 1024, "duration": 21,
              "cover": "https://i.example/c", "playAddr": "https://v16.tiktok.com/main/", "bitrateInfo": [
              {"Bitrate": 9, "CodecType": "h264", "PlayAddr": {"Width": 576, "Height": 1024,
                "UrlList": ["https://www.tiktok.com/play/", "//v16.tiktok.com/a/"]}},
              {"Bitrate": 5, "CodecType": "h265_hvc1", "PlayAddr": {"Width": 1080, "Height": 1920,
                "UrlList": ["https://v16.cdn.example/b/media-video-hvc1/"]}},
              {"Bitrate": 4, "CodecType": "bytevc2", "PlayAddr": {"UrlList": ["https://v16.tiktok.com/c/"]}}]}}"#,
        );
        let answers = [(
            "https://www.tiktok.com/@/video/7047596209028074758",
            200,
            page.as_str(),
        )];
        let (info, requests) = extract_logged(PAGE, &answers).await;
        let info = info.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(info.title, "Hi");
        assert_eq!(info.duration, Some(Duration::from_secs(21)));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[0].url, "https://v16.tiktok.com/a/");
        assert_eq!(info.formats[0].height, Some(1024));
        assert_eq!(info.formats[1].audio, Codec::None);
    }

    #[test]
    fn titles() {
        let title = |text: &str, author: &str| {
            let author = serde_json::from_str(author).unwrap();
            title(Some(text.to_string()), Some(author), "7")
        };
        assert_eq!(title("Hi", "null"), "Hi");
        assert_eq!(title("", r#"{"uniqueId": "ann"}"#), "ann 7");
        assert_eq!(title(" ", r#""ann""#), "ann 7");
        assert_eq!(title("", "null"), "TikTok 7");
    }

    #[test]
    fn cookies_stay_on_tiktok() {
        let cookies = ["a=1".to_string(), "b=2".to_string()];
        let cookie = |url| {
            let format = format(parse(url), &cookies);
            let mut headers = format.headers.into_iter();
            headers.find(|(name, _)| name == "Cookie").map(|(_, v)| v)
        };
        let both = Some("a=1; b=2".to_string());
        assert_eq!(cookie("https://v16.us.tiktok.com/a/"), both);
        assert_eq!(cookie("https://v16.tiktokcdn.com/a/"), None);
        assert_eq!(cookie("https://nottiktok.com/a/"), None);
    }

    #[tokio::test]
    async fn silent_versions() {
        for address in [
            r#""https://v16.tiktok.com/main/""#,
            r#"[{"src": "https://v16.tiktok.com/main/"}]"#,
        ] {
            let page = item(&format!(
                r#"{{"video": {{"playAddr": {address}, "bitrateInfo": [{{"PlayAddr": {{
                  "UrlList": ["https://v16.tiktok.com/media-video-hvc1/"]}}}}]}}}}"#
            ));
            let info = extract(PAGE, &[("https://www.tiktok.com/@/", 200, &page)]).await;
            assert_eq!(info.unwrap().formats[1].url, "https://v16.tiktok.com/main/");
        }
    }

    #[tokio::test]
    async fn refusals() {
        let status = |code: i32, message: &str| {
            html(&format!(
                r#"{{"statusCode": {code}, "statusMsg": "{message}"}}"#
            ))
        };
        for (page, error) in [
            (status(10204, "item doesn't exist"), ExtractError::NotFound),
            (
                status(10204, "status_self_see"),
                ExtractError::LoginRequired,
            ),
            (status(10204, "blocked"), ExtractError::GeoRestricted),
            (status(10216, ""), ExtractError::LoginRequired),
            (
                item(r#"{"isContentClassified": true}"#),
                ExtractError::AgeRestricted,
            ),
            (
                item(r#"{"video": {"playAddr": ""}, "imagePost": {}}"#),
                pictures(),
            ),
            (
                item(r#"{"video": {"playAddr": ""}}"#),
                ExtractError::missing("video file"),
            ),
            ("<p>Please wait...</p>".to_string(), ExtractError::Blocked),
            (html("[]"), ExtractError::missing("video details")),
            (
                html("{\"itemInfo\": []}"),
                ExtractError::missing("video details"),
            ),
            (String::new(), ExtractError::missing("page data")),
        ] {
            let result = extract(PAGE, &[("https://www.tiktok.com/@/", 200, &page)]).await;
            assert_eq!(result, Err(error), "{page}");
        }
        let dead = extract(
            "https://vm.tiktok.com/x/",
            &[("https://vm.tiktok.com/x/", 200, "")],
        );
        assert_eq!(dead.await, Err(ExtractError::NotFound));
    }
}
