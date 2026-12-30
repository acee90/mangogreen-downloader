//! Joins downloaded tracks with ffmpeg, without re-encoding.

use std::path::{Path, PathBuf};
use tokio::process::Command;

use super::error::{DownloadError, Result};

/// The small ffmpeg shipped beside the engine, if it is there.
fn bundled_ffmpeg() -> Option<PathBuf> {
    let engine = std::env::current_exe().ok()?;
    // The second name is the old one, from builds made before the rename.
    ["mangogreen-ffmpeg", "metube-ffmpeg"]
        .map(|name| engine.with_file_name(name))
        .into_iter()
        .find(|path| path.is_file())
}

/// Writes an MP4. A separate audio file replaces any sound in the video file.
pub async fn video(input: &Path, audio: Option<&Path>, output: &Path) -> Result<()> {
    const COPY: &[&str] = &["-c", "copy", "-movflags", "+faststart", "-f", "mp4"];
    const COPY_BOTH: &[&str] = &[
        "-map",
        "0:v:0",
        "-map",
        "1:a:0",
        "-c",
        "copy",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ];
    match audio {
        Some(audio) => run(&[input, audio], COPY_BOTH, None, output).await,
        None => run(&[input], COPY, None, output).await,
    }
}

/// Writes a WebM, which holds VP8, VP9 or AV1 with Opus or Vorbis.
pub async fn webm(input: &Path, audio: Option<&Path>, output: &Path) -> Result<()> {
    const COPY: &[&str] = &["-c", "copy", "-f", "webm"];
    const COPY_BOTH: &[&str] = &["-map", "0:v:0", "-map", "1:a:0", "-c", "copy", "-f", "webm"];
    match audio {
        Some(audio) => run(&[input, audio], COPY_BOTH, None, output).await,
        None => run(&[input], COPY, None, output).await,
    }
}

/// Writes an M4A. Only sound that M4A cannot hold is re-encoded, by a system ffmpeg.
pub async fn audio(input: &Path, output: &Path) -> Result<()> {
    const COPY: &[&str] = &["-vn", "-c:a", "copy", "-f", "ipod"];
    const ENCODE: &[&str] = &["-vn", "-c:a", "aac", "-f", "ipod"];
    run(&[input], COPY, Some(ENCODE), output).await
}

/// Rewrites fragmented MP4 as MPEG-TS, which can be joined end to end.
pub async fn mpegts(input: &Path, output: &Path) -> Result<()> {
    run(&[input], &["-c", "copy", "-f", "mpegts"], None, output).await
}

/// Joins WebM files of the same codecs, for codecs that MPEG-TS cannot hold.
pub async fn join_webm(files: &[PathBuf], output: &Path) -> Result<()> {
    // The names are the engine's own and relative to the list, so nothing needs escaping.
    let list: String = files
        .iter()
        .filter_map(|file| Some(format!("file '{}'\n", file.file_name()?.to_str()?)))
        .collect();
    let list_path = output.with_extension("txt");
    tokio::fs::write(&list_path, list)
        .await
        .map_err(|e| DownloadError::Io("세그먼트 병합", e))?;
    const COPY: &[&str] = &["-c", "copy", "-f", "webm"];
    run(&[&list_path], COPY, None, output).await
}

/// The bundled ffmpeg only knows common formats and has no encoder, so a system ffmpeg,
/// where installed, is the fallback for everything else.
async fn run(
    inputs: &[&Path],
    args: &[&str],
    system_fallback: Option<&[&str]>,
    output: &Path,
) -> Result<()> {
    let system = PathBuf::from("ffmpeg");
    let mut attempts: Vec<(PathBuf, &[&str])> = Vec::new();
    attempts.extend(bundled_ffmpeg().map(|p| (p, args)));
    attempts.push((system.clone(), args));
    attempts.extend(system_fallback.map(|args| (system, args)));

    let mut last_err = DownloadError::FfmpegMissing;
    for (program, args) in attempts {
        match run_ffmpeg(&program, inputs, args, output).await {
            Ok(()) => return Ok(()),
            // A missing fallback says nothing about why the earlier attempt failed.
            Err(DownloadError::FfmpegMissing) => {}
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

async fn run_ffmpeg(program: &Path, inputs: &[&Path], args: &[&str], output: &Path) -> Result<()> {
    let mut command = Command::new(program);
    command.args(["-nostdin", "-y"]);
    for input in inputs {
        if input.extension().is_some_and(|ext| ext == "txt") {
            command.args(["-f", "concat"]);
        }
        command.arg("-i").arg(input);
    }
    let result = command
        .args(args)
        .arg(output)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => DownloadError::FfmpegMissing,
            _ => DownloadError::Ffmpeg(e.to_string()),
        })?;
    let stderr = String::from_utf8_lossy(&result.stderr);
    // Without a VP9 decoder ffmpeg reports success, but the MP4 cannot be opened.
    let broken = stderr.contains("Unsupported pixel format");
    if result.status.success() && !broken {
        return Ok(());
    }
    Err(DownloadError::Ffmpeg(
        stderr.lines().last().unwrap_or("unknown error").to_string(),
    ))
}
