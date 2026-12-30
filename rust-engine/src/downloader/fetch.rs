//! HTTP requests with one shared retry policy.

use metube_extractor::hls::ByteRange;
use reqwest::header::{ACCEPT_ENCODING, HeaderMap, HeaderName, HeaderValue, RANGE};
use reqwest::{Client, Response, StatusCode};
use std::time::Duration;
use url::Url;

use super::error::{DownloadError, Result};

use crate::models::AddRequest;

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

/// Headers the browser sent for this stream, minus those the engine decides for itself.
pub fn request_headers(req: &AddRequest) -> HeaderMap {
    let mut map = HeaderMap::new();
    if let Some(overrides) = &req.ytdl_options_overrides {
        for (k, v) in &overrides.http_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                map.insert(name, val);
            }
        }
    }
    map.remove(RANGE);
    map.remove(ACCEPT_ENCODING);
    map
}

/// Sends one GET and turns an error status into an error.
pub async fn get(client: &Client, url: &str, headers: HeaderMap) -> Result<Response> {
    let resp = client.get(url).headers(headers).send().await?;
    if resp.status().is_success() {
        Ok(resp)
    } else {
        Err(DownloadError::Http(resp.status()))
    }
}

/// A playlist and the address it finally came from, which its relative links refer to.
pub async fn text(client: &Client, url: &str, headers: &HeaderMap) -> Result<(String, Url)> {
    with_retry(|| async {
        let resp = get(client, url, headers.clone()).await?;
        let base = resp.url().clone();
        Ok((resp.text().await?, base))
    })
    .await
}

pub async fn bytes(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    range: Option<ByteRange>,
) -> Result<Vec<u8>> {
    let mut headers = headers.clone();
    if let Some(r) = range {
        let value = format!("bytes={}-{}", r.offset, r.offset + r.length - 1);
        headers.insert(
            RANGE,
            HeaderValue::from_str(&value).expect("digits are valid"),
        );
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }
    with_retry(|| async {
        let resp = get(client, url, headers.clone()).await?;
        let partial = resp.status() == StatusCode::PARTIAL_CONTENT;
        let body = resp.bytes().await?;
        let Some(r) = range else {
            return Ok(body.to_vec());
        };
        // A server that ignores Range sends the whole file.
        let start = if partial { 0 } else { r.offset as usize };
        body.get(start..start + r.length as usize)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| DownloadError::Network("응답이 요청한 범위보다 짧습니다".to_string()))
    })
    .await
}
