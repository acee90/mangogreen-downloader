//! Finds data in web pages.

use regex::Regex;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::borrow::Cow;
use std::sync::LazyLock;
use std::time::Duration;

/// The first group of the first match, trimmed.
///
/// # Panics
/// If the pattern is not a valid regular expression with a group.
pub fn search<'a>(pattern: &str, text: &'a str) -> Option<&'a str> {
    let regex = Regex::new(pattern).expect("the pattern is valid");
    let group = regex
        .captures(text)?
        .get(1)
        .expect("the pattern has a group");
    Some(group.as_str().trim())
}

/// Plain text from HTML text: resolves entities like `&amp;`.
pub fn unescape(text: &str) -> String {
    html_escape::decode_html_entities(text).into_owned()
}

/// The content of a `<meta>` tag, by its `property`, `name` or `itemprop`.
pub fn meta(html: &str, name: &str) -> Option<String> {
    metas(html, name).next()
}

/// The contents of all `<meta>` tags with this name.
pub fn metas<'a>(html: &'a str, name: &'a str) -> impl Iterator<Item = String> + 'a {
    tags("meta", html).filter_map(move |tag| {
        let is_named = ["property", "name", "itemprop"].iter().any(|key| {
            tag.get(key)
                .is_some_and(|value| value.eq_ignore_ascii_case(name))
        });
        let content = tag.get("content").filter(|_| is_named)?.trim();
        (!content.is_empty()).then(|| content.to_string())
    })
}

/// An opening tag. Attributes without a value are left out.
pub struct Tag<'a> {
    /// In lower case.
    pub name: String,
    attributes: Vec<(String, String)>,
    /// Everything behind the tag.
    pub rest: &'a str,
}

impl Tag<'_> {
    pub fn get(&self, name: &str) -> Option<&str> {
        let mut all = self.attributes.iter();
        all.find(|(key, _)| key == name).map(|(_, v)| v.as_str())
    }
}

/// The page's tags with this name, or one of several like `video|audio`.
pub fn tags<'a>(names: &str, html: &'a str) -> impl Iterator<Item = Tag<'a>> + use<'a> {
    let pattern = format!(r#"(?is)<(?:{names})(?:[\s/](?:[^>"']|"[^"]*"|'[^']*')*)?>"#);
    let regex = Regex::new(&pattern).expect("the names are valid");
    let mut end = 0;
    std::iter::from_fn(move || {
        let tag = regex.find_at(html, end)?;
        end = tag.end();
        let name = tag.as_str()[1..].split(|c: char| !c.is_ascii_alphanumeric());
        Some(Tag {
            name: name.take(1).collect::<String>().to_ascii_lowercase(),
            attributes: attributes(tag.as_str()),
            rest: &html[end..],
        })
    })
}

/// The content of the `<title>` tag.
pub fn title(html: &str) -> Option<String> {
    let title = unescape(search(r"(?is)<title[^>]*>(.*?)</title>", html)?);
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then_some(title)
}

fn attributes(tag: &str) -> Vec<(String, String)> {
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)\s([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).expect("valid")
    });
    ATTRIBUTE
        .captures_iter(tag)
        .map(|c| {
            let value = c.get(2).or(c.get(3)).or(c.get(4));
            let value = value.map_or("", |m| m.as_str());
            (c[1].to_ascii_lowercase(), unescape(value))
        })
        .collect()
}

/// Reads the JSON value that follows the first match of the pattern, such as `window\.data\s*=`.
/// Whatever comes after the value is ignored.
///
/// # Panics
/// If the pattern is not a valid regular expression.
pub fn json_after<T: DeserializeOwned>(pattern: &str, text: &str) -> Option<T> {
    let regex = Regex::new(pattern).expect("the pattern is valid");
    let start = regex.find(text)?.end();
    T::deserialize(&mut serde_json::Deserializer::from_str(&text[start..])).ok()
}

/// The page's JSON-LD `VideoObject`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoObject {
    pub name: Option<String>,
    pub thumbnail: Option<String>,
    pub duration: Option<Duration>,
    /// Address of the media itself.
    pub content_url: Option<String>,
    /// Address of a player for other pages.
    pub embed_url: Option<String>,
}

pub fn json_ld_video(html: &str) -> Option<VideoObject> {
    static SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)<script[^>]*application/ld\+json[^>]*>(.*?)</script>"#).expect("valid")
    });
    SCRIPT
        .captures_iter(html)
        .filter_map(|c| {
            // Raw line breaks inside texts are common, though not valid.
            let json = c[1].replace(|c: char| c.is_ascii_control(), " ");
            serde_json::from_str::<Value>(json.trim()).ok()
        })
        .find_map(|value| find_video(&value).map(video_object))
}

/// Looks through lists and nested objects, as in `@graph` or `mainEntity`.
fn find_video(value: &Value) -> Option<&Value> {
    let is_video = match &value["@type"] {
        Value::String(kind) => kind == "VideoObject",
        Value::Array(kinds) => kinds.iter().any(|kind| kind == "VideoObject"),
        _ => false,
    };
    if is_video {
        return Some(value);
    }
    match value {
        Value::Array(items) => items.iter().find_map(find_video),
        Value::Object(fields) => fields.values().find_map(find_video),
        _ => None,
    }
}

fn video_object(value: &Value) -> VideoObject {
    // A field can be a text, an object with a `url`, or a list of either.
    fn text(value: &Value) -> Option<String> {
        match value {
            Value::String(s) => Some(unescape(s.trim())).filter(|s| !s.is_empty()),
            Value::Array(items) => items.iter().find_map(text),
            Value::Object(fields) => fields.get("url").and_then(text),
            _ => None,
        }
    }
    VideoObject {
        name: text(&value["name"]),
        thumbnail: text(&value["thumbnailUrl"]).or_else(|| text(&value["thumbnail"])),
        duration: text(&value["duration"]).and_then(|d| parse_duration(&d)),
        content_url: text(&value["contentUrl"]),
        embed_url: text(&value["embedUrl"]),
    }
}

/// Parses `PT1H2M3.5S`, `1:02:03`, `2:03` and plain seconds.
pub fn parse_duration(text: &str) -> Option<Duration> {
    static ISO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^P(?:([\d.]+)Y)?(?:([\d.]+)M)?(?:([\d.]+)D)?(?:T(?:([\d.]+)H)?(?:([\d.]+)M)?(?:([\d.]+)S)?)?$")
            .expect("valid")
    });
    let text = text.trim();
    let seconds = if let Some(parts) = ISO.captures(text) {
        if parts.iter().skip(1).all(|part| part.is_none()) {
            return None;
        }
        let mut seconds = 0.0;
        // Years and months only ever occur as zeros.
        const UNITS: [f64; 6] = [365.0 * 86400.0, 30.0 * 86400.0, 86400.0, 3600.0, 60.0, 1.0];
        for (part, unit) in parts.iter().skip(1).zip(UNITS) {
            seconds += part.map_or(Ok(0.0), |p| p.as_str().parse::<f64>()).ok()? * unit;
        }
        seconds
    } else {
        let parts: Vec<&str> = text.split(':').collect();
        if parts.len() > 3 {
            return None;
        }
        let mut seconds = 0.0;
        for part in parts {
            seconds = seconds * 60.0 + part.parse::<f64>().ok().filter(|n| *n >= 0.0)?;
        }
        seconds
    };
    Duration::try_from_secs_f64(seconds).ok()
}

/// Completes addresses like `//cdn.example.com/a.jpg`.
pub fn with_scheme(url: &str) -> Cow<'_, str> {
    if url.starts_with("//") {
        Cow::Owned(format!("https:{url}"))
    } else {
        Cow::Borrowed(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_accepts_any_attribute_order_and_quotes() {
        let html = r#"
            <meta charset="utf-8">
            <meta content='A > B &amp; "C"' property="og:title" />
            <META NAME=description CONTENT="첫 줄&#10;둘째 줄">
            <meta property="og:image" content="">"#;
        assert_eq!(meta(html, "og:title").as_deref(), Some("A > B & \"C\""));
        assert_eq!(meta(html, "description").as_deref(), Some("첫 줄\n둘째 줄"));
        assert_eq!(meta(html, "og:image"), None);
        assert_eq!(meta(html, "og:video"), None);
    }

    #[test]
    fn tags_and_title() {
        let html = "<TITLE>\n A &amp;\n B </TITLE><video src='a>b' controls><source src=c></video><br><video>";
        assert_eq!(title(html).as_deref(), Some("A & B"));
        let found: Vec<_> = tags("video|source", html).collect();
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].get("src"), Some("a>b"));
        assert_eq!(found[1].rest, "</video><br><video>");
        assert_eq!(found[1].get("type"), None);
    }

    #[test]
    fn json_after_stops_at_the_end_of_the_value() {
        let html = r#"<script>window.data = {"a": "};", "b": [1]}; other({})</script>"#;
        let value: Value = json_after(r"window\.data\s*=", html).unwrap();
        assert_eq!(value["b"][0], 1);
        assert_eq!(json_after::<Value>("data = ", "data = {a: 1}"), None);
        assert_eq!(json_after::<Value>("nothing", html), None);
        assert_eq!(json_after::<u64>("id = ", "id = 7; play(id)"), Some(7));
    }

    #[test]
    fn json_ld_video_is_found_inside_a_graph() {
        let html = r#"
            <script type="application/ld+json">{broken</script>
            <script type="application/ld+json">{"@graph": [{"@type": "WebPage"}, {
              "@type": ["VideoObject"], "name": "Q&amp;A", "description": "a
b", "duration": "PT1M5S",
              "thumbnailUrl": ["https://e.com/1.jpg"], "contentUrl": "https://e.com/v.mp4"
            }]}</script>"#;
        assert_eq!(
            json_ld_video(html),
            Some(VideoObject {
                name: Some("Q&A".into()),
                thumbnail: Some("https://e.com/1.jpg".into()),
                duration: Some(Duration::from_secs(65)),
                content_url: Some("https://e.com/v.mp4".into()),
                embed_url: None,
            })
        );
    }

    #[test]
    fn durations() {
        let seconds = |text| parse_duration(text).map(|d| d.as_secs_f64());
        assert_eq!(seconds("PT1H2M3.5S"), Some(3723.5));
        assert_eq!(seconds("P1DT1S"), Some(86401.0));
        assert_eq!(seconds("P0Y0M0DT0H3M16.000S"), Some(196.0));
        assert_eq!(seconds("1:02:03"), Some(3723.0));
        assert_eq!(seconds("61.5"), Some(61.5));
        for bad in ["", "P", "PT", "1:2:3:4", "-5", "inf", "live"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn search_returns_the_group() {
        assert_eq!(search(r"id:\s*(\d+)", "id: 42;"), Some("42"));
        assert_eq!(search(r"id:\s*(\d+)", "none"), None);
        assert_eq!(with_scheme("//e.com/a"), "https://e.com/a");
        assert_eq!(with_scheme("http://e.com/a"), "http://e.com/a");
    }
}
