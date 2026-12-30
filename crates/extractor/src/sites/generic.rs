//! Ported from yt-dlp 2026.12.12, `extractor/generic.py`, reduced to what pages commonly use.

use async_trait::async_trait;
use regex::Regex;
use std::sync::LazyLock;
use url::Url;

use crate::http::referer;
use crate::page::{self, Tag, VideoObject};
use crate::{
    Codec, Context, ExtractError, Extractor, Format, MediaInfo, Protocol, Request, Result, find,
};

pub struct AnyPage;

impl Lead {
    fn is_sound(&self) -> bool {
        matches!(self, Self::Media(sources) if sources.iter().all(|s| s.kind == Kind::Audio))
    }
}

/// How many places to try, and how many versions of one video.
const MAX_LEADS: usize = 10;

/// Where the page's video may be.
#[derive(PartialEq)]
enum Lead {
    /// On a website of its own.
    Embed(Url),
    /// The same video in one or several versions.
    Media(Vec<Source>),
}

#[derive(PartialEq)]
struct Source {
    url: Url,
    kind: Kind,
    height: Option<u32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Hls,
    Dash,
    Video,
    Audio,
}

/// `None` if nothing says that this is media.
fn kind(url: &Url, mime: &str) -> Option<Kind> {
    let mime = mime.to_ascii_lowercase();
    let name = url.path().rsplit('/').next().unwrap_or("");
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    match ext.to_ascii_lowercase().as_str() {
        _ if mime.contains("mpegurl") => Some(Kind::Hls),
        _ if mime.contains("dash+xml") => Some(Kind::Dash),
        "m3u8" => Some(Kind::Hls),
        "mpd" => Some(Kind::Dash),
        "mp4" | "webm" | "mkv" | "mov" | "m4v" | "ogv" | "flv" => Some(Kind::Video),
        "mp3" | "m4a" | "aac" | "ogg" | "opus" | "flac" | "wav" => Some(Kind::Audio),
        _ if mime.starts_with("video/") => Some(Kind::Video),
        _ if mime.starts_with("audio/") => Some(Kind::Audio),
        _ => None,
    }
}

fn join(base: &Url, address: &str) -> Option<Url> {
    let address = address.trim();
    // A template that a script would fill in.
    if ["{{", "${"].iter().any(|mark| address.contains(mark)) {
        return None;
    }
    // An empty address would be the page itself.
    let url = base.join(address).ok().filter(|_| !address.is_empty())?;
    ["http", "https"].contains(&url.scheme()).then_some(url)
}

#[async_trait]
impl Extractor for AnyPage {
    fn matches(&self, _: &Url) -> bool {
        true
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let page = ctx.page(Request::get(url.clone())).await?;
        // Short links lead to websites that we know.
        if page.url != *url && find(&page.url).is_some() {
            return ctx.follow(&page.url, url).await;
        }
        static COMMENT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("valid"));
        let html = COMMENT.replace_all(&page.text, "");
        let video = page::json_ld_video(&html).unwrap_or_default();

        // The first failure explains more than "no video here".
        let mut error = None;
        let mut sound = None;
        let mut sound_error = None;
        let mut has_video = false;
        for lead in leads(&html, &page.url, &video) {
            let is_sound = lead.is_sound();
            let found = match lead {
                Lead::Embed(url) => ctx.follow(&url, &page.url).await,
                Lead::Media(sources) => {
                    let formats = formats(ctx, &page.url, sources).await;
                    formats.map(|formats| info(&html, &page.url, &video, formats))
                }
            };
            match found {
                Ok(info) if info.formats.iter().any(|f| f.video != Codec::None) => {
                    return Ok(info);
                }
                Ok(info) if info.formats.is_empty() => {}
                // It may only be a notification sound.
                Ok(info) => {
                    has_video |= !is_sound && !info.sound_only;
                    sound = sound.or(Some(info));
                }
                Err(e) if is_sound => sound_error = sound_error.or(Some(e)),
                Err(e) => error = error.or(Some(e)),
            }
        }
        match (error, sound) {
            // Sound from elsewhere on the page is no substitute for its video.
            (Some(error), _) => Err(error),
            (None, Some(mut info)) => {
                info.sound_only = !has_video;
                Ok(info)
            }
            (None, None) => Err(sound_error.unwrap_or(ExtractError::NoMedia)),
        }
    }
}

/// The most reliable ones first. A page can hold thousands, so only a few are returned.
fn leads(html: &str, base: &Url, video: &VideoObject) -> Vec<Lead> {
    // An address that may be anything.
    let guess = |address: &str, mime: &str| {
        let url = join(base, address)?;
        if find(&url).is_some() {
            return Some(Lead::Embed(url));
        }
        let kind = kind(&url, mime)?;
        Some(Lead::Media(vec![Source {
            url,
            kind,
            height: None,
        }]))
    };
    let named = [&video.content_url, &video.embed_url];
    let named = named.into_iter().flatten().filter_map(|a| guess(a, ""));

    let frames = page::tags("iframe|embed", html).filter_map(|frame| {
        let addresses = ["src", "data-src", "data-lazy-src"];
        let mut urls = addresses
            .iter()
            .filter_map(|name| join(base, frame.get(name)?));
        urls.find(|url| find(url).is_some()).map(Lead::Embed)
    });

    // Scripts contain unfinished tags like `<video src="' + url + '">`.
    static SCRIPT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<script\b.*?</script>").expect("valid"));
    let visible = SCRIPT.replace_all(html, "");
    let players = page::tags("video|audio", &visible)
        .take(MAX_LEADS)
        .map(|tag| player_sources(&tag, base))
        .filter(|sources| !sources.is_empty())
        .map(Lead::Media);

    let metas = [
        ("og:video:secure_url", "og:video:type"),
        ("og:video:url", "og:video:type"),
        ("og:video", "og:video:type"),
        (
            "twitter:player:stream",
            "twitter:player:stream:content_type",
        ),
        ("twitter:player", ""),
        ("og:audio", "og:audio:type"),
    ];
    let metas = metas.into_iter().flat_map(|(address, mime)| {
        // With several addresses it is not clear which one the type belongs to.
        let mime = match page::metas(html, address).nth(1) {
            None => page::meta(html, mime).unwrap_or_default(),
            Some(_) => String::new(),
        };
        page::metas(html, address).filter_map(move |a| guess(&a, &mime))
    });

    let all = named
        .chain(frames)
        .chain(players)
        .chain(player_settings(html, base))
        .chain(metas);
    let mut leads = Vec::new();
    for lead in all {
        if !leads.contains(&lead) {
            leads.push(lead);
        }
        if leads.len() == MAX_LEADS {
            break;
        }
    }
    leads
}

/// The sources of a `<video>` or `<audio>` tag.
fn player_sources(player: &Tag, base: &Url) -> Vec<Source> {
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)</?(?:video|audio)\b").expect("valid"));
    let end = END.find(player.rest).map_or(0, |end| end.start());
    let children: Vec<Tag> = page::tags("source", &player.rest[..end])
        .take(MAX_LEADS)
        .collect();
    std::iter::once(player)
        .chain(&children)
        .filter_map(|tag| {
            let url = join(base, tag.get("src").or(tag.get("data-src"))?)?;
            let mime = tag.get("type").unwrap_or("");
            // The tag alone says that this is media, whatever the address looks like.
            let default = match player.name.as_str() {
                "audio" => Kind::Audio,
                _ => Kind::Video,
            };
            let height = ["res", "size", "label", "title"].iter().find_map(|name| {
                page::search(r"^(\d{3,4})[pP]?\b", tag.get(name)?)?
                    .parse()
                    .ok()
            });
            Some(Source {
                kind: kind(&url, mime).unwrap_or(default),
                url,
                height,
            })
        })
        .collect()
}

/// The settings of JW Player, video.js and others.
fn player_settings<'a>(html: &'a str, base: &'a Url) -> impl Iterator<Item = Lead> + 'a {
    static LIST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)\bsources["']?\s*:\s*\[(.*?)\]"#).expect("valid"));
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)\b(?:file|src|video_?url|hls(?:_?url)?)["']?\s*:\s*["']([^"'<>\s]+?\.(?:m3u8|mpd|mp4|webm)(?:\?[^"'<>\s]*)?)["']"#,
        )
        .expect("valid")
    });
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(?:label|res)["']?\s*:\s*["']?(\d{3,4})"#).expect("valid")
    });
    let source = |address: &str, height| {
        // Resolves `\/` and `\u0026`.
        let address: String = serde_json::from_str(&format!("\"{address}\"")).ok()?;
        let url = join(base, &page::unescape(&address))?;
        let kind = kind(&url, "")?;
        Some(Source { url, kind, height })
    };
    let lists = LIST.captures_iter(html).map(move |list| {
        let entries = list.get(1).map_or("", |m| m.as_str()).split('}');
        let sources = entries.filter_map(|entry| {
            let label = LABEL.captures(entry);
            let height = label.and_then(|label| label[1].parse().ok());
            source(&ADDRESS.captures(entry)?[1], height)
        });
        Lead::Media(sources.take(MAX_LEADS).collect())
    });
    let lists = lists.filter(|lead| *lead != Lead::Media(Vec::new()));
    let single = ADDRESS.captures_iter(html);
    let single = single.filter_map(move |c| Some(Lead::Media(vec![source(&c[1], None)?])));
    lists.chain(single)
}

/// The formats of all sources that work.
async fn formats(ctx: &Context<'_>, page: &Url, sources: Vec<Source>) -> Result<Vec<Format>> {
    let mut formats = Vec::new();
    let mut error = None;
    // The engine takes the last of equal formats, but browsers prefer the first.
    for source in sources.into_iter().rev() {
        let referer = referer(page, &source.url);
        let request = Request::get(source.url.clone()).header("Referer", &referer);
        let found = match source.kind {
            Kind::Hls => ctx.hls_formats(request).await,
            Kind::Dash => ctx.dash_formats(request).await,
            kind => Ok(vec![Format {
                url: source.url.to_string(),
                protocol: Protocol::Http,
                height: source.height,
                video: match kind {
                    Kind::Audio => Codec::None,
                    _ => Codec::Unknown,
                },
                ..Format::default()
            }]),
        };
        match found {
            Ok(found) => formats.extend(found.into_iter().map(|mut format| {
                let referer = ("Referer".to_string(), referer.clone());
                format.headers.push(referer);
                format
            })),
            Err(e) => error = error.or(Some(e)),
        }
    }
    match error {
        Some(e) if formats.is_empty() => Err(e),
        _ => Ok(formats),
    }
}

fn info(html: &str, base: &Url, video: &VideoObject, formats: Vec<Format>) -> MediaInfo {
    let poster = || page::tags("video", html).find_map(|tag| tag.get("poster").map(str::to_string));
    let thumbnail = page::meta(html, "og:image")
        .or_else(|| video.thumbnail.clone())
        .or_else(poster);
    MediaInfo {
        title: page::meta(html, "og:title")
            .or_else(|| video.name.clone())
            .or_else(|| page::title(html))
            .unwrap_or_default(),
        thumbnail: thumbnail.and_then(|t| Some(join(base, &t)?.to_string())),
        duration: video.duration,
        formats,
        ..MediaInfo::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::extract_with;

    const PAGE: &str = "https://news.example/story/1";

    async fn extract(html: &str, others: &[(&str, u16, &str)]) -> Result<MediaInfo> {
        let answers = [&[(PAGE, 200, html)], others].concat();
        extract_with(&AnyPage, PAGE, &answers).await.0
    }

    async fn urls(html: &str) -> Vec<String> {
        let info = extract(html, &[]).await.unwrap();
        info.formats.into_iter().map(|f| f.url).collect()
    }

    #[tokio::test]
    async fn player_tags() {
        let html = r#"<title>News | Fire</title><!-- <video src="/old.mp4"></video> -->
            <video poster="/p.jpg" src="blob:https://news.example/x">
              <source src="/v?id=1&amp;q=hd" type="video/mp4" label="720p"></source>
              <source src="//cdn.example/360.mp4" size="360"></video>
            <video src="/other.mp4"></video>"#;
        let info = extract(html, &[]).await.unwrap();
        assert_eq!(info.title, "News | Fire");
        assert_eq!(
            info.thumbnail.as_deref(),
            Some("https://news.example/p.jpg")
        );
        let found: Vec<_> = info
            .formats
            .iter()
            .map(|f| (f.url.as_str(), f.height))
            .collect();
        assert_eq!(
            found,
            [
                ("https://cdn.example/360.mp4", Some(360)),
                ("https://news.example/v?id=1&q=hd", Some(720)),
            ]
        );
        assert_eq!(info.formats[1].headers, [("Referer".into(), PAGE.into())]);
        let sound = extract("<audio src='/a'></audio>", &[]).await.unwrap();
        assert_eq!(sound.formats[0].video, Codec::None);
        assert!(sound.sound_only && !info.sound_only);
    }

    #[tokio::test]
    async fn structured_data_and_settings() {
        let html = r#"<script type="application/ld+json">{"@type": "VideoObject", "name": "Fire",
            "duration": "PT5S", "contentUrl": "https://cdn.example/a.mp4"}</script>
            <video src="/ad.mp4"></video>"#;
        assert_eq!(urls(html).await, ["https://cdn.example/a.mp4"]);
        let html = r#"<script>jwplayer("x").setup({"file":"https:\/\/cdn.example\/b.mp4?a=1\u0026b=2",
            image: "c.jpg"})</script>"#;
        assert_eq!(urls(html).await, ["https://cdn.example/b.mp4?a=1&b=2"]);
        let html = "<meta property='og:video' content='https://cdn.example/play?id=1'>";
        assert_eq!(extract(html, &[]).await, Err(ExtractError::NoMedia));
        let html = format!("{html}<meta property='og:video:type' content='video/mp4'>");
        assert_eq!(urls(&html).await, ["https://cdn.example/play?id=1"]);
    }

    #[tokio::test]
    async fn misleading_pages() {
        // Tags inside scripts and templates, a sound effect, and an escaped address.
        let html = r#"<script>x = '<video src="' + url + '"></video>'; y = {file:
              "https:\u002F\u002Fcdn.example\u002Fa.mp4"}</script>
            <video src="{{ url }}"></video><audio src="/ding.mp3"></audio>"#;
        assert_eq!(urls(html).await, ["https://cdn.example/a.mp4"]);

        let html = r#"setup({sources: [{file: "/360.mp4", label: "360p"},
            {label: "1080p", file: "/1080.mp4"}]})"#;
        let info = extract(html, &[]).await.unwrap();
        let heights: Vec<_> = info.formats.iter().map(|f| f.height).collect();
        assert_eq!(heights, [Some(1080), Some(360)]);

        let html = "<meta property='og:video' content='/player'>
            <meta property='og:video:type' content='text/html'>
            <meta property='og:video' content='/v.mp4'>";
        assert_eq!(urls(html).await, ["https://news.example/v.mp4"]);
    }

    #[tokio::test]
    async fn huge_pages_cause_few_requests() {
        let html: String = (0..20_000)
            .map(|i| format!("<video><source src=/{i}.m3u8>"))
            .collect();
        let (result, requests) = extract_with(&AnyPage, PAGE, &[(PAGE, 200, &html)]).await;
        assert_eq!(result, Err(ExtractError::NotFound));
        assert_eq!(requests.len(), 1 + MAX_LEADS);
    }

    #[tokio::test]
    async fn playlists_are_opened() {
        let html = "<video src='/live/a.m3u8'></video>";
        let missing = extract(html, &[]).await;
        assert_eq!(missing, Err(ExtractError::NotFound));
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9,RESOLUTION=1280x720\n720.m3u8\n";
        let answers = [("https://news.example/live/a.m3u8", 200, master)];
        let info = extract(html, &answers).await.unwrap();
        assert_eq!(info.formats[0].url, "https://news.example/live/720.m3u8");
        assert_eq!(info.formats[0].headers.len(), 1);
    }

    #[tokio::test]
    async fn embeds_of_supported_websites() {
        let api = "https://ajax.streamable.com/videos/dnd1";
        let answer =
            r#"{"status": 2, "title": "Goal", "files": {"mp4": {"url": "//c.example/a"}}}"#;
        let html = "<iframe src='https://ads.example/'></iframe>
            <iframe src='about:blank' data-src='//streamable.com/e/dnd1'></iframe>";
        let info = extract(html, &[(api, 200, answer)]).await.unwrap();
        assert_eq!(info.title, "Goal");
        assert_eq!(extract(html, &[]).await, Err(ExtractError::NotFound));
        // The next lead helps when one fails.
        let html = format!("{html}<video src='/v.mp4'></video>");
        assert_eq!(urls(&html).await, ["https://news.example/v.mp4"]);
    }
}
