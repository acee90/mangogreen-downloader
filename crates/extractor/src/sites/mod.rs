//! The supported websites, one file each.

mod chzzk;
mod kakao;
mod naver;
mod streamable;

use regex::Regex;
use url::Url;

use crate::Extractor;

static SITES: &[&dyn Extractor] = &[
    &chzzk::Chzzk,
    &kakao::KakaoTv,
    &naver::NaverTv,
    &streamable::Streamable,
];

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
            "https://chzzk.naver.com/live/c68b8ef525fb3d2fa146344d84991753",
            "https://tv.kakao.com/channel/2671005/cliplink/301965083",
            "https://play-tv.kakao.com/embed/player/cliplink/123@my?service=x",
            "https://tv.naver.com/v/81652",
            "http://m.tv.naver.com/v/81652",
            "https://tv.naver.com/l/127062",
        ] {
            assert!(find(&parse(address)).is_some(), "{address}");
        }
        for address in [
            "https://streamable.com/",
            "https://notstreamable.com/dnd1",
            "https://example.com/?u=https://streamable.com/dnd1",
            "https://chzzk.naver.com/",
            "https://tv.naver.com/",
            "https://news.naver.com/v/1",
        ] {
            assert!(find(&parse(address)).is_none(), "{address}");
        }
    }
}
