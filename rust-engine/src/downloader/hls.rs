//! Downloads HLS playlists: segments in parallel, then one file per track.

use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use futures::{StreamExt, TryStreamExt, stream};
use mangogreen_extractor::hls::{
    InitSection, KeySpec, MediaPlaylist, Segment, is_master_playlist, parse_media_playlist,
    select_streams,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use super::error::{DownloadError, Result};
use super::progress::{Progress, Update};
use super::session::Session;
use super::workspace::Workspace;
use super::{fetch, mux};
use crate::models::{MIN_SPEED_LIMIT_KBPS, RuntimeSettings};

/// A playlist and what to take from it.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub url: &'a str,
    pub quality: &'a str,
    pub audio_only: bool,
}

/// Saves the playlist's stream to the workspace's output file.
pub async fn download(
    progress: Progress<'_>,
    session: &Session,
    source: Source<'_>,
    workspace: &Workspace,
) -> Result<()> {
    progress
        .report(
            "preparing",
            Update {
                percent: Some(0.0),
                msg: Some("플레이리스트 분석 중"),
                ..Update::default()
            },
        )
        .await;
    let playlists = load_playlists(session, source).await?;
    let tracks = download_tracks(progress, session, playlists, 0, workspace).await?;

    let output = workspace.part();
    if source.audio_only {
        mux::audio(&tracks[0], output).await?;
    } else {
        mux::video(&tracks[0], tracks.get(1).map(PathBuf::as_path), output).await?;
    }
    Ok(())
}

/// The media playlist to save, followed by its separate audio track, if there is one.
pub(super) async fn load_playlists(
    session: &Session,
    source: Source<'_>,
) -> Result<Vec<MediaPlaylist>> {
    let (text, base) = fetch::text(session, source.url).await?;
    if !is_master_playlist(&text) {
        return Ok(vec![usable(parse_media_playlist(&text, &base))?]);
    }

    let streams =
        select_streams(&text, &base, source.quality).ok_or(DownloadError::NoPlayableStream)?;
    let urls = match streams.audio {
        Some(audio) if source.audio_only => vec![audio],
        Some(audio) => vec![streams.main, audio],
        None => vec![streams.main],
    };
    let mut playlists = Vec::new();
    for url in urls {
        let (text, base) = fetch::text(session, &url).await?;
        playlists.push(usable(parse_media_playlist(&text, &base))?);
    }
    Ok(playlists)
}

/// Refuses playlists that would end up as a broken or incomplete file.
pub(super) fn usable(playlist: MediaPlaylist) -> Result<MediaPlaylist> {
    if let Some(method) = playlist.unsupported_encryption {
        return Err(DownloadError::EncryptionUnsupported(method));
    }
    if playlist.live {
        return Err(DownloadError::LiveUnsupported);
    }
    if playlist.segments.is_empty() {
        return Err(DownloadError::EmptyPlaylist);
    }
    Ok(playlist)
}

/// Fetches and decrypts pieces of a playlist. Keys and init sections are shared by many
/// segments, so each is requested once.
struct Fetcher<'a> {
    progress: Progress<'a>,
    session: &'a Session,
    keys: Mutex<HashMap<String, [u8; 16]>>,
}

impl Fetcher<'_> {
    async fn key(&self, url: &str) -> Result<[u8; 16]> {
        let mut keys = self.keys.lock().await;
        if let Some(key) = keys.get(url) {
            return Ok(*key);
        }
        let raw = fetch::bytes(self.progress, self.session, url, None).await?;
        let key = <[u8; 16]>::try_from(raw).map_err(|_| DownloadError::Decrypt)?;
        keys.insert(url.to_string(), key);
        Ok(key)
    }

    async fn decrypt(&self, data: &[u8], spec: &KeySpec) -> Result<Vec<u8>> {
        let key = self.key(&spec.uri).await?;
        decrypt_aes128_cbc(data, &key, &spec.iv).ok_or(DownloadError::Decrypt)
    }

    async fn segment(&self, segment: &Segment) -> Result<Vec<u8>> {
        let raw = fetch::bytes(self.progress, self.session, &segment.url, segment.range).await?;
        match &segment.key {
            Some(spec) => self.decrypt(&raw, spec).await,
            None => Ok(raw),
        }
    }

    async fn init(&self, init: &InitSection) -> Result<Vec<u8>> {
        let raw = fetch::bytes(self.progress, self.session, &init.url, init.range).await?;
        // Some servers list a key before the init section but do not encrypt it.
        let plain = matches!(raw.get(4..8), Some(b"ftyp" | b"styp" | b"moov"));
        match &init.key {
            Some(spec) if !plain => self.decrypt(&raw, spec).await,
            _ => Ok(raw),
        }
    }
}

/// Downloads every playlist and returns one playable file for each. The files are numbered from
/// `first_track`.
pub(super) async fn download_tracks(
    progress: Progress<'_>,
    session: &Session,
    playlists: Vec<MediaPlaylist>,
    first_track: usize,
    workspace: &Workspace,
) -> Result<Vec<PathBuf>> {
    let dir = workspace.dir().await?;
    let fetcher = Fetcher {
        progress,
        session,
        keys: Mutex::default(),
    };
    let concurrency = connections(&*progress.state.settings.read().await);
    let segments: Vec<(PathBuf, &Segment)> = playlists
        .iter()
        .zip(first_track..)
        .flat_map(|(playlist, track)| {
            let segments = playlist.segments.iter().enumerate();
            segments.map(move |(i, segment)| (segment_path(dir, track, i), segment))
        })
        .collect();
    let total = segments.len() as u64;
    let done = AtomicU64::new(0);
    let bytes = AtomicU64::new(0);
    let clock = progress.clock();

    stream::iter(segments)
        .map(|(path, segment)| {
            let (fetcher, done, bytes, clock) = (&fetcher, &done, &bytes, &clock);
            async move {
                progress.ready().await;
                let data = fetcher.segment(segment).await?;
                write(&path, &data).await?;
                let size = data.len() as u64;
                let bytes = bytes.fetch_add(size, Ordering::Relaxed) + size;
                let done = done.fetch_add(1, Ordering::Relaxed) + 1;
                if total <= 200 || done == 1 || done.is_multiple_of(4) || done == total {
                    progress
                        .report(
                            "downloading",
                            Update {
                                percent: Some(done as f64 / total as f64 * 98.0),
                                speed: Some(clock.rate(bytes)),
                                eta: Some((total - done) as f64 / clock.rate(done).max(0.01)),
                                downloaded: Some(bytes),
                                total: Some((bytes as f64 / done as f64 * total as f64) as u64),
                                msg: None,
                            },
                        )
                        .await;
                }
                Ok::<_, DownloadError>(())
            }
        })
        .buffer_unordered(concurrency)
        // Without the box the compiler cannot prove that the job is `Send`.
        .boxed()
        .try_collect::<()>()
        .await?;

    progress.ready().await;
    let bytes = bytes.into_inner();
    if progress.is_last_part() {
        progress
            .report(
                "postprocessing",
                Update {
                    percent: Some(99.0),
                    eta: Some(0.0),
                    downloaded: Some(bytes),
                    total: Some(bytes),
                    msg: Some("ffmpeg 병합 중"),
                    ..Update::default()
                },
            )
            .await;
    }
    let mut files = Vec::new();
    for (playlist, track) in playlists.iter().zip(first_track..) {
        files.push(join_segments(&fetcher, dir, track, playlist).await?);
    }
    Ok(files)
}

fn segment_path(dir: &Path, track: usize, index: usize) -> PathBuf {
    dir.join(format!("{track}_{index:06}.seg"))
}

/// Joins a track's segments, each run of them behind the init section it belongs to.
async fn join_segments(
    fetcher: &Fetcher<'_>,
    dir: &Path,
    track: usize,
    playlist: &MediaPlaylist,
) -> Result<PathBuf> {
    // Compared by content: playlists often repeat one init section under several addresses.
    let mut runs: Vec<(Vec<u8>, Vec<PathBuf>)> = Vec::new();
    let mut current: Option<&Option<InitSection>> = None;
    for (i, segment) in playlist.segments.iter().enumerate() {
        if current != Some(&segment.init) {
            current = Some(&segment.init);
            let init = match &segment.init {
                Some(init) => fetcher.init(init).await?,
                None => Vec::new(),
            };
            if runs.last().is_none_or(|(last, _)| *last != init) {
                runs.push((init, Vec::new()));
            }
        }
        if let Some((_, paths)) = runs.last_mut() {
            paths.push(segment_path(dir, track, i));
        }
    }

    let single = runs.len() == 1;
    let webm = !single && runs.iter().any(|(init, _)| is_webm_init(init));
    let mut files = Vec::new();
    for (i, (init, segments)) in runs.iter().enumerate() {
        let joined = dir.join(format!("{track}_{i}.joined"));
        concat(init, segments, &joined).await?;
        if single || init.is_empty() {
            files.push(joined);
            continue;
        }
        // An MP4 file can hold only one init section, so each run is converted first. This also
        // gives all runs the same time units.
        let converted = dir.join(format!("{track}_{i}.{}", if webm { "webm" } else { "ts" }));
        if webm {
            mux::webm(&joined, None, &converted).await?;
        } else {
            mux::mpegts(&joined, &converted).await?;
        }
        let _ = tokio::fs::remove_file(&joined).await;
        files.push(converted);
    }
    if single {
        return Ok(files.remove(0));
    }
    if webm {
        let output = dir.join(format!("{track}.webm"));
        mux::join_webm(&files, &output).await?;
        for file in files {
            let _ = tokio::fs::remove_file(file).await;
        }
        return Ok(output);
    }
    let output = dir.join(format!("{track}.ts"));
    concat(&[], &files, &output).await?;
    Ok(output)
}

/// Whether an init section announces codecs that belong in WebM and that MPEG-TS cannot hold.
fn is_webm_init(init: &[u8]) -> bool {
    const EBML: &[u8] = &[0x1a, 0x45, 0xdf, 0xa3];
    let sample_entries: [&[u8; 4]; 4] = [b"vp08", b"vp09", b"av01", b"Opus"];
    init.starts_with(EBML)
        || init
            .windows(4)
            .any(|bytes| sample_entries.iter().any(|entry| bytes == *entry))
}

async fn write(path: &Path, data: &[u8]) -> Result<()> {
    tokio::fs::write(path, data)
        .await
        .map_err(|e| DownloadError::Io("세그먼트 저장", e))
}

/// Writes `head` and then the files, deleting each one as soon as it is copied.
async fn concat(head: &[u8], files: &[PathBuf], output: &Path) -> Result<()> {
    let copy = async {
        let mut out = tokio::fs::File::create(output).await?;
        out.write_all(head).await?;
        for path in files {
            let mut input = tokio::fs::File::open(path).await?;
            tokio::io::copy(&mut input, &mut out).await?;
            let _ = tokio::fs::remove_file(path).await;
        }
        out.flush().await
    };
    copy.await
        .map_err(|e| DownloadError::Io("세그먼트 병합", e))
}

/// `None` if the key is wrong or the data incomplete.
fn decrypt_aes128_cbc(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Option<Vec<u8>> {
    let mut buf = data.to_vec();
    let decrypted = cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?;
    Some(decrypted.to_vec())
}

/// How many segments to fetch at once. Under a speed limit, too many connections would each be
/// so slow that the server gives them up.
fn connections(settings: &RuntimeSettings) -> usize {
    let wanted = settings.hls_concurrency.max(1);
    if settings.speed_limit_kbps == 0 {
        return wanted;
    }
    let share = settings.speed_limit_kbps / settings.max_concurrent_downloads.max(1) as u64;
    ((share / MIN_SPEED_LIMIT_KBPS) as usize).clamp(1, wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;

    #[test]
    fn test_aes128_cbc_roundtrip() {
        let key = [0x11u8; 16];
        let iv = [0x22u8; 16];
        let plain = b"hello hls segment payload 123456";
        let mut buf = vec![0u8; plain.len() + 16];
        buf[..plain.len()].copy_from_slice(plain);
        let enc = cbc::Encryptor::<aes::Aes128>::new((&key).into(), (&iv).into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len())
            .unwrap();
        assert_eq!(decrypt_aes128_cbc(enc, &key, &iv).unwrap(), plain);
        assert_eq!(decrypt_aes128_cbc(&enc[..20], &key, &iv), None);
    }

    #[test]
    fn a_speed_limit_leaves_fewer_connections() {
        for (limit, expected) in [(0, 8), (50, 1), (600, 4), (100_000, 8)] {
            let settings = RuntimeSettings {
                download_dir: String::new(),
                max_concurrent_downloads: 3,
                hls_concurrency: 8,
                done_retention_mode: String::new(),
                firefox_cookies: false,
                speed_limit_kbps: limit,
            };
            assert_eq!(connections(&settings), expected, "{limit}");
        }
    }
}
