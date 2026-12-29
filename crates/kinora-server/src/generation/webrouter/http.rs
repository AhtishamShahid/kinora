//! The requests WebRouter's keyless backends send and how their answers are
//! read: httpx's and the vendor SDKs' wire behaviour (headers, JSON bodies,
//! `response.json()` / `response.text` decoding, redirects), and
//! `types_errors.classify` for the failures.

use std::fmt::Write as _;

use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, HeaderMap, LOCATION};
use serde_json::Value;

use super::pyval::PyErr;
use super::{Kind, Rewrite};

/// `python-httpx/0.28.1`: the client every keyless backend but Nimble's SDK sends as.
pub const HTTPX_UA: &str = "python-httpx/0.28.1";
/// `HTTP_ERROR_BODY_LIMIT`.
const ERROR_BODY_LIMIT: usize = 500;
/// httpx's `DEFAULT_MAX_REDIRECTS`.
const MAX_REDIRECTS: usize = 20;

/// `TARGET_MARKERS`.
const TARGET_MARKERS: [&str; 8] = [
    "nx_domain",
    "nxdomain",
    "name or service not known",
    "could not resolve host",
    "enotfound",
    "invalid url",
    "could not parse the provided url",
    "url must have a valid top-level domain",
];
/// `RATE_LIMIT_MARKERS`.
pub const RATE_LIMIT_MARKERS: [&str; 6] = ["rate limit", "rate-limit", "throttl", "quota", "free tier limit", "too many requests"];

/// One answer, read whole.
pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    #[must_use]
    pub fn success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// httpx `response.text`: the `Content-Type` charset, else UTF-8, undecodable bytes replaced.
    #[must_use]
    pub fn text(&self) -> String {
        decode_text(&self.body, self.charset().as_deref())
    }

    fn charset(&self) -> Option<String> {
        let ct = self.headers.get(CONTENT_TYPE)?.to_str().ok()?;
        ct.split(';').skip(1).find_map(|p| {
            let (k, v) = p.split_once('=')?;
            k.trim().eq_ignore_ascii_case("charset").then(|| v.trim().trim_matches(['"', '\'']).to_owned())
        })
    }

    /// The media type of `Content-Type`, `*` when there is none (Stainless's reading).
    #[must_use]
    pub fn media_type(&self) -> String {
        let ct = self.headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("*");
        ct.split(';').next().unwrap_or("").to_owned()
    }

    /// The text quoted in `MSG_HTTP_ERROR`: the first 500 characters of the body.
    #[must_use]
    pub fn error_body(&self) -> String {
        self.text().chars().take(ERROR_BODY_LIMIT).collect()
    }
}

/// Why no answer came.
#[derive(Debug, Clone)]
pub enum Transport {
    Timeout,
    Connect(String),
    Other(String),
}

impl Transport {
    fn from_reqwest(e: &reqwest::Error) -> Self {
        if e.is_timeout() {
            Self::Timeout
        } else if e.is_connect() {
            Self::Connect(e.to_string())
        } else {
            Self::Other(e.to_string())
        }
    }

    /// `classify` of the exception httpx raises for it.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::Timeout => Kind::Timeout,
            // A refused or unresolvable backend host is this side's network.
            Self::Connect(_) => Kind::Unreachable,
            Self::Other(_) => Kind::Upstream,
        }
    }

    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Timeout => "ReadTimeout".into(),
            Self::Connect(m) | Self::Other(m) => m.clone(),
        }
    }
}

/// What requests go through: the shared client and the outbound rewrite.
pub struct Http<'a> {
    pub client: &'a reqwest::Client,
    pub rewrite: &'a Rewrite,
}

/// One request as built.
pub struct Request {
    pub method: reqwest::Method,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: f64,
}

impl Http<'_> {
    /// Sends `req` once: a redirect is an answer like any other (`follow_redirects=False`).
    pub async fn send(&self, req: &Request) -> Result<Reply, Transport> {
        self.send_one(&req.method, &req.url, &req.headers, req.body.as_deref(), req.timeout).await
    }

    /// Sends `req` and follows redirects as httpx does (`follow_redirects=True`, the Stainless SDK's setting).
    pub async fn send_following(&self, req: &Request) -> Result<Reply, Transport> {
        let mut method = req.method.clone();
        let mut url = req.url.clone();
        let mut body = req.body.clone();
        for _ in 0..=MAX_REDIRECTS {
            let reply = self.send_one(&method, &url, &req.headers, body.as_deref(), req.timeout).await?;
            let location = reply.headers.get(LOCATION).and_then(|v| v.to_str().ok());
            let Some(location) = location.filter(|_| matches!(reply.status, 301 | 302 | 303 | 307 | 308)) else {
                return Ok(reply);
            };
            let next = reqwest::Url::parse(&url)
                .and_then(|base| base.join(location))
                .map_err(|e| Transport::Other(format!("invalid redirect location: {e}")))?;
            if !matches!(next.scheme(), "http" | "https") {
                return Err(Transport::Other(format!("Request URL has an unsupported protocol '{}://'", next.scheme())));
            }
            if reply.status == 303 && method != reqwest::Method::HEAD || matches!(reply.status, 301 | 302) && method == reqwest::Method::POST {
                method = reqwest::Method::GET;
                body = None;
            }
            url = next.to_string();
        }
        Err(Transport::Other("Exceeded maximum allowed redirects.".into()))
    }

    async fn send_one(
        &self,
        method: &reqwest::Method,
        url: &str,
        headers: &[(&'static str, String)],
        body: Option<&[u8]>,
        timeout: f64,
    ) -> Result<Reply, Transport> {
        let target = (self.rewrite)(url);
        let mut rb = self.client.request(method.clone(), target).timeout(Duration::from_secs_f64(timeout.max(0.001)));
        for (k, v) in headers {
            rb = rb.header(*k, v);
        }
        if let Some(b) = body {
            rb = rb.body(b.to_vec());
        }
        let resp = rb.send().await.map_err(|e| Transport::from_reqwest(&e))?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let body = resp.bytes().await.map_err(|e| Transport::from_reqwest(&e))?.to_vec();
        Ok(Reply { status, headers, body })
    }
}

// ------------------------------------------------------------------ decoding

/// httpx `response.text` decoding.
#[must_use]
pub fn decode_text(body: &[u8], charset: Option<&str>) -> String {
    let label = charset.map(|c| c.trim().to_ascii_lowercase().replace('_', "-"));
    match label.as_deref() {
        Some("latin-1" | "latin1" | "iso-8859-1" | "iso8859-1" | "8859" | "cp819" | "l1" | "iso-ir-100" | "csisolatin1") => {
            body.iter().map(|&b| char::from(b)).collect()
        }
        None | Some("utf-8" | "utf8" | "u8" | "utf" | "cp65001") => String::from_utf8_lossy(body).into_owned(),
        Some(l) => match encoding_rs::Encoding::for_label(l.as_bytes()) {
            Some(enc) => enc.decode_without_bom_handling(body).0.into_owned(),
            None => String::from_utf8_lossy(body).into_owned(),
        },
    }
}

/// `json.loads(bytes)`: the encoding detected as Python does, then the JSON parsed.
pub fn json_loads_bytes(body: &[u8]) -> Result<Value, PyErr> {
    let text = detect_and_decode(body).ok_or(PyErr::Value)?;
    json_loads(&text)
}

/// `json.loads(str)`.
pub fn json_loads(text: &str) -> Result<Value, PyErr> {
    serde_json::from_str(text).map_err(|_| PyErr::Value)
}

/// `json.JSONDecoder().raw_decode(text)`: the first JSON value, whatever follows it.
pub fn json_raw_decode(text: &str) -> Result<Value, PyErr> {
    let mut it = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    match it.next() {
        Some(Ok(v)) if !text.starts_with(|c: char| c.is_whitespace()) => Ok(v),
        _ => Err(PyErr::Value),
    }
}

fn detect_and_decode(b: &[u8]) -> Option<String> {
    let starts = |p: &[u8]| b.starts_with(p);
    if starts(&[0, 0, 0xFE, 0xFF]) {
        return decode_utf32(&b[4..], true);
    }
    if starts(&[0xFF, 0xFE, 0, 0]) {
        return decode_utf32(&b[4..], false);
    }
    if starts(&[0xFE, 0xFF]) {
        return decode_utf16(&b[2..], true);
    }
    if starts(&[0xFF, 0xFE]) {
        return decode_utf16(&b[2..], false);
    }
    if starts(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(&b[3..]).ok().map(str::to_owned);
    }
    if b.len() >= 4 {
        if b[0] == 0 {
            return if b[1] == 0 { decode_utf32(b, true) } else { decode_utf16(b, true) };
        }
        if b[1] == 0 {
            return if b[2] != 0 || b[3] != 0 { decode_utf16(b, false) } else { decode_utf32(b, false) };
        }
    } else if b.len() == 2 {
        if b[0] == 0 {
            return decode_utf16(b, true);
        }
        if b[1] == 0 {
            return decode_utf16(b, false);
        }
    }
    std::str::from_utf8(b).ok().map(str::to_owned)
}

fn decode_utf16(b: &[u8], be: bool) -> Option<String> {
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let units = b.chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
    char::decode_utf16(units).collect::<Result<String, _>>().ok()
}

fn decode_utf32(b: &[u8], be: bool) -> Option<String> {
    if !b.len().is_multiple_of(4) {
        return None;
    }
    b.chunks_exact(4)
        .map(|c| {
            let n = if be { u32::from_be_bytes([c[0], c[1], c[2], c[3]]) } else { u32::from_le_bytes([c[0], c[1], c[2], c[3]]) };
            char::from_u32(n)
        })
        .collect()
}

/// `urllib.parse.quote_plus` for a query value.
#[must_use]
pub fn quote_plus(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

// ------------------------------------------------------------------ classification

/// `classify(original, message)` for a failure whose original exception
/// carried `status` (an HTTP answer) and whose text, lower-cased, is `text`.
#[must_use]
pub fn classify(status: Option<u16>, text: &str, timed_out: bool, local: bool) -> Kind {
    let text = text.to_lowercase();
    if let Some(s) = status {
        if matches!(s, 401 | 403) {
            return Kind::Auth;
        }
        if matches!(s, 402 | 429) {
            return Kind::RateLimit;
        }
        if s == 407 {
            return Kind::NetworkBlocked;
        }
    }
    if TARGET_MARKERS.iter().any(|m| text.contains(m)) {
        return Kind::Target;
    }
    if let Some(s) = status {
        return match s {
            400 | 422 => Kind::BadRequest,
            404 => Kind::NotFound,
            408 => Kind::Timeout,
            s if s < 500 => Kind::BadRequest,
            _ => Kind::Upstream,
        };
    }
    if timed_out {
        Kind::Timeout
    } else if local {
        Kind::Local
    } else {
        Kind::Upstream
    }
}

/// `classify(None, text).kind`: what an `ExtractFailure` without a kind reads from its error.
#[must_use]
pub fn classify_text(text: &str) -> Kind {
    classify(None, text, false, false)
}

/// httpx's `HTTPStatusError` text for a non-2xx answer.
#[must_use]
pub fn status_error_text(status: u16, url: &str) -> String {
    let what = match status {
        100..=199 => "Informational response",
        300..=399 => "Redirect response",
        400..=499 => "Client error",
        _ => "Server error",
    };
    format!("{what} '{status}' for url '{url}'")
}

/// Whether any rate-limit marker is in `text` (lower-cased).
#[must_use]
pub fn throttled(text: &str) -> bool {
    let text = text.to_lowercase();
    RATE_LIMIT_MARKERS.iter().any(|m| text.contains(m))
}
