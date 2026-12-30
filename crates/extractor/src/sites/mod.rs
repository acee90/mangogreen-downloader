//! The supported websites, one file each.

mod chzzk;
mod streamable;
mod youtube;

use regex::Regex;
use url::Url;

use crate::Extractor;

static SITES: &[&dyn Extractor] = &[&chzzk::Chzzk, &streamable::Streamable, &youtube::YouTube];

/// The extractor for the URL, or `None` if the site is not supported.
pub fn find(url: &Url) -> Option<&'static dyn Extractor> {
    SITES.iter().copied().find(|site| site.matches(url))
}

/// The first group of a pattern that the address has to start with, after `https://`.
fn id<'a>(pattern: &'static str, url: &'a Url) -> Option<&'a str> {
    let rest = url
        .as_str()
        .strip_prefix("https://")
        .or_else(|| url.as_str().strip_prefix("http://"))?;
    let regex = Regex::new(&format!("^(?:{pattern})")).expect("the pattern is valid");
    Some(regex.captures(rest)?.get(1)?.as_str())
}

fn parse(address: &str) -> Url {
    Url::parse(address).expect("a valid address")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_find_their_site() {
        for address in [
            "https://streamable.com/dnd1",
            "https://streamable.com/e/dnd1?autoplay=1",
            "https://chzzk.naver.com/video/1980",
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "https://m.youtube.com/watch?list=PL1&v=jNQXAC9IVRw&t=3s",
            "https://youtube.com/shorts/jNQXAC9IVRw?feature=share",
            "https://www.youtube-nocookie.com/embed/jNQXAC9IVRw",
            "https://youtu.be/jNQXAC9IVRw?si=x",
            "https://chzzk.naver.com/live/c68b8ef525fb3d2fa146344d84991753",
        ] {
            assert!(find(&parse(address)).is_some(), "{address}");
        }
        for address in [
            "https://streamable.com/",
            "https://notstreamable.com/dnd1",
            "https://example.com/?u=https://streamable.com/dnd1",
            "https://chzzk.naver.com/",
            "https://news.naver.com/v/1",
            "https://www.youtube.com/playlist?list=PL1",
            "https://www.youtube.com/@channel/videos",
            "https://www.youtube.com/embed/videoseries?list=PL1",
            "https://youtu.be/",
            "https://notyoutube.com/watch?v=jNQXAC9IVRw",
        ] {
            assert!(find(&parse(address)).is_none(), "{address}");
        }
    }
}
