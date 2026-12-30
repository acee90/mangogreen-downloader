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
    public_only: bool,
}

impl Web {
    /// For addresses that the user or the browser extension chose. They may be local.
    pub fn unrestricted() -> Self {
        Self {
            client: build(base()),
            public_only: false,
        }
    }

    /// For addresses that a website chose, which must not reach the local network.
    ///
    /// With a proxy configured, names are resolved by the proxy, so only literal IP addresses
    /// are checked here.
    pub fn public_only() -> Self {
        let redirects = redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 10 {
                attempt.error("too many redirects")
            } else if is_internal(attempt.url()) {
                attempt.error(InternalAddress)
            } else {
                attempt.follow()
            }
        });
        Self {
            client: build(
                base()
                    .redirect(redirects)
                    .dns_resolver(Arc::new(PublicResolver)),
            ),
            public_only: true,
        }
    }

    pub fn request(&self, method: Method, url: &Url) -> Result<RequestBuilder, InternalAddress> {
        // An IP address in the URL never reaches the resolver.
        if self.public_only && is_internal(url) {
            return Err(InternalAddress);
        }
        Ok(self.client.request(method, url.clone()))
    }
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

struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|a| is_public(a.ip())).collect();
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
    async fn names_of_internal_hosts_are_refused() {
        let url = Url::parse("http://localhost:1/").unwrap();
        let request = Web::public_only().request(Method::GET, &url).unwrap();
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
