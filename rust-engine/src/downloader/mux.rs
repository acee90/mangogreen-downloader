//! Joins downloaded tracks with ffmpeg, without re-encoding.

use std::path::{Path, PathBuf};
use tokio::process::Command;

use super::error::{DownloadError, Result};

/// The small ffmpeg shipped beside the engine, if it is there.
fn bundled_ffmpeg() -> Option<PathBuf> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("metube-ffmpeg");
    path.is_file().then_some(path)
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
    if result.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&result.stderr);
    Err(DownloadError::Ffmpeg(
        stderr.lines().last().unwrap_or("unknown error").to_string(),
    ))
}
