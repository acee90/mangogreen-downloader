//! Ported from yt-dlp 2026.12.12, `extractor/reddit.py`.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::{
    Codec, Context, ExtractError, Extractor, Format, MediaInfo, Request, Result,
    page::{search, unescape},
};

pub struct Reddit;

/// Agrees to see adult and "gated" communities.
const CONSENT: &str = "over18=1; _options=%7B%22pref_gated_sr_optin%22%3A%20true%7D";

#[derive(Deserialize)]
struct Post {
    #[serde(default)]
    title: String,
    /// Where the title leads: a website, a file or the post itself.
    #[serde(default)]
    url: String,
    media: Option<Media>,
    secure_media: Option<Media>,
    #[serde(default)]
    crosspost_parent_list: Vec<Post>,
    preview: Option<Preview>,
    /// Pictures and videos inside the text.
    media_metadata: Option<BTreeMap<String, Value>>,
}

#[derive(Deserialize)]
struct Media {
    reddit_video: Option<Video>,
}

#[derive(Deserialize)]
struct Video {
    dash_url: Option<String>,
    hls_url: Option<String>,
    /// The picture without the sound.
    fallback_url: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    duration: Option<f64>,
}

#[derive(Deserialize)]
struct Preview {
    #[serde(default)]
    images: Vec<Value>,
}

/// The post's path up to its id.
fn post(url: &Url) -> Option<&str> {
    id(
        r"(?:[\w-]+\.)?reddit(?:media)?\.com/((?:(?:r|user)/[^/]+/)?comments/[^/?#&]+)",
        url,
    )
}

/// The app shares short links.
fn is_share_link(url: &Url) -> bool {
    id(r"(?:[\w-]+\.)?reddit\.com/((?:r|u|user)/[^/]+/s/\w+)", url).is_some()
}

#[async_trait]
impl Extractor for Reddit {
    fn matches(&self, url: &Url) -> bool {
        post(url).is_some() || is_share_link(url)
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        // Visitors need a cookie from the website, and only the old one gives it to everybody.
        let old = Request::get(parse("https://old.reddit.com/")).anonymous();
        let visitor = ctx.send(old).await.map(|r| r.cookies).unwrap_or_default();
        let mut cookies = visitor.join("; ");
        if !cookies.is_empty() {
            cookies.push_str("; ");
        }
        cookies.push_str(CONSENT);
        let get = |url: Url| Request::get(url).header("Cookie", &cookies);

        let mut url = url.clone();
        if is_share_link(&url) {
            let response = ctx.send(get(url)).await?;
            if response.status != 200 && post(&response.url).is_none() {
                return Err(match response.status {
                    403 => ExtractError::Blocked,
                    status => ExtractError::from_status(status),
                });
            }
            url = response.url;
        }
        let path = post(&url).ok_or(ExtractError::NotFound)?;
        let api = parse(&format!("https://www.reddit.com/{path}/.json?raw_json=1"));
        let response = ctx.send(get(api)).await?;
        let answer: Value = serde_json::from_slice(&response.body).unwrap_or_default();
        match response.status {
            200 => {}
            403 => {
                return Err(match answer["reason"].as_str() {
                    // Private, or only for accounts that agreed to see it.
                    Some(_) => ExtractError::LoginRequired,
                    None => ExtractError::Blocked,
                });
            }
            status => return Err(ExtractError::from_status(status)),
        }
        let data = &answer[0]["data"]["children"][0]["data"];
        let post = Post::deserialize(data).map_err(|_| ExtractError::missing("post"))?;
        info(ctx, &url, post).await
    }
}

async fn info(ctx: &Context<'_>, page: &Url, post: Post) -> Result<MediaInfo> {
    let mut images = post.preview.iter().flat_map(|p| &p.images);
    let thumbnail = images.find_map(|image| image["source"]["url"].as_str());
    let mut info = MediaInfo {
        title: unescape(&post.title),
        thumbnail: thumbnail.map(unescape),
        ..MediaInfo::default()
    };
    let video = std::iter::once(&post)
        .chain(&post.crosspost_parent_list)
        .flat_map(|post| [&post.secure_media, &post.media])
        .find_map(|media| media.as_ref()?.reddit_video.as_ref());
    if let Some(video) = video {
        info.duration = video
            .duration
            .and_then(|d| Duration::try_from_secs_f64(d).ok());
        info.formats = formats(ctx, video).await?;
        return Ok(info);
    }

    let mut in_text = post.media_metadata.iter().flat_map(BTreeMap::values);
    if let Some(media) = in_text.find(|media| media["e"] == "RedditVideo") {
        let text = |name: &str| media[name].as_str().map(str::to_string);
        let video = Video {
            dash_url: text("dashUrl"),
            hls_url: text("hlsUrl"),
            fallback_url: None,
            width: None,
            height: None,
            duration: None,
        };
        info.formats = formats(ctx, &video).await?;
        return Ok(info);
    }

    let link = Url::parse(&unescape(&post.url)).map_err(|_| ExtractError::NoMedia)?;
    if link.host_str() == Some("v.redd.it") {
        return Err(ExtractError::Unsupported("video not ready".to_string()));
    }
    if link.path().ends_with(".mp4") || link.path().ends_with(".webm") {
        info.formats.push(Format {
            url: link.to_string(),
            ..Format::default()
        });
        return Ok(info);
    }
    ctx.follow(&link, page).await
}

async fn formats(ctx: &Context<'_>, video: &Video) -> Result<Vec<Format>> {
    let fallback = video.fallback_url.as_deref();
    let folder = fallback.and_then(|url| search(r"^(https?://v\.redd\.it/[^/?#&]+/)", url));
    let manifest = |url: &Option<String>, name: &str| {
        let url = match url {
            Some(url) => unescape(url),
            None => format!("{}{name}", folder?),
        };
        Some(Request::get(Url::parse(&url).ok()?))
    };
    let mut error = ExtractError::missing("video address");
    if let Some(request) = manifest(&video.dash_url, "DASHPlaylist.mpd") {
        match ctx.dash_formats(request).await {
            Ok(formats) => return Ok(formats),
            Err(e) => error = e,
        }
    }
    if let Some(request) = manifest(&video.hls_url, "HLSPlaylist.m3u8") {
        match ctx.hls_formats(request).await {
            Ok(formats) if !formats.is_empty() => return Ok(formats),
            Ok(_) => {}
            Err(e) => error = e,
        }
    }
    let url = fallback.ok_or(error)?;
    Ok(vec![Format {
        url: unescape(url),
        width: video.width,
        height: video.height,
        audio: Codec::None,
        ..Format::default()
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::extract;

    const PAGE: &str = "https://old.reddit.com/r/videos/comments/6rrwyj/title/?utm=1";
    const API: &str = "https://www.reddit.com/r/videos/comments/6rrwyj/.json";
    const MPD: &str = r#"<MPD mediaPresentationDuration="PT12S"><Period>
        <AdaptationSet contentType="video"><Representation id="v" bandwidth="9" width="1280"
          height="720" codecs="avc1.4d401f" mimeType="video/mp4"><BaseURL>DASH_720.mp4</BaseURL>
          </Representation></AdaptationSet>
        <AdaptationSet contentType="audio"><Representation id="a" bandwidth="1"
          codecs="mp4a.40.2" mimeType="audio/mp4"><BaseURL>DASH_AUDIO_128.mp4</BaseURL>
          </Representation></AdaptationSet></Period></MPD>"#;

    fn answer(post: &str) -> String {
        format!(
            r#"[{{"kind": "Listing", "data": {{"children": [{{"kind": "t3", "data": {post}}}]}}}}, {{}}]"#
        )
    }

    const VIDEO: &str = r#"{"reddit_video": {"duration": 12, "width": 1280, "height": 720,
        "fallback_url": "https://v.redd.it/x/DASH_720.mp4?source=fallback",
        "dash_url": "https://v.redd.it/x/DASHPlaylist.mpd?a=1&amp;v=1", "is_gif": false}}"#;

    #[tokio::test]
    async fn own_videos() {
        let own = format!(
            r#"{{"title": "A &amp; B", "url": "https://v.redd.it/x", "secure_media": {VIDEO},
              "preview": {{"images": [{{"source": {{"url": "https://i.example/1.jpg?a&amp;b"}}}}]}}}}"#
        );
        let shared = format!(
            r#"{{"title": "A &amp; B", "url": "https://v.redd.it/x", "media": null,
              "preview": {{"images": [{{"source": {{}}}}]}},
              "crosspost_parent_list": [{{"media": {VIDEO}}}]}}"#
        );
        for post in [&own, &shared] {
            let body = answer(post);
            let mpd = "https://v.redd.it/x/DASHPlaylist.mpd?a=1&v=1";
            let answers = [(API, 200, body.as_str()), (mpd, 200, MPD)];
            let info = extract(PAGE, &answers).await.unwrap();
            assert_eq!(info.title, "A & B");
            assert_eq!(info.duration, Some(Duration::from_secs(12)));
            let urls: Vec<_> = info.formats.iter().map(|f| f.url.as_str()).collect();
            assert_eq!(
                urls,
                [
                    "https://v.redd.it/x/DASH_720.mp4",
                    "https://v.redd.it/x/DASH_AUDIO_128.mp4"
                ]
            );
            // Without the manifest there is still the picture.
            let info = extract(PAGE, &answers[..1]).await.unwrap();
            assert_eq!(info.formats[0].audio, Codec::None);
        }
    }

    #[tokio::test]
    async fn links_and_texts() {
        let link = answer(r#"{"title": "Goal", "url": "https://streamable.com/dnd1"}"#);
        let api = "https://ajax.streamable.com/videos/dnd1";
        let video = r#"{"status": 2, "title": "G", "files": {"mp4": {"url": "//c.example/a"}}}"#;
        let info = extract(PAGE, &[(API, 200, &link), (api, 200, video)]).await;
        assert_eq!(info.unwrap().formats[0].url, "https://c.example/a");

        let text = answer(
            r#"{"title": "Two", "url": "https://www.reddit.com/r/videos/comments/6rrwyj/title/",
              "media_metadata": {"a": {"e": "Image"}, "b": {"e": "RedditVideo",
                "dashUrl": "https://v.redd.it/b.mpd", "hlsUrl": "https://v.redd.it/b.m3u8"}}}"#,
        );
        let mpd = ("https://v.redd.it/b.mpd", 200, MPD);
        let info = extract(PAGE, &[(API, 200, &text), mpd]).await.unwrap();
        assert_eq!(info.formats.len(), 2);

        // A post that links to itself ends too.
        let own = r#"{"url": "https://www.reddit.com/r/videos/comments/6rrwyj/title/"}"#;
        for post in [own, r#"{"url": "https://i.redd.it/x.jpg"}"#] {
            let result = extract(PAGE, &[(API, 200, &answer(post))]).await;
            assert_eq!(result, Err(ExtractError::NoMedia));
        }
    }

    #[tokio::test]
    async fn guessed_manifest_and_blocked_share_link() {
        let body = answer(
            r#"{"media": {"reddit_video": {"fallback_url": "https://v.redd.it/x/DASH_720.mp4"}}}"#,
        );
        let mpd = ("https://v.redd.it/x/DASHPlaylist.mpd", 200, MPD);
        let info = extract(PAGE, &[(API, 200, &body), mpd]).await.unwrap();
        assert_eq!(info.formats.len(), 2);

        let share = "https://www.reddit.com/r/videos/s/AbC123";
        let result = extract(share, &[(share, 403, "")]).await;
        assert_eq!(result, Err(ExtractError::Blocked));
    }

    #[tokio::test]
    async fn refusals() {
        for (status, body, error) in [
            (403, r#"{"reason": "private"}"#, ExtractError::LoginRequired),
            (403, "<html>blocked</html>", ExtractError::Blocked),
            (404, "{}", ExtractError::NotFound),
        ] {
            let result = extract(PAGE, &[(API, status, body)]).await;
            assert_eq!(result, Err(error));
        }
    }
}
