//! Ported from yt-dlp 2026.12.12, `extractor/twitch.py`.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{Codec, Context, ExtractError, Extractor, Format, MediaInfo, Request, Result, hls};

pub struct Twitch;

/// Of the website's own player.
const CLIENT_ID: &str = "ue6666qo983tsx6so1t0vnawi233wa";
/// Names of queries that the server knows. They change when the website changes a query.
const VIDEO_QUERY: &str = "45111672eea2e507f8ba44d101a61862f9c56b11dee09a15634cb75cb9b9084d";
const CLIP_QUERY: &str = "2db6a3b20eabf510bd3cf465ae2408834b59eb6b8af89ca73ab1486cacecfb63";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Video {
    title: Option<String>,
    #[serde(rename = "previewThumbnailURL")]
    thumbnail: Option<String>,
    length_seconds: Option<u64>,
    broadcast_type: Option<String>,
}

#[derive(Deserialize)]
struct Token {
    value: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Clip {
    title: Option<String>,
    duration_seconds: Option<u64>,
    playback_access_token: Option<Token>,
    /// The original first, then possibly an upright version.
    assets: Option<Vec<Asset>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asset {
    #[serde(rename = "thumbnailURL")]
    thumbnail: Option<String>,
    video_qualities: Option<Vec<Quality>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Quality {
    #[serde(rename = "sourceURL")]
    url: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    /// The height as text.
    quality: Option<String>,
    video_codec: Option<String>,
}

fn video_id(url: &Url) -> Option<&str> {
    id(
        r"(?:(?:(?:www|go|m)\.)?twitch\.tv/(?:[^/?#]+/v(?:ideo)?|videos)/|player\.twitch\.tv/\?(?:[^#]*&)?video=v?|www\.twitch\.tv/[^/?#]+/schedule\?vodID=)(\d+)",
        url,
    )
}

fn clip_id(url: &Url) -> Option<&str> {
    id(
        r"(?:clips\.twitch\.tv/(?:embed\?(?:[^#]*&)?clip=|(?:[^/?#]+/)*)|(?:(?:www|go|m)\.)?twitch\.tv/(?:[^/?#]+/)?clip/)([^/?#&]+)",
        url,
    )
}

#[async_trait]
impl Extractor for Twitch {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).or(clip_id(url)).is_some()
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        if let Some(id) = video_id(url) {
            return video(ctx, id).await;
        }
        let id = clip_id(url).ok_or_else(|| ExtractError::missing("video id"))?;
        clip(ctx, id).await
    }
}

/// A past broadcast, a highlight or an upload.
async fn video(ctx: &Context<'_>, id: &str) -> Result<MediaInfo> {
    let query = named_query(
        "VideoMetadata",
        VIDEO_QUERY,
        json!({"channelLogin": "", "videoID": id}),
    );
    let video: Video = ask(ctx, &query, "video")
        .await?
        .ok_or(ExtractError::NotFound)?;
    let is_processing = |url: &String| url.contains("/404_processing_");
    if video.thumbnail.as_ref().is_some_and(is_processing)
        && video.broadcast_type.as_deref() == Some("ARCHIVE")
    {
        return Err(ExtractError::Live);
    }

    let name = "videoPlaybackAccessToken";
    let query = json!({"query": format!(
        r#"{{ {name}(id: "{id}", params: {{platform: "web", playerBackend: "mediaplayer", playerType: "site"}}) {{ value signature }} }}"#
    )});
    let token: Option<Token> = ask(ctx, &query, name).await?;
    let token = token.ok_or_else(|| ExtractError::missing("access token"))?;

    let playlist = parse(&format!("https://usher.ttvnw.net/vod/{id}.m3u8"));
    let request = Request::get(playlist).anonymous().query(&[
        ("allow_source", "true"),
        ("allow_audio_only", "true"),
        ("allow_spectre", "true"),
        // Any number, against caches.
        ("p", "1234567"),
        ("platform", "web"),
        ("player", "twitchweb"),
        ("supported_codecs", "av1,h265,h264"),
        ("playlist_include_framerate", "true"),
        ("sig", &token.signature),
        ("token", &token.value),
    ]);
    let response = ctx.send(request).await?;
    let text = String::from_utf8_lossy(&response.body);
    if response.status != 200 {
        let is_for_subscribers = ["vod_manifest_restricted", "unauthorized_entitlements"]
            .iter()
            .any(|code| text.contains(code));
        return Err(match response.status {
            403 if is_for_subscribers => ExtractError::LoginRequired,
            status => ExtractError::from_status(status),
        });
    }
    if !text.starts_with("#EXTM3U") {
        return Err(ExtractError::missing("playlist"));
    }
    let mut formats = hls::formats(&text, &response.url);
    // The source is the best version, also where the playlist does not know its size.
    let highest = formats.iter().filter_map(|f| f.height).max();
    for format in &mut formats {
        if format.height.is_none() && format.url.contains("/chunked/") {
            format.height = highest.map(|height| height + 1);
        }
    }
    Ok(MediaInfo {
        title: video.title.unwrap_or_default(),
        thumbnail: video
            .thumbnail
            .filter(|url| !is_processing(url))
            .map(|url| url.replace("-90x60.", "-0x0.")),
        duration: video.length_seconds.map(Duration::from_secs),
        formats,
        ..MediaInfo::default()
    })
}

async fn clip(ctx: &Context<'_>, id: &str) -> Result<MediaInfo> {
    let query = named_query("ShareClipRenderStatus", CLIP_QUERY, json!({"slug": id}));
    let clip: Clip = ask(ctx, &query, "clip")
        .await?
        .ok_or(ExtractError::NotFound)?;
    let token = clip
        .playback_access_token
        .ok_or_else(|| ExtractError::missing("access token"))?;
    let mut assets = clip.assets.into_iter().flatten();
    let asset = assets
        .find(|asset| {
            asset
                .video_qualities
                .iter()
                .flatten()
                .any(|q| q.url.is_some())
        })
        .ok_or_else(|| ExtractError::missing("clip file"))?;
    let formats = asset
        .video_qualities
        .into_iter()
        .flatten()
        .filter_map(|quality| {
            let mut url = Url::parse(&quality.url?).ok()?;
            url.query_pairs_mut()
                .append_pair("sig", &token.signature)
                .append_pair("token", &token.value);
            let codec = match quality.video_codec.as_deref() {
                Some("AVC") => Codec::Known("avc1".to_string()),
                Some("HEVC") => Codec::Known("hvc1".to_string()),
                Some("AV1") => Codec::Known("av01".to_string()),
                _ => Codec::Unknown,
            };
            let size = |size: Option<u32>| size.filter(|size| *size > 0);
            Some(Format {
                url: url.into(),
                width: size(quality.width),
                height: size(quality.height).or_else(|| quality.quality?.parse().ok()),
                video: codec,
                ..Format::default()
            })
        });
    Ok(MediaInfo {
        title: clip.title.unwrap_or_default(),
        thumbnail: asset.thumbnail,
        duration: clip.duration_seconds.map(Duration::from_secs),
        formats: formats.collect(),
        ..MediaInfo::default()
    })
}

fn named_query(name: &str, hash: &str, variables: Value) -> Value {
    json!({
        "operationName": name,
        "variables": variables,
        "extensions": {"persistedQuery": {"version": 1, "sha256Hash": hash}},
    })
}

/// One field of the answer, or `None` if the server knows no such thing.
async fn ask<T: serde::de::DeserializeOwned>(
    ctx: &Context<'_>,
    query: &Value,
    field: &str,
) -> Result<Option<T>> {
    let request = Request::post_json(parse("https://gql.twitch.tv/gql"), query)
        .anonymous()
        .header("Client-ID", CLIENT_ID);
    let answer: Value = ctx.json(request).await?;
    let found = &answer["data"][field];
    if found.is_null()
        && let Some(message) = answer["errors"][0]["message"].as_str()
    {
        return Err(if message.contains("integrity") {
            ExtractError::Blocked
        } else {
            ExtractError::SiteChanged(message.to_string())
        });
    }
    if !answer.is_object() {
        return Err(ExtractError::missing("data"));
    }
    Option::deserialize(found).map_err(|e| ExtractError::SiteChanged(format!("JSON: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::extract;
    use crate::{HttpClient, Response};

    const VIDEO: &str = "https://www.twitch.tv/videos/6528877?t=5m10s";
    const CLIP: &str = "https://clips.twitch.tv/FaintLight";
    const API: &str = "https://gql.twitch.tv/gql";

    /// Tells the queries apart, which all go to the same address.
    struct Server {
        video: &'static str,
        playlist: (u16, &'static str),
    }

    #[async_trait]
    impl HttpClient for Server {
        async fn send(&self, request: Request) -> std::result::Result<Response, String> {
            let query = String::from_utf8(request.body).unwrap();
            let (status, body) = if request.url.host_str() == Some("usher.ttvnw.net") {
                assert!(
                    request
                        .url
                        .as_str()
                        .contains("sig=ab&token=%7B%22a%22%3A1%7D")
                );
                self.playlist
            } else if query.contains("PlaybackAccessToken(id: \\\"6528877\\\"") {
                let token = r#"{"data": {"videoPlaybackAccessToken":
                    {"value": "{\"a\":1}", "signature": "ab"}}}"#;
                (200, token)
            } else {
                assert!(query.contains(r#""videoID":"6528877""#));
                (200, self.video)
            };
            Ok(Response {
                status,
                url: request.url,
                cookies: Vec::new(),
                body: body.into(),
            })
        }
    }

    async fn watch(video: &'static str, playlist: (u16, &'static str)) -> Result<MediaInfo> {
        let server = Server { video, playlist };
        Twitch.extract(&Context::new(&server), &parse(VIDEO)).await
    }

    const ANSWER: &str = r#"{"data": {"user": null, "video": {"id": "6528877", "title": "LCK",
        "previewThumbnailURL": "https://t.example/thumb0-90x60.jpg", "lengthSeconds": 17208,
        "broadcastType": "ARCHIVE"}}}"#;

    #[tokio::test]
    async fn past_broadcasts() {
        let playlist = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"chunked\",NAME=\"720p\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=3214134,CODECS=\"avc1.100.31,mp4a.40.2\",VIDEO=\"chunked\"\n\
            https://v.example/chunked/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1603789,CODECS=\"avc1.42C01F,mp4a.40.2\",RESOLUTION=1280x720,VIDEO=\"high\"\n\
            https://v.example/high/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=182725,CODECS=\"mp4a.40.2\",VIDEO=\"audio_only\"\n\
            https://v.example/audio_only/index.m3u8\n";
        let info = watch(ANSWER, (200, playlist)).await.unwrap();
        assert_eq!(info.title, "LCK");
        assert_eq!(info.duration, Some(Duration::from_secs(17208)));
        let thumbnail = info.thumbnail.as_deref();
        assert_eq!(thumbnail, Some("https://t.example/thumb0-0x0.jpg"));
        assert_eq!(info.formats.len(), 3);
        assert_eq!(info.formats[0].height, Some(721));
        assert_eq!(info.formats[1].height, Some(720));
        assert_eq!(info.formats[2].video, Codec::None);
    }

    #[tokio::test]
    async fn refused_broadcasts() {
        let restricted = r#"[{"error": "x", "error_code": "vod_manifest_restricted"}]"#;
        let result = watch(ANSWER, (403, restricted)).await;
        assert_eq!(result, Err(ExtractError::LoginRequired));
        assert_eq!(watch(ANSWER, (403, "")).await, Err(ExtractError::Http(403)));
        let result = watch(r#"{"data": {"user": null, "video": null}}"#, (200, "")).await;
        assert_eq!(result, Err(ExtractError::NotFound));
        let live = r#"{"data": {"video": {"title": "Now", "broadcastType": "ARCHIVE",
            "previewThumbnailURL": "https://t.example/_404/404_processing_90x60.png"}}}"#;
        assert_eq!(watch(live, (200, "")).await, Err(ExtractError::Live));
    }

    #[tokio::test]
    async fn clips() {
        let body = r#"{"data": {"clip": {"title": "EA Play", "durationSeconds": 32,
            "playbackAccessToken": {"signature": "ab", "value": "{\"a\":1}"},
            "assets": [{"thumbnailURL": "https://t.example/1.jpg", "videoQualities": [
              {"width": 1920, "height": 1080, "videoCodec": "AVC", "quality": "1080",
               "sourceURL": "https://c.example/1080/index.mp4"},
              {"width": 0, "height": null, "videoCodec": "AVC", "quality": "480",
               "sourceURL": "https://c.example/480/index.mp4"}]},
              {"thumbnailURL": null, "videoQualities": null}]}}}"#;
        let info = extract(CLIP, &[(API, 200, body)]).await.unwrap();
        assert_eq!(info.title, "EA Play");
        assert_eq!(info.formats.len(), 2);
        let url = "https://c.example/1080/index.mp4?sig=ab&token=%7B%22a%22%3A1%7D";
        assert_eq!(info.formats[0].url, url);
        assert_eq!(info.formats[0].width, Some(1920));
        assert_eq!(info.formats[1].height, Some(480));
    }

    #[tokio::test]
    async fn refused_clips() {
        for (body, error) in [
            (r#"{"data": {"clip": null}}"#, ExtractError::NotFound),
            ("[]", ExtractError::missing("data")),
            (
                r#"{"errors": [{"message": "PersistedQueryNotFound"}]}"#,
                ExtractError::SiteChanged("PersistedQueryNotFound".to_string()),
            ),
            (
                r#"{"errors": [{"message": "failed integrity check"}], "data": {"clip": null}}"#,
                ExtractError::Blocked,
            ),
        ] {
            assert_eq!(extract(CLIP, &[(API, 200, body)]).await, Err(error));
        }
    }
}
