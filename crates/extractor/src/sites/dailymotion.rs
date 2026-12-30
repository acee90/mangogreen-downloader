//! Ported from yt-dlp 2026.12.12, `extractor/dailymotion.py`.

use async_trait::async_trait;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{Context, ExtractError, Extractor, Format, MediaInfo, Request, Result, page};

pub struct Dailymotion;

#[derive(Deserialize)]
struct Metadata {
    #[serde(default)]
    title: String,
    duration: Option<f64>,
    error: Option<Error>,
    #[serde(default)]
    qualities: BTreeMap<String, Vec<Stream>>,
    /// By height.
    #[serde(default)]
    thumbnails: BTreeMap<String, Option<String>>,
    /// `vod` or `live`.
    mode: Option<String>,
    #[serde(default)]
    is_password_protected: bool,
}

#[derive(Deserialize)]
struct Error {
    code: Option<String>,
    title: Option<String>,
    raw_message: Option<String>,
    message: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    #[serde(rename = "type")]
    mime: Option<String>,
    url: Option<String>,
}

fn video_id(url: &Url) -> Option<&str> {
    id(
        r"(?:dai\.ly/|(?:(?:www|touch|geo)\.)?dailymotion\.[a-z]{2,3}/(?:(?:(?:crawler|embed|swf)/)?video/|player(?:/[\da-z]+)?\.html\?(?:[^#]*&)?video=))([\da-zA-Z]+)",
        url,
    )
}

#[async_trait]
impl Extractor for Dailymotion {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    fn login_page(&self, _: &Url) -> Url {
        parse("https://www.dailymotion.com/")
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let id = video_id(url).ok_or_else(|| ExtractError::missing("video id"))?;
        let api = format!("https://www.dailymotion.com/player/metadata/video/{id}");
        let request = Request::get(parse(&api)).query(&[("app", "com.dailymotion.neon")]);
        let response = ctx.send(request).await?;
        // Refusals are explained in the body, whatever the status.
        let metadata: Metadata = serde_json::from_slice(&response.body).map_err(|e| {
            if response.status == 200 {
                ExtractError::SiteChanged(format!("JSON: {e}"))
            } else {
                ExtractError::from_status(response.status)
            }
        })?;
        if let Some(error) = metadata.error {
            return Err(refusal(error));
        }
        if metadata.mode.as_deref() == Some("live") {
            return Err(ExtractError::Live);
        }

        let cookies = response.cookies.join("; ");
        let mut formats = Vec::new();
        let mut error = None;
        for stream in metadata.qualities.into_values().flatten() {
            let Some(url) = stream.url.and_then(|url| Url::parse(&url).ok()) else {
                continue;
            };
            match stream.mime.as_deref() {
                Some("application/x-mpegURL") => {
                    let mut request = Request::get(url);
                    if !cookies.is_empty() {
                        request = request.header("Cookie", &cookies);
                    }
                    match ctx.hls_formats(request).await {
                        Ok(found) => formats.extend(found),
                        Err(e) => error = error.or(Some(e)),
                    }
                }
                Some("video/mp4") => {
                    let size = page::search(r"/H264-(\d+x\d+)", url.path());
                    let size = size.and_then(|size| size.split_once('x'));
                    formats.push(Format {
                        width: size.and_then(|(width, _)| width.parse().ok()),
                        height: size.and_then(|(_, height)| height.parse().ok()),
                        url: url.to_string(),
                        ..Format::default()
                    });
                }
                _ => {}
            }
        }
        for format in &mut formats {
            // The fragment names the delivery network and is not meant for the server.
            for url in std::iter::once(&mut format.url).chain(&mut format.sound) {
                url.truncate(url.find('#').unwrap_or(url.len()));
            }
        }
        if formats.is_empty() {
            return Err(match error {
                Some(e) => e,
                None if metadata.is_password_protected => ExtractError::LoginRequired,
                None => ExtractError::missing("stream"),
            });
        }
        let thumbnails = metadata.thumbnails.into_iter();
        let thumbnails = thumbnails.filter_map(|(height, url)| Some((height, url?)));
        let height = |(height, _): &(String, String)| height.parse::<u32>().unwrap_or(0);
        Ok(MediaInfo {
            title: metadata.title,
            thumbnail: thumbnails.max_by_key(height).map(|(_, url)| url),
            duration: metadata
                .duration
                .filter(|d| *d > 0.0)
                .and_then(|d| Duration::try_from_secs_f64(d).ok()),
            formats,
            ..MediaInfo::default()
        })
    }
}

/// See <https://developers.dailymotion.com/api/platform-api/reference/#access-error>.
fn refusal(error: Error) -> ExtractError {
    match error.code.as_deref() {
        Some("404" | "DM001" | "DM002" | "DM004") => ExtractError::NotFound,
        Some("DM007") => ExtractError::GeoRestricted,
        Some("DM010") => ExtractError::LoginRequired,
        _ => {
            let text = error.title.or(error.raw_message).or(error.message);
            ExtractError::Unsupported(text.unwrap_or_else(|| "unknown error".to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::extract;

    const PAGE: &str = "https://www.dailymotion.com/video/x5kesuj_office-party";
    const API: &str = "https://www.dailymotion.com/player/metadata/video/x5kesuj";
    const HLS: &str = "https://cdndirector.dailymotion.com/cdn/manifest/video/x5kesuj.m3u8";

    #[tokio::test]
    async fn finds_the_variants() {
        let metadata = r#"{"id": "x5kesuj", "title": "Party", "duration": 187,
            "thumbnails": {"60": "https://s.example/60", "1080": "https://s.example/1080",
              "2160": null}, "mode": "vod", "is_password_protected": false,
            "qualities": {"auto": [{"type": "application/x-mpegURL",
              "url": "https://cdndirector.dailymotion.com/cdn/manifest/video/x5kesuj.m3u8?sec=1"}]}}"#;
        let master = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"https://v.example/a.m3u8#cell=cf\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2,RESOLUTION=1280x720,\
            CODECS=\"avc1.640020,mp4a.40.2\",AUDIO=\"a\"\nhttps://v.example/720.m3u8#cell=cf\n";
        let answers = [(API, 200, metadata), (HLS, 200, master)];
        let info = extract(PAGE, &answers).await.unwrap();
        assert_eq!(info.title, "Party");
        assert_eq!(info.duration, Some(Duration::from_secs(187)));
        assert_eq!(info.thumbnail.as_deref(), Some("https://s.example/1080"));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[1].url, "https://v.example/720.m3u8");
        assert_eq!(info.formats[1].height, Some(720));
        assert_eq!(info.formats[1].sound.as_ref(), Some(&info.formats[0].url));
        let result = extract(PAGE, &answers[..1]).await;
        assert_eq!(result, Err(ExtractError::NotFound));
    }

    #[tokio::test]
    async fn refusals() {
        for (code, error) in [
            ("404", ExtractError::NotFound),
            ("DM004", ExtractError::NotFound),
            ("DM007", ExtractError::GeoRestricted),
            ("DM010", ExtractError::LoginRequired),
            ("DM099", ExtractError::Unsupported("Sorry".to_string())),
        ] {
            let body = format!(r#"{{"error": {{"code": "{code}", "title": "Sorry"}}}}"#);
            let result = extract(PAGE, &[(API, 404, &body)]).await;
            assert_eq!(result, Err(error));
        }
        assert_eq!(extract(PAGE, &[]).await, Err(ExtractError::NotFound));
    }
}
