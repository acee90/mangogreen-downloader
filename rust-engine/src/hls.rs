use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use std::collections::HashMap;
use url::Url;

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

/// An AES-128 key and the IV to use it with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    pub uri: String,
    pub iv: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub offset: u64,
    /// Never zero.
    pub length: u64,
}

/// The header (`EXT-X-MAP`) that the fMP4 segments after it need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitSection {
    pub url: String,
    pub range: Option<ByteRange>,
    pub key: Option<KeySpec>,
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub url: String,
    pub range: Option<ByteRange>,
    pub key: Option<KeySpec>,
    pub init: Option<InitSection>,
}

#[derive(Debug, Clone, Default)]
pub struct MediaPlaylist {
    pub segments: Vec<Segment>,
    /// More segments may follow later.
    pub live: bool,
    /// The method of an encryption that some segment uses and the engine cannot undo.
    pub unsupported_encryption: Option<String>,
}

/// The playlists chosen from a master playlist.
#[derive(Debug, PartialEq, Eq)]
pub struct Streams {
    pub main: String,
    /// Set when the sound is not part of the main stream.
    pub audio: Option<String>,
}

struct Variant {
    url: String,
    bandwidth: u64,
    height: Option<u32>,
    audio_group: Option<String>,
}

pub fn is_master_playlist(text: &str) -> bool {
    text.lines()
        .any(|l| l.trim_start().starts_with("#EXT-X-STREAM-INF"))
}

pub fn select_streams(text: &str, base_url: &Url, quality: &str) -> Option<Streams> {
    let mut variants = Vec::new();
    let mut renditions = Vec::new();
    let mut pending = None;

    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(parse_attributes(rest));
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            renditions.push(parse_attributes(rest));
        } else if !line.is_empty()
            && !line.starts_with('#')
            && let Some(attrs) = pending.take()
            && let Ok(url) = base_url.join(line)
        {
            variants.push(Variant {
                url: url.to_string(),
                bandwidth: attrs
                    .get("BANDWIDTH")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                height: attrs.get("RESOLUTION").and_then(|v| {
                    let (_, height) = v.split_once(['x', 'X'])?;
                    height.parse().ok()
                }),
                audio_group: attrs.get("AUDIO").map(|v| v.to_string()),
            });
        }
    }

    let variant = select_variant(variants, quality)?;
    let is = |attrs: &HashMap<&str, &str>, name: &str, value: &str| {
        attrs.get(name).is_some_and(|v| *v == value)
    };
    let audio = variant
        .audio_group
        .and_then(|group| {
            let tracks: Vec<_> = renditions
                .iter()
                .filter(|r| is(r, "TYPE", "AUDIO") && is(r, "GROUP-ID", &group))
                .collect();
            let preferred = ["DEFAULT", "AUTOSELECT"]
                .iter()
                .find_map(|name| tracks.iter().find(|r| is(r, name, "YES")));
            preferred.or(tracks.first()).copied()
        })
        // A track without an address is part of the main stream.
        .and_then(|track| base_url.join(track.get("URI")?).ok())
        .map(|url| url.to_string())
        .filter(|url| *url != variant.url);
    Some(Streams {
        main: variant.url,
        audio,
    })
}

fn select_variant(mut variants: Vec<Variant>, quality: &str) -> Option<Variant> {
    let q = quality.trim().to_ascii_lowercase();
    if q == "worst" {
        return variants
            .into_iter()
            .min_by_key(|v| (v.height.unwrap_or(u32::MAX), v.bandwidth));
    }
    if let Ok(target) = q.parse::<u32>()
        && variants
            .iter()
            .any(|v| v.height.is_some_and(|h| h <= target))
    {
        variants.retain(|v| v.height.is_some_and(|h| h <= target));
    }
    variants
        .into_iter()
        .max_by_key(|v| (v.height.unwrap_or(0), v.bandwidth))
}

/// The `EXT-X-KEY` in effect: a usable key, or the name of an unsupported method.
type Key = Result<KeyTag, String>;

#[derive(Clone)]
struct KeyTag {
    uri: String,
    iv: Option<[u8; 16]>,
}

pub fn parse_media_playlist(text: &str, base_url: &Url) -> MediaPlaylist {
    let mut playlist = MediaPlaylist::default();
    let mut ended = false;
    let mut sequence: u64 = 0;
    let mut key: Option<Key> = None;
    let mut key_is_new = false;
    let mut init: Option<InitSection> = None;
    let mut pending_range: Option<(u64, Option<u64>)> = None;
    let mut previous_end: Option<(String, u64)> = None;
    let mut expecting_segment = false;

    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            sequence = rest.trim().parse().unwrap_or(sequence);
        } else if line == "#EXT-X-ENDLIST" || line == "#EXT-X-PLAYLIST-TYPE:VOD" {
            ended = true;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let next = parse_key(&parse_attributes(rest), base_url);
            // Several tags in a row offer the same key in different ways: keep a usable one.
            let keep = key_is_new && matches!(key, Some(Ok(_))) && matches!(next, Some(Err(_)));
            if !keep {
                key = next;
            }
            key_is_new = true;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = parse_attributes(rest);
            let url = attrs.get("URI").and_then(|uri| base_url.join(uri).ok());
            init = url.map(|url| InitSection {
                url: url.to_string(),
                range: attrs
                    .get("BYTERANGE")
                    .and_then(|v| parse_byte_range(v))
                    .map(|(length, offset)| ByteRange {
                        length,
                        offset: offset.unwrap_or(0),
                    }),
                key: key_for(&key, sequence, &mut playlist.unsupported_encryption),
            });
        } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            pending_range = parse_byte_range(rest);
        } else if line.starts_with("#EXTINF:") {
            expecting_segment = true;
        } else if !line.is_empty() && !line.starts_with('#') && expecting_segment {
            expecting_segment = false;
            key_is_new = false;
            let range = pending_range.take();
            if let Ok(url) = base_url.join(line) {
                let url = url.to_string();
                let range = range.map(|(length, offset)| ByteRange {
                    length,
                    // Without an offset the range follows the previous one of the same file.
                    offset: offset.unwrap_or_else(|| match &previous_end {
                        Some((previous, end)) if *previous == url => *end,
                        _ => 0,
                    }),
                });
                previous_end = range.map(|r| (url.clone(), r.offset.saturating_add(r.length)));
                playlist.segments.push(Segment {
                    url,
                    range,
                    key: key_for(&key, sequence, &mut playlist.unsupported_encryption),
                    init: init.clone(),
                });
            }
            sequence += 1;
        }
    }
    playlist.live = !ended;
    playlist
}

/// The key for the piece at `sequence`. Notes the method if it is not supported.
fn key_for(key: &Option<Key>, sequence: u64, unsupported: &mut Option<String>) -> Option<KeySpec> {
    match key {
        None => None,
        Some(Ok(tag)) => Some(KeySpec {
            uri: tag.uri.clone(),
            iv: tag.iv.unwrap_or_else(|| sequence_to_iv(sequence)),
        }),
        Some(Err(method)) => {
            unsupported.get_or_insert_with(|| method.clone());
            None
        }
    }
}

fn parse_key(attrs: &HashMap<&str, &str>, base_url: &Url) -> Option<Key> {
    let method = attrs.get("METHOD").copied().unwrap_or("unknown");
    if method.eq_ignore_ascii_case("NONE") {
        return None;
    }
    let format = attrs.get("KEYFORMAT").copied().unwrap_or("identity");
    let uri = attrs.get("URI").and_then(|uri| base_url.join(uri).ok());
    match uri {
        Some(uri) if method.eq_ignore_ascii_case("AES-128") && format == "identity" => {
            Some(Ok(KeyTag {
                uri: uri.to_string(),
                iv: attrs.get("IV").and_then(|v| parse_iv(v)),
            }))
        }
        _ => Some(Err(method.to_string())),
    }
}

fn parse_iv(raw: &str) -> Option<[u8; 16]> {
    let digits = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    let bytes = hex::decode(format!("{digits:0>32}")).ok()?;
    bytes.try_into().ok()
}

/// Parses `length[@offset]`.
fn parse_byte_range(raw: &str) -> Option<(u64, Option<u64>)> {
    let (length, offset) = match raw.trim().split_once('@') {
        Some((length, offset)) => (length, Some(offset.parse().ok()?)),
        None => (raw.trim(), None),
    };
    let length = length.parse().ok().filter(|n| *n > 0)?;
    Some((length, offset))
}

/// Splits `NAME=value,NAME="quoted, value"`, without the quotes.
fn parse_attributes(mut rest: &str) -> HashMap<&str, &str> {
    let mut attrs = HashMap::new();
    while let Some((name, tail)) = rest.split_once('=') {
        let (value, tail) = match tail.strip_prefix('"') {
            Some(quoted) => {
                let (value, tail) = quoted.split_once('"').unwrap_or((quoted, ""));
                (value, tail.split_once(',').map_or("", |(_, t)| t))
            }
            None => tail.split_once(',').unwrap_or((tail, "")),
        };
        attrs.insert(name.trim(), value.trim());
        rest = tail;
    }
    attrs
}

fn sequence_to_iv(seq: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..16].copy_from_slice(&seq.to_be_bytes());
    iv
}

/// `None` if the key is wrong or the data incomplete.
pub fn decrypt_aes128_cbc(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Option<Vec<u8>> {
    let mut buf = data.to_vec();
    let decrypted = Aes128CbcDec::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?;
    Some(decrypted.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};

    type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

    #[test]
    fn test_select_variant_by_quality() {
        let master = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
360p/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720
720p/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080
1080p/index.m3u8
";
        let base = Url::parse("https://cdn.example.com/v/master.m3u8").unwrap();
        let main = |quality| select_streams(master, &base, quality).unwrap().main;
        assert_eq!(main("best"), "https://cdn.example.com/v/1080p/index.m3u8");
        assert_eq!(main("720"), "https://cdn.example.com/v/720p/index.m3u8");
        assert_eq!(main("worst"), "https://cdn.example.com/v/360p/index.m3u8");
    }

    #[test]
    fn test_parse_media_playlist_with_key_and_map() {
        let media = "\
#EXTM3U
#EXT-X-MEDIA-SEQUENCE:10
#EXT-X-MAP:URI=\"init.mp4\"
#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x00000000000000000000000000000001
#EXTINF:4.0,
seg0.m4s
#EXTINF:4.0,
seg1.m4s
";
        let base = Url::parse("https://cdn.example.com/v/1080p/index.m3u8").unwrap();
        let parsed = parse_media_playlist(media, &base);
        assert_eq!(parsed.segments.len(), 2);
        assert!(parsed.live);
        let first = &parsed.segments[0];
        assert_eq!(
            first.init.as_ref().unwrap().url,
            "https://cdn.example.com/v/1080p/init.mp4"
        );
        let key = first.key.as_ref().unwrap();
        assert_eq!(key.uri, "https://cdn.example.com/v/1080p/key.bin");
        assert_eq!(key.iv[15], 1);
    }

    fn parse(body: &str) -> MediaPlaylist {
        let base = Url::parse("https://cdn.example.com/v/index.m3u8").unwrap();
        parse_media_playlist(body, &base)
    }

    #[test]
    fn separate_audio_track_is_selected() {
        let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"English, US\",URI=\"en.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Korean\",DEFAULT=YES,URI=\"ko.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"muxed\",NAME=\"Korean\",DEFAULT=YES
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"muxed\",NAME=\"English\",URI=\"en.m3u8\"
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=9,BANDWIDTH=200,RESOLUTION=1280x720,AUDIO=\"a\"
720.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=640x360,AUDIO=\"muxed\"
360.m3u8
";
        let base = Url::parse("https://cdn.example.com/master.m3u8").unwrap();
        let best = select_streams(master, &base, "best").unwrap();
        assert_eq!(best.main, "https://cdn.example.com/720.m3u8");
        assert_eq!(
            best.audio.as_deref(),
            Some("https://cdn.example.com/ko.m3u8")
        );
        let worst = select_streams(master, &base, "worst").unwrap();
        assert_eq!(worst.main, "https://cdn.example.com/360.m3u8");
        assert_eq!(worst.audio, None);
    }

    #[test]
    fn byte_ranges_follow_each_other() {
        let parsed = parse(
            "#EXT-X-MAP:URI=\"v.mp4\",BYTERANGE=\"50@0\"\n\
             #EXTINF:1,\n#EXT-X-BYTERANGE:100@50\nv.mp4\n\
             #EXTINF:1,\n#EXT-X-BYTERANGE:30\nv.mp4\n\
             #EXTINF:1,\nother.mp4\n#EXT-X-ENDLIST",
        );
        assert!(!parsed.live);
        let range = |offset, length| Some(ByteRange { offset, length });
        assert_eq!(
            parsed.segments[0].init.as_ref().unwrap().range,
            range(0, 50)
        );
        assert_eq!(parsed.segments[0].range, range(50, 100));
        assert_eq!(parsed.segments[1].range, range(150, 30));
        assert_eq!(parsed.segments[2].range, None);
    }

    #[test]
    fn each_segment_keeps_its_own_init_section() {
        let parsed = parse(
            "#EXT-X-MAP:URI=\"a.mp4\"\n#EXTINF:1,\n1.m4s\n\
             #EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"b.mp4\"\n#EXTINF:1,\n2.m4s\n",
        );
        let init = |i: usize| &parsed.segments[i].init.as_ref().unwrap().url;
        assert_eq!(init(0), "https://cdn.example.com/v/a.mp4");
        assert_eq!(init(1), "https://cdn.example.com/v/b.mp4");
    }

    #[test]
    fn unsupported_encryption_is_noticed() {
        let sample_aes = parse("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXTINF:1,\n1.ts\n");
        assert_eq!(
            sample_aes.unsupported_encryption.as_deref(),
            Some("SAMPLE-AES")
        );
        let drm = parse(
            "#EXT-X-KEY:METHOD=AES-128,URI=\"skd://k\",KEYFORMAT=\"com.apple.streamingkeydelivery\"\n\
             #EXTINF:1,\n1.ts\n",
        );
        assert!(drm.unsupported_encryption.is_some());
        let either = parse(
            "#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n\
             #EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://k\",KEYFORMAT=\"x\"\n\
             #EXTINF:1,\n1.ts\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:1,\n2.ts\n",
        );
        assert_eq!(either.unsupported_encryption, None);
        assert!(either.segments[0].key.is_some());
        assert!(either.segments[1].key.is_none());
    }

    #[test]
    fn test_aes128_cbc_roundtrip() {
        let key = [0x11u8; 16];
        let iv = sequence_to_iv(42);
        let plain = b"hello hls segment payload 123456";
        let mut buf = vec![0u8; plain.len() + 16];
        buf[..plain.len()].copy_from_slice(plain);
        let enc = Aes128CbcEnc::new((&key).into(), (&iv).into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len())
            .unwrap()
            .to_vec();
        let dec = decrypt_aes128_cbc(&enc, &key, &iv).unwrap();
        assert_eq!(dec, plain);
    }
}
