//! Requests to addresses that users and decks give: pictures of an export, webhooks.
//!
//! This server may reach what they cannot: other services of the machine, the local network, the
//! metadata service of a cloud. So an address is refused when it is not public, unless its host is
//! in `KINORA_PRIVATE_HOSTS`. That holds for every redirect, and for the address the connection is
//! really made to, as a name can change between the check and the connection.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{AUTHORIZATION, HeaderMap, LOCATION};
use reqwest::{Method, Response, StatusCode, Url};

const MAX_REDIRECTS: usize = 10;
/// For looking up a name before the request.
const LOOKUP: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("not an http address")]
    NotHttp,
    #[error("{0} is not a public address; to allow it, add it to KINORA_PRIVATE_HOSTS")]
    Private(String),
    #[error("too many redirects")]
    Redirects,
    #[error("no answer in time")]
    Timeout,
    #[error("{0}")]
    Http(#[from] reqwest::Error),
}

/// The hosts whose private addresses are allowed.
#[derive(Debug, Clone)]
struct Allowed(Arc<[String]>);

impl Allowed {
    fn has(&self, host: &str) -> bool {
        let host = host.trim_matches(['[', ']']).trim_end_matches('.');
        self.0.iter().any(|a| a == "*" || a.eq_ignore_ascii_case(host))
    }
}

/// A client for addresses that are not the server's own choice.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    allowed: Allowed,
}

impl Client {
    /// `allowed`: names and addresses that may be private; `*` for all.
    pub fn new(allowed: &[String]) -> reqwest::Result<Self> {
        let allowed: Arc<[String]> = allowed.iter().map(|h| h.trim().trim_matches(['[', ']']).to_owned()).filter(|h| !h.is_empty()).collect();
        let allowed = Allowed(allowed);
        let resolver = PublicOnly { allowed: allowed.clone(), proxies: proxy_hosts() };
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).dns_resolver(Arc::new(resolver)).build()?;
        Ok(Self { http, allowed })
    }

    /// Whether `url` may be asked. A name that cannot be looked up may: asking it fails by itself,
    /// or a proxy knows it.
    pub async fn check(&self, url: &Url) -> Result<(), Refused> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Refused::NotHttp);
        }
        let Some(host) = url.host_str() else { return Err(Refused::NotHttp) };
        if self.allowed.has(host) {
            return Ok(());
        }
        let found: Vec<IpAddr> = match host.trim_matches(['[', ']']).parse() {
            Ok(ip) => vec![ip],
            Err(_) => match tokio::time::timeout(LOOKUP, tokio::net::lookup_host((host, 0))).await {
                Ok(Ok(found)) => found.map(|a| a.ip()).collect(),
                _ => Vec::new(),
            },
        };
        if found.iter().all(|ip| is_public(*ip)) { Ok(()) } else { Err(Refused::Private(host.to_owned())) }
    }

    pub async fn get(&self, url: &str, timeout: Duration) -> Result<Response, Refused> {
        self.send(Method::GET, url, HeaderMap::new(), String::new(), timeout).await
    }

    /// Sends a request and follows redirects as browsers do. `timeout` is for all of it, and again
    /// for the body of the answer.
    pub async fn send(&self, method: Method, url: &str, headers: HeaderMap, body: String, timeout: Duration) -> Result<Response, Refused> {
        tokio::time::timeout(timeout, self.follow(method, url, headers, body, timeout)).await.map_err(|_| Refused::Timeout)?
    }

    async fn follow(&self, mut method: Method, url: &str, mut headers: HeaderMap, mut body: String, timeout: Duration) -> Result<Response, Refused> {
        let target = crate::outbound::url(url);
        // The tests' stand-in for a public host is on this machine.
        let stand_in = target != url;
        let mut url = Url::parse(&target).map_err(|_| Refused::NotHttp)?;
        for hop in 0..=MAX_REDIRECTS {
            if hop > 0 || !stand_in {
                self.check(&url).await?;
            }
            let answer = self.http.request(method.clone(), url.clone()).headers(headers.clone()).body(body.clone()).timeout(timeout).send().await?;
            let status = answer.status();
            let next = answer.headers().get(LOCATION).and_then(|l| l.to_str().ok()).and_then(|l| url.join(l).ok());
            let (true, Some(next)) = (is_redirect(status), next) else { return Ok(answer) };
            let as_get = status == StatusCode::SEE_OTHER || matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND) && method == Method::POST;
            if as_get {
                method = Method::GET;
                body.clear();
                headers.remove(reqwest::header::CONTENT_TYPE);
            }
            if next.origin() != url.origin() {
                headers.remove(AUTHORIZATION);
            }
            url = next;
        }
        Err(Refused::Redirects)
    }
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// Looks names up for the connections of a [`Client`], and gives only the addresses it may use.
struct PublicOnly {
    allowed: Allowed,
    /// The administrator's proxies are looked up here too, and are often private.
    proxies: Vec<String>,
}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let any = self.allowed.has(&host) || self.proxies.iter().any(|p| p.eq_ignore_ascii_case(&host));
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.filter(|a| any || is_public(a.ip())).collect();
            if found.is_empty() {
                return Err(Refused::Private(host).into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

fn proxy_hosts() -> Vec<String> {
    let names = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"];
    let host = |value: String| {
        let url = if value.contains("://") { value } else { format!("http://{value}") };
        Url::parse(&url).ok()?.host_str().map(str::to_owned)
    };
    names.iter().filter_map(|n| std::env::var(n).ok()).filter_map(host).collect()
}

/// Whether everybody can reach `ip`, so that this server gives nothing away by asking it.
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
        || ip.is_documentation()
        || a == 0
        || a >= 224
        // Shared by the customers of a provider (some clouds have their metadata service there).
        || a == 100 && b & 0xc0 == 64
        || a == 192 && b == 0 && c == 0
        || a == 198 && b & 0xfe == 18)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| is_public_v4(Ipv4Addr::from(u32::from(hi) << 16 | u32::from(lo)));
    match s {
        // IPv4 written as IPv6, and translated to it.
        [0, 0, 0, 0, 0, 0xffff, hi, lo] | [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] | [0x2002, hi, lo, ..] => v4(hi, lo),
        // The rest that is given out begins with 001; Teredo and documentation are in there.
        [first, second, ..] => first & 0xe000 == 0x2000 && !(first == 0x2001 && (second < 0x200 || second == 0xdb8)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_addresses() {
        for ip in ["1.1.1.1", "172.32.0.1", "100.128.0.1", "192.0.1.1", "2606:4700::1111", "::ffff:8.8.8.8", "64:ff9b::808:808"] {
            assert!(is_public(ip.parse().expect(ip)), "{ip}");
        }
        for ip in [
            "127.0.0.1", "127.8.8.8", "0.0.0.0", "10.0.0.1", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.100.100.200", "192.0.0.192", "198.18.0.1",
            "224.0.0.1", "255.255.255.255", "::", "::1", "::ffff:127.0.0.1", "::7f00:1", "64:ff9b::a9fe:a9fe", "2002:7f00:1::", "fe80::1", "fd00:ec2::254",
            "ff02::1", "2001::1", "2001:db8::1",
        ] {
            assert!(!is_public(ip.parse().expect(ip)), "{ip}");
        }
    }

    async fn refused(client: &Client, url: &str) -> bool {
        matches!(client.check(&url.parse().expect(url)).await, Err(Refused::Private(_)))
    }

    #[tokio::test]
    async fn hosts() {
        let none = Client::new(&[]).expect("client");
        // The forms in which an address can be written.
        for url in ["http://127.0.0.1/", "http://2130706433/", "http://0x7f.1/", "http://[::1]/", "http://[::ffff:127.0.0.1]/", "http://localhost/", "http://192.168.0.9:8080/a.png"] {
            assert!(refused(&none, url).await, "{url}");
        }
        assert!(matches!(none.check(&"file:///etc/passwd".parse().expect("url")).await, Err(Refused::NotHttp)));
        let some = Client::new(&["LOCALHOST".into(), " [::1]".into(), "10.0.0.7".into(), String::new()]).expect("client");
        for (url, no) in [("http://localhost:1/", false), ("http://[::1]/", false), ("http://10.0.0.7/", false), ("http://10.0.0.8/", true), ("http://127.0.0.1/", true)] {
            assert_eq!(refused(&some, url).await, no, "{url}");
        }
        assert!(!refused(&Client::new(&["*".into()]).expect("client"), "http://10.0.0.8/").await);
    }

    /// The check of the connection itself.
    #[tokio::test]
    async fn names_are_looked_up_once_more() {
        let look = async |allowed: &[&str], proxies: &[&str]| {
            let own = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
            let resolver = PublicOnly { allowed: Allowed(own(allowed).into()), proxies: own(proxies) };
            resolver.resolve("localhost".parse().expect("name")).await.is_ok()
        };
        assert!(!look(&[], &[]).await);
        assert!(look(&["localhost"], &[]).await);
        assert!(look(&[], &["localhost"]).await);
    }

    /// A server on `ip`: `/to?<url>` redirects with 307, `/slow` never answers, the rest is echoed.
    #[cfg(target_os = "linux")]
    async fn listen(ip: &str) -> String {
        use axum::extract::RawQuery;
        use axum::routing::any;
        let to = |RawQuery(to): RawQuery| async move { (StatusCode::TEMPORARY_REDIRECT, [(LOCATION, to.unwrap_or_default())]) };
        let echo = |method: Method, headers: HeaderMap, body: String| async move { format!("{method} {:?} {body}", headers.get(AUTHORIZATION)) };
        let app = axum::Router::new().route("/to", any(to)).route("/slow", any(std::future::pending::<()>)).fallback(echo);
        let listener = tokio::net::TcpListener::bind((ip, 0)).await.expect("listener");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{address}")
    }

    #[cfg(target_os = "linux")] // 127.0.0.2 is there without setting it up.
    #[tokio::test]
    async fn redirects_and_time() {
        let (one, two) = (listen("127.0.0.1").await, listen("127.0.0.2").await);
        let timeout = Duration::from_millis(500);
        let post = async |client: &Client, url: &str| {
            let headers = HeaderMap::from_iter([(AUTHORIZATION, reqwest::header::HeaderValue::from_static("key"))]);
            client.send(Method::POST, url, headers, "body".into(), timeout).await?.text().await.map_err(Refused::from)
        };
        let client = Client::new(&["127.0.0.1".into()]).expect("client");
        assert_eq!(post(&client, &format!("{one}/to?/a")).await.expect("same server"), "POST Some(\"key\") body");
        assert!(matches!(post(&client, &format!("{one}/to?{two}/a")).await, Err(Refused::Private(host)) if host == "127.0.0.2"));
        assert!(matches!(post(&client, &format!("{one}/to?{one}/to?/to")).await, Err(Refused::Redirects)));
        assert!(matches!(post(&client, &format!("{one}/slow")).await, Err(Refused::Timeout | Refused::Http(_))));
        let client = Client::new(&["*".into()]).expect("client");
        assert_eq!(post(&client, &format!("{one}/to?{two}/a")).await.expect("other server"), "POST None body");
    }
}
