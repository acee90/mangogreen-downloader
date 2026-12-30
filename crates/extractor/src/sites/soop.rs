//! Ported from yt-dlp 2026.12.12, `extractor/afreecatv.py`.

use async_trait::async_trait;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{Context, ExtractError, Extractor, Format, MediaInfo, Request, Result};

pub struct Soop;

#[derive(Deserialize)]
struct Answer {
    data: Video,
}

/// Refusals have a `code` and hardly anything else.
#[derive(Deserialize)]
struct Video {
    code: Option<i64>,
    message: Option<String>,
    title: Option<String>,
    thumb: Option<String>,
    /// In milliseconds.
    total_file_duration: Option<u64>,
    adult_status: Option<String>,
    /// Not empty for subscribers only.
    sub_upload_type: Option<String>,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    file: Option<String>,
}

fn video_id(url: &Url) -> Option<&str> {
    id(
        r"vod\.(?:sooplive\.(?:com|co\.kr)|afreecatv\.com)/(?:PLAYER/STATION|player)/(\d+)/?(?:$|[?#])",
        url,
    )
}

#[async_trait]
impl Extractor for Soop {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    fn login_page(&self, _: &Url) -> Url {
        parse("https://vod.sooplive.com/")
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let id = video_id(url).ok_or_else(|| ExtractError::missing("video id"))?;
        let api = parse("https://api.m.sooplive.com/station/video/a/view");
        let request = Request::post_form(api, &[("nTitleNo", id), ("nApiLevel", "10")])
            .header("Referer", &format!("https://vod.sooplive.com/player/{id}"));
        let video = ctx.json::<Answer>(request).await?.data;
        match video.code {
            None => {}
            Some(-6221) => return Err(ExtractError::NotFound),
            // Private.
            Some(-6205) => return Err(ExtractError::LoginRequired),
            Some(code) => {
                let text = video.message.unwrap_or_else(|| format!("code {code}"));
                return Err(ExtractError::Unsupported(text));
            }
        }
        // Without a login, an adult video lists no files or only the parts that are not.
        if video.adult_status.as_deref() == Some("notLogin")
            || video.sub_upload_type.is_some_and(|kind| !kind.is_empty())
        {
            return Err(ExtractError::LoginRequired);
        }

        let files = video.files.into_iter().filter_map(|file| file.file);
        let files: Vec<Url> = files.filter_map(|file| Url::parse(&file).ok()).collect();
        let file = match files.as_slice() {
            [] => return Err(ExtractError::missing("file")),
            [file] => file.clone(),
            // Saving only the first would look like the whole video.
            files => {
                let text = format!("{}개로 나뉜 영상", files.len());
                return Err(ExtractError::Unsupported(text));
            }
        };
        let formats = if file.path().ends_with(".m3u8") {
            ctx.hls_formats(Request::get(file)).await?
        } else {
            vec![Format {
                url: file.into(),
                ..Format::default()
            }]
        };
        Ok(MediaInfo {
            title: video.title.unwrap_or_default(),
            thumbnail: video.thumb.filter(|url| !url.is_empty()),
            duration: video.total_file_duration.map(Duration::from_millis),
            formats,
            ..MediaInfo::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::extract;

    const PAGE: &str = "https://vod.sooplive.com/player/20515605";
    const API: &str = "https://api.m.sooplive.com/station/video/a/view";
    const FILE: &str = "https://vod.example/A.mp4/manifest.m3u8";

    fn answer(files: &[&str]) -> String {
        let files: Vec<_> = files
            .iter()
            .map(|file| format!(r#"{{"file": "{file}?ut=1", "duration": 213000}}"#))
            .collect();
        format!(
            r#"{{"result": 1, "data": {{"title": "집", "sub_upload_type": "",
                "adult_status": "pass", "total_file_duration": 213000,
                "thumb": "https://videoimg.example/1", "files": [{}]}}}}"#,
            files.join(", ")
        )
    }

    #[tokio::test]
    async fn one_file() {
        let body = answer(&[FILE]);
        let playlist = "#EXTM3U\n#EXTINF:7,\nseg-0.m4s\n#EXT-X-ENDLIST\n";
        let answers = [(API, 200, body.as_str()), (FILE, 200, playlist)];
        let info = extract(PAGE, &answers).await.unwrap();
        assert_eq!(info.title, "집");
        assert_eq!(info.duration, Some(Duration::from_secs(213)));
        assert_eq!(info.formats.len(), 1);
        assert_eq!(info.formats[0].url, format!("{FILE}?ut=1"));
    }

    #[tokio::test]
    async fn refusals() {
        let several = answer(&[FILE, FILE]);
        let subscribers = answer(&[FILE]).replace(r#"type": """#, r#"type": "sub""#);
        for (body, error) in [
            (
                r#"{"result": -1, "data": {"code": -6221, "message": "This VOD does not exist."}}"#,
                ExtractError::NotFound,
            ),
            (
                r#"{"result": -1, "data": {"code": -6205, "message": "This content is private."}}"#,
                ExtractError::LoginRequired,
            ),
            (
                r#"{"result": -1, "data": {"code": -1, "message": "Sorry"}}"#,
                ExtractError::Unsupported("Sorry".to_string()),
            ),
            (
                r#"{"result": 1, "data": {"title": "하이", "adult_status": "notLogin", "files": []}}"#,
                ExtractError::LoginRequired,
            ),
            (&subscribers, ExtractError::LoginRequired),
            (
                &several,
                ExtractError::Unsupported("2개로 나뉜 영상".to_string()),
            ),
        ] {
            assert_eq!(extract(PAGE, &[(API, 200, body)]).await, Err(error));
        }
    }
}
