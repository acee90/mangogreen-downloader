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
    /// Whether the user's cookies for the website may be sent along.
    pub with_login: bool,
}

impl Request {
    pub fn get(url: Url) -> Self {
        Self {
            method: Method::Get,
            url,
            headers: Vec::new(),
            body: Vec::new(),
            with_login: true,
        }
    }

    fn post(url: Url, content_type: &str, body: String) -> Self {
        Self {
            method: Method::Post,
            body: body.into_bytes(),
            ..Self::get(url)
        }
        .header("Content-Type", content_type)
    }

    pub fn post_json(url: Url, body: &serde_json::Value) -> Self {
        Self::post(url, "application/json", body.to_string())
    }

    /// Sends the fields as a web form does.
    pub fn post_form(url: Url, fields: &[(&str, &str)]) -> Self {
        let mut body = url::form_urlencoded::Serializer::new(String::new());
        let body = body.extend_pairs(fields).finish();
        Self::post(url, "application/x-www-form-urlencoded", body)
    }

    /// Adds parameters to the address.
    pub fn query(mut self, pairs: &[(&str, &str)]) -> Self {
        self.url.query_pairs_mut().extend_pairs(pairs);
        self
    }

    /// Keeps the user's cookies out, for requests that must not belong to an account.
    pub fn anonymous(mut self) -> Self {
        self.with_login = false;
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
    /// What the site sets in this response, each as `name=value`.
    pub cookies: Vec<String>,
    pub body: Vec<u8>,
}

/// The `Referer` for a request to `to` that comes from the page `from`: other websites only
/// learn its host, because the rest of an address can be secret.
pub(crate) fn referer(from: &Url, to: &Url) -> String {
    let origin = from.origin();
    if origin != to.origin() {
        return format!("{}/", origin.ascii_serialization());
    }
    let mut from = from.clone();
    from.set_fragment(None);
    // These only fail for addresses that cannot have them.
    let _ = from.set_username("");
    let _ = from.set_password(None);
    from.into()
}

/// Performs requests for extractors. Follows redirects and decompresses the body.
#[async_trait]
pub trait HttpClient: Send + Sync {
    /// Any status is a response. An `Err` says why there was none.
    async fn send(&self, request: Request) -> Result<Response, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_are_encoded() {
        let url = Url::parse("https://a.example/").unwrap();
        let request = Request::post_form(url, &[("a", "1&2"), ("b", "가 나")]);
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.body, b"a=1%262&b=%EA%B0%80+%EB%82%98");
    }

    #[test]
    fn referers_keep_secrets() {
        let from = Url::parse("https://me:pw@a.example/x?key=1#token").unwrap();
        let to = |to: &str| referer(&from, &Url::parse(to).unwrap());
        assert_eq!(to("https://a.example/v.mp4"), "https://a.example/x?key=1");
        assert_eq!(to("https://b.example/v.mp4"), "https://a.example/");
        assert_eq!(to("http://a.example/v.mp4"), "https://a.example/");
    }
}
