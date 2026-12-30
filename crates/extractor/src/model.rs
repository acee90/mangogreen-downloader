use std::time::Duration;

use crate::hls::MediaPlaylist;

/// What an extractor found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfo {
    pub title: String,
    pub thumbnail: Option<String>,
    pub duration: Option<Duration>,
    /// The page is about music or speech, and no video is missing from the formats.
    pub sound_only: bool,
    /// Every stream on offer, in no particular order.
    pub formats: Vec<Format>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Format {
    pub url: String,
    pub protocol: Protocol,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Bits per second, video and audio together.
    pub bitrate: Option<u64>,
    pub video: Codec,
    pub audio: Codec,
    /// The address of the format that holds this video's sound, if the site pairs them.
    pub sound: Option<String>,
    /// Headers that the media server requires.
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Protocol {
    /// One plain file.
    #[default]
    Http,
    /// An HLS media playlist.
    Hls,
    /// Segments that are already known, as from a DASH manifest. The URL is not used.
    Segments(MediaPlaylist),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Codec {
    /// The site does not say, not even whether there is such a track.
    #[default]
    Unknown,
    /// The format has no such track.
    None,
    /// As in RFC 6381, for example `avc1.64001f`.
    Known(String),
}
