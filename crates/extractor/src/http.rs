use async_trait::async_trait;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn get(url: Url) -> Self {
        Self {
            method: Method::Get,
            url,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn post_json(url: Url, body: &serde_json::Value) -> Self {
        Self {
            method: Method::Post,
            url,
            headers: Vec::new(),
            body: body.to_string().into_bytes(),
        }
        .header("Content-Type", "application/json")
    }

    /// Adds parameters to the address.
    pub fn query(mut self, pairs: &[(&str, &str)]) -> Self {
        self.url.query_pairs_mut().extend_pairs(pairs);
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    /// Where redirects ended. Relative links refer to this address.
    pub url: Url,
    pub body: Vec<u8>,
}

/// Performs requests for extractors. Follows redirects and decompresses the body.
#[async_trait]
pub trait HttpClient: Send + Sync {
    /// Any status is a response. An `Err` says why there was none.
    async fn send(&self, request: Request) -> Result<Response, String>;
}
