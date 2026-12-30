//! Plain media files, resumed with `Range` when the connection breaks.

use futures::StreamExt;
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderMap, HeaderValue, IF_RANGE,
    LAST_MODIFIED, RANGE,
};
use reqwest::{Response, StatusCode};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

use super::error::{DownloadError, Result};
use super::fetch;
use super::progress::{Progress, Update};
use super::session::Session;

/// Opens the URL. Compression is refused because a resumed download counts raw bytes.
pub async fn open(session: &Session, url: &str) -> Result<Response> {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    let resp =
        fetch::with_retry(|| async { fetch::get(session, url, headers.clone()).await }).await?;
    reject_unsupported(&resp)?;
    Ok(resp)
}

pub fn content_type(resp: &Response) -> String {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Whether the response is a playlist rather than the media itself.
pub fn is_playlist(resp: &Response) -> bool {
    let content_type = content_type(resp);
    content_type.contains("mpegurl") || is_dash(&content_type)
}

pub fn is_dash(content_type: &str) -> bool {
    content_type.contains("dash+xml")
}

/// Refuses responses that would otherwise be saved as a broken "video" file.
fn reject_unsupported(resp: &Response) -> Result<()> {
    let content_type = content_type(resp);
    if content_type.contains("text/html") || content_type.contains("application/xhtml") {
        Err(DownloadError::WebPage)
    } else {
        Ok(())
    }
}

/// What a later request needs to continue the same file.
struct Resume {
    total: u64,
    validator: Option<HeaderValue>,
}

impl Resume {
    /// `None` if the file cannot be continued. The size is also missing when the server
    /// compressed the body anyway, and then byte positions would not match.
    fn of(resp: &Response) -> Option<Self> {
        let total = resp.content_length()?;
        let etag = resp.headers().get(ETAG);
        let validator = etag
            .filter(|v| !v.as_bytes().starts_with(b"W/"))
            .or_else(|| resp.headers().get(LAST_MODIFIED))
            .cloned();
        Some(Self { total, validator })
    }

    /// Whether the response carries on at `offset` of the same file.
    fn continues(&self, resp: &Response, offset: u64) -> bool {
        resp.status() == StatusCode::PARTIAL_CONTENT
            && resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v == format!("bytes {offset}-{}/{}", self.total - 1, self.total))
    }
}

/// Saves the response to `part` and returns the size.
pub async fn download(
    progress: Progress<'_>,
    session: &Session,
    url: &str,
    first: Response,
    part: &Path,
) -> Result<u64> {
    let write_error = |e| DownloadError::Io("파일 쓰기", e);
    let mut file = tokio::fs::File::create(part)
        .await
        .map_err(|e| DownloadError::Io("임시 파일 생성", e))?;

    let mut resume = Resume::of(&first);
    let mut resp = first;
    let mut resumed = false;
    let mut downloaded = 0u64;
    let mut failures = 0;
    let clock = progress.clock();
    let mut received = 0u64;
    let mut last_report = Instant::now();

    loop {
        let total = resume.as_ref().map(|r| r.total);
        let mut stream = resp.bytes_stream();
        let mut error = None;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(e) => {
                    error = Some(DownloadError::from(e));
                    break;
                }
            };
            file.write_all(&chunk).await.map_err(write_error)?;
            downloaded += chunk.len() as u64;
            received += chunk.len() as u64;
            // The connection stays open meanwhile. If the server closes it, the download resumes
            // as after any other break.
            progress.received(chunk.len()).await;
            if resumed {
                failures = 0;
            }
            if last_report.elapsed() >= Duration::from_millis(400) {
                last_report = Instant::now();
                let speed = clock.rate(received);
                progress
                    .report(
                        "downloading",
                        Update {
                            percent: total
                                .filter(|t| *t > 0)
                                .map(|t| (downloaded as f64 / t as f64 * 100.0).min(99.9)),
                            speed: Some(speed),
                            eta: total
                                .map(|t| t.saturating_sub(downloaded) as f64 / speed.max(1.0)),
                            downloaded: Some(downloaded),
                            total,
                            msg: None,
                        },
                    )
                    .await;
            }
        }
        file.flush().await.map_err(write_error)?;

        let Some(mut error) = error else {
            return Ok(downloaded);
        };
        // The connection broke: ask for the rest, or for everything if that is impossible.
        resp = loop {
            failures += 1;
            if !error.is_retryable() || failures >= fetch::MAX_ATTEMPTS {
                return Err(error);
            }
            tokio::time::sleep(fetch::backoff(failures)).await;

            let mut headers = HeaderMap::new();
            headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
            if let Some(r) = resume.as_ref().filter(|_| downloaded > 0) {
                let range = format!("bytes={downloaded}-");
                headers.insert(
                    RANGE,
                    HeaderValue::from_str(&range).expect("digits are valid"),
                );
                if let Some(validator) = &r.validator {
                    headers.insert(IF_RANGE, validator.clone());
                }
            }
            match fetch::get(session, url, headers).await {
                Ok(next) => break next,
                Err(DownloadError::Http(StatusCode::RANGE_NOT_SATISFIABLE)) if downloaded > 0 => {
                    // The file changed. Without an offset the next request starts over.
                    downloaded = 0;
                    resume = None;
                }
                Err(e) => error = e,
            }
        };
        reject_unsupported(&resp)?;
        resumed = downloaded > 0
            && resume
                .as_ref()
                .is_some_and(|r| r.continues(&resp, downloaded));
        if !resumed {
            if resp.status() == StatusCode::PARTIAL_CONTENT {
                return Err(DownloadError::Network(
                    "서버가 이어받기 요청에 다른 구간을 보냈습니다".to_string(),
                ));
            }
            resume = Resume::of(&resp);
            downloaded = 0;
        }
        file.set_len(downloaded).await.map_err(write_error)?;
        file.seek(std::io::SeekFrom::Start(downloaded))
            .await
            .map_err(write_error)?;
    }
}
