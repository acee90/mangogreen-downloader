//! Ported from yt-dlp 2026.12.12, `extractor/soundcloud.py`.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::hls::parse_codecs;
use crate::{
    Codec, Context, ExtractError, Extractor, Format, MediaInfo, Protocol, Request, Result, page,
};

pub struct SoundCloud;

const API: &str = "https://api-v2.soundcloud.com/";

#[derive(Deserialize)]
struct Track {
    kind: Option<String>,
    title: Option<String>,
    artwork_url: Option<String>,
    /// In milliseconds.
    full_duration: Option<u64>,
    policy: Option<String>,
    media: Option<Media>,
}

#[derive(Deserialize)]
struct Media {
    /// Each a [`Transcoding`], hopefully.
    #[serde(default)]
    transcodings: Vec<Value>,
}

#[derive(Deserialize)]
struct Transcoding {
    /// Answers with the address of the sound.
    url: String,
    /// For example `aac_160k` or `mp3_0_0`.
    #[serde(default)]
    preset: String,
    snipped: Option<bool>,
    format: TranscodingFormat,
}

#[derive(Deserialize)]
struct TranscodingFormat {
    protocol: Option<String>,
    mime_type: Option<String>,
}

impl Transcoding {
    fn protocol(&self) -> &str {
        self.format.protocol.as_deref().unwrap_or("progressive")
    }

    fn is_protected(&self) -> bool {
        let protocol = self.protocol();
        protocol.starts_with("ctr-") || protocol.starts_with("cbc-")
    }

    fn is_preview(&self) -> bool {
        self.snipped == Some(true) || self.url.contains("/preview/")
    }

    fn bitrate(&self) -> Option<u64> {
        let kilobits: u64 = page::search(r"_(\d+)k$", &self.preset)?.parse().ok()?;
        Some(kilobits * 1000)
    }

    /// AAC goes into an M4A file as it is, and an MP3 is a finished file. The rest would have to
    /// be encoded again.
    fn rank(&self) -> impl Ord + use<> {
        let is_file = self.protocol() == "progressive";
        let kind = match self.preset.split('_').next() {
            Some("aac") => 3,
            Some("mp3") if is_file => 2,
            Some("opus") if is_file => 1,
            _ => 0,
        };
        (kind, self.bitrate(), is_file)
    }
}

#[derive(Deserialize)]
struct Stream {
    url: Option<String>,
}

/// Where the API describes the track.
enum Address {
    /// The page, without the parameters that sharing adds.
    Page(String),
    Track {
        id: String,
        secret: Option<String>,
    },
}

fn address(url: &Url) -> Option<Address> {
    if let Some(query) = id(r"(?:w|player|p)\.soundcloud\.com/player/?\?([^#]+)", url) {
        let get = |name: &str| {
            let mut pairs = url::form_urlencoded::parse(query.as_bytes());
            pairs.find(|(key, _)| key == name).map(|(_, value)| value)
        };
        let inner = Url::parse(&get("url")?).ok()?;
        // An embedded player in an embedded player is nobody's intention.
        if inner.path().starts_with("/player") {
            return None;
        }
        return match address(&inner)? {
            Address::Track { id, secret: None } => Some(Address::Track {
                id,
                secret: get("secret_token").map(|secret| secret.into_owned()),
            }),
            address => Some(address),
        };
    }
    let track = r"api(?:-v2)?\.soundcloud\.com/tracks/(?:soundcloud(?:%3A|:)tracks(?:%3A|:))?(\d+)";
    if let Some(id) = id(track, url) {
        let secret = url.query_pairs().find(|(key, _)| key == "secret_token");
        return Some(Address::Track {
            id: id.to_string(),
            secret: secret.map(|(_, secret)| secret.into_owned()),
        });
    }
    let path = id(r"(?:(?:www|m)\.)?soundcloud\.com/([^?#]+)", url)?;
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let is_track = match parts.as_slice() {
        ["stations" | "discover" | "you" | "charts" | "search", ..] => false,
        [
            _,
            "tracks" | "albums" | "sets" | "reposts" | "likes" | "spotlight" | "comments",
            ..,
        ] => false,
        [_, _] => true,
        // The third part is the key to a private track.
        [_, _, key] => !matches!(*key, "albums" | "sets" | "recommended"),
        _ => false,
    };
    is_track.then(|| Address::Page(format!("https://soundcloud.com/{}", parts.join("/"))))
}

#[async_trait]
impl Extractor for SoundCloud {
    fn matches(&self, url: &Url) -> bool {
        address(url).is_some()
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let address = address(url).ok_or_else(|| ExtractError::missing("track address"))?;
        let client = client_id(ctx).await?;
        let mut query = vec![("client_id", client.as_str())];
        let request = match &address {
            Address::Page(page) => {
                Request::get(parse(&format!("{API}resolve"))).query(&[("url", page)])
            }
            Address::Track { id, secret } => {
                query.extend(secret.iter().map(|s| ("secret_token", s.as_str())));
                Request::get(parse(&format!("{API}tracks/{id}")))
            }
        };
        let track: Track = ctx.json(request.query(&query)).await.map_err(refusal)?;
        if let Some(kind) = track.kind.filter(|kind| kind != "track") {
            return Err(ExtractError::Unsupported(kind));
        }

        let all = track.media.into_iter().flat_map(|media| media.transcodings);
        let all: Vec<Transcoding> = all
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .collect();
        let has_protected = all.iter().any(Transcoding::is_protected);
        let has_preview = all.iter().any(Transcoding::is_preview);
        let mut usable: Vec<Transcoding> = all
            .into_iter()
            // `abr` playlists do not work, says yt-dlp.
            .filter(|t| !t.is_protected() && !t.is_preview() && !t.preset.starts_with("abr"))
            .collect();
        usable.sort_by_key(|t| std::cmp::Reverse(t.rank()));

        let mut error = None;
        for transcoding in usable {
            // The address of one is enough, and the API counts requests.
            match format(ctx, &transcoding, &query).await {
                Ok(format) => {
                    return Ok(MediaInfo {
                        title: track.title.unwrap_or_default(),
                        thumbnail: track
                            .artwork_url
                            .map(|url| url.replace("-large.", "-t500x500.")),
                        duration: track.full_duration.map(Duration::from_millis),
                        sound_only: true,
                        formats: vec![format],
                    });
                }
                Err(e) => error = error.or(Some(e)),
            }
        }
        Err(match error {
            Some(error) => error,
            None if track.policy.as_deref() == Some("BLOCK") => ExtractError::GeoRestricted,
            // The whole track is for paying listeners.
            None if has_preview => ExtractError::LoginRequired,
            None if has_protected => ExtractError::Drm,
            None => ExtractError::missing("stream"),
        })
    }
}

async fn format(
    ctx: &Context<'_>,
    transcoding: &Transcoding,
    query: &[(&str, &str)],
) -> Result<Format> {
    let api = Url::parse(&transcoding.url).map_err(|_| ExtractError::missing("stream address"))?;
    let stream: Stream = ctx
        .json(Request::get(api).query(query))
        .await
        .map_err(refusal)?;
    let url = stream.url.ok_or_else(|| ExtractError::missing("stream"))?;
    if page::search(r"/((?:preview|playlist)/0/30)/", &url).is_some() {
        // Half a minute of a track for paying listeners.
        return Err(ExtractError::LoginRequired);
    }
    let mime = transcoding.format.mime_type.as_deref().unwrap_or("");
    let codec = match page::search(r#"codecs="([^"]+)""#, mime) {
        Some(codecs) => parse_codecs(Some(codecs)).1,
        None if mime.starts_with("audio/mpeg") => Codec::Known("mp3".to_string()),
        None => Codec::Unknown,
    };
    Ok(Format {
        url,
        protocol: match transcoding.protocol() {
            "progressive" => Protocol::Http,
            _ => Protocol::Hls,
        },
        bitrate: transcoding.bitrate(),
        video: Codec::None,
        audio: codec,
        ..Format::default()
    })
}

/// The API has no accounts for guests. It refuses those that it takes for bots.
fn refusal(error: ExtractError) -> ExtractError {
    match error {
        ExtractError::Http(403) => ExtractError::Blocked,
        error => error,
    }
}

/// The key that the website's own scripts use.
async fn client_id(ctx: &Context<'_>) -> Result<String> {
    let home = Request::get(parse("https://soundcloud.com/"));
    let home = ctx.page(home).await.map_err(refusal)?;
    let in_page = r#""hydratable":"apiClient","data":\{"id":"([0-9a-zA-Z]{32})""#;
    if let Some(id) = page::search(in_page, &home.text) {
        return Ok(id.to_string());
    }
    let scripts =
        page::tags("script", &home.text).filter_map(|tag| home.url.join(tag.get("src")?).ok());
    let mut scripts: Vec<Url> = scripts
        .filter(|url| {
            url.host_str()
                .is_some_and(|host| host.ends_with(".sndcdn.com"))
        })
        .collect();
    scripts.reverse();
    for script in scripts {
        if let Ok(script) = ctx.page(Request::get(script)).await
            && let Some(id) = page::search(r#"client_id\s*:\s*"([0-9a-zA-Z]{32})""#, &script.text)
        {
            return Ok(id.to_string());
        }
    }
    Err(ExtractError::missing("client id"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://m.soundcloud.com/giovannisarani/mezzo-valzer?si=1";
    const RESOLVE: &str = "https://api-v2.soundcloud.com/resolve?url=https%3A%2F%2Fsoundcloud.com%2Fgiovannisarani%2Fmezzo-valzer&client_id=QhVEWrrJKvW4uSU5u5EoI0FTXYUGzy5k";
    const HOME: (&str, u16, &str) = (
        "https://soundcloud.com/",
        200,
        r#"<script>window.__sc_hydration = [{"hydratable":"apiClient","data":{"id":"QhVEWrrJKvW4uSU5u5EoI0FTXYUGzy5k","isExpiring":false}}];</script>"#,
    );

    fn transcoding(preset: &str, protocol: &str, mime: &str, more: &str) -> String {
        format!(
            r#"{{"url": "https://api-v2.soundcloud.com/media/{preset}/{protocol}", "preset": "{preset}",
                "format": {{"protocol": "{protocol}", "mime_type": "{mime}"}} {more}}}"#
        )
    }

    fn track(transcodings: &[String]) -> String {
        format!(
            r#"{{"kind": "track", "title": "Mezzo Valzer", "duration": 30000, "full_duration": 180157,
                "policy": "MONETIZE", "artwork_url": "https://i1.sndcdn.com/artworks-V-large.jpg",
                "media": {{"transcodings": [{}]}}}}"#,
            transcodings.join(", ")
        )
    }

    const AAC: &str = r#"audio/mp4; codecs=\"mp4a.40.2\""#;

    #[tokio::test]
    async fn the_best_version_is_taken() {
        let body = track(&[
            transcoding("mp3_0_0", "progressive", "audio/mpeg", ""),
            transcoding("aac_96k", "hls", AAC, ""),
            transcoding("aac_160k", "hls", AAC, r#", "snipped": false"#),
            transcoding("abr_sq", "hls", "audio/mpegurl", ""),
            r#"{"url": null, "preset": "aac_256k", "format": null}"#.to_string(),
        ]);
        let stream = r#"{"url": "https://p.example/playlist.m3u8"}"#;
        let aac = "https://api-v2.soundcloud.com/media/aac_160k/hls?client_id=Qh";
        let mp3 = "https://api-v2.soundcloud.com/media/mp3_0_0/progressive?client_id=Qh";
        let mut answers = vec![HOME, (RESOLVE, 200, &body), (aac, 200, stream)];
        let (info, requests) = extract_logged(PAGE, &answers).await;
        let info = info.unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(info.title, "Mezzo Valzer");
        assert_eq!(info.duration, Some(Duration::from_millis(180157)));
        let artwork = info.thumbnail.as_deref();
        assert_eq!(
            artwork,
            Some("https://i1.sndcdn.com/artworks-V-t500x500.jpg")
        );
        assert_eq!(
            info.formats,
            [Format {
                url: "https://p.example/playlist.m3u8".to_string(),
                protocol: Protocol::Hls,
                bitrate: Some(160_000),
                video: Codec::None,
                audio: Codec::Known("mp4a.40.2".to_string()),
                ..Format::default()
            }]
        );

        answers[2] = (
            aac,
            200,
            r#"{"url": "https://p.example/playlist/0/30/a.m3u8"}"#,
        );
        let result = extract(PAGE, &answers).await;
        assert_eq!(result, Err(ExtractError::LoginRequired));

        answers[2] = (mp3, 200, r#"{"url": "https://cf.example/a.128.mp3?P=1"}"#);
        let info = extract(PAGE, &answers).await.unwrap();
        assert_eq!(info.formats[0].protocol, Protocol::Http);
    }

    #[tokio::test]
    async fn embedded_private_track_with_the_key_from_a_script() {
        let page = "https://w.soundcloud.com/player/?url=https%3A//api.soundcloud.com/tracks/soundcloud%253Atracks%253A12&secret_token=s-8P#t=30";
        let home = r#"<script src="https://a-v2.sndcdn.com/assets/1.js"></script>
            <script src="https://a-v2.sndcdn.com/assets/2.js"></script>
            <script src="https://other.example/3.js"></script>"#;
        let script = r#"x={client_id:"wWpjnJprPZHR7iMxKjkXiVEcOEGPrC6t",y:1}"#;
        let body = track(&[transcoding("mp3_0_0", "progressive", "audio/mpeg", "")]);
        let answers = [
            ("https://soundcloud.com/", 200, home),
            ("https://a-v2.sndcdn.com/assets/1.js", 200, script),
            (
                "https://api-v2.soundcloud.com/tracks/12?client_id=wWpjnJprPZHR7iMxKjkXiVEcOEGPrC6t&secret_token=s-8P",
                200,
                &body,
            ),
            (
                "https://api-v2.soundcloud.com/media/mp3_0_0/progressive?client_id=wWpjnJprPZHR7iMxKjkXiVEcOEGPrC6t&secret_token=s-8P",
                200,
                r#"{"url": "https://cf.example/a.mp3"}"#,
            ),
        ];
        let (info, requests) = extract_logged(page, &answers).await;
        assert_eq!(info.unwrap().formats[0].url, "https://cf.example/a.mp3");
        assert_eq!(requests.len(), 5);
    }

    #[tokio::test]
    async fn refusals() {
        let snipped = track(&[transcoding("aac_160k", "hls", AAC, r#", "snipped": true"#)]);
        let protected = track(&[transcoding("aac_160k", "ctr-encrypted-hls", AAC, "")]);
        let blocked = r#"{"kind": "track", "policy": "BLOCK", "media": null}"#;
        for (status, body, error) in [
            (200, snipped.as_str(), ExtractError::LoginRequired),
            (200, &protected, ExtractError::Drm),
            (200, blocked, ExtractError::GeoRestricted),
            (
                200,
                r#"{"kind": "playlist"}"#,
                ExtractError::Unsupported("playlist".to_string()),
            ),
            (403, "", ExtractError::Blocked),
            (404, "{}", ExtractError::NotFound),
        ] {
            let result = extract(PAGE, &[HOME, (RESOLVE, status, body)]).await;
            assert_eq!(result, Err(error));
        }
    }
}
