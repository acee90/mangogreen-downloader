//! HTTP requests with one shared retry policy.

use mangogreen_extractor::hls::ByteRange;
use reqwest::header::{ACCEPT_ENCODING, HeaderMap, HeaderValue, RANGE};
use reqwest::{Method, Response, StatusCode};
use std::time::Duration;
use url::Url;

use super::error::{DownloadError, Result};
use super::progress::Progress;
use super::session::Session;

pub const MAX_ATTEMPTS: u32 = 5;

/// The wait after the given number of consecutive failures.
pub fn backoff(failures: u32) -> Duration {
    Duration::from_millis(500 << failures.saturating_sub(1).min(4))
}

pub async fn with_retry<T, F>(attempt: impl Fn() -> F) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    let mut failures = 0;
    loop {
        match attempt().await {
            Err(e) if e.is_retryable() && failures + 1 < MAX_ATTEMPTS => {
                failures += 1;
                tokio::time::sleep(backoff(failures)).await;
            }
            other => return other,
        }
    }
}

/// Sends one GET and turns an error status into an error.
pub async fn get(session: &Session, url: &str, headers: HeaderMap) -> Result<Response> {
    let url = Url::parse(url).map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let resp = session.send(Method::GET, &url, headers, Vec::new()).await?;
    if resp.status().is_success() {
        Ok(resp)
    } else {
        Err(DownloadError::Http(resp.status()))
    }
}

/// More than any real page or playlist has. Any website can be asked for one.
const MAX_DOCUMENT_BYTES: usize = 64 << 20;

/// The body of a page, playlist or API answer.
pub async fn document(mut resp: Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if body.len() + chunk.len() > MAX_DOCUMENT_BYTES {
            return Err(DownloadError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// A playlist and the address it finally came from, which its relative links refer to.
pub async fn text(session: &Session, url: &str) -> Result<(String, Url)> {
    with_retry(|| async {
        let resp = get(session, url, HeaderMap::new()).await?;
        let base = resp.url().clone();
        let body = document(resp).await?;
        Ok((String::from_utf8_lossy(&body).into_owned(), base))
    })
    .await
}

/// A piece of the media.
pub async fn bytes(
    progress: Progress<'_>,
    session: &Session,
    url: &str,
    range: Option<ByteRange>,
) -> Result<Vec<u8>> {
    let mut headers = HeaderMap::new();
    if let Some(r) = range {
        let value = format!("bytes={}-{}", r.offset, r.offset + r.length - 1);
        headers.insert(
            RANGE,
            HeaderValue::from_str(&value).expect("digits are valid"),
        );
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }
    with_retry(|| async {
        let mut resp = get(session, url, headers.clone()).await?;
        let partial = resp.status() == StatusCode::PARTIAL_CONTENT;
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            body.extend_from_slice(&chunk);
            progress.received(chunk.len()).await;
        }
        let Some(r) = range else {
            return Ok(body);
        };
        // A server that ignores Range sends the whole file.
        let start = if partial { 0 } else { r.offset as usize };
        body.get(start..start + r.length as usize)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| DownloadError::Network("응답이 요청한 범위보다 짧습니다".to_string()))
    })
    .await
}
