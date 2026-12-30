//! Ported from yt-dlp 2026.12.12, `extractor/naver.py`.

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha1::Sha1;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

use super::{id, parse};
use crate::{Context, ExtractError, Extractor, Format, MediaInfo, Protocol, Request, Result};

pub struct NaverTv;

/// Part of the website's public script. Requests without this signature are refused.
const API_KEY: &[u8] = b"nbxvs5nwNG9QKEWK0ADjYA4JZoujF4gHcIwvoCxFTPAeamq5eemvt5IWAYXxrbYM";

#[derive(Deserialize)]
struct Answer {
    result: Option<PlayInfo>,
}

#[derive(Deserialize)]
struct PlayInfo {
    clip: Option<Clip>,
    play: Option<Play>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Clip {
    video_id: Option<String>,
    title: Option<String>,
    play_time: Option<u64>,
    thumbnail_image_url: Option<String>,
    adult_video: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Play {
    in_key: Option<String>,
}

#[derive(Deserialize)]
struct Vod {
    videos: Option<List>,
    #[serde(default)]
    streams: Vec<StreamSet>,
}

#[derive(Deserialize)]
struct List {
    #[serde(default)]
    list: Vec<Stream>,
}

#[derive(Deserialize)]
struct StreamSet {
    #[serde(rename = "type")]
    kind: Option<String>,
    source: Option<String>,
    #[serde(default)]
    keys: Vec<Key>,
    #[serde(default)]
    videos: Vec<Stream>,
}

#[derive(Deserialize)]
struct Key {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stream {
    source: Option<String>,
    encoding_option: Option<Encoding>,
    bitrate: Option<Bitrate>,
}

#[derive(Deserialize)]
struct Encoding {
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(Deserialize)]
struct Bitrate {
    video: Option<f64>,
    audio: Option<f64>,
}

fn clip_id(url: &Url) -> Option<&str> {
    id(r"(?:m\.)?tv(?:cast)?\.naver\.com/(?:v|embed)/(\d+)", url)
}

fn is_live(url: &Url) -> bool {
    id(r"(?:m\.)?tv(?:cast)?\.naver\.com/l/(\d+)", url).is_some()
}

#[async_trait]
impl Extractor for NaverTv {
    fn matches(&self, url: &Url) -> bool {
        clip_id(url).is_some() || is_live(url)
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let Some(id) = clip_id(url) else {
            return Err(ExtractError::Live);
        };
        let api = format!("https://apis.naver.com/now_web2/now_web_api/v1/clips/{id}/play-info");
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default().as_millis().to_string();
        let signature = sign(&api, &now);
        let request = Request::get(parse(&api)).query(&[("msgpad", &now), ("md", &signature)]);
        let info = ctx
            .json::<Answer>(request)
            .await?
            .result
            .ok_or(ExtractError::NotFound)?;
        let clip = info.clip.ok_or(ExtractError::NotFound)?;
        let hidden = |what: &str| {
            if clip.adult_video == Some(true) {
                ExtractError::LoginRequired
            } else {
                ExtractError::missing(what)
            }
        };
        let video_id = clip.video_id.as_deref().ok_or_else(|| hidden("videoId"))?;
        let key = info
            .play
            .and_then(|play| play.in_key)
            .ok_or_else(|| hidden("inKey"))?;

        let mut api = parse("http://play.rmcnmv.naver.com/vod/play/v2.0/");
        api.path_segments_mut()
            .expect("the address has a path")
            .pop_if_empty()
            .push(video_id);
        let vod: Vod = ctx.json(Request::get(api).query(&[("key", &key)])).await?;
        Ok(MediaInfo {
            title: clip.title.unwrap_or_default(),
            thumbnail: clip.thumbnail_image_url,
            duration: clip.play_time.map(Duration::from_secs),
            formats: formats(ctx, vod).await?,
        })
    }
}

fn sign(address: &str, time: &str) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(API_KEY).expect("any key length works");
    mac.update(&address.as_bytes()[..address.len().min(255)]);
    mac.update(time.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

async fn formats(ctx: &Context<'_>, vod: Vod) -> Result<Vec<Format>> {
    let plain = vod.videos.map(|videos| videos.list).unwrap_or_default();
    let mut formats: Vec<Format> = plain
        .into_iter()
        .filter_map(|stream| format(stream, &[]))
        .collect();
    let mut failure = None;
    for set in vod.streams {
        let query: Vec<(String, String)> =
            set.keys.into_iter().map(|k| (k.name, k.value)).collect();
        let is_hls = set.kind.as_deref() == Some("HLS");
        if set.videos.is_empty() {
            let Some(source) = set.source.filter(|_| is_hls) else {
                continue;
            };
            let Some(url) = with_query(&source, &query) else {
                continue;
            };
            // The other formats may still do.
            match ctx.hls_formats(Request::get(url)).await {
                Ok(found) => formats.extend(found),
                Err(e) => failure = Some(e),
            }
            continue;
        }
        for stream in set.videos {
            let Some(mut format) = format(stream, &query) else {
                continue;
            };
            if is_hls {
                format.protocol = Protocol::Hls;
                format.segment_query = query.clone();
            }
            formats.push(format);
        }
    }
    match failure {
        Some(e) if formats.is_empty() => Err(e),
        _ => Ok(formats),
    }
}

fn format(stream: Stream, query: &[(String, String)]) -> Option<Format> {
    let size = stream.encoding_option;
    let kbps = stream
        .bitrate
        .map(|b| b.video.unwrap_or(0.0) + b.audio.unwrap_or(0.0));
    Some(Format {
        url: with_query(&stream.source?, query)?.to_string(),
        width: size.as_ref().and_then(|s| s.width),
        height: size.as_ref().and_then(|s| s.height),
        bitrate: kbps.filter(|k| *k > 0.0).map(|k| (k * 1000.0) as u64),
        ..Format::default()
    })
}

fn with_query(address: &str, query: &[(String, String)]) -> Option<Url> {
    let mut url = Url::parse(address).ok()?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://tv.naver.com/v/81652";
    const INFO: &str = "https://apis.naver.com/now_web2/now_web_api/v1/clips/81652/play-info?";
    const VOD: &str = "http://play.rmcnmv.naver.com/vod/play/v2.0/ABCD?key=V1";

    #[test]
    fn requests_are_signed_like_the_website_does() {
        // Computed with Python's hmac module.
        assert_eq!(
            sign("https://apis.naver.com/x", "1700000000000"),
            "5cQmQkAwSnGm4o8MFiaxykB0O8Y="
        );
    }

    #[tokio::test]
    async fn plain_files_and_streams_are_listed() {
        let info = r#"{"result": {"clip": {"videoId": "ABCD", "title": "해설강의",
            "playTime": 2118, "thumbnailImageUrl": "https://t.example/1.jpg", "adultVideo": false},
            "play": {"inKey": "V1"}}}"#;
        let vod = r#"{"meta": {"subject": "x"}, "videos": {"list": [
              {"source": "https://cdn.example/720.mp4?a=1",
                "encodingOption": {"name": "720P", "width": 1280, "height": 720},
                "bitrate": {"video": 1500.5, "audio": 128}}]},
            "streams": [{"type": "HLS", "keys": [{"type": "param", "name": "_lsu", "value": "k"}],
              "videos": [{"source": "https://cdn.example/1080.m3u8",
                "encodingOption": {"width": 1920, "height": 1080}}]}]}"#;
        let answers = [(INFO, 200, info), (VOD, 200, vod)];
        let (info, requests) = extract_logged(PAGE, &answers).await;
        let info = info.unwrap();
        assert!(requests[0].query().unwrap().contains("&md="));
        assert_eq!(info.title, "해설강의");
        assert_eq!(info.duration, Some(Duration::from_secs(2118)));
        let [file, hls] = &info.formats[..] else {
            panic!("{:?}", info.formats);
        };
        assert_eq!(file.url, "https://cdn.example/720.mp4?a=1");
        assert_eq!(file.bitrate, Some(1_628_500));
        assert_eq!(hls.url, "https://cdn.example/1080.m3u8?_lsu=k");
        assert_eq!(hls.protocol, Protocol::Hls);
        assert_eq!(hls.segment_query, [("_lsu".to_string(), "k".to_string())]);
    }

    #[tokio::test]
    async fn videos_that_cannot_be_had() {
        assert_eq!(extract(PAGE, &[]).await, Err(ExtractError::NotFound));
        let adult = r#"{"result": {"clip": {"videoId": "A", "adultVideo": true}, "play": {}}}"#;
        let result = extract(PAGE, &[(INFO, 200, adult)]).await;
        assert_eq!(result, Err(ExtractError::LoginRequired));
        let live = extract("https://tv.naver.com/l/127062", &[]).await;
        assert_eq!(live, Err(ExtractError::Live));
    }
}
