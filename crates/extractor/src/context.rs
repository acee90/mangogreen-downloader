use serde::de::DeserializeOwned;
use url::Url;

use crate::{
    ExtractError, Format, HttpClient, MediaInfo, Request, Response, Result, dash, hls, sites,
};

/// What an extractor works with besides the URL.
pub struct Context<'a> {
    client: &'a dyn HttpClient,
    referer: Option<&'a Url>,
    /// How many pages led to this one.
    depth: u8,
}

/// Pages can link to each other in a circle.
const MAX_DEPTH: u8 = 3;

/// A text document and the address it finally came from.
#[derive(Debug, Clone)]
pub struct Page {
    pub url: Url,
    pub text: String,
}

impl<'a> Context<'a> {
    pub fn new(client: &'a dyn HttpClient) -> Self {
        Self {
            client,
            referer: None,
            depth: 0,
        }
    }

    /// The page that contains the video, if the address was found on another page.
    pub fn referer(&self) -> Option<&Url> {
        self.referer
    }

    /// Extracts a video that the page `from` embeds or links to. Only for supported websites.
    pub async fn follow(&self, url: &Url, from: &Url) -> Result<MediaInfo> {
        let site = sites::find(url).filter(|_| self.depth < MAX_DEPTH);
        let ctx = Context {
            client: self.client,
            referer: Some(from),
            depth: self.depth + 1,
        };
        site.ok_or(ExtractError::NoMedia)?.extract(&ctx, url).await
    }

    /// Returns the response whatever its status, for sites that explain errors in the body.
    pub async fn send(&self, request: Request) -> Result<Response> {
        let response = self.client.send(request).await;
        response.map_err(ExtractError::Network)
    }

    async fn success(&self, request: Request) -> Result<Response> {
        let response = self.send(request).await?;
        if (200..300).contains(&response.status) {
            Ok(response)
        } else {
            Err(ExtractError::from_status(response.status))
        }
    }

    pub async fn page(&self, request: Request) -> Result<Page> {
        let response = self.success(request).await?;
        Ok(Page {
            url: response.url,
            text: String::from_utf8_lossy(&response.body).into_owned(),
        })
    }

    pub async fn json<T: DeserializeOwned>(&self, request: Request) -> Result<T> {
        let response = self.success(request).await?;
        serde_json::from_slice(&response.body)
            .map_err(|e| ExtractError::SiteChanged(format!("JSON: {e}")))
    }

    /// The streams of an HLS playlist, whether it lists variants or is a single stream.
    pub async fn hls_formats(&self, request: Request) -> Result<Vec<Format>> {
        let page = self.page(request).await?;
        if !page.text.trim_start().starts_with("#EXTM3U") {
            return Err(ExtractError::SiteChanged("not an HLS playlist".to_string()));
        }
        Ok(hls::formats(&page.text, &page.url))
    }

    /// The streams of a DASH manifest.
    pub async fn dash_formats(&self, request: Request) -> Result<Vec<Format>> {
        let page = self.page(request).await?;
        dash::formats(&page.text, &page.url)
    }
}
