//! Replays `tests/fixtures/webrouter.json`, recorded from `webrouter`
//! 0.17.0 by `tools/webrouter/capture.py`: every case's rules are served by a
//! local capture server, and the requests sent, each hop and the outcome
//! (WebRouter's and Presenton's view of it) must be the ones Python produced.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, Uri};
use regex::Regex;
use serde_json::{Value, json};

use super::pages;
use super::{ErrorType, Hop, WebRouter, WrError};
use crate::generation::web_search::{format_linked_pages_context, ip_is_global, is_public_url, webrouter_pages, webrouter_results};

#[derive(Default)]
struct Shared {
    rules: Vec<Value>,
    requests: Vec<Value>,
    skip: Vec<String>,
}

fn capture_rewrite(base: &str, url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else { return url.to_owned() };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host).to_lowercase();
    let tail = if tail.is_empty() { "/" } else { tail };
    format!("{base}/{host}{tail}")
}

fn masked(text: &str) -> String {
    static T: OnceLock<Regex> = OnceLock::new();
    T.get_or_init(|| Regex::new(r#""timeout": [0-9.e-]+"#).expect("regex")).replace_all(text, r#""timeout": "<T>""#).into_owned()
}

/// A request with its headers in a stable order, for comparing as a multiset.
fn canonical(r: &Value) -> String {
    let headers: BTreeMap<String, Value> =
        r["headers"].as_object().map(|h| h.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    serde_json::to_string(&json!({"method": r["method"], "path": r["path"], "headers": headers, "body": r["body"]})).expect("json")
}

fn sorted_requests(rs: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = rs.iter().map(canonical).collect();
    out.sort();
    out
}

fn hops_json(hops: &[Hop]) -> Value {
    Value::Array(hops.iter().map(|h| json!([h.tool, h.provider, h.outcome, h.status])).collect())
}

fn error_json(e: &WrError) -> Value {
    let kind = if e.error_type == ErrorType::InvalidParameter { Value::Null } else { json!(e.kind.as_str()) };
    json!({"error": e.error_type.name(), "kind": kind})
}

async fn serve(shared: Arc<Mutex<Shared>>) -> String {
    let app = axum::Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let shared = shared.clone();
        async move {
            let path = uri.path_and_query().map_or_else(String::new, |p| p.as_str().to_owned());
            let text = String::from_utf8_lossy(&body).into_owned();
            let rules = {
                let mut sh = shared.lock().expect("lock");
                let mut picked = serde_json::Map::new();
                for (k, v) in &headers {
                    let k = k.as_str().to_lowercase();
                    if sh.skip.contains(&k) {
                        continue;
                    }
                    let v = if k == "x-stainless-read-timeout" { "<T>".to_owned() } else { v.to_str().unwrap_or("").to_owned() };
                    picked.insert(k, Value::String(v));
                }
                sh.requests.push(json!({"method": method.as_str(), "path": path, "headers": picked, "body": masked(&text)}));
                sh.rules.clone()
            };
            let (host_path, query) = path.split_once('?').unwrap_or((path.as_str(), ""));
            let haystack = format!("{query}\n{text}");
            for rule in &rules {
                if rule["at"].as_str() != Some(host_path) {
                    continue;
                }
                if let Some(m) = rule["match"].as_str()
                    && !haystack.contains(m)
                {
                    continue;
                }
                let reply = &rule["reply"];
                if let Some(d) = reply["delay"].as_f64() {
                    tokio::time::sleep(std::time::Duration::from_secs_f64(d)).await;
                }
                let raw: Vec<u8> = match reply["body_hex"].as_str() {
                    Some(h) => (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).expect("hex")).collect(),
                    None => reply["body"].as_str().unwrap_or("").as_bytes().to_vec(),
                };
                let status = u16::try_from(reply["status"].as_u64().unwrap_or(200)).expect("status");
                let mut builder = axum::http::Response::builder().status(status);
                if let Some(h) = reply["headers"].as_object() {
                    for (k, v) in h {
                        builder = builder.header(k, v.as_str().unwrap_or(""));
                    }
                }
                return builder.body(axum::body::Body::from(raw)).expect("response");
            }
            axum::http::Response::builder().status(599).body(axum::body::Body::from("no rule")).expect("response")
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    base
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../tests/fixtures/webrouter.json")).expect("fixture")
}

#[tokio::test(flavor = "multi_thread")]
async fn chains_match_python_fixture() {
    let fixture = fixture();
    let shared = Arc::new(Mutex::new(Shared::default()));
    shared.lock().expect("lock").skip = fixture["skip_headers"].as_array().expect("skip").iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    let base = serve(shared.clone()).await;
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().expect("client");
    let rewrite = move |u: &str| capture_rewrite(&base, u);
    let mut failed = Vec::new();
    for case in fixture["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        {
            let mut sh = shared.lock().expect("lock");
            sh.rules = case["rules"].as_array().cloned().unwrap_or_default();
            sh.requests.clear();
        }
        let router = WebRouter::new(&client, &rewrite);
        let timeout = case["timeout"].as_f64().expect("timeout");
        let outcome = if case["op"] == "search" {
            let limit = usize::try_from(case["limit"].as_u64().expect("limit")).expect("limit");
            match router.search(case["query"].as_str().expect("query"), limit, timeout).await {
                Ok(r) => {
                    let results: Vec<Value> = r
                        .results
                        .iter()
                        .map(|x| json!({"title": x.title, "url": x.url, "description": x.description, "content": x.content}))
                        .collect();
                    let presenton: Vec<Value> =
                        webrouter_results(&r, limit).iter().map(|x| json!({"title": x.title, "url": x.url, "snippet": x.snippet})).collect();
                    json!({"results": results, "presenton": presenton})
                }
                Err(e) => error_json(&e),
            }
        } else {
            let urls: Vec<String> = case["urls"].as_array().expect("urls").iter().map(|u| u.as_str().expect("url").to_owned()).collect();
            match router.extract(&urls, timeout).await {
                Ok(r) => {
                    let docs: Vec<Value> = r.documents.iter().map(|d| json!({"url": d.url, "title": d.title, "content": d.content})).collect();
                    json!({"documents": docs, "context": format_linked_pages_context(&webrouter_pages(&r))})
                }
                Err(e) => error_json(&e),
            }
        };
        // A reply the client gave up on (a hop timeout) may still be in flight.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let requests = shared.lock().expect("lock").requests.clone();
        let want_requests: Vec<Value> = case["requests"].as_array().cloned().unwrap_or_default();
        let mut problems = Vec::new();
        if sorted_requests(&requests) != sorted_requests(&want_requests) {
            problems.push(format!(
                "requests:\n  got  {}\n  want {}",
                serde_json::to_string(&sorted_requests(&requests)).expect("json"),
                serde_json::to_string(&sorted_requests(&want_requests)).expect("json")
            ));
        }
        let hops = hops_json(&router.hops());
        if hops != case["hops"] {
            problems.push(format!("hops:\n  got  {hops}\n  want {}", case["hops"]));
        }
        if outcome != case["outcome"] {
            problems.push(format!("outcome:\n  got  {outcome}\n  want {}", case["outcome"]));
        }
        if !problems.is_empty() {
            failed.push(format!("{name}: {}", problems.join("\n")));
        }
    }
    assert!(failed.is_empty(), "{} case(s) differ:\n{}", failed.len(), failed.join("\n\n"));
}

#[tokio::test]
async fn helpers_match_python_fixture() {
    let fixture = fixture();
    let h = &fixture["helpers"];
    let s = |v: &Value| v.as_str().expect("str").to_owned();
    for row in h["markdown_title"].as_array().expect("rows") {
        let input = s(&row[0]);
        assert_eq!(pages::markdown_title(&input), s(&row[1]), "page_title {input:?}");
        assert_eq!(pages::markdown_h1(&input), s(&row[2]), "markdown h1 {input:?}");
    }
    for row in h["snippet"].as_array().expect("rows") {
        assert_eq!(pages::as_snippet(&s(&row[0])), s(&row[1]), "snippet {:?}", row[0]);
    }
    for row in h["bare_url"].as_array().expect("rows") {
        assert_eq!(pages::bare_url(&s(&row[0])), s(&row[1]), "bare_url {:?}", row[0]);
    }
    let strings = |v: &Value| -> Vec<String> { v.as_array().expect("list").iter().map(|x| x.as_str().expect("str").to_owned()).collect() };
    for row in h["owners"].as_array().expect("rows") {
        let answered = strings(&row[0]);
        let answered: Vec<&str> = answered.iter().map(String::as_str).collect();
        let claimed = strings(&row[2]);
        let claimed: Vec<&str> = claimed.iter().map(String::as_str).collect();
        let got: Vec<Value> = pages::owners(&answered, &strings(&row[1]), &claimed).into_iter().map(|o| o.map_or(Value::Null, Value::String)).collect();
        assert_eq!(Value::Array(got), row[3], "owners {row}");
    }
    let facts = |d: &Value| -> (String, String, String, Option<i64>) { (s(&d["url"]), s(&d["title"]), s(&d["content"]), d["status_code"].as_i64()) };
    for row in h["not_the_page"].as_array().expect("rows") {
        let (url, title, content, status_code) = facts(&row[0]);
        let doc = pages::PageFacts { url: &url, title: &title, content: &content, status_code };
        assert_eq!(pages::not_the_page(&doc).map_or(Value::Null, Value::String), row[1], "not_the_page {}", row[0]);
    }
    let asked = ["https://a.example/", "https://www.a.example/x", "https://shop.a.co.uk/", "https://bit.ly/x", "https://b.example/", "https://localhost/"];
    for row in h["junk"].as_array().expect("rows") {
        let (url, title, content, status_code) = facts(&row[0]);
        let doc = pages::PageFacts { url: &url, title: &title, content: &content, status_code };
        let got: Vec<Value> = asked.iter().map(|a| json!(pages::junk(&doc, Some(a)))).collect();
        assert_eq!(Value::Array(got), row[1], "junk {}", row[0]);
    }
    for row in h["is_public"].as_array().expect("rows") {
        let url = s(&row[0]);
        assert_eq!(Value::Bool(is_public_url(&url).await), row[1], "is_public {url}");
    }
    assert!(ip_is_global("8.8.8.8".parse().expect("ip")));
}
