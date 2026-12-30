//! Chooses what to download from the formats that a website offers.

use mangogreen_extractor::{Codec, Format, Protocol};

/// The formats to download and join.
#[derive(Debug, PartialEq)]
pub struct Choice<'a> {
    pub main: &'a Format,
    /// Set when the main format has no sound of its own.
    pub audio: Option<&'a Format>,
}

/// The rule: the resolution comes first, then the codec that plays in most places, then the
/// bitrate. So VP9 or AV1 is taken only for resolutions that H.264 does not reach.
pub fn select<'a>(formats: &'a [Format], quality: &str, audio_only: bool) -> Option<Choice<'a>> {
    let sound: Vec<&Format> = formats
        .iter()
        .filter(|f| f.video == Codec::None && f.audio != Codec::None)
        .collect();
    let mut videos: Vec<&Format> = formats.iter().filter(|f| f.video != Codec::None).collect();
    let best_video = videos.iter().max_by_key(|f| rank(f)).copied();
    let paired = |video: &Format| {
        let url = video.sound.as_ref()?;
        sound.iter().find(|f| f.url == *url).copied()
    };
    // Without a separate track, a video that has its own sound beats a silent one.
    if (sound.is_empty() || audio_only) && videos.iter().any(|f| f.audio != Codec::None) {
        videos.retain(|f| f.audio != Codec::None);
    }

    if audio_only {
        // M4A holds AAC, and anything else would have to be encoded again.
        let best = best_video
            .and_then(paired)
            .or_else(|| best_audio(&sound, false));
        let main = best.or_else(|| videos.into_iter().max_by_key(|f| rank(f)))?;
        return Some(Choice { main, audio: None });
    }

    let main = match quality.trim().to_ascii_lowercase().as_str() {
        "worst" => {
            let size = |f: &&Format| resolution(f).unwrap_or(u32::MAX);
            let lowest = videos.iter().map(size).min()?;
            videos.retain(|f| size(f) == lowest);
            videos.into_iter().max_by_key(|f| rank(f))?
        }
        quality => {
            if let Ok(limit) = quality.parse::<u32>() {
                let fits = |f: &Format| resolution(f).is_some_and(|r| r <= limit);
                if videos.iter().any(|f| fits(f)) {
                    videos.retain(|f| fits(f));
                } else if let Some(lowest) = videos.iter().filter_map(|f| resolution(f)).min() {
                    videos.retain(|f| resolution(f) == Some(lowest));
                }
            }
            videos.into_iter().max_by_key(|f| rank(f))?
        }
    };
    let audio = match main.audio {
        Codec::None => paired(main).or_else(|| best_audio(&sound, is_webm_video(&main.video))),
        _ => None,
    };
    Some(Choice { main, audio })
}

/// Whether the formats belong in a WebM file. Everything else goes into an MP4.
pub fn is_webm(main: &Format, audio: Option<&Format>) -> bool {
    is_webm_video(&main.video)
        && match &audio.unwrap_or(main).audio {
            Codec::Known(codec) => is_webm_audio(codec),
            Codec::None => true,
            Codec::Unknown => false,
        }
}

fn is_webm_video(codec: &Codec) -> bool {
    matches!(codec, Codec::Known(c) if ["vp8", "vp08", "vp9", "vp09", "av01"]
        .iter()
        .any(|p| c.starts_with(p)))
}

fn is_webm_audio(codec: &str) -> bool {
    codec.starts_with("opus") || codec.starts_with("vorbis")
}

/// The shorter side, so that an upright 1080x1920 video counts as 1080 too.
fn resolution(format: &Format) -> Option<u32> {
    match (format.width, format.height) {
        (Some(width), Some(height)) => Some(width.min(height)),
        (_, height) => height,
    }
}

fn rank(format: &Format) -> impl Ord + use<> {
    let codec = match &format.video {
        Codec::Known(c) if c.starts_with("avc") => 4,
        Codec::Unknown => 3,
        // Profile 2 is HDR, which looks pale on most screens.
        Codec::Known(c) if c.starts_with("vp9.2") || c.starts_with("vp09.02") => 0,
        Codec::Known(c) if c.starts_with("vp") => 2,
        Codec::Known(c) if c.starts_with("av01") => 1,
        _ => 0,
    };
    (
        resolution(format),
        codec,
        // One plain file is the least work.
        format.audio != Codec::None,
        matches!(format.protocol, Protocol::Http),
        format.bitrate,
    )
}

fn best_audio<'a>(sound: &[&'a Format], webm: bool) -> Option<&'a Format> {
    sound
        .iter()
        .max_by_key(|f| {
            let fits = match &f.audio {
                Codec::Known(c) if webm => is_webm_audio(c),
                Codec::Known(c) => c.starts_with("mp4a"),
                _ => false,
            };
            (fits, f.bitrate, f.protocol == Protocol::Http)
        })
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(name: &str, height: u32, video: &str, audio: &str) -> Format {
        let codec = |name: &str| match name {
            "" => Codec::None,
            "?" => Codec::Unknown,
            name => Codec::Known(name.to_string()),
        };
        Format {
            url: name.to_string(),
            height: Some(height).filter(|h| *h > 0),
            video: codec(video),
            audio: codec(audio),
            ..Format::default()
        }
    }

    fn pick(formats: &[Format], quality: &str, audio_only: bool) -> (String, Option<String>) {
        let choice = select(formats, quality, audio_only).unwrap();
        (choice.main.url.clone(), choice.audio.map(|f| f.url.clone()))
    }

    #[test]
    fn resolution_comes_before_codec() {
        let formats = [
            format("360", 360, "avc1", "mp4a"),
            format("1080-av1", 1080, "av01", ""),
            format("1080-h264", 1080, "avc1", ""),
            format("1080-vp9", 1080, "vp9", ""),
            format("2160-vp9", 2160, "vp9", ""),
            format("aac", 0, "", "mp4a.40.2"),
            format("opus", 0, "", "opus"),
        ];
        let some = |name: &str| Some(name.to_string());
        assert_eq!(
            pick(&formats, "best", false),
            ("2160-vp9".into(), some("opus"))
        );
        assert_eq!(
            pick(&formats, "1080", false),
            ("1080-h264".into(), some("aac"))
        );
        assert_eq!(pick(&formats, "720", false), ("360".into(), None));
        assert_eq!(pick(&formats, "240", false), ("360".into(), None));
        assert_eq!(pick(&formats, "worst", false), ("360".into(), None));
        assert_eq!(pick(&formats, "best", true), ("aac".into(), None));

        let choice = select(&formats, "best", false).unwrap();
        assert!(is_webm(choice.main, choice.audio));
        let choice = select(&formats, "1080", false).unwrap();
        assert!(!is_webm(choice.main, choice.audio));
    }

    #[test]
    fn sound_is_not_lost() {
        let formats = [
            format("silent", 1080, "avc1", ""),
            format("whole", 720, "avc1", "mp4a"),
        ];
        assert_eq!(pick(&formats, "best", false), ("whole".into(), None));
        assert_eq!(pick(&formats, "best", true), ("whole".into(), None));
        assert_eq!(pick(&formats[..1], "best", false), ("silent".into(), None));
        assert!(select(&[], "best", false).is_none());
    }

    #[test]
    fn a_video_keeps_the_sound_it_is_paired_with() {
        let mut formats = [
            format("hi", 0, "", "mp4a"),
            format("1080", 1080, "avc1", ""),
            format("lo", 0, "", "mp4a"),
            format("360", 360, "avc1", ""),
        ];
        formats[1].sound = Some("hi".to_string());
        formats[3].sound = Some("lo".to_string());
        let hi = Some("hi".to_string());
        assert_eq!(pick(&formats, "best", false), ("1080".into(), hi));
        assert_eq!(pick(&formats, "360", false).1.unwrap(), "lo");
        assert_eq!(pick(&formats, "best", true).0, "hi");
    }

    #[test]
    fn upright_and_unlabelled_videos() {
        let mut upright = format("upright", 1920, "avc1", "mp4a");
        upright.width = Some(1080);
        let formats = [upright, format("small", 640, "avc1", "mp4a")];
        assert_eq!(pick(&formats, "1080", false).0, "upright");
        let unknown = [format("a", 0, "?", "?")];
        assert_eq!(pick(&unknown, "720", false).0, "a");
        assert_eq!(pick(&unknown, "worst", false).0, "a");
    }
}
