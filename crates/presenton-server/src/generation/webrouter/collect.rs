//! How an extract's answers become one response: `base._Collected` (each
//! batch's documents, failures and errors, screened by `_error_pages`), and
//! `auto`'s retry of failed URLs down the chain (`_auto_extract_chain`,
//! `_auto_extract_pages`).

use std::collections::{HashMap, HashSet};

use super::pages::{self, MSG_OFF_SITE, MSG_TRACKER_PIXEL, Matcher, asked_for, bare_url, owners};
use super::{Document, ErrorType, ExtractResponse, Failure, Kind, WrError, shared, shared_status};

/// `MSG_EXTRACT_NO_DOCUMENT`.
const MSG_NO_DOCUMENT: &str = "the backend answered without a document for it";

/// Pages `auto` set aside as off-site, by the URL asked for, kept in case no later member reads it.
#[derive(Default)]
pub struct Held(Vec<(String, Document)>);

impl Held {
    fn set_default(&mut self, url: &str, doc: Document) {
        if !self.0.iter().any(|(u, _)| u == url) {
            self.0.push((url.to_owned(), doc));
        }
    }

    fn get(&self, url: &str) -> Option<&Document> {
        self.0.iter().find(|(u, _)| u == url).map(|(_, d)| d)
    }
}

/// `base._Collected`: one provider's batches gathered into its answer.
pub struct Collected<'u> {
    provider: &'static str,
    requested: &'u [String],
    /// Whether pages get their titles read from their content: only outside `auto`'s delegation.
    titled: bool,
    served_by: Option<String>,
    documents: Vec<Document>,
    failures: Vec<Failure>,
    reported: usize,
    errors: Vec<(usize, WrError)>,
}

impl<'u> Collected<'u> {
    pub fn new(provider: &'static str, requested: &'u [String], titled: bool) -> Self {
        Self { provider, requested, titled, served_by: None, documents: Vec::new(), failures: Vec::new(), reported: 0, errors: Vec::new() }
    }

    pub fn add(&mut self, urls: &[String], response: ExtractResponse) {
        if self.served_by.is_none() {
            self.served_by = Some(response.provider.clone());
        }
        let response = named_failures(response, urls);
        let reported: Vec<&str> = response.failures.iter().map(|f| f.url.as_str()).collect();
        let (documents, error_pages) = split_error_pages(&response.documents, urls, &reported, self.titled);
        let left = left_out(&response, urls);
        let failures: Vec<Failure> = response.failures.into_iter().chain(error_pages).chain(left).collect();
        self.documents.extend(documents);
        self.reported += failures.len();
        self.failures.extend(failures);
    }

    pub fn fail(&mut self, urls: &[String], error: WrError) {
        self.failures.extend(urls.iter().map(|u| Failure::from_error(u, &error)));
        self.errors.push((urls.len(), error));
    }

    pub fn resolved(self) -> Result<ExtractResponse, WrError> {
        if self.documents.is_empty() {
            return Err(self.exhausted());
        }
        let provider = self.served_by.clone().unwrap_or_else(|| self.provider.to_owned());
        let documents = in_request_order(self.documents, self.requested);
        Ok(ExtractResponse { provider, documents, failures: self.failures })
    }

    fn exhausted(self) -> WrError {
        if let [(n, error)] = self.errors.as_slice()
            && self.failures.len() == *n
        {
            return error.clone();
        }
        let failures = if self.failures.is_empty() {
            self.requested.iter().map(|u| Failure::new(u.clone(), MSG_NO_DOCUMENT, None, None)).collect()
        } else {
            self.failures
        };
        let late: Vec<&WrError> = self.errors.iter().map(|(_, e)| e).filter(|e| e.is_late()).collect();
        if !late.is_empty() && late.len() == self.errors.len() && self.reported == 0 {
            return WrError::late(self.provider, late[0].seconds);
        }
        nothing_returned(self.provider, &failures, &self.errors)
    }
}

fn in_request_order(documents: Vec<Document>, requested: &[String]) -> Vec<Document> {
    let position: HashMap<&str, usize> = requested.iter().enumerate().rev().map(|(i, u)| (u.as_str(), i)).collect();
    if !documents.iter().all(|d| position.contains_key(d.url.as_str())) {
        return documents;
    }
    let mut documents = documents;
    documents.sort_by_key(|d| position[d.url.as_str()]);
    documents
}

/// `nothing_returned`: an `ExtractFailedError` naming each failed URL.
fn nothing_returned(provider: &str, failures: &[Failure], errors: &[(usize, WrError)]) -> WrError {
    let detail: Vec<String> = failures.iter().map(|f| format!("{}: {}", f.url, f.error)).collect();
    // `ExtractFailure.shared_original`: the first call's own exception, when every URL failed with one status.
    let statuses_agree = shared(failures.iter().map(|f| f.status_code)).is_some() || failures.is_empty();
    let original_status = if statuses_agree { errors.iter().find(|(_, e)| !e.is_late()).and_then(|(_, e)| e.original_status) } else { None };
    let status = original_status.or_else(|| shared_status(failures.iter().map(page_status)));
    WrError {
        error_type: ErrorType::ExtractFailed,
        provider: provider.to_owned(),
        kind: batch_kind(failures),
        status,
        message: format!("no URL could be extracted: {}", detail.join("; ")),
        timed_out: false,
        original_status,
        seconds: 0.0,
    }
}

/// `_page_status`: a page's own throttle status is no status of the call's.
fn page_status(f: &Failure) -> Option<i64> {
    if matches!(f.status_code, Some(402 | 429)) && f.kind != Kind::RateLimit { None } else { f.status_code }
}

/// `ExtractFailure.batch_kind`.
fn batch_kind(failures: &[Failure]) -> Kind {
    if let Some(k) = shared(failures.iter().map(|f| f.kind)) {
        return k;
    }
    if !failures.is_empty() && failures.iter().all(|f| f.kind.network()) {
        return Kind::NetworkBlocked;
    }
    [Kind::Upstream, Kind::Timeout, Kind::RateLimit].into_iter().find(|k| failures.iter().any(|f| f.kind == *k)).unwrap_or(Kind::Upstream)
}

// ------------------------------------------------------------------ error pages

fn titled(mut doc: Document) -> Document {
    if doc.title.trim_matches(crate::generation::pyhtml::is_py_space).is_empty() {
        let title = pages::markdown_title(&doc.content);
        if !title.is_empty() {
            doc.title = title;
        }
    }
    doc
}

fn warned(mut doc: Document, asked: Option<&str>) -> Document {
    for w in pages::junk(&doc.facts(), asked) {
        if !doc.warnings.iter().any(|x| x == w) {
            doc.warnings.push(w.to_owned());
        }
    }
    doc
}

fn page_failure(doc: &Document, reason: String, asked: Option<&str>) -> Failure {
    let kind = pages::error_page_kind(&doc.facts(), asked);
    Failure::new(asked.unwrap_or(&doc.url), reason, Some(kind), doc.status_code)
}

/// `split_error_pages`: the documents worth returning, and each page that is not the one asked for as a failure.
fn split_error_pages(documents: &[Document], asked: &[String], reported: &[&str], titled_pages: bool) -> (Vec<Document>, Vec<Failure>) {
    let answered: Vec<&str> = documents.iter().map(|d| d.url.as_str()).collect();
    let named = if asked.is_empty() { vec![None; documents.len()] } else { owners(&answered, asked, reported) };
    let mut kept: Vec<(Document, Option<String>)> = Vec::new();
    let mut failed = Vec::new();
    let mut strays = Vec::new();
    for (doc, owner) in documents.iter().zip(&named) {
        match pages::not_the_page(&doc.facts()) {
            None => {
                let doc = if titled_pages { titled(doc.clone()) } else { doc.clone() };
                kept.push((warned(doc, owner.as_deref()), owner.clone()));
            }
            Some(reason) => {
                let f = page_failure(doc, reason, owner.as_deref());
                if owner.is_some() { failed.push(f) } else { strays.push(f) }
            }
        }
    }
    if !strays.is_empty() && !asked.is_empty() && kept.iter().all(|(_, o)| o.is_some()) {
        let mut claimed: HashSet<String> = named.iter().flatten().cloned().collect();
        for u in reported {
            if let Some(o) = asked_for(u, asked) {
                claimed.insert(o.to_owned());
            }
        }
        strays = unanswered(strays, asked, &claimed);
    }
    failed.extend(strays);
    (kept.into_iter().map(|(d, _)| d).collect(), failed)
}

fn unanswered(strays: Vec<Failure>, asked: &[String], claimed: &HashSet<String>) -> Vec<Failure> {
    let open: Vec<&String> = asked.iter().filter(|u| !claimed.contains(*u)).collect();
    if open.is_empty() {
        return strays;
    }
    let mut reasons: Vec<&str> = Vec::new();
    for s in &strays {
        if !reasons.contains(&s.error.as_str()) {
            reasons.push(&s.error);
        }
    }
    let reason = reasons.join("; ");
    open.into_iter().map(|u| Failure::new(u.clone(), reason.clone(), Some(Kind::Upstream), None)).collect()
}

/// `named_failures`: each reported failure named by the requested URL it answers.
fn named_failures(mut response: ExtractResponse, asked: &[String]) -> ExtractResponse {
    if response.failures.is_empty() {
        return response;
    }
    let answered: Vec<&str> = response.documents.iter().map(|d| d.url.as_str()).chain(response.failures.iter().map(|f| f.url.as_str())).collect();
    let named: Vec<Option<String>> = owners(&answered, asked, &[]).split_off(response.documents.len());
    for (f, owner) in response.failures.iter_mut().zip(named) {
        let Some(owner) = owner else { continue };
        if owner == f.url {
            continue;
        }
        if bare_url(&owner) != bare_url(&f.url) && f.kind == Kind::Target {
            f.kind = Kind::Upstream;
        }
        f.url = owner;
    }
    response
}

/// `left_out`: each requested URL a backend's answer did not mention.
fn left_out(response: &ExtractResponse, asked: &[String]) -> Vec<Failure> {
    let answered: Vec<&str> = response.documents.iter().map(|d| d.url.as_str()).chain(response.failures.iter().map(|f| f.url.as_str())).collect();
    if answered.len() >= asked.len() {
        return Vec::new();
    }
    let mentioned: HashSet<String> = owners(&answered, asked, &[]).into_iter().flatten().collect();
    asked.iter().filter(|u| !mentioned.contains(*u)).map(|u| Failure::new(u.clone(), MSG_NO_DOCUMENT, None, None)).collect()
}

// ------------------------------------------------------------------ auto's retries

/// `_failed_urls`: the URLs a later member may read, a page's own `target` failure aside.
pub fn failed_urls(response: &ExtractResponse) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in &response.failures {
        if f.kind != Kind::Target && !out.contains(&f.url) {
            out.push(f.url.clone());
        }
    }
    out
}

/// `_asked`: the requested URL each document answers.
fn asked_of(first: &ExtractResponse, urls: &[String]) -> Vec<Option<String>> {
    let echoed: Vec<&str> = first.documents.iter().map(|d| d.url.as_str()).collect();
    let failed: Vec<&str> = first.failures.iter().map(|f| f.url.as_str()).collect();
    let mut named = owners(&echoed, urls, &failed);
    let taken: HashSet<&str> = failed.iter().copied().chain(named.iter().flatten().map(String::as_str)).collect();
    let left: Vec<&String> = urls.iter().filter(|u| !taken.contains(u.as_str())).collect();
    if named.iter().filter(|o| o.is_none()).count() == left.len() {
        let mut turn = left.into_iter();
        for o in &mut named {
            if o.is_none() {
                *o = turn.next().cloned();
            }
        }
    }
    let position: HashMap<&str, usize> = urls.iter().enumerate().rev().map(|(i, u)| (u.as_str(), i)).collect();
    let places: Vec<usize> = named.iter().flatten().map(|o| position[o.as_str()]).collect();
    if places.windows(2).all(|w| w[0] <= w[1]) {
        return named;
    }
    let mut m = Matcher::new(urls);
    echoed.iter().map(|u| m.owner(u).map(str::to_owned)).collect()
}

/// Documents with the URL they answer, in the order the URLs were asked for.
fn placed_in_order(placed: Vec<(Document, Option<String>)>, urls: &[String]) -> Vec<Document> {
    let position: HashMap<&str, usize> = urls.iter().enumerate().rev().map(|(i, u)| (u.as_str(), i)).collect();
    let mut placed = placed;
    placed.sort_by_key(|(_, u)| u.as_deref().and_then(|u| position.get(u).copied()).unwrap_or(urls.len()));
    placed.into_iter().map(|(d, _)| d).collect()
}

/// `_screened`: a tracking pixel, or an off-site page while members remain, failed over to the next member.
pub fn screened(response: ExtractResponse, urls: &[String], more: bool, held: &mut Held) -> ExtractResponse {
    let asked = asked_of(&response, urls);
    let ExtractResponse { provider, documents: docs, mut failures } = response;
    let mut documents = Vec::new();
    for (doc, url) in docs.into_iter().zip(asked) {
        let why: Vec<&String> = doc.warnings.iter().filter(|w| *w == MSG_TRACKER_PIXEL || (more && *w == MSG_OFF_SITE)).collect();
        let Some(url) = url.filter(|_| !why.is_empty()) else {
            documents.push(doc);
            continue;
        };
        let error = why.iter().map(|r| format!("[{provider}] {r}")).collect::<Vec<_>>().join("; ");
        let status = doc.status_code;
        if !why.iter().any(|w| *w == MSG_TRACKER_PIXEL) {
            held.set_default(&url, doc);
        }
        failures.push(Failure::new(url, error, Some(Kind::Upstream), status));
    }
    ExtractResponse { provider, documents, failures }
}

/// `_restored`: a set-aside page back in place of its URL's failure when no later member read it.
pub fn restored(response: ExtractResponse, held: &Held, urls: &[String]) -> ExtractResponse {
    let failing: HashSet<&str> = response.failures.iter().filter(|f| f.kind != Kind::Target).map(|f| f.url.as_str()).collect();
    let back: Vec<String> = urls.iter().filter(|u| failing.contains(u.as_str()) && held.get(u).is_some()).cloned().collect();
    let mut back_dedup: Vec<String> = Vec::new();
    for u in back {
        if !back_dedup.contains(&u) {
            back_dedup.push(u);
        }
    }
    if back_dedup.is_empty() {
        return response;
    }
    let asked = asked_of(&response, urls);
    let mut placed: Vec<(Document, Option<String>)> = response.documents.into_iter().zip(asked).collect();
    placed.extend(back_dedup.iter().filter_map(|u| held.get(u).map(|d| (d.clone(), Some(u.clone())))));
    let failures = response.failures.into_iter().filter(|f| !back_dedup.contains(&f.url)).collect();
    ExtractResponse { provider: response.provider, documents: placed_in_order(placed, urls), failures }
}

/// `_also_failed`: the URLs a retry raised for carry its error too.
pub fn also_failed(mut response: ExtractResponse, exc: &WrError) -> ExtractResponse {
    let retried: HashSet<String> = failed_urls(&response).into_iter().collect();
    let kind = if exc.is_late() { Kind::Timeout } else { exc.kind };
    for f in &mut response.failures {
        if retried.contains(&f.url) {
            f.error = format!("{}; then {exc}", f.error);
            f.kind = kind;
            f.status_code = exc.status;
        }
    }
    response
}

/// `_merged`: the first answer with the pages a retry read in place, and each URL still failed with both reasons.
pub fn merged(first: ExtractResponse, retried: &ExtractResponse, urls: &[String]) -> ExtractResponse {
    let sent = failed_urls(&first);
    let blank = format!("[{}] returned a blank page", retried.provider);
    let echoed: Vec<&str> = retried.documents.iter().map(|d| d.url.as_str()).collect();
    let reported: Vec<&str> = retried.failures.iter().map(|f| f.url.as_str()).collect();
    let named = owners(&echoed, &sent, &reported);
    let mut read: Vec<(Document, Option<String>)> = Vec::new();
    let mut blanks: Vec<Failure> = Vec::new();
    for (doc, owner) in retried.documents.iter().zip(&named) {
        if doc.blank() {
            blanks.push(Failure::new(owner.clone().unwrap_or_else(|| doc.url.clone()), blank.clone(), None, None));
        } else if owner.is_some() {
            read.push((doc.clone(), owner.clone()));
        }
    }
    let mut again: HashMap<String, Failure> = HashMap::new();
    let mut m = Matcher::new(&sent);
    for f in blanks.iter().chain(&retried.failures) {
        let asked = m.owner(&f.url).map_or_else(|| f.url.clone(), str::to_owned);
        again.insert(asked, f.clone());
    }
    let found: HashSet<&str> = read.iter().filter_map(|(_, o)| o.as_deref()).collect();
    let failures: Vec<Failure> = first
        .failures
        .iter()
        .filter(|f| again.contains_key(&f.url) || !found.contains(f.url.as_str()))
        .map(|f| match again.get(&f.url) {
            Some(a) => Failure { url: f.url.clone(), error: format!("{}; then {}", f.error, a.error), kind: a.kind, status_code: a.status_code },
            None => f.clone(),
        })
        .collect();
    let asked = asked_of(&first, urls);
    let mut placed: Vec<(Document, Option<String>)> = first.documents.into_iter().zip(asked).collect();
    placed.extend(read);
    ExtractResponse { provider: first.provider, documents: placed_in_order(placed, urls), failures }
}
