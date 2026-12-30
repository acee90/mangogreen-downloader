//! HTTP clients, and the rule that keeps website extraction out of the local network.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Client, ClientBuilder, Method, RequestBuilder, redirect};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};

/// The address belongs to this computer or the local network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InternalAddress;

impl fmt::Display for InternalAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("internal network address")
    }
}

impl std::error::Error for InternalAddress {}

#[derive(Clone)]
pub struct Web {
    client: Client,
    /// Returns redirects instead of following them.
    single: Client,
    /// `Some` if internal addresses are refused.
    guard: Option<Guard>,
}

impl Web {
    /// For servers in the local network, which may use other local addresses.
    pub fn unrestricted() -> Self {
        Self {
            client: build(base()),
            single: build(base().redirect(redirect::Policy::none())),
            guard: None,
        }
    }

    /// For a stream that the user or the browser extension chose. It may be local, but one on
    /// the internet must not lead into the local network with its playlists and redirects.
    ///
    /// `public` and `local` are what `public_only` and `unrestricted` return.
    pub async fn for_stream(public: &Self, local: &Self, stream: &Url) -> Self {
        let Some(host) = stream.domain() else {
            let web = if public.allows(stream) { public } else { local };
            return web.clone();
        };
        Self::for_addresses(public, host, &lookup(host).await)
    }

    /// Routers often give a local server a public IPv6 address besides its private one, so one
    /// local address is enough.
    fn for_addresses(public: &Self, host: &str, addresses: &[SocketAddr]) -> Self {
        let local = addresses.iter().filter(|a| !is_public(a.ip()));
        let local: Vec<SocketAddr> = local.copied().collect();
        if local.is_empty() {
            public.clone()
        } else {
            Self::pinned(host, &local)
        }
    }

    /// Without limits, but the name keeps these local addresses. Otherwise its owner could point
    /// it to the internet for the playlist, which then would be trusted. A proxy would look the
    /// name up again.
    fn pinned(host: &str, addresses: &[SocketAddr]) -> Self {
        let base = || base().resolve_to_addrs(host, addresses).no_proxy();
        Self {
            client: build(base()),
            single: build(base().redirect(redirect::Policy::none())),
            guard: None,
        }
    }

    /// For addresses that a website chose, which must not reach the local network.
    ///
    /// With a proxy configured, names are resolved by the proxy, so only literal IP addresses
    /// are checked here.
    pub fn public_only() -> Self {
        Self::guarded(Guard {
            proxies: proxy_hosts().into(),
        })
    }

    fn guarded(guard: Guard) -> Self {
        let for_redirects = guard.clone();
        let redirects = redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > 10 {
                attempt.error("too many redirects")
            } else if for_redirects.refuses(attempt.url()) {
                attempt.error(InternalAddress)
            } else {
                attempt.follow()
            }
        });
        Self {
            client: build(
                base()
                    .redirect(redirects)
                    .dns_resolver(Arc::new(guard.clone())),
            ),
            single: build(
                base()
                    .redirect(redirect::Policy::none())
                    .dns_resolver(Arc::new(guard.clone())),
            ),
            guard: Some(guard),
        }
    }

    /// Whether the address itself is fine. Its name may still turn out to be an internal one.
    pub fn allows(&self, url: &Url) -> bool {
        !self.guard.as_ref().is_some_and(|guard| guard.refuses(url))
    }

    pub fn request(&self, method: Method, url: &Url) -> Result<RequestBuilder, InternalAddress> {
        // An IP address in the URL never reaches the resolver.
        if !self.allows(url) {
            return Err(InternalAddress);
        }
        Ok(self.client.request(method, url.clone()))
    }

    /// Like `request`, but the caller has to follow redirects.
    pub fn single_request(
        &self,
        method: Method,
        url: &Url,
    ) -> Result<RequestBuilder, InternalAddress> {
        if !self.allows(url) {
            return Err(InternalAddress);
        }
        Ok(self.single.request(method, url.clone()))
    }
}

/// The addresses of a name. None are left to the request, which a proxy may still answer.
async fn lookup(host: &str) -> Vec<SocketAddr> {
    for wait in [500, 1000, 0] {
        if let Ok(found) = tokio::net::lookup_host((host, 0)).await {
            return found.collect();
        }
        // The network may just be coming back.
        tokio::time::sleep(Duration::from_millis(wait)).await;
    }
    Vec::new()
}

fn base() -> ClientBuilder {
    Client::builder()
        .user_agent(
            "Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0",
        )
        .http1_title_case_headers()
        .pool_max_idle_per_host(16)
        .connect_timeout(Duration::from_secs(15))
        // A stalled connection has to fail before it can be retried.
        .read_timeout(Duration::from_secs(30))
}

fn build(builder: ClientBuilder) -> Client {
    builder.build().expect("failed to build reqwest client")
}

/// A guess without the official list: `com` and `co.kr`, but not `example.com`.
pub fn is_public_suffix(domain: &str) -> bool {
    match domain.split_once('.') {
        None => true,
        Some((name, country)) => name.len() <= 3 && country.len() == 2,
    }
}

#[derive(Clone)]
struct Guard {
    /// The proxy's own name is resolved here too, and a proxy is usually local. Websites must
    /// not name these hosts themselves.
    proxies: Arc<[String]>,
}

impl Guard {
    fn is_proxy(&self, host: &str) -> bool {
        self.proxies.iter().any(|p| p.eq_ignore_ascii_case(host))
    }

    fn refuses(&self, url: &Url) -> bool {
        is_internal(url) || url.domain().is_some_and(|host| self.is_proxy(host))
    }
}

/// The hosts of the proxies that reqwest takes from the environment.
fn proxy_hosts() -> Vec<String> {
    ["http_proxy", "https_proxy", "all_proxy"]
        .iter()
        .flat_map(|name| [name.to_string(), name.to_uppercase()])
        .filter_map(|name| proxy_host(&std::env::var(name).ok()?))
        .collect()
}

fn proxy_host(proxy: &str) -> Option<String> {
    let url = if proxy.contains("://") {
        Url::parse(proxy)
    } else {
        Url::parse(&format!("http://{proxy}"))
    };
    url.ok()?.host_str().map(str::to_string)
}

impl Resolve for Guard {
    fn resolve(&self, name: Name) -> Resolving {
        let is_proxy = self.is_proxy(name.as_str());
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|a| is_proxy || is_public(a.ip())).collect();
            if public.is_empty() {
                return Err(InternalAddress.into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

fn is_internal(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => !is_public(ip.into()),
        Some(Host::Ipv6(ip)) => !is_public(ip.into()),
        Some(Host::Domain(_)) | None => false,
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || a == 0
        || a >= 224
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let v4 = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        is_public_v4(Ipv4Addr::new(a, b, c, d))
    };
    match s {
        // Forms that carry an IPv4 address: mapped or compatible, NAT64 and 6to4.
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] => v4(high, low),
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => v4(high, low),
        [0x2002, high, low, ..] => v4(high, low),
        // Everything else that is public lies in 2000::/3.
        _ => s[0] & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_addresses_are_recognised() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "64:ff9b::a00:1",
            "2002:7f00:1::",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "172.32.0.1", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        // The parser turns odd spellings into a normal address.
        for url in ["http://2130706433/", "http://0x7f.1/", "http://[::1]/"] {
            assert!(is_internal(&Url::parse(url).unwrap()), "{url}");
        }
    }

    #[tokio::test]
    async fn a_local_proxy_is_used_but_is_no_target() {
        assert_eq!(proxy_host("proxy.lan:80").as_deref(), Some("proxy.lan"));
        assert_eq!(proxy_host("http://u:p@a.b/").as_deref(), Some("a.b"));
        let guard = Guard {
            proxies: ["localhost".to_string()].into(),
        };
        assert!(guard.resolve("localhost".parse().unwrap()).await.is_ok());
        let url = Url::parse("http://LOCALHOST:3128/").unwrap();
        assert!(Web::guarded(guard).request(Method::GET, &url).is_err());
    }

    #[tokio::test]
    async fn only_local_streams_may_use_local_addresses() {
        let guard = Guard { proxies: [].into() };
        let (public, local) = (Web::guarded(guard), Web::unrestricted());
        let router = Url::parse("http://192.168.0.1/").unwrap();
        for (stream, may) in [
            ("http://8.8.8.8/a.m3u8", false),
            ("http://unknown.invalid/a.m3u8", false),
            ("http://192.168.0.2/a.m3u8", true),
            ("http://[::1]/a.m3u8", true),
            ("http://localhost/a.m3u8", true),
        ] {
            let stream = Url::parse(stream).unwrap();
            let web = Web::for_stream(&public, &local, &stream).await;
            assert!(web.allows(&stream), "{stream}");
            assert_eq!(web.allows(&router), may, "{stream}");
        }
        // One name with several addresses.
        for (addresses, may) in [
            (["192.168.0.2:0", "[2606:4700::1111]:0"], true),
            (["8.8.8.8:0", "[2606:4700::1111]:0"], false),
        ] {
            let addresses = addresses.map(|a| a.parse().unwrap());
            let web = Web::for_addresses(&public, "nas.invalid", &addresses);
            assert_eq!(web.allows(&router), may, "{addresses:?}");
        }
    }

    #[tokio::test]
    async fn a_local_name_keeps_its_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new().route("/", axum::routing::get(|| async { "local" }));
        tokio::spawn(async move { axum::serve(listener, app).await });
        // The name does not exist, so only the pinned address can answer.
        let web = Web::pinned("nas.invalid", &[SocketAddr::new(address.ip(), 0)]);
        let url = Url::parse(&format!("http://nas.invalid:{}/", address.port())).unwrap();
        for request in [
            web.request(Method::GET, &url),
            web.single_request(Method::GET, &url),
        ] {
            let resp = request.unwrap().send().await.unwrap();
            assert_eq!(resp.text().await.unwrap(), "local");
        }
    }

    #[tokio::test]
    async fn names_of_internal_hosts_are_refused() {
        let url = Url::parse("http://localhost:1/").unwrap();
        let guard = Guard { proxies: [].into() };
        let request = Web::guarded(guard).request(Method::GET, &url).unwrap();
        let error = request.send().await.unwrap_err();
        let mut source = std::error::Error::source(&error);
        while let Some(cause) = source {
            if cause.is::<InternalAddress>() {
                return;
            }
            source = cause.source();
        }
        panic!("refused for another reason: {error:?}");
    }
}
