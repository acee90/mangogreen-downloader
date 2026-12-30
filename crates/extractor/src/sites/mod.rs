//! The supported websites, one file each.

mod chzzk;
mod dailymotion;
mod generic;
mod reddit;
mod soop;
mod soundcloud;
mod streamable;
mod twitch;
mod vimeo;
mod youtube;

use regex::Regex;
use url::Url;

use crate::Extractor;

static SITES: &[&dyn Extractor] = &[
    &chzzk::Chzzk,
    &dailymotion::Dailymotion,
    &reddit::Reddit,
    &soop::Soop,
    &soundcloud::SoundCloud,
    &streamable::Streamable,
    &twitch::Twitch,
    &vimeo::Vimeo,
    &youtube::YouTube,
];

/// Looks for a video in pages of websites that [`find`] does not know.
pub static ANY_PAGE: &dyn Extractor = &generic::AnyPage;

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
            "https://www.dailymotion.com/video/x5kesuj_office-party_news",
            "https://dai.ly/x5kesuj",
            "https://geo.dailymotion.com/player/x86gw.html?video=x5kesuj",
            "https://www.reddit.com/r/videos/comments/6rrwyj/that_small_heart_attack/",
            "https://old.reddit.com/user/a/comments/nip71r",
            "https://www.reddit.com/comments/124pp33",
            "https://www.reddit.com/r/videos/s/AbC123",
            "https://vimeo.com/76979871",
            "https://vimeo.com/channels/staffpicks/76979871?share=copy",
            "https://vimeo.com/groups/shortfilms/videos/76979871",
            "https://vimeo.com/76979871/0123456789",
            "https://player.vimeo.com/video/76979871?h=0123456789",
            "https://www.twitch.tv/videos/6528877?t=5m10s",
            "http://www.twitch.tv/riotgames/v/6528877",
            "https://player.twitch.tv/?autoplay=false&video=v6528877",
            "https://clips.twitch.tv/FaintLightGullWholeWheat",
            "https://clips.twitch.tv/embed?clip=FaintLightGullWholeWheat&autoplay=false",
            "https://m.twitch.tv/clip/FaintLightGullWholeWheat",
            "https://www.twitch.tv/ea/clip/FaintLightGullWholeWheat",
            "https://vod.sooplive.com/player/20515605",
            "https://vod.sooplive.co.kr/player/20515605?change_second=3",
            "https://vod.sooplive.com/PLAYER/STATION/20515605",
            "https://soundcloud.com/giovannisarani/mezzo-valzer?si=1",
            "https://m.soundcloud.com/jaimemf/youtube-dl-test-video-a-y-baw/s-8Pjrp",
            "https://api.soundcloud.com/tracks/123998367?secret_token=s-8Pjrp",
            "https://w.soundcloud.com/player/?visual=true&url=https%3A//api.soundcloud.com/tracks/1",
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
            "https://www.dailymotion.com/playlist/x1",
            "https://www.reddit.com/r/videos/",
            "https://vimeo.com/user123",
            "https://www.twitch.tv/riotgames",
            "https://www.twitch.tv/riotgames/videos",
            "https://clips.twitch.tv/",
            "https://vod.sooplive.com/",
            "https://vod.sooplive.com/player/92011925/catchstory",
            "https://soundcloud.com/the80m",
            "https://soundcloud.com/the80m/likes",
            "https://soundcloud.com/the80m/sets/mix",
            "https://soundcloud.com/stations/track/the80m/the-following",
            "https://w.soundcloud.com/player/?url=https%3A//api.soundcloud.com/playlists/1",
            "https://vimeo.com/channels/staffpicks",
            "https://vimeo.com/ondemand/film/76979871",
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
