//! What the requests of one job have in common.

use mangogreen_extractor::{Format, HttpClient, Method, Request, Response};
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_LANGUAGE, AUTHORIZATION, CONTENT_TYPE, COOKIE, HeaderMap, HeaderName,
    HeaderValue, LOCATION, RANGE, SET_COOKIE, USER_AGENT,
};
use std::sync::Arc;
use url::Url;

use super::error::{DownloadError, Result};
use super::fetch;
use crate::firefox::Jar;
use crate::models::AddRequest;
use crate::net::{Web, is_public_suffix};

#[derive(Clone)]
pub struct Session {
    web: Web,
    headers: HeaderMap,
    login: Option<Login>,
    /// The browser's cookies, which know themselves where they may go.
    jar: Option<Arc<Jar>>,
}

/// Credentials that only the website itself may see.
#[derive(Clone)]
struct Login {
    /// The website's host. Subdomains belong to it, unless it is an IP address.
    site: String,
    has_subdomains: bool,
    secure: bool,
    headers: HeaderMap,
}

impl Login {
    /// Whether the address is the website's: its host or a subdomain, and not less secure.
    fn covers(&self, url: &Url) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let same_site = host == self.site
            || (self.has_subdomains
                && host
                    .strip_suffix(&self.site)
                    .is_some_and(|rest| rest.ends_with('.')));
        same_site && (url.scheme() == "https" || !self.secure)
    }

    fn for_page(page: &Url, headers: HeaderMap) -> Self {
        let host = page.host_str().unwrap_or("");
        // The mobile version belongs to the same website.
        let site = ["www.", "m."]
            .iter()
            .find_map(|prefix| host.strip_prefix(prefix))
            .filter(|site| !is_public_suffix(site));
        Self {
            site: site.unwrap_or(host).to_string(),
            has_subdomains: page.domain().is_some(),
            secure: page.scheme() == "https",
            headers,
        }
    }

    /// Streams often spread over sibling hosts such as `v1.cdn.example` and `v2.cdn.example`.
    fn for_stream(stream: &Url, headers: HeaderMap) -> Self {
        let mut login = Self::for_page(stream, headers);
        if login.has_subdomains
            && let Some((_, parent)) = login.site.split_once('.')
            && !is_public_suffix(parent)
        {
            login.site = parent.to_string();
        }
        login
    }
}

impl Session {
    /// For a stream address: the browser sent these headers for exactly this stream. Cookies
    /// stay on its website, as in the browser, wherever the playlist leads.
    pub fn for_stream(web: Web, req: &AddRequest, stream: &Url) -> Self {
        let mut headers = browser_headers(req);
        let cookie = headers.remove(COOKIE).map(|value| (COOKIE, value));
        Self {
            web,
            headers,
            login: Some(Login::for_stream(stream, cookie.into_iter().collect())),
            jar: None,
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
            login: Some(Login::for_page(page, pick([COOKIE, AUTHORIZATION]))),
            jar: None,
        }
    }

    pub fn with_jar(self, jar: Option<Arc<Jar>>) -> Self {
        Self { jar, ..self }
    }

    /// Adds the headers that the format's server requires. Its own cookies replace the browser's:
    /// both can have one with the same name, and only the format's fits the address.
    pub fn for_format(&self, format: &Format) -> Self {
        let mut session = self.clone();
        let is_cookie = |(name, _): &(String, String)| name.eq_ignore_ascii_case("cookie");
        if format.headers.iter().any(is_cookie) {
            session.login = None;
            session.jar = None;
        }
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
        let mut headers = self.headers.clone();
        headers.extend(extra);
        if self.jar.is_some() {
            return self.send_with_jar(method, url.clone(), headers, body).await;
        }
        let headers = self.with_credentials(headers, url);
        let request = self
            .web
            .request(method, url)
            .map_err(|_| DownloadError::InternalAddress)?;
        Ok(request.headers(headers).body(body).send().await?)
    }

    /// Follows redirects like a browser, which picks the cookies for every address anew. The HTTP
    /// client would drop them on the way from `example.com` to `www.example.com`.
    async fn send_with_jar(
        &self,
        mut method: reqwest::Method,
        mut url: Url,
        mut headers: HeaderMap,
        mut body: Vec<u8>,
    ) -> Result<reqwest::Response> {
        for _ in 0..=10 {
            let request = self
                .web
                .single_request(method.clone(), &url)
                .map_err(|_| DownloadError::InternalAddress)?;
            let resp = request
                .headers(self.with_credentials(headers.clone(), &url))
                .body(body.clone())
                .send()
                .await?;
            let status = resp.status().as_u16();
            let target = resp.headers().get(LOCATION);
            // Some websites leave their addresses unescaped.
            let target = target.and_then(|v| std::str::from_utf8(v.as_bytes()).ok());
            let Some(next) = target
                .filter(|_| matches!(status, 301 | 302 | 303 | 307 | 308))
                .and_then(|target| url.join(target).ok())
                .filter(|next| matches!(next.scheme(), "http" | "https"))
            else {
                return Ok(resp);
            };
            if status == 303 || (status < 303 && method == reqwest::Method::POST) {
                method = reqwest::Method::GET;
                body.clear();
                headers.remove(CONTENT_TYPE);
            }
            // What the site's extractor added was for the first server only.
            if next.origin() != url.origin() {
                headers.remove(COOKIE);
                headers.remove(AUTHORIZATION);
            }
            url = next;
        }
        Err(DownloadError::Network("too many redirects".to_string()))
    }

    /// Adds the credentials that this address may see.
    fn with_credentials(&self, mut headers: HeaderMap, url: &Url) -> HeaderMap {
        if let Some(login) = self.login.as_ref().filter(|l| l.covers(url)) {
            for (name, value) in &login.headers {
                // The site's extractor may add cookies of its own.
                let value = match headers.get(name) {
                    Some(own) if name == COOKIE => join_cookies(value, own),
                    Some(_) => continue,
                    None => value.clone(),
                };
                headers.insert(name, value);
            }
        }
        if let Some(cookies) = self.jar.as_ref().and_then(|jar| jar.header(url)) {
            let cookies = match headers.get(COOKIE) {
                Some(own) => join_cookies(&cookies, own),
                None => cookies,
            };
            headers.insert(COOKIE, cookies);
        }
        headers
    }
}

/// The `name=value` parts of the `Set-Cookie` headers.
fn cookies(headers: &HeaderMap) -> Vec<String> {
    let all = headers.get_all(SET_COOKIE).iter();
    all.filter_map(|value| Some(value.to_str().ok()?.split(';').next()?.trim().to_string()))
        .collect()
}

/// Servers take the first of two cookies with the same name, so the browser's go first.
fn join_cookies(browser: &HeaderValue, own: &HeaderValue) -> HeaderValue {
    let joined = [browser.as_bytes(), own.as_bytes()].join(&b"; "[..]);
    let mut value = HeaderValue::from_bytes(&joined).expect("two valid values stay valid");
    value.set_sensitive(browser.is_sensitive());
    value
}

pub fn has_cookies(req: &AddRequest) -> bool {
    browser_headers(req).contains_key(COOKIE)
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
        let mut session = self.clone();
        if !request.with_login {
            session.login = None;
            session.jar = None;
        }
        let answer = fetch::with_retry(|| async {
            let (headers, body) = (headers.clone(), request.body.clone());
            let resp = Session::send(&session, method.clone(), &request.url, headers, body).await?;
            let status = DownloadError::Http(resp.status());
            if status.is_retryable() {
                return Err(status);
            }
            Ok(Response {
                status: resp.status().as_u16(),
                url: resp.url().clone(),
                cookies: cookies(resp.headers()),
                body: fetch::document(resp).await?,
            })
        })
        .await;
        match answer {
            Err(DownloadError::Http(status)) => Ok(Response {
                status: status.as_u16(),
                url: request.url,
                cookies: Vec::new(),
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
        let url = |url: &str| Url::parse(url).unwrap();
        let covers = |page: &str, target: &str| {
            Login::for_page(&url(page), HeaderMap::new()).covers(&url(target))
        };
        let page = "https://www.video.example/watch";
        assert!(covers(page, "https://www.video.example/api"));
        assert!(covers(page, "https://api.video.example/v1"));
        assert!(covers(
            "https://m.video.example/1",
            "https://www.video.example/1"
        ));
        assert!(!covers("https://m.co.kr/1", "https://www.co.kr/1"));
        assert!(!covers(page, "http://www.video.example/api"));
        assert!(!covers(page, "https://cdn.example/v.mp4"));
        assert!(!covers(page, "https://evilvideo.example/"));
        assert!(!covers("http://1.2.3.4/", "http://9.1.2.3.4.example/"));

        let covers = |stream: &str, target: &str| {
            Login::for_stream(&url(stream), HeaderMap::new()).covers(&url(target))
        };
        let stream = "https://v1.video.example/a.m3u8";
        assert!(covers(stream, "https://v2.video.example/1.ts"));
        assert!(!covers(stream, "https://cdn.example/1.ts"));
        assert!(covers("https://video.co.kr/a", "https://v.video.co.kr/1"));
        assert!(!covers("https://video.co.kr/a", "https://other.co.kr/1"));
        assert!(!covers("https://video.com/a", "https://other.com/1"));
        assert!(!covers("http://10.0.0.1/a", "http://10.0.0.2/1"));
    }

    #[test]
    fn a_formats_own_cookies_replace_the_browsers() {
        let page = Url::parse("https://video.example/1").unwrap();
        let request = r#"{"url": "https://video.example/1",
            "ytdl_options_overrides": {"http_headers": {"Cookie": "a=browser"}}}"#;
        let request: AddRequest = serde_json::from_str(request).unwrap();
        let session = Session::for_page(Web::unrestricted(), &request, &page);
        let mut format = Format::default();
        assert!(session.for_format(&format).login.is_some());
        format.headers = vec![("Cookie".to_string(), "a=own".to_string())];
        let session = session.for_format(&format);
        assert!(session.login.is_none());
        assert_eq!(session.headers[COOKIE], "a=own");
    }

    #[test]
    fn cookies_are_read_and_joined() {
        let mut headers = HeaderMap::new();
        for cookie in ["a=1; Path=/; Secure", "b=2"] {
            headers.append(SET_COOKIE, HeaderValue::from_static(cookie));
        }
        assert_eq!(cookies(&headers), ["a=1", "b=2"]);
        let value = HeaderValue::from_static;
        assert_eq!(join_cookies(&value("sid=x"), &value("a=1")), "sid=x; a=1");
    }
}
