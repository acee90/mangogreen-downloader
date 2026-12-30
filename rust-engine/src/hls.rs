use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use url::Url;

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    pub uri: String,
    pub iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub url: String,
    pub sequence: u64,
    pub key: Option<KeySpec>,
}

#[derive(Debug, Clone)]
pub struct MediaPlaylist {
    pub init_map_url: Option<String>,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone)]
struct Variant {
    url: String,
    bandwidth: u64,
    height: Option<u32>,
}

pub fn is_master_playlist(text: &str) -> bool {
    text.lines()
        .any(|l| l.trim_start().starts_with("#EXT-X-STREAM-INF"))
}

pub fn select_variant_url(text: &str, base_url: &Url, quality: &str) -> Option<String> {
    let mut variants = Vec::new();
    let mut pending_bw = 0u64;
    let mut pending_height: Option<u32> = None;
    let mut expecting_url = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-STREAM-INF:") {
            pending_bw = parse_u64_attr(line, "BANDWIDTH").unwrap_or(0);
            pending_height = parse_resolution_height(line);
            expecting_url = true;
        } else if !line.starts_with('#') && expecting_url {
            if let Ok(joined) = base_url.join(line) {
                variants.push(Variant {
                    url: joined.to_string(),
                    bandwidth: pending_bw,
                    height: pending_height,
                });
            }
            expecting_url = false;
        }
    }

    if variants.is_empty() {
        return None;
    }

    let q = quality.trim().to_ascii_lowercase();
    if q == "worst" {
        variants.sort_by_key(|v| (v.height.unwrap_or(u32::MAX), v.bandwidth));
        return Some(variants[0].url.clone());
    }

    if let Ok(target_h) = q.parse::<u32>() {
        let mut under_or_eq: Vec<&Variant> = variants
            .iter()
            .filter(|v| v.height.is_some_and(|h| h <= target_h))
            .collect();
        if !under_or_eq.is_empty() {
            under_or_eq.sort_by_key(|v| (v.height.unwrap_or(0), v.bandwidth));
            return Some(under_or_eq.last().unwrap().url.clone());
        }
    }

    variants.sort_by_key(|v| (v.height.unwrap_or(0), v.bandwidth));
    Some(variants.last().unwrap().url.clone())
}

pub fn parse_media_playlist(text: &str, base_url: &Url) -> MediaPlaylist {
    let mut media_seq: u64 = 0;
    let mut current_key: Option<KeySpec> = None;
    let mut init_map_url: Option<String> = None;
    let mut segments = Vec::new();
    let mut expecting_seg = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(seq) = rest.trim().parse::<u64>() {
                media_seq = seq;
            }
        } else if line.starts_with("#EXT-X-KEY:") {
            current_key = parse_key_line(line, base_url);
        } else if line.starts_with("#EXT-X-MAP:") {
            if let Some(uri) = parse_quoted_attr(line, "URI") {
                if let Ok(joined) = base_url.join(&uri) {
                    init_map_url = Some(joined.to_string());
                }
            }
        } else if line.starts_with("#EXTINF:") {
            expecting_seg = true;
        } else if !line.starts_with('#') && expecting_seg {
            if let Ok(joined) = base_url.join(line) {
                let seq = media_seq + segments.len() as u64;
                segments.push(Segment {
                    url: joined.to_string(),
                    sequence: seq,
                    key: current_key.clone(),
                });
            }
            expecting_seg = false;
        }
    }

    MediaPlaylist {
        init_map_url,
        segments,
    }
}

pub fn sequence_to_iv(seq: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..16].copy_from_slice(&seq.to_be_bytes());
    iv
}

pub fn decrypt_aes128_cbc(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Result<Vec<u8>, String> {
    let decryptor = Aes128CbcDec::new(key.into(), iv.into());
    let mut buf = data.to_vec();
    let decrypted = decryptor
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|e| format!("AES-128 복호화 실패: {e:?}"))?;
    Ok(decrypted.to_vec())
}

fn parse_u64_attr(line: &str, key: &str) -> Option<u64> {
    let needle = format!("{key}=");
    let idx = line.find(&needle)?;
    let rest = &line[idx + needle.len()..];
    let val = rest.split(',').next()?.trim();
    val.parse::<u64>().ok()
}

fn parse_resolution_height(line: &str) -> Option<u32> {
    let idx = line.find("RESOLUTION=")?;
    let rest = &line[idx + "RESOLUTION=".len()..];
    let val = rest.split(',').next()?.trim();
    let (_w, h) = val.split_once('x').or_else(|| val.split_once('X'))?;
    h.parse::<u32>().ok()
}

fn parse_quoted_attr(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let idx = line.find(&needle)?;
    let rest = &line[idx + needle.len()..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn parse_key_line(line: &str, base_url: &Url) -> Option<KeySpec> {
    let method_idx = line.find("METHOD=")?;
    let method_rest = &line[method_idx + "METHOD=".len()..];
    let method = method_rest.split(',').next()?.trim().to_ascii_uppercase();
    if method == "NONE" {
        return None;
    }
    if method != "AES-128" {
        return None;
    }
    let raw_uri = parse_quoted_attr(line, "URI")?;
    let uri = base_url.join(&raw_uri).ok()?.to_string();

    let iv = if let Some(iv_idx) = line.find("IV=") {
        let iv_rest = &line[iv_idx + 3..];
        let iv_raw = iv_rest.split(',').next().unwrap_or("").trim();
        let hex_str = iv_raw
            .strip_prefix("0x")
            .or_else(|| iv_raw.strip_prefix("0X"))
            .unwrap_or(iv_raw);
        let padded = format!("{hex_str:0>32}");
        hex::decode(padded)
            .ok()
            .and_then(|bytes| <[u8; 16]>::try_from(bytes.as_slice()).ok())
    } else {
        None
    };

    Some(KeySpec { uri, iv })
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
        assert_eq!(
            select_variant_url(master, &base, "best").as_deref(),
            Some("https://cdn.example.com/v/1080p/index.m3u8")
        );
        assert_eq!(
            select_variant_url(master, &base, "720").as_deref(),
            Some("https://cdn.example.com/v/720p/index.m3u8")
        );
        assert_eq!(
            select_variant_url(master, &base, "worst").as_deref(),
            Some("https://cdn.example.com/v/360p/index.m3u8")
        );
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
        assert_eq!(
            parsed.init_map_url.as_deref(),
            Some("https://cdn.example.com/v/1080p/init.mp4")
        );
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].sequence, 10);
        assert_eq!(parsed.segments[1].sequence, 11);
        assert_eq!(
            parsed.segments[0].key.as_ref().unwrap().uri,
            "https://cdn.example.com/v/1080p/key.bin"
        );
        assert_eq!(parsed.segments[0].key.as_ref().unwrap().iv.unwrap()[15], 1);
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
