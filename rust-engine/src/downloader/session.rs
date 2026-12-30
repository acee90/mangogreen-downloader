//! What the requests of one job have in common.

use metube_extractor::{Format, HttpClient, Method, Request, Response};
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_LANGUAGE, AUTHORIZATION, COOKIE, HeaderMap, HeaderName, HeaderValue,
    RANGE, USER_AGENT,
};
use url::Url;

use super::error::{DownloadError, Result};
use super::fetch;
use crate::models::AddRequest;
use crate::net::Web;

#[derive(Clone)]
pub struct Session {
    web: Web,
    headers: HeaderMap,
    login: Option<Login>,
}

/// Credentials that only the website itself may see.
#[derive(Clone)]
struct Login {
    page: Url,
    headers: HeaderMap,
}

impl Login {
    /// Whether the address is the website's: its host or a subdomain, and not less secure.
    fn covers(&self, url: &Url) -> bool {
        let (Some(site), Some(host)) = (self.page.host_str(), url.host_str()) else {
            return false;
        };
        let site = site.strip_prefix("www.").unwrap_or(site);
        let same_site = host == site
            || (self.page.domain().is_some()
                && host
                    .strip_suffix(site)
                    .is_some_and(|rest| rest.ends_with('.')));
        same_site && (url.scheme() == "https" || self.page.scheme() == "http")
    }
}

impl Session {
    /// For a stream address: the browser sent these headers for exactly this stream.
    pub fn for_stream(web: Web, req: &AddRequest) -> Self {
        Self {
            web,
            headers: browser_headers(req),
            login: None,
        }
    }

    /// For the address of a web page. Requests go to many hosts, so credentials are limited to
    /// the website, and `Referer` and the like are up to the extractor.
    pub fn for_page(web: Web, req: &AddRequest, page: &Url) -> Self {
        let given = browser_headers(req);
        let pick = |names: [HeaderName; 2]| -> HeaderMap {
            names
                .into_iter()
                .filter_map(|name| given.get(&name).cloned().map(|value| (name, value)))
                .collect()
        };
        Self {
            web,
            headers: pick([USER_AGENT, ACCEPT_LANGUAGE]),
            login: Some(Login {
                page: page.clone(),
                headers: pick([COOKIE, AUTHORIZATION]),
            }),
        }
    }

    /// Adds the headers that the format's server requires.
    pub fn for_format(&self, format: &Format) -> Self {
        let mut session = self.clone();
        insert_all(&mut session.headers, &format.headers);
        session
    }

    /// Sends a request with these headers besides the usual ones. Any status is a response.
    pub async fn send(
        &self,
        method: reqwest::Method,
        url: &Url,
        extra: HeaderMap,
        body: Vec<u8>,
    ) -> Result<reqwest::Response> {
        let mut headers = HeaderMap::new();
        if let Some(login) = self.login.as_ref().filter(|l| l.covers(url)) {
            headers.extend(login.headers.clone());
        }
        headers.extend(self.headers.clone());
        headers.extend(extra);
        let request = self
            .web
            .request(method, url)
            .map_err(|_| DownloadError::InternalAddress)?;
        Ok(request.headers(headers).body(body).send().await?)
    }
}

/// Headers from the browser, minus those the engine decides for itself.
fn browser_headers(req: &AddRequest) -> HeaderMap {
    let mut map = HeaderMap::new();
    if let Some(overrides) = &req.ytdl_options_overrides {
        insert_all(&mut map, &overrides.http_headers);
    }
    map.remove(RANGE);
    map.remove(ACCEPT_ENCODING);
    map
}

/// Skips headers that are not valid HTTP.
fn insert_all<'a, T>(map: &mut HeaderMap, headers: T)
where
    T: IntoIterator,
    T::Item: HeaderPair<'a>,
{
    for pair in headers {
        let (name, value) = pair.pair();
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            map.insert(name, value);
        }
    }
}

trait HeaderPair<'a> {
    fn pair(self) -> (&'a str, &'a str);
}

impl<'a> HeaderPair<'a> for (&'a String, &'a String) {
    fn pair(self) -> (&'a str, &'a str) {
        (self.0, self.1)
    }
}

impl<'a> HeaderPair<'a> for &'a (String, String) {
    fn pair(self) -> (&'a str, &'a str) {
        (&self.0, &self.1)
    }
}

/// The network access of extractors.
#[async_trait::async_trait]
impl HttpClient for Session {
    async fn send(&self, request: Request) -> std::result::Result<Response, String> {
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
        };
        let mut headers = HeaderMap::new();
        insert_all(&mut headers, &request.headers);
        let answer = fetch::with_retry(|| async {
            let (headers, body) = (headers.clone(), request.body.clone());
            let resp = Session::send(self, method.clone(), &request.url, headers, body).await?;
            let status = DownloadError::Http(resp.status());
            if status.is_retryable() {
                return Err(status);
            }
            Ok(Response {
                status: resp.status().as_u16(),
                url: resp.url().clone(),
                body: resp.bytes().await?.to_vec(),
            })
        })
        .await;
        match answer {
            Err(DownloadError::Http(status)) => Ok(Response {
                status: status.as_u16(),
                url: request.url,
                body: Vec::new(),
            }),
            other => other.map_err(|e| match e {
                DownloadError::Network(e) => e,
                e => e.to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_stays_on_the_website() {
        let login = |page: &str| Login {
            page: Url::parse(page).unwrap(),
            headers: HeaderMap::new(),
        };
        let covers = |page: &str, url: &str| login(page).covers(&Url::parse(url).unwrap());
        let page = "https://www.video.example/watch";
        assert!(covers(page, "https://www.video.example/api"));
        assert!(covers(page, "https://api.video.example/v1"));
        assert!(!covers(page, "http://www.video.example/api"));
        assert!(!covers(page, "https://cdn.example/v.mp4"));
        assert!(!covers(page, "https://evilvideo.example/"));
        assert!(!covers("http://1.2.3.4/", "http://9.1.2.3.4.example/"));
    }
}
