//! The subset of WebRouter (PyPI `webrouter` 0.17.0, Apache-2.0, by Nimble)
//! that Presenton's `webrouter` web-search provider uses:
//!
//! - `AsyncWebRouter(use_environment=False).search(query, max_results=n, timeout=15, data_apis=False)`
//! - `AsyncWebRouter(use_environment=False).extract(urls, timeout=20, data_apis=False)`
//!
//! With no keys and `use_environment=False` both run `auto`'s keyless
//! chains, every member a vendor JSON or MCP API (no browser, no HTML
//! parsing): search tries Nimble, Tavily, You.com MCP, Exa MCP, Parallel MCP
//! and Keenable; extract tries Nimble, Tavily, Jina, Firecrawl and Keenable,
//! always for markdown. This module ports what those calls run: each
//! backend's request and mapping (`search.rs`, `extract.rs`), the chain walk
//! with its hop deadlines and empty-answer fallthrough, the extract
//! collection, retry-down-the-chain and page screens (`collect.rs`,
//! `pages.rs`), and the error classification that decides when the chain
//! stops (`http.rs`). Keyed vendors, budgets beyond the latency check the
//! keyless chain meets, cooldowns (fresh per call, as Presenton builds a
//! router per call), the CLI, MCP server and evals are not ported. See
//! `NOTICE` in this directory.
//!
//! Every request goes through the `rewrite` hook (`crate::outbound::url` in
//! production).

mod collect;
mod extract;
pub mod http;
pub mod pages;
mod pyval;
mod search;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub use super::web_search::Rewrite;
use http::Http;

/// `DEADLINE_TOLERANCE`.
const DEADLINE_TOLERANCE: f64 = 0.05;
/// `HOP_SHARE`.
const HOP_SHARE: f64 = 0.5;
/// `MIN_CALL_BUDGET`.
const MIN_CALL_BUDGET: f64 = 0.001;
/// `MAX_CONCURRENT_EXTRACTS`.
const MAX_CONCURRENT_EXTRACTS: usize = 8;

/// `ProviderErrorKind`: why a backend call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Auth,
    RateLimit,
    BadRequest,
    NotFound,
    Timeout,
    Target,
    Local,
    Upstream,
    NetworkBlocked,
    Unreachable,
}

impl Kind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::RateLimit => "rate_limit",
            Self::BadRequest => "bad_request",
            Self::NotFound => "not_found",
            Self::Timeout => "timeout",
            Self::Target => "target",
            Self::Local => "local",
            Self::Upstream => "upstream",
            Self::NetworkBlocked => "network_blocked",
            Self::Unreachable => "unreachable",
        }
    }

    /// `CHAIN_STOPPING_KINDS`: the next backend would fail the same way.
    const fn stops_chain(self) -> bool {
        matches!(self, Self::Local | Self::Target)
    }

    const fn network(self) -> bool {
        matches!(self, Self::NetworkBlocked | Self::Unreachable)
    }
}

/// Which WebRouter exception a failure is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorType {
    Provider,
    HopTimeout,
    ExtractFailed,
    AllProvidersFailed,
    DeadlineExceeded,
    InvalidParameter,
}

impl ErrorType {
    /// The Python class name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Provider => "ProviderError",
            Self::HopTimeout => "HopTimeoutError",
            Self::ExtractFailed => "ExtractFailedError",
            Self::AllProvidersFailed => "AllProvidersFailedError",
            Self::DeadlineExceeded => "DeadlineExceededError",
            Self::InvalidParameter => "InvalidParameterError",
        }
    }
}

/// A WebRouter failure: its class, the backend, its kind and status.
#[derive(Debug, Clone)]
pub struct WrError {
    pub error_type: ErrorType,
    pub provider: String,
    pub kind: Kind,
    pub status: Option<i64>,
    pub message: String,
    /// `_is_timeout`: the error came from a request that timed out.
    timed_out: bool,
    /// The HTTP status the error's original exception carried.
    original_status: Option<i64>,
    /// A deadline error's `seconds`.
    seconds: f64,
}

impl fmt::Display for WrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.provider, self.message)
    }
}

impl std::error::Error for WrError {}

impl WrError {
    /// A `ProviderError` with its facts already classified.
    fn provider(provider: &str, message: impl Into<String>, kind: Kind, status: Option<u16>) -> Self {
        Self {
            error_type: ErrorType::Provider,
            provider: provider.to_owned(),
            kind,
            status: status.map(i64::from),
            message: message.into(),
            timed_out: kind == Kind::Timeout && status.is_none(),
            original_status: status.map(i64::from),
            seconds: 0.0,
        }
    }

    /// `DeadlineExceededError(provider, seconds)`.
    fn late(provider: &str, seconds: f64) -> Self {
        Self {
            error_type: ErrorType::DeadlineExceeded,
            provider: provider.to_owned(),
            kind: Kind::Timeout,
            status: None,
            message: format!("no answer within the {seconds}s deadline"),
            timed_out: true,
            original_status: None,
            seconds,
        }
    }

    fn is_late(&self) -> bool {
        self.error_type == ErrorType::DeadlineExceeded
    }

    /// `AllProvidersFailedError(provider, message, failures)`.
    fn all_failed(provider: &str, failures: &[(&'static str, Self)]) -> Self {
        let mut kinds: Vec<Kind> = failures.iter().map(|(_, e)| e.kind).collect();
        kinds.dedup();
        let shared = shared(failures.iter().map(|(_, e)| e.kind));
        let all_network = !failures.is_empty() && failures.iter().all(|(_, e)| e.kind.network());
        let kind = shared.unwrap_or(if all_network { Kind::NetworkBlocked } else { Kind::Upstream });
        let detail: Vec<String> = failures.iter().map(|(n, e)| format!("{n}: {e}")).collect();
        Self {
            error_type: ErrorType::AllProvidersFailed,
            provider: provider.to_owned(),
            kind,
            status: shared_status(failures.iter().map(|(_, e)| e.status)),
            message: format!("no backend in the chain could serve the request: {}", detail.join("; ")),
            timed_out: false,
            original_status: None,
            seconds: 0.0,
        }
    }
}

/// The one value every item has, else `None` (`shared_status`, `shared_kind`).
fn shared<T: PartialEq + Copy>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.all(|x| x == first).then_some(first)
}

fn shared_status(items: impl Iterator<Item = Option<i64>>) -> Option<i64> {
    shared(items).flatten()
}

/// A point in time a call must answer by (`_deadline.Deadline`).
#[derive(Debug, Clone, Copy)]
struct Deadline {
    at: Instant,
    seconds: f64,
}

impl Deadline {
    fn after(seconds: f64) -> Self {
        Self { at: Instant::now() + Duration::from_secs_f64(seconds.max(0.0)), seconds }
    }

    fn left(&self) -> f64 {
        let now = Instant::now();
        if now <= self.at { (self.at - now).as_secs_f64() } else { -(now - self.at).as_secs_f64() }
    }

    /// `call_deadline(seconds)` inside this one: the earlier of the two.
    fn tightened(&self, seconds: f64) -> Self {
        let inner = Self::after(seconds);
        if inner.at < self.at { inner } else { *self }
    }

    /// `call_budget(default)`.
    fn budget(&self, default: f64) -> f64 {
        MIN_CALL_BUDGET.max(default.min(self.left()))
    }
}

/// `_within` plus `_refuse_late` / `_reraise_late`: `call` bounded by `deadline`.
async fn within<T>(provider: &str, deadline: &Deadline, call: impl Future<Output = Result<T, WrError>>) -> Result<T, WrError> {
    if deadline.left() <= 0.0 {
        return Err(WrError::late(provider, deadline.seconds));
    }
    match tokio::time::timeout(Duration::from_secs_f64(deadline.left().max(0.0)), call).await {
        Err(_) => Err(WrError::late(provider, deadline.seconds)),
        Ok(Err(e)) if !e.is_late() && e.timed_out && deadline.left() <= DEADLINE_TOLERANCE => {
            Err(WrError::late(provider, deadline.seconds))
        }
        Ok(r) => r,
    }
}

/// One member call of a chain, as the `web_router.providers._hop` log records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub tool: &'static str,
    pub provider: &'static str,
    /// `ok`, or the failure's kind.
    pub outcome: &'static str,
    pub status: Option<i64>,
}

/// A search result (`SearchResult`), the fields Presenton reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResult {
    pub url: String,
    pub title: String,
    pub description: String,
    pub content: String,
}

/// A search answer (`SearchResponse`).
#[derive(Debug, Clone, Default)]
pub struct SearchResponse {
    pub provider: &'static str,
    pub results: Vec<SearchResult>,
    pub answer: Option<String>,
}

impl SearchResponse {
    /// `_empty_search`.
    fn is_empty(&self) -> bool {
        self.results.is_empty() && self.answer.as_deref().is_none_or(|a| a.trim_matches(crate::generation::pyhtml::is_py_space).is_empty())
    }
}

/// An extracted page (`ExtractedDocument`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub url: String,
    pub title: String,
    pub content: String,
    pub status_code: Option<i64>,
    pub warnings: Vec<String>,
}

impl Document {
    fn facts(&self) -> pages::PageFacts<'_> {
        pages::PageFacts { url: &self.url, title: &self.title, content: &self.content, status_code: self.status_code }
    }

    fn blank(&self) -> bool {
        self.content.trim_matches(crate::generation::pyhtml::is_py_space).is_empty()
    }
}

/// A URL an extract could not read (`ExtractFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub url: String,
    pub error: String,
    pub kind: Kind,
    pub status_code: Option<i64>,
}

impl Failure {
    /// `ExtractFailure(url=, error=, kind=, status_code=)`: a missing kind read from the status and the text.
    fn new(url: impl Into<String>, error: impl Into<String>, kind: Option<Kind>, status_code: Option<i64>) -> Self {
        let error = error.into();
        let kind = kind.unwrap_or_else(|| {
            if matches!(status_code, Some(404 | 410)) { Kind::Target } else { http::classify_text(&error) }
        });
        Self { url: url.into(), error, kind, status_code }
    }

    /// `ExtractFailure.from_error`.
    fn from_error(url: &str, error: &WrError) -> Self {
        Self { url: url.to_owned(), error: error.to_string(), kind: error.kind, status_code: error.status }
    }
}

/// An extract answer (`ExtractResponse`).
#[derive(Debug, Clone, Default)]
pub struct ExtractResponse {
    pub provider: String,
    pub documents: Vec<Document>,
    pub failures: Vec<Failure>,
}

impl ExtractResponse {
    /// `_empty_extract`.
    fn is_empty(&self) -> bool {
        self.documents.iter().all(Document::blank)
    }
}

/// `auto`'s keyless search chain, in call order.
const SEARCH_CHAIN: [search::Member; 6] = [
    search::Member::Nimble,
    search::Member::Tavily,
    search::Member::YouMcp,
    search::Member::ExaMcp,
    search::Member::ParallelMcp,
    search::Member::Keenable,
];

/// `auto`'s keyless extract chain, in call order.
const EXTRACT_CHAIN: [extract::Member; 5] =
    [extract::Member::Nimble, extract::Member::Tavily, extract::Member::Jina, extract::Member::Firecrawl, extract::Member::Keenable];

/// `AsyncWebRouter(use_environment=False)`: one per call, as Presenton uses it.
pub struct WebRouter<'a> {
    http: Http<'a>,
    hops: Mutex<Vec<Hop>>,
}

impl<'a> WebRouter<'a> {
    /// A router sending through `client`, which must not follow redirects, with every URL passed through `rewrite`.
    #[must_use]
    pub fn new(client: &'a reqwest::Client, rewrite: &'a Rewrite) -> Self {
        Self { http: Http { client, rewrite }, hops: Mutex::new(Vec::new()) }
    }

    /// Each member call made so far, in order.
    #[must_use]
    pub fn hops(&self) -> Vec<Hop> {
        self.hops.lock().map(|h| h.clone()).unwrap_or_default()
    }

    fn note(&self, tool: &'static str, provider: &'static str, result: Result<(), &WrError>) {
        let hop = match result {
            Ok(()) => Hop { tool, provider, outcome: "ok", status: None },
            Err(e) => Hop { tool, provider, outcome: e.kind.as_str(), status: e.status },
        };
        tracing::debug!(tool, provider, outcome = hop.outcome, status = ?hop.status, "WebRouter hop");
        if let Ok(mut h) = self.hops.lock() {
            h.push(hop);
        }
    }

    /// `ahop` with `_capped`: one member call, its time capped to a share of what the call has left unless it is the last.
    async fn hop<T, F, Fut>(&self, tool: &'static str, provider: &'static str, outer: &Deadline, last: bool, call: F) -> Result<T, WrError>
    where
        F: FnOnce(Deadline) -> Fut,
        Fut: Future<Output = Result<T, WrError>>,
    {
        let cap = (!last).then(|| outer.left().max(0.0) * HOP_SHARE);
        let deadline = cap.map_or(*outer, |s| outer.tightened(s));
        let mut result = call(deadline).await;
        if let (Some(seconds), Err(e)) = (cap, &result)
            && e.is_late()
            && outer.left() > DEADLINE_TOLERANCE
        {
            let mut hop = WrError::provider(
                provider,
                format!("no answer within its hop timeout of {seconds:.1}s; auto moved on to the next backend"),
                Kind::Timeout,
                None,
            );
            hop.error_type = ErrorType::HopTimeout;
            result = Err(hop);
        }
        self.note(tool, provider, result.as_ref().map(|_| ()));
        result
    }

    /// `router.search(query, max_results=max_results, timeout=timeout, data_apis=False)`.
    ///
    /// # Errors
    /// What the chain raises: a member's `local`/`target` failure, every member failing, or the deadline.
    pub async fn search(&self, query: &str, max_results: usize, timeout: f64) -> Result<SearchResponse, WrError> {
        if query.trim_matches(crate::generation::pyhtml::is_py_space).is_empty() || max_results == 0 {
            let mut e = WrError::provider("auto", "invalid search request", Kind::BadRequest, None);
            e.error_type = ErrorType::InvalidParameter;
            return Err(e);
        }
        let outer = Deadline::after(timeout);
        within("auto", &outer, self.search_walk(query, max_results, &outer)).await
    }

    async fn search_walk(&self, query: &str, max_results: usize, outer: &Deadline) -> Result<SearchResponse, WrError> {
        let mut held: Option<SearchResponse> = None;
        let mut failures: Vec<(&'static str, WrError)> = Vec::new();
        for (index, member) in SEARCH_CHAIN.iter().enumerate() {
            if outer.left() <= 0.0 {
                return held.ok_or_else(|| WrError::late("auto", outer.seconds));
            }
            // The budget ledger: a member whose p90 latency does not fit what is left is skipped.
            if member.p90().is_some_and(|p90| p90 > outer.left()) {
                continue;
            }
            let last = index + 1 == SEARCH_CHAIN.len();
            let result = self
                .hop("search", member.name(), outer, last, |deadline| async move {
                    within(member.name(), &deadline, search::call(&self.http, *member, query, max_results, &deadline)).await
                })
                .await;
            match result {
                Ok(response) if !response.is_empty() => return Ok(response),
                Ok(response) => {
                    held.get_or_insert(response);
                }
                Err(e) if e.is_late() => return held.ok_or_else(|| WrError::late("auto", outer.seconds)),
                Err(e) if e.kind.stops_chain() => return Err(e),
                Err(e) => failures.push((member.name(), e)),
            }
        }
        held.ok_or_else(|| WrError::all_failed("auto", &failures))
    }

    /// `router.extract(urls, timeout=timeout, data_apis=False)`.
    ///
    /// # Errors
    /// What the chain raises: no page read (`ExtractFailedError`), a member's
    /// `local`/`target` failure, every member failing, or the deadline.
    pub async fn extract(&self, urls: &[String], timeout: f64) -> Result<ExtractResponse, WrError> {
        if urls.is_empty() || urls.iter().any(String::is_empty) {
            let mut e = WrError::provider("auto", "invalid extract request", Kind::BadRequest, None);
            e.error_type = ErrorType::InvalidParameter;
            return Err(e);
        }
        let outer = Deadline::after(timeout);
        // `auto` is itself an extract provider taking every URL in one batch.
        let outcome = within("auto", &outer, self.extract_down_chain(urls, &outer)).await;
        let mut collected = collect::Collected::new("auto", urls, true);
        match outcome {
            Ok(response) => collected.add(urls, response),
            Err(e) => collected.fail(urls, e),
        }
        collected.resolved()
    }

    /// `ExtractProvider.aextract` for one member: its batches (one per URL
    /// unless it batches), at most eight at once, each bounded by `deadline`.
    async fn member_extract(&self, member: extract::Member, urls: &[String], deadline: &Deadline) -> Result<ExtractResponse, WrError> {
        use futures::StreamExt as _;
        let batches: Vec<Vec<String>> =
            if member.batches_urls() { vec![urls.to_vec()] } else { urls.iter().map(|u| vec![u.clone()]).collect() };
        let calls: Vec<_> =
            batches.iter().map(|batch| within(member.name(), deadline, extract::call(&self.http, member, batch, deadline))).collect();
        let outcomes: Vec<Result<ExtractResponse, WrError>> =
            futures::stream::iter(calls).buffered(MAX_CONCURRENT_EXTRACTS).collect().await;
        let mut collected = collect::Collected::new(member.name(), urls, false);
        for (batch, outcome) in batches.iter().zip(outcomes) {
            match outcome {
                Ok(response) => collected.add(batch, response),
                Err(e) => collected.fail(batch, e),
            }
        }
        collected.resolved()
    }

    /// `run(walk, request)` over `order` for `urls`: the first answer with
    /// text, and the members after the one that gave it.
    async fn extract_walk(
        &self,
        order: &[extract::Member],
        urls: &[String],
        outer: &Deadline,
    ) -> Result<(ExtractResponse, Vec<extract::Member>), WrError> {
        let mut held: Option<ExtractResponse> = None;
        let mut failures: Vec<(&'static str, WrError)> = Vec::new();
        for (index, member) in order.iter().enumerate() {
            if outer.left() <= 0.0 {
                return held.map(|h| (h, Vec::new())).ok_or_else(|| WrError::late("auto", outer.seconds));
            }
            let last = index + 1 == order.len();
            let result = self
                .hop("extract", member.name(), outer, last, |deadline| async move { self.member_extract(*member, urls, &deadline).await })
                .await;
            match result {
                Ok(response) if !response.is_empty() => return Ok((response, order[index + 1..].to_vec())),
                Ok(response) => {
                    held.get_or_insert(response);
                }
                Err(e) if e.is_late() => {
                    return held.map(|h| (h, Vec::new())).ok_or_else(|| WrError::late("auto", outer.seconds));
                }
                Err(e) if e.kind.stops_chain() => return Err(e),
                Err(e) => failures.push((member.name(), e)),
            }
        }
        held.map(|h| (h, Vec::new())).ok_or_else(|| WrError::all_failed("auto", &failures))
    }

    /// `aextract_down_chain`: the first answer, then each URL it failed tried
    /// on the members after the one that answered.
    async fn extract_down_chain(&self, urls: &[String], outer: &Deadline) -> Result<ExtractResponse, WrError> {
        let mut held = collect::Held::default();
        let (first, mut rest) = self.extract_walk(&EXTRACT_CHAIN, urls, outer).await?;
        let mut response = collect::screened(first, urls, !rest.is_empty(), &mut held);
        while !rest.is_empty() {
            let retry = collect::failed_urls(&response);
            if retry.is_empty() {
                break;
            }
            match self.extract_walk(&rest, &retry, outer).await {
                Err(e) => {
                    if e.kind == Kind::Local {
                        return Err(e);
                    }
                    return Ok(collect::restored(collect::also_failed(response, &e), &held, urls));
                }
                Ok((retried, next)) => {
                    let retried = collect::screened(retried, &retry, !next.is_empty(), &mut held);
                    rest = next;
                    response = collect::merged(response, &retried, urls);
                }
            }
        }
        Ok(collect::restored(response, &held, urls))
    }
}

/// The time a member call may give its HTTP request.
fn request_timeout(deadline: &Deadline, default: f64) -> f64 {
    deadline.budget(default)
}
