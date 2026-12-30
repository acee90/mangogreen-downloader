//! Ported from yt-dlp 2026.12.12, `extractor/twitter.py`.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;

use super::{id, parse};
use crate::page::{self, unescape};
use crate::{Codec, Context, ExtractError, Extractor, Format, MediaInfo, Request, Result};

/// Formerly Twitter.
pub struct X;

/// Of the website itself, the same for every visitor.
const BEARER: &str = "Bearer AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";
/// The name of the query changes when the website changes it.
const POST_QUERY: &str = "https://x.com/i/api/graphql/2ICDjqPd81tulZcYrtpTuQ/TweetResultByRestId";

#[derive(Deserialize)]
struct Media {
    #[serde(rename = "type")]
    kind: Option<String>,
    media_url_https: Option<String>,
    video_info: Option<VideoInfo>,
}

#[derive(Deserialize)]
struct VideoInfo {
    duration_millis: Option<u64>,
    variants: Option<Vec<Variant>>,
}

#[derive(Deserialize)]
struct Variant {
    url: Option<String>,
    content_type: Option<String>,
    bitrate: Option<u64>,
}

fn post_id(url: &Url) -> Option<&str> {
    id(
        r"(?:(?:www|m|mobile)\.)?(?:twitter|x)\.com/(?:(?:i/web|[^/?#]+)/status|statuses)/(\d+)(?:[/?#]|$)",
        url,
    )
}

/// Which of the post's pictures and videos the address names, counted from 1.
fn chosen(url: &Url) -> Option<usize> {
    page::search(r"/\d+/(?:video|photo)/(\d+)", url.path())?
        .parse()
        .ok()
}

#[async_trait]
impl Extractor for X {
    fn matches(&self, url: &Url) -> bool {
        post_id(url).is_some()
    }

    fn login_page(&self, _: &Url) -> Url {
        parse("https://x.com/")
    }

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo> {
        let id = post_id(url).ok_or_else(|| ExtractError::missing("post id"))?;
        let post = load(ctx, id).await?;
        let original = &post["legacy"]["retweeted_status_result"]["result"];
        let post = if original.is_object() {
            visible(original)?
        } else {
            &post
        };

        let quoted = &post["quoted_status_result"]["result"];
        let quoted = quoted.get("tweet").unwrap_or(quoted);
        let mut media: Vec<Media> = [post, quoted].into_iter().flat_map(media_of).collect();
        let is_video = |media: &Media| media.kind.as_deref() != Some("photo");
        let video = match chosen(url) {
            Some(number) => (1..=media.len())
                .contains(&number)
                .then(|| media.swap_remove(number - 1))
                .filter(is_video),
            None => media.into_iter().find(is_video),
        };
        if let Some(video) = video {
            return Ok(MediaInfo {
                title: title(post),
                thumbnail: video.media_url_https.clone(),
                duration: video
                    .video_info
                    .as_ref()
                    .and_then(|info| info.duration_millis)
                    .map(Duration::from_millis),
                formats: formats(ctx, video).await?,
                ..MediaInfo::default()
            });
        }

        if chosen(url).is_some() {
            return Err(ExtractError::NoMedia);
        }
        let card = post["card"]["legacy"]["name"].as_str().unwrap_or("");
        if card.ends_with(":broadcast") || card.ends_with(":audiospace") {
            return Err(ExtractError::Unsupported("X broadcast".to_string()));
        }
        let link = post["legacy"]["entities"]["urls"][0]["expanded_url"].as_str();
        let link = link.and_then(|link| Url::parse(link).ok());
        ctx.follow(&link.ok_or(ExtractError::NoMedia)?, url).await
    }
}

/// Asks as a visitor without an account, like the website does before a login.
async fn load(ctx: &Context<'_>, id: &str) -> Result<Value> {
    #[derive(Deserialize)]
    struct Guest {
        guest_token: String,
    }
    let activate = parse("https://api.x.com/1.1/guest/activate.json");
    let request = Request::post_form(activate, &[])
        .anonymous()
        .header("Authorization", BEARER);
    let guest: Guest = answer(ctx, request).await?;

    let variables = json!({
        "tweetId": id,
        "withCommunity": false,
        "includePromotedContent": false,
        "withVoice": false,
    });
    // The server insists on an answer for each of these.
    let features = json!({
        "creator_subscriptions_tweet_preview_api_enabled": true,
        "tweetypie_unmention_optimization_enabled": true,
        "responsive_web_edit_tweet_api_enabled": true,
        "graphql_is_translatable_rweb_tweet_is_translatable_enabled": true,
        "view_counts_everywhere_api_enabled": true,
        "longform_notetweets_consumption_enabled": true,
        "responsive_web_twitter_article_tweet_consumption_enabled": false,
        "tweet_awards_web_tipping_enabled": false,
        "freedom_of_speech_not_reach_fetch_enabled": true,
        "standardized_nudges_misinfo": true,
        "tweet_with_visibility_results_prefer_gql_limited_actions_policy_enabled": true,
        "longform_notetweets_rich_text_read_enabled": true,
        "longform_notetweets_inline_media_enabled": true,
        "responsive_web_graphql_exclude_directive_enabled": true,
        "verified_phone_label_enabled": false,
        "responsive_web_media_download_video_enabled": false,
        "responsive_web_graphql_skip_user_profile_image_extensions_enabled": false,
        "responsive_web_graphql_timeline_navigation_enabled": true,
        "responsive_web_enhance_cards_enabled": false,
    });
    let request = Request::get(parse(POST_QUERY))
        .anonymous()
        .header("Authorization", BEARER)
        .header("x-guest-token", &guest.guest_token)
        .query(&[
            ("variables", &variables.to_string()),
            ("features", &features.to_string()),
            ("fieldToggles", r#"{"withArticleRichContentState":false}"#),
        ]);
    let data: Value = answer(ctx, request).await?;
    let result = &data["data"]["tweetResult"]["result"];
    if result.is_null() {
        return Err(match data["errors"][0]["message"].as_str() {
            Some(e) if e.to_lowercase().contains("not authorized") => ExtractError::LoginRequired,
            Some(e) => ExtractError::SiteChanged(e.to_string()),
            None if data["data"].is_object() => ExtractError::NotFound,
            None => ExtractError::missing("post"),
        });
    }
    visible(result).cloned()
}

async fn answer<T: serde::de::DeserializeOwned>(ctx: &Context<'_>, request: Request) -> Result<T> {
    match ctx.json(request).await {
        Err(ExtractError::Http(403 | 429)) => Err(ExtractError::Blocked),
        // About the interface: posts that do not exist have an answer of their own.
        Err(ExtractError::NotFound) => Err(ExtractError::missing("interface")),
        result => result,
    }
}

/// The post itself, or why visitors may not see it.
fn visible(result: &Value) -> Result<&Value> {
    match result["__typename"].as_str() {
        Some("TweetWithVisibilityResults") => Ok(&result["tweet"]),
        // Mostly posts that are only for adults.
        Some("TweetTombstone") => Err(ExtractError::LoginRequired),
        Some("TweetUnavailable") => Err(match result["reason"].as_str() {
            Some("NsfwLoggedOut" | "NsfwViewerHasNoStatedAge") => ExtractError::AgeRestricted,
            Some("Protected") => ExtractError::LoginRequired,
            _ => ExtractError::NotFound,
        }),
        _ => Ok(result),
    }
}

fn media_of(post: &Value) -> Vec<Media> {
    let list = post["legacy"]["extended_entities"]["media"].as_array();
    list.into_iter()
        .flatten()
        .filter_map(|media| Media::deserialize(media).ok())
        .collect()
}

/// The author and the text without the links at its end.
fn title(post: &Value) -> String {
    let user = &post["core"]["user_results"]["result"];
    let name = user["legacy"]["name"]
        .as_str()
        .or(user["core"]["name"].as_str())
        .unwrap_or("");
    let text = unescape(post["legacy"]["full_text"].as_str().unwrap_or(""));
    let is_link = |word: &str| {
        ["https://t.co/", "http://t.co/"]
            .iter()
            .any(|l| word.starts_with(l))
    };
    let words = text.split_whitespace();
    let text: Vec<&str> = words.filter(|word| !is_link(word)).collect();
    let parts = [name.trim(), &text.join(" ")];
    let parts: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join(" - ")
}

async fn formats(ctx: &Context<'_>, media: Media) -> Result<Vec<Format>> {
    let variants = media.video_info.and_then(|info| info.variants);
    let (files, playlists): (Vec<_>, Vec<_>) = variants
        .into_iter()
        .flatten()
        .filter_map(|variant| Some((Url::parse(variant.url.as_ref()?).ok()?, variant)))
        .partition(|(_, variant)| variant.content_type.as_deref() == Some("video/mp4"));
    let mut formats: Vec<Format> = files
        .into_iter()
        .map(|(url, variant)| {
            let side = |pattern| page::search(pattern, url.path())?.parse().ok();
            let is_hevc = url.path().contains("/hevc/") || url.path().contains("/hvc1/");
            Format {
                width: side(r"/(\d+)x\d+/"),
                height: side(r"/\d+x(\d+)/"),
                bitrate: variant.bitrate.filter(|bitrate| *bitrate > 0),
                video: Codec::Known(if is_hevc { "hvc1" } else { "avc1" }.to_string()),
                url: url.into(),
                ..Format::default()
            }
        })
        .collect();
    for (url, _) in playlists {
        match ctx.hls_formats(Request::get(url).anonymous()).await {
            Ok(found) => formats.extend(found),
            // The files are usually the same streams.
            Err(_) if !formats.is_empty() => {}
            Err(e) => return Err(e),
        }
    }
    if formats.is_empty() {
        return Err(ExtractError::missing("video file"));
    }
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{extract, extract_logged};

    const PAGE: &str = "https://x.com/a/status/1577719286659006464";
    const GUEST: (&str, u16, &str) = (
        "https://api.x.com/1.1/guest/activate.json",
        200,
        r#"{"guest_token": "1"}"#,
    );

    fn video(name: &str) -> String {
        format!(
            r#"{{"type": "video", "media_url_https": "https://i.example/{name}.jpg", "video_info": {{
              "duration_millis": 1500, "variants": [
                {{"content_type": "application/x-mpegURL", "url": "https://v.example/{name}.m3u8"}},
                {{"content_type": "video/mp4", "bitrate": 2176000,
                  "url": "https://v.example/pu/vid/720x1280/{name}.mp4?tag=12"}}]}}}}"#
        )
    }

    fn post(legacy: &str, more: &str) -> String {
        format!(
            r#"{{"data": {{"tweetResult": {{"result": {{"__typename": "Tweet",
              "core": {{"user_results": {{"result": {{"legacy": {{"name": "Ann"}}}}}}}},
              "legacy": {{"full_text": "Q&amp;A\nnow http://t.co/y https://t.co/x", {legacy}}}{more}}}}}}}}}"#
        )
    }

    async fn get(address: &str, body: &str) -> Result<MediaInfo> {
        extract(address, &[GUEST, (POST_QUERY, 200, body)]).await
    }

    #[tokio::test]
    async fn finds_the_video() {
        let media = format!(
            r#""extended_entities": {{"media": [{{"type": "photo"}}, {}, {}]}}"#,
            video("one"),
            video("two")
        );
        let body = post(&media, "");
        let (info, requests) =
            extract_logged(PAGE, &[GUEST, (POST_QUERY, 200, body.as_str())]).await;
        let info = info.unwrap();
        assert_eq!(info.title, "Ann - Q&A now");
        assert_eq!(info.duration, Some(Duration::from_millis(1500)));
        assert_eq!(info.formats.len(), 1);
        assert_eq!(
            (info.formats[0].width, info.formats[0].height),
            (Some(720), Some(1280))
        );
        assert!(info.formats[0].url.contains("one"));
        assert!(requests[1].as_str().contains("1577719286659006464"));

        let second = get(&format!("{PAGE}/video/3"), &body).await.unwrap();
        assert!(second.formats[0].url.contains("two"));
        for wrong in ["photo/1", "video/0", "video/4"] {
            let result = get(&format!("{PAGE}/{wrong}"), &body).await;
            assert_eq!(result, Err(ExtractError::NoMedia), "{wrong}");
        }
    }

    #[tokio::test]
    async fn quoted_and_repeated_posts() {
        let media = format!(r#""extended_entities": {{"media": [{}]}}"#, video("one"));
        let inner = post(&media, "");
        let inner: Value = serde_json::from_str(&inner).unwrap();
        let inner = &inner["data"]["tweetResult"]["result"];
        let quoted = post(
            r#""x": 1"#,
            &format!(r#", "quoted_status_result": {{"result": {inner}}}"#),
        );
        assert_eq!(get(PAGE, &quoted).await.unwrap().formats.len(), 1);
        let limited = json!({"__typename": "TweetWithVisibilityResults", "tweet": inner});
        let repeated = post(
            &format!(r#""retweeted_status_result": {{"result": {limited}}}"#),
            "",
        );
        assert_eq!(get(PAGE, &repeated).await.unwrap().formats.len(), 1);
    }

    #[tokio::test]
    async fn refusals() {
        let unavailable = |reason: &str| {
            format!(
                r#"{{"data": {{"tweetResult": {{"result": {{"__typename": "TweetUnavailable", "reason": "{reason}"}}}}}}}}"#
            )
        };
        let tombstone =
            r#"{"data": {"tweetResult": {"result": {"__typename": "TweetTombstone"}}}}"#;
        let broadcast = post(
            r#""x": 1"#,
            r#", "card": {"legacy": {"name": "745291183405076480:broadcast"}}"#,
        );
        for (body, error) in [
            (
                r#"{"data": {"tweetResult": {}}}"#.to_string(),
                ExtractError::NotFound,
            ),
            ("[]".to_string(), ExtractError::missing("post")),
            (r#"{"data": []}"#.to_string(), ExtractError::missing("post")),
            ("{}".to_string(), ExtractError::missing("post")),
            (unavailable("Suspended"), ExtractError::NotFound),
            (unavailable("Protected"), ExtractError::LoginRequired),
            (unavailable("NsfwLoggedOut"), ExtractError::AgeRestricted),
            (tombstone.to_string(), ExtractError::LoginRequired),
            (post(r#""x": 1"#, ""), ExtractError::NoMedia),
            (
                broadcast,
                ExtractError::Unsupported("X broadcast".to_string()),
            ),
        ] {
            assert_eq!(get(PAGE, &body).await, Err(error), "{body}");
        }
        let link = r#""entities": {"urls": [{"expanded_url": "https://youtu.be/jNQXAC9IVRw"}]}"#;
        let (result, requests) = extract_logged(
            &format!("{PAGE}/photo/1"),
            &[GUEST, (POST_QUERY, 200, &post(link, ""))],
        )
        .await;
        assert_eq!((result, requests.len()), (Err(ExtractError::NoMedia), 2));
        let blocked = extract(PAGE, &[(GUEST.0, 429, "")]).await;
        assert_eq!(blocked, Err(ExtractError::Blocked));
        let changed = extract(PAGE, &[GUEST]).await;
        assert_eq!(changed, Err(ExtractError::missing("interface")));
    }
}
