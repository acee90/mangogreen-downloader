//! Ported from yt-dlp 2026.12.12, `extractor/youtube/_video.py` and `_base.py`.
//!
//! Only the clients whose stream addresses work as they are. The others need the player's
//! JavaScript to be run.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use url::Url;

use super::parse;
use crate::hls::{ByteRange, MediaPlaylist, Segment, parse_codecs};
use crate::{
    Codec, Context, ExtractError, Extractor, Format, MediaInfo, Protocol, Request, Result, page,
};

pub struct YouTube;

/// YouTube slows down requests for more than 10 MiB at once.
const CHUNK: u64 = 4 << 20;

/// One of YouTube's own apps, as which we ask for the streams.
struct Client {
    name: &'static str,
    number: &'static str,
    version: &'static str,
    model: &'static str,
    os: &'static str,
    os_version: &'static str,
    user_agent: &'static str,
}

const BROWSER: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 \
    (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

const VISIONOS: Client = Client {
    name: "VISIONOS",
    number: "101",
    version: "1.02",
    model: "RealityDevice17,1",
    os: "visionOS",
    os_version: "26.5.23O471",
    user_agent: BROWSER,
};

/// Lacks VP9 and AV1, but plays videos made for kids, which visionOS does not.
const IOS_PRODUCER: Client = Client {
    name: "IOS_PRODUCER",
    number: "92",
    version: "0.147.945",
    model: "iPhone16,2",
    os: "iPhone",
    os_version: "18.3.2.22D82",
    user_agent: "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Player {
    #[serde(default)]
    playability_status: Playability,
    #[serde(default)]
    streaming_data: Streams,
    #[serde(default)]
    video_details: Details,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Playability {
    status: String,
    reason: String,
    desktop_legacy_age_gate_reason: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Streams {
    formats: Vec<Stream>,
    adaptive_formats: Vec<Stream>,
    hls_manifest_url: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Details {
    video_id: String,
    title: String,
    length_seconds: Option<String>,
    is_live: bool,
    thumbnail: Thumbnails,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Thumbnails {
    thumbnails: Vec<Thumbnail>,
}

#[derive(Deserialize)]
struct Thumbnail {
    url: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Stream {
    url: Option<String>,
    mime_type: String,
    width: Option<u32>,
    height: Option<u32>,
    bitrate: Option<u64>,
    average_bitrate: Option<u64>,
    content_length: Option<String>,
    approx_duration_ms: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    /// Only live streams have one.
    target_duration_sec: Option<f64>,
    drm_families: Vec<String>,
    /// Sound with a narrower volume range.
    is_drc: bool,
    audio_track: Option<AudioTrack>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AudioTrack {
    display_name: String,
    audio_is_default: bool,
}

fn video_id(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let mut path = url.path_segments()?;
    let id = if host == "youtu.be" || host == "www.youtu.be" {
        path.next()?.to_string()
    } else {
        let is = |site: &str| host == site || host.ends_with(&format!(".{site}"));
        if !is("youtube.com") && !is("youtube-nocookie.com") {
            return None;
        }
        match path.next()? {
            "watch" => url.query_pairs().find(|(key, _)| key == "v")?.1.into(),
            "shorts" | "embed" | "live" | "v" | "e" => path.next()?.to_string(),
            _ => return None,
        }
    };
    let valid = id.len() == 11
        && !["videoseries", "live_stream"].contains(&id.as_str())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    valid.then_some(id)
}

#[async_trait]
impl Extractor for YouTube {
    fn matches(&self, url: &Url) -> bool {
        video_id(url).is_some()
    }

    fn login_page(&self, _: &Url) -> Url {
        parse("https://www.youtube.com/")
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let id = video_id(url).ok_or_else(|| ExtractError::missing("video id"))?;
        let page = Request::get(parse("https://www.youtube.com/watch"))
            .query(&[("v", &id), ("bpctr", "9999999999"), ("has_verified", "1")])
            .header("User-Agent", BROWSER)
            // Skips the question about cookies that visitors from the EU get.
            .header("Cookie", "SOCS=CAI")
            .anonymous();
        let page = ctx.page(page).await?.text;
        // Without it YouTube takes us for a bot.
        let visitor = page::search(r#""(?:VISITOR_DATA|visitorData)":\s*("[^"]+")"#, &page)
            .and_then(|text| serde_json::from_str::<String>(text).ok());

        let mut player = ask(ctx, &VISIONOS, &id, visitor.as_deref()).await?;
        let refused = ["UNPLAYABLE", "ERROR"].contains(&player.playability_status.status.as_str());
        if refused && page.contains("made for kids") {
            let other = ask(ctx, &IOS_PRODUCER, &id, visitor.as_deref()).await?;
            // The first answer explains the problem better than another refusal.
            if other.playability_status.status == "OK" {
                player = other;
            }
        }
        info(ctx, &id, player).await
    }
}

async fn ask(
    ctx: &Context<'_>,
    client: &Client,
    id: &str,
    visitor: Option<&str>,
) -> Result<Player> {
    let body = json!({
        "context": {"client": {
            "clientName": client.name,
            "clientVersion": client.version,
            "deviceMake": "Apple",
            "deviceModel": client.model,
            "userAgent": client.user_agent,
            "osName": client.os,
            "osVersion": client.os_version,
            // `check` reads the English messages.
            "hl": "en",
            "timeZone": "UTC",
            "utcOffsetMinutes": 0,
        }},
        "videoId": id,
        "playbackContext": {"contentPlaybackContext": {"html5Preference": "HTML5_PREF_WANTS"}},
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let api = parse("https://www.youtube.com/youtubei/v1/player?prettyPrint=false");
    let mut request = Request::post_json(api, &body)
        .header("X-YouTube-Client-Name", client.number)
        .header("X-YouTube-Client-Version", client.version)
        .header("Origin", "https://www.youtube.com")
        .header("User-Agent", client.user_agent)
        .anonymous();
    if let Some(visitor) = visitor {
        request = request.header("X-Goog-Visitor-Id", visitor);
    }
    ctx.json(request).await
}

/// Turns YouTube's refusal into an error.
fn check(playability: &Playability) -> Result<()> {
    let reason = playability.reason.to_lowercase();
    let says = |texts: &[&str]| texts.iter().any(|text| reason.contains(text));
    if playability.status == "OK" {
        return Ok(());
    }
    if says(&["not a bot"]) {
        return Err(ExtractError::Blocked);
    }
    if playability.desktop_legacy_age_gate_reason.is_some()
        || playability.status.starts_with("AGE_")
        || says(&["confirm your age", "age-restricted", "inappropriate"])
    {
        return Err(ExtractError::AgeRestricted);
    }
    if says(&["your country", "your location"]) {
        return Err(ExtractError::GeoRestricted);
    }
    Err(match playability.status.as_str() {
        "LOGIN_REQUIRED" => ExtractError::LoginRequired,
        "ERROR" => ExtractError::NotFound,
        "" => ExtractError::missing("playability status"),
        _ if says(&["payment", "members", "purchase", "private"]) => ExtractError::LoginRequired,
        _ => ExtractError::Unsupported(playability.reason.clone()),
    })
}

async fn info(ctx: &Context<'_>, id: &str, player: Player) -> Result<MediaInfo> {
    let details = player.video_details;
    if details.is_live {
        return Err(ExtractError::Live);
    }
    check(&player.playability_status)?;
    // YouTube sometimes answers blocked visitors with another video.
    if details.video_id != id {
        return Err(ExtractError::Blocked);
    }
    let duration = details.length_seconds.and_then(|s| s.parse().ok());

    let data = player.streaming_data;
    let mut streams = data.formats;
    streams.extend(data.adaptive_formats);
    let protected = streams.iter().any(|s| !s.drm_families.is_empty());
    streams.retain(|s| s.is_usable(duration));
    keep_main_sound(&mut streams);
    let mut formats: Vec<Format> = streams.iter().filter_map(Stream::format).collect();

    if formats.is_empty()
        && let Some(url) = data.hls_manifest_url.and_then(|url| Url::parse(&url).ok())
        && !url.path().contains("/n/")
    {
        formats = ctx.hls_formats(Request::get(url).anonymous()).await?;
    }
    if formats.is_empty() {
        return Err(if protected {
            ExtractError::Drm
        } else {
            ExtractError::missing("usable stream")
        });
    }
    Ok(MediaInfo {
        title: details.title,
        thumbnail: details
            .thumbnail
            .thumbnails
            .into_iter()
            .last()
            .map(|t| t.url),
        duration: duration.map(Duration::from_secs),
        formats,
        ..MediaInfo::default()
    })
}

impl Stream {
    fn is_usable(&self, duration: Option<u64>) -> bool {
        let Some(url) = self.url.as_deref().and_then(|url| Url::parse(url).ok()) else {
            return false;
        };
        let length = self
            .approx_duration_ms
            .as_ref()
            .and_then(|ms| ms.parse().ok());
        // Some streams break off early.
        let damaged = duration
            .zip(length)
            .is_some_and(|(whole, ms): (u64, u64)| ms / 1000 < whole / 2);
        // `n` has to be translated by the player's JavaScript.
        let locked = url.query_pairs().any(|(key, _)| key == "n");
        // The higher resolution of these is only computed.
        let upscaled = url
            .query_pairs()
            .any(|(key, value)| key == "xtags" && value.split([':', '&']).any(|tag| tag == "sr=1"));
        !damaged
            && !locked
            && !upscaled
            && !self.is_drc
            && self.kind != "FORMAT_STREAM_TYPE_OTF"
            && self.target_duration_sec.is_none()
            && self.drm_families.is_empty()
    }

    /// How well the sound fits the video: its original language, then YouTube's choice.
    fn sound_rank(&self) -> u8 {
        let Some(track) = &self.audio_track else {
            return 1;
        };
        let name = track.display_name.to_lowercase();
        if name.contains("descriptive") {
            0
        } else if name.contains("original") {
            3
        } else if track.audio_is_default {
            2
        } else {
            1
        }
    }

    fn is_sound(&self) -> bool {
        self.mime_type.starts_with("audio/")
    }

    fn format(&self) -> Option<Format> {
        let url = self.url.clone()?;
        let codecs = page::search(r#"codecs="([^"]+)""#, &self.mime_type);
        let (mut video, audio) = parse_codecs(codecs);
        if self.is_sound() {
            video = Codec::None;
        }
        let size = self.content_length.as_ref().and_then(|n| n.parse().ok());
        Some(Format {
            protocol: size.map_or(Protocol::Http, |size| chunks(&url, size)),
            url,
            width: self.width,
            height: self.height,
            bitrate: self.average_bitrate.or(self.bitrate),
            video,
            audio,
            ..Format::default()
        })
    }
}

/// Drops dubbed and descriptive sound.
fn keep_main_sound(streams: &mut Vec<Stream>) {
    let sounds = streams.iter().filter(|s| s.is_sound());
    let best = sounds.map(Stream::sound_rank).max();
    streams.retain(|s| !s.is_sound() || Some(s.sound_rank()) == best);
}

fn chunks(url: &str, size: u64) -> Protocol {
    let segments = (0..size.div_ceil(CHUNK)).map(|i| Segment {
        url: url.to_string(),
        range: Some(ByteRange {
            offset: i * CHUNK,
            length: CHUNK.min(size - i * CHUNK),
        }),
        key: None,
        init: None,
    });
    Protocol::Segments(MediaPlaylist {
        segments: segments.collect(),
        ..MediaPlaylist::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://youtu.be/jNQXAC9IVRw";
    const WATCH: &str = "https://www.youtube.com/watch";
    const API: &str = "https://www.youtube.com/youtubei/v1/player";
    const HTML: &str = r#"<script>ytcfg.set({"VISITOR_DATA":"abc\u003d"})</script>"#;

    /// Shaped like the answers of 2026-12-30.
    fn answer(streams: &str) -> String {
        format!(
            r#"{{"playabilityStatus": {{"status": "OK", "playableInEmbed": true}},
              "streamingData": {{"expiresInSeconds": "21540", "adaptiveFormats": [{streams}]}},
              "videoDetails": {{"videoId": "jNQXAC9IVRw", "title": "Me at the zoo",
                "lengthSeconds": "19", "isLiveContent": false, "thumbnail": {{"thumbnails": [
                  {{"url": "https://i.ytimg.com/s.jpg", "width": 120}},
                  {{"url": "https://i.ytimg.com/b.jpg", "width": 320}}]}}}}}}"#
        )
    }

    fn refusal(status: &str, reason: &str) -> String {
        json!({"playabilityStatus": {"status": status, "reason": reason}}).to_string()
    }

    async fn streams(streams: &str) -> Result<Vec<Format>> {
        let info = extract(PAGE, &[(WATCH, 200, HTML), (API, 200, &answer(streams))]).await?;
        Ok(info.formats)
    }

    #[tokio::test]
    async fn finds_video_and_sound() {
        let body = answer(
            r#"{"itag": 137, "url": "https://r.googlevideo.com/v?itag=137", "width": 1920,
                "mimeType": "video/mp4; codecs=\"avc1.640028\"", "height": 1080,
                "bitrate": 3236237, "averageBitrate": 2000000, "contentLength": "9000000",
                "approxDurationMs": "18933"},
              {"itag": 251, "url": "https://r.googlevideo.com/v?itag=251",
                "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 108013,
                "contentLength": "255427", "approxDurationMs": "19063"}"#,
        );
        let info = extract(PAGE, &[(WATCH, 200, HTML), (API, 200, &body)])
            .await
            .unwrap();
        assert_eq!(info.title, "Me at the zoo");
        assert_eq!(info.duration, Some(Duration::from_secs(19)));
        assert_eq!(info.thumbnail.as_deref(), Some("https://i.ytimg.com/b.jpg"));
        let [video, sound] = &info.formats[..] else {
            panic!("{:?}", info.formats);
        };
        assert_eq!(video.height, Some(1080));
        assert_eq!(video.video, Codec::Known("avc1.640028".into()));
        assert_eq!((&video.audio, &sound.video), (&Codec::None, &Codec::None));
        assert_eq!(sound.audio, Codec::Known("opus".into()));
        let Protocol::Segments(playlist) = &video.protocol else {
            panic!("one large request would be slowed down");
        };
        let ranges = playlist.segments.iter().map(|s| s.range.unwrap());
        let ranges: Vec<_> = ranges.map(|r| (r.offset, r.length)).collect();
        assert_eq!(
            ranges,
            [
                (0, CHUNK),
                (CHUNK, CHUNK),
                (2 * CHUNK, 9_000_000 - 2 * CHUNK)
            ]
        );
    }

    #[tokio::test]
    async fn unusable_streams_are_left_out() {
        let stream = |query: &str, fields: &str| {
            format!(
                r#"{{"url": "https://r.googlevideo.com/v?{query}", {fields}
                  "mimeType": "video/mp4; codecs=\"avc1.4D400C\""}}"#
            )
        };
        let good = stream("good", r#""approxDurationMs": "18933","#);
        let all = [
            good.as_str(),
            &stream("n=abc", ""),
            &stream("xtags=sr%3D1", ""),
            &stream("short", r#""approxDurationMs": "4000","#),
            &stream("live", r#""targetDurationSec": 5.0,"#),
            &stream("otf", r#""type": "FORMAT_STREAM_TYPE_OTF","#),
            &stream("drm", r#""drmFamilies": ["WIDEVINE"],"#),
            r#"{"signatureCipher": "s=x", "mimeType": "video/mp4"}"#,
        ];
        let found = streams(&all.join(",")).await.unwrap();
        let urls: Vec<_> = found.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(urls, ["https://r.googlevideo.com/v?good"]);
        assert_eq!(streams(all[6]).await, Err(ExtractError::Drm));
        let locked = streams(all[1]).await;
        assert!(matches!(locked, Err(ExtractError::SiteChanged(_))));
    }

    #[tokio::test]
    async fn the_original_language_is_kept() {
        let sound = |name: &str, default: bool, drc: bool| {
            format!(
                r#"{{"url": "https://r.googlevideo.com/{name}", "isDrc": {drc},
                  "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                  "audioTrack": {{"displayName": "{name}", "id": "x.4", "audioIsDefault": {default}}}}}"#
            )
        };
        let names = async |all: &[String]| -> Vec<String> {
            let found = streams(&all.join(",")).await.unwrap();
            found.iter().map(|f| f.url[26..].to_string()).collect()
        };
        let (dub, original) = (
            sound("English", true, false),
            sound("Korean-original", false, false),
        );
        let quiet = sound("Korean-original-drc", false, true);
        let all = [dub.clone(), original, quiet];
        assert_eq!(names(&all).await, ["Korean-original"]);
        let all = [
            sound("German", false, false),
            dub,
            sound("descriptive", false, false),
        ];
        assert_eq!(names(&all).await, ["English"]);
    }

    #[tokio::test]
    async fn videos_for_kids_are_asked_for_again() {
        let refused = refusal("UNPLAYABLE", "This video is not available");
        let answers = |html| [(WATCH, 200, html), (API, 200, refused.as_str())];
        let kids = format!("{HTML}made for kids");
        let (result, requests) = extract_logged(PAGE, &answers(&kids)).await;
        assert!(matches!(result, Err(ExtractError::Unsupported(_))));
        assert_eq!(requests.len(), 3);
        let (_, requests) = extract_logged(PAGE, &answers(HTML)).await;
        assert_eq!(requests.len(), 2);
    }

    #[tokio::test]
    async fn refusals_are_explained() {
        for (status, reason, error) in [
            (
                "LOGIN_REQUIRED",
                "Sign in to confirm you’re not a bot",
                ExtractError::Blocked,
            ),
            (
                "LOGIN_REQUIRED",
                "Sign in to confirm your age",
                ExtractError::AgeRestricted,
            ),
            (
                "LOGIN_REQUIRED",
                "This is a private video",
                ExtractError::LoginRequired,
            ),
            (
                "UNPLAYABLE",
                "This video requires payment to watch",
                ExtractError::LoginRequired,
            ),
            (
                "UNPLAYABLE",
                "The uploader has not made this video available in your country",
                ExtractError::GeoRestricted,
            ),
            ("ERROR", "This video is unavailable", ExtractError::NotFound),
        ] {
            let body = refusal(status, reason);
            let result = extract(PAGE, &[(WATCH, 200, HTML), (API, 200, &body)]).await;
            assert_eq!(result, Err(error), "{reason}");
        }
        let other = answer("").replace("jNQXAC9IVRw", "aaaaaaaaaaa");
        let result = extract(PAGE, &[(WATCH, 200, HTML), (API, 200, &other)]).await;
        assert_eq!(result, Err(ExtractError::Blocked));
        let live = answer("").replace("\"isLiveContent\": false", "\"isLive\": true");
        let result = extract(PAGE, &[(WATCH, 200, HTML), (API, 200, &live)]).await;
        assert_eq!(result, Err(ExtractError::Live));
    }
}
