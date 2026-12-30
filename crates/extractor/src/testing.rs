//! Saved responses for the tests of `sites`.

use async_trait::async_trait;
use std::sync::Mutex;
use url::Url;

use crate::{Context, Extractor, HttpClient, MediaInfo, Request, Response, Result, find};

/// Answers with the first body whose address the request starts with. The rest are 404s.
pub struct Saved<'a> {
    answers: &'a [(&'a str, u16, &'a str)],
    requests: Mutex<Vec<Url>>,
}

#[async_trait]
impl HttpClient for Saved<'_> {
    async fn send(&self, request: Request) -> std::result::Result<Response, String> {
        self.requests.lock().unwrap().push(request.url.clone());
        let answer = self
            .answers
            .iter()
            .find(|(address, ..)| request.url.as_str().starts_with(address));
        let (status, body) = answer.map_or((404, ""), |(_, status, body)| (*status, *body));
        Ok(Response {
            status,
            url: request.url,
            cookies: Vec::new(),
            body: body.as_bytes().to_vec(),
        })
    }
}

pub async fn extract(address: &str, answers: &[(&str, u16, &str)]) -> Result<MediaInfo> {
    extract_logged(address, answers).await.0
}

/// Also returns the addresses that were asked for.
pub async fn extract_logged(
    address: &str,
    answers: &[(&str, u16, &str)],
) -> (Result<MediaInfo>, Vec<Url>) {
    let site = find(&Url::parse(address).unwrap()).expect("a supported address");
    extract_with(site, address, answers).await
}

pub async fn extract_with(
    site: &dyn Extractor,
    address: &str,
    answers: &[(&str, u16, &str)],
) -> (Result<MediaInfo>, Vec<Url>) {
    let saved = Saved {
        answers,
        requests: Mutex::default(),
    };
    let url = Url::parse(address).unwrap();
    let result = site.extract(&Context::new(&saved), &url).await;
    (result, saved.requests.into_inner().unwrap())
}
