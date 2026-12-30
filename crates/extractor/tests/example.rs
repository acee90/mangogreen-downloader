//! A complete extractor for an invented site, tested with saved responses.

use async_trait::async_trait;
use mangogreen_extractor::{
    Codec, Context, ExtractError, Extractor, Format, HttpClient, MediaInfo, Request, Response,
    Result, page,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;
use url::Url;

struct ExampleTv;

#[derive(Deserialize)]
struct Video {
    status: String,
    playlist: Option<String>,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    url: String,
    height: u32,
}

#[async_trait]
impl Extractor for ExampleTv {
    fn matches(&self, url: &Url) -> bool {
        url.host_str() == Some("tv.example") && url.path().starts_with("/watch/")
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let html = ctx.page(Request::get(url.clone())).await?;
        let id: u64 = page::json_after(r"videoId\s*=", &html.text)
            .ok_or_else(|| ExtractError::missing("videoId"))?;
        let api = html.url.join(&format!("/api/{id}")).expect("a valid path");
        let video: Video = ctx
            .json(Request::get(api).header("Referer", url.as_str()))
            .await?;
        if video.status == "members_only" {
            return Err(ExtractError::LoginRequired);
        }

        let mut formats: Vec<Format> = video
            .files
            .into_iter()
            .map(|file| Format {
                url: page::with_scheme(&file.url).into_owned(),
                height: Some(file.height),
                ..Format::default()
            })
            .collect();
        if let Some(playlist) = video.playlist {
            let playlist = html
                .url
                .join(&playlist)
                .map_err(|_| ExtractError::missing("playlist"))?;
            formats.extend(ctx.hls_formats(Request::get(playlist)).await?);
        }
        Ok(MediaInfo {
            title: page::meta(&html.text, "og:title")
                .ok_or_else(|| ExtractError::missing("title"))?,
            thumbnail: page::meta(&html.text, "og:image"),
            duration: page::json_ld_video(&html.text).and_then(|v| v.duration),
            formats,
            ..MediaInfo::default()
        })
    }
}

/// Answers from a list of saved responses. Everything else is a 404.
struct Saved(HashMap<&'static str, &'static str>);

#[async_trait]
impl HttpClient for Saved {
    async fn send(&self, request: Request) -> std::result::Result<Response, String> {
        let body = self.0.get(request.url.path());
        Ok(Response {
            status: if body.is_some() { 200 } else { 404 },
            url: request.url,
            cookies: Vec::new(),
            body: body.unwrap_or(&"").as_bytes().to_vec(),
        })
    }
}

async fn extract(responses: &[(&'static str, &'static str)]) -> Result<MediaInfo> {
    let saved = Saved(responses.iter().copied().collect());
    let url = Url::parse("https://tv.example/watch/seoul").unwrap();
    assert!(ExampleTv.matches(&url));
    ExampleTv.extract(&Context::new(&saved), &url).await
}

const PAGE: (&str, &str) = ("/watch/seoul", include_str!("fixtures/example_page.html"));

#[tokio::test]
async fn finds_every_format() {
    let info = extract(&[
        PAGE,
        ("/api/7", include_str!("fixtures/example_video.json")),
        ("/hls/7.m3u8", include_str!("fixtures/example_master.m3u8")),
    ])
    .await
    .unwrap();
    assert_eq!(info.title, "서울의 밤 & 아침");
    assert_eq!(info.thumbnail.as_deref(), Some("https://img.example/7.jpg"));
    assert_eq!(info.duration, Some(Duration::from_secs(90)));
    let formats: Vec<_> = info
        .formats
        .iter()
        .map(|f| (f.url.as_str(), f.height))
        .collect();
    assert_eq!(
        formats,
        [
            ("https://cdn.example/7-360.mp4", Some(360)),
            ("https://tv.example/hls/7/1080.m3u8", Some(1080)),
        ]
    );
    assert_eq!(info.formats[1].audio, Codec::Known("mp4a.40.2".to_string()));
}

#[tokio::test]
async fn tells_errors_apart() {
    assert_eq!(extract(&[]).await, Err(ExtractError::NotFound));
    let members = ("/api/7", r#"{"status": "members_only"}"#);
    assert_eq!(
        extract(&[PAGE, members]).await,
        Err(ExtractError::LoginRequired)
    );
    for changed in [
        extract(&[("/watch/seoul", "<html></html>")]).await,
        extract(&[PAGE, ("/api/7", "[]")]).await,
    ] {
        assert!(matches!(changed, Err(ExtractError::SiteChanged(_))));
    }
}
