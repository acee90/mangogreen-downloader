use serde::de::DeserializeOwned;
use url::Url;

use crate::{ExtractError, Format, HttpClient, Request, Response, Result, dash, hls};

/// What an extractor works with besides the URL.
pub struct Context<'a> {
    client: &'a dyn HttpClient,
}

/// A text document and the address it finally came from.
#[derive(Debug, Clone)]
pub struct Page {
    pub url: Url,
    pub text: String,
}

impl<'a> Context<'a> {
    pub fn new(client: &'a dyn HttpClient) -> Self {
        Self { client }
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
