//! HTTP plumbing: a small transport abstraction (reqwest in production, a
//! scripted mock in tests), SSE parsing and the SDK retry policies.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::Value;

use crate::error::{self, Cause, ErrorKind, LlmError, Result};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

/// An outgoing request.
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
}

impl HttpRequest {
    #[must_use]
    pub fn new(method: &'static str, url: impl Into<String>) -> Self {
        Self { method, url: url.into(), headers: Vec::new(), body: None, timeout: None }
    }

    #[must_use]
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_owned(), value.into()));
        self
    }

    #[must_use]
    pub fn json(mut self, body: &Value) -> Self {
        self.body = Some(serde_json::to_vec(body).unwrap_or_default());
        self
    }

    #[must_use]
    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = Some(body);
        self
    }

    #[must_use]
    pub fn timeout(mut self, t: Duration) -> Self {
        self.timeout = Some(t);
        self
    }
}

/// A response whose body is read incrementally.
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: ByteStream,
}

impl std::fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpResponse").field("status", &self.status).finish_non_exhaustive()
    }
}

impl HttpResponse {
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    #[must_use]
    pub fn content_type(&self) -> &str {
        self.header("content-type").unwrap_or("")
    }

    /// Read the whole body.
    pub async fn bytes(mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(chunk) = self.body.next().await {
            out.extend_from_slice(&chunk?);
        }
        Ok(out)
    }
}

/// Sends requests. Implemented over reqwest for real use; tests script it.
pub trait Transport: Send + Sync {
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse>>;

    /// Sleep between retries (tests skip the wait).
    fn sleep(&self, duration: Duration) -> BoxFuture<'static, ()> {
        Box::pin(tokio::time::sleep(duration))
    }
}

/// Rewrites outgoing URLs (the server's `outbound::url` hook).
pub type UrlRewriter = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// reqwest-backed transport.
pub struct ReqwestTransport {
    client: reqwest::Client,
    rewrite: Option<UrlRewriter>,
}

impl ReqwestTransport {
    #[must_use]
    pub fn new(client: reqwest::Client, rewrite: Option<UrlRewriter>) -> Self {
        Self { client, rewrite }
    }
}

fn classify_reqwest(err: &reqwest::Error) -> LlmError {
    let text = error_chain_text(err);
    let lower = text.to_lowercase();
    if err.is_timeout() {
        return LlmError::new(ErrorKind::Connection, 504, "Request timed out.").with_cause(Cause::Timeout).with_detection(text);
    }
    if err.is_builder() {
        return LlmError::configuration("The provider URL or request configuration is invalid.")
            .with_cause(Cause::InvalidRequest)
            .with_detection(text);
    }
    let cause = if lower.contains("dns") || lower.contains("failed to lookup address") || lower.contains("name or service not known") {
        Cause::Dns
    } else if lower.contains("certificate") || lower.contains("tls") || lower.contains("ssl") {
        Cause::Tls
    } else {
        Cause::Connect
    };
    if err.is_connect() || err.is_request() || matches!(cause, Cause::Dns | Cause::Tls) {
        return LlmError::new(ErrorKind::Connection, 503, "Could not connect to the provider.")
            .with_cause(cause)
            .with_detection(text);
    }
    LlmError::new(ErrorKind::Connection, 503, "Could not connect to the provider.").with_cause(Cause::Connect).with_detection(text)
}

fn error_chain_text(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut source = err.source();
    while let Some(s) = source {
        parts.push(s.to_string());
        source = s.source();
    }
    parts.join(": ")
}

impl Transport for ReqwestTransport {
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse>> {
        let url = match &self.rewrite {
            Some(f) => f(&request.url),
            None => request.url.clone(),
        };
        let method = reqwest::Method::from_bytes(request.method.as_bytes()).unwrap_or(reqwest::Method::GET);
        let mut builder = self.client.request(method, &url);
        for (k, v) in &request.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        if let Some(t) = request.timeout {
            builder = builder.timeout(t);
        }
        Box::pin(async move {
            let response = builder.send().await.map_err(|e| classify_reqwest(&e))?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
                .collect();
            let body = response.bytes_stream().map(|r| r.map_err(|e| classify_reqwest(&e)));
            Ok(HttpResponse { status, headers, body: Box::pin(body) })
        })
    }
}

/// A canned response for [`MockTransport`].
#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Scripted transport: records requests and replays canned responses.
#[derive(Default)]
pub struct MockTransport {
    pub responses: Mutex<Vec<MockResponse>>,
    pub requests: Mutex<Vec<HttpRequest>>,
}

impl MockTransport {
    #[must_use]
    pub fn new(responses: Vec<MockResponse>) -> Self {
        Self { responses: Mutex::new(responses), requests: Mutex::new(Vec::new()) }
    }

    /// Requests sent so far.
    #[must_use]
    pub fn sent(&self) -> Vec<HttpRequest> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

impl Transport for MockTransport {
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse>> {
        if let Ok(mut r) = self.requests.lock() {
            r.push(request);
        }
        let next = self.responses.lock().ok().and_then(|mut r| (!r.is_empty()).then(|| r.remove(0)));
        Box::pin(async move {
            let Some(next) = next else {
                return Err(LlmError::new(ErrorKind::Connection, 503, "Could not connect to the provider.")
                    .with_cause(Cause::Connect));
            };
            // Deliver the body in small chunks to exercise incremental parsing.
            let chunks: Vec<Result<Bytes>> =
                next.body.chunks(7).map(|c| Ok(Bytes::copy_from_slice(c))).collect();
            Ok(HttpResponse { status: next.status, headers: next.headers, body: Box::pin(futures::stream::iter(chunks)) })
        })
    }

    fn sleep(&self, _duration: Duration) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

/// How the official SDK of a provider retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPolicy {
    /// No retries (google-genai, plain httpx).
    None,
    /// openai/anthropic SDKs: 2 retries on connection errors, 408, 409, 429
    /// and 5xx (unless `x-should-retry` says otherwise).
    Sdk,
    /// botocore legacy mode: up to 4 retries on throttling and 5xx.
    Boto,
}

impl RetryPolicy {
    fn max_retries(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Sdk => 2,
            Self::Boto => 4,
        }
    }
}

fn should_retry_status(policy: RetryPolicy, response: &HttpResponse) -> bool {
    match policy {
        RetryPolicy::None => false,
        RetryPolicy::Sdk => {
            match response.header("x-should-retry") {
                Some("true") => return true,
                Some("false") => return false,
                _ => {}
            }
            matches!(response.status, 408 | 409 | 429) || response.status >= 500
        }
        RetryPolicy::Boto => matches!(response.status, 429 | 500 | 502 | 503 | 504 | 509),
    }
}

fn retry_delay(policy: RetryPolicy, attempt: u32, response: Option<&HttpResponse>) -> Duration {
    if policy == RetryPolicy::Boto {
        let base = rand::random::<f64>() * f64::from(1u32 << attempt.min(10));
        return Duration::from_secs_f64(base.min(20.0));
    }
    if let Some(r) = response {
        if let Some(ms) = r.header("retry-after-ms").and_then(|v| v.trim().parse::<f64>().ok())
            && ms / 1000.0 > 0.0
            && ms / 1000.0 <= 60.0
        {
            return Duration::from_secs_f64(ms / 1000.0);
        }
        if let Some(s) = r.header("retry-after").and_then(|v| v.trim().parse::<f64>().ok())
            && s > 0.0
            && s <= 60.0
        {
            return Duration::from_secs_f64(s);
        }
    }
    let base = (0.5 * f64::from(1u32 << attempt.min(10))).min(8.0);
    let jitter = 1.0 - 0.25 * rand::random::<f64>();
    Duration::from_secs_f64((base * jitter).max(0.0))
}

/// Send with the SDK retry policy. Returns the final response (any status).
pub async fn send_with_retries(
    transport: &dyn Transport,
    request: HttpRequest,
    policy: RetryPolicy,
) -> Result<HttpResponse> {
    let mut attempt = 0;
    loop {
        let result = transport.send(request.clone()).await;
        let retries_left = attempt < policy.max_retries();
        match result {
            Ok(response) => {
                if response.status >= 400 && retries_left && should_retry_status(policy, &response) {
                    let delay = retry_delay(policy, attempt, Some(&response));
                    drop(response);
                    transport.sleep(delay).await;
                    attempt += 1;
                    continue;
                }
                return Ok(response);
            }
            Err(e) => {
                let retryable = matches!(e.cause, Cause::Timeout | Cause::Connect | Cause::Dns | Cause::Tls);
                if retryable && retries_left && policy != RetryPolicy::None {
                    transport.sleep(retry_delay(policy, attempt, None)).await;
                    attempt += 1;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// An HTTP error status read into an error with the body kept for
/// classification.
pub struct StatusError {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub request_id: Option<String>,
}

impl StatusError {
    pub async fn read(response: HttpResponse) -> Self {
        let status = response.status;
        let content_type = response.content_type().to_owned();
        let request_id = response.header("x-request-id").or_else(|| response.header("request-id")).map(str::to_owned);
        let body = response.bytes().await.unwrap_or_default();
        Self { status, content_type, body, request_id }
    }

    #[must_use]
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Plain-httpx classification (`normalize_llm_error` for
    /// `HTTPStatusError`).
    #[must_use]
    pub fn httpx_error(&self) -> LlmError {
        error::from_http_status(self.status, &self.content_type, &self.body)
    }
}

/// Server-sent event.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sse {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental SSE decoder (the semantics of the SDKs' `SSEDecoder`).
#[derive(Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
}

impl SseDecoder {
    /// Feed bytes; returns completed events.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Sse> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n' || *b == b'\r') {
            // Treat \r\n as one line ending.
            let mut end = pos + 1;
            if self.buf[pos] == b'\r' {
                if end >= self.buf.len() {
                    break; // need to see whether \n follows
                }
                if self.buf[end] == b'\n' {
                    end += 1;
                }
            }
            let line = String::from_utf8_lossy(&self.buf[..pos]).into_owned();
            self.buf.drain(..end);
            if let Some(ev) = self.line(&line) {
                out.push(ev);
            }
        }
        out
    }

    /// Flush at end of stream.
    pub fn finish(&mut self) -> Vec<Sse> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
            if let Some(ev) = self.line(&line) {
                out.push(ev);
            }
        }
        if let Some(ev) = self.line("") {
            out.push(ev);
        }
        out
    }

    fn line(&mut self, line: &str) -> Option<Sse> {
        if line.is_empty() {
            if self.event.is_none() && self.data.is_empty() {
                return None;
            }
            let ev = Sse { event: self.event.take(), data: self.data.join("\n") };
            self.data.clear();
            return Some(ev);
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => self.data.push(value.to_owned()),
            _ => {}
        }
        None
    }
}

/// Turn a byte stream into an SSE event stream.
pub fn sse_stream(body: ByteStream) -> impl Stream<Item = Result<Sse>> + Send {
    futures::stream::unfold(
        (body, SseDecoder::default(), std::collections::VecDeque::new(), false),
        |(mut body, mut dec, mut pending, mut done)| async move {
            loop {
                if let Some(ev) = pending.pop_front() {
                    return Some((Ok(ev), (body, dec, pending, done)));
                }
                if done {
                    return None;
                }
                match body.next().await {
                    Some(Ok(chunk)) => pending.extend(dec.feed(&chunk)),
                    Some(Err(e)) => {
                        done = true;
                        return Some((Err(e), (body, dec, pending, done)));
                    }
                    None => {
                        done = true;
                        pending.extend(dec.finish());
                    }
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_decoding() {
        let mut d = SseDecoder::default();
        let mut evs = d.feed(b"event: a\ndata: {\"x\"");
        evs.extend(d.feed(b":1}\n\n: comment\ndata: [DONE]\r\n\r\n"));
        evs.extend(d.finish());
        assert_eq!(
            evs,
            vec![
                Sse { event: Some("a".into()), data: "{\"x\":1}".into() },
                Sse { event: None, data: "[DONE]".into() }
            ]
        );
    }
}
