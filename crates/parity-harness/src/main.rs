//! Contract-test harness.
//!
//! `run`: execute scenario files (JSON) in order against one stack and write a
//! normalised snapshot per scenario. Volatile values (UUIDs, timestamps,
//! tokens, ids) are masked so two stacks can be compared byte-for-byte.
//!
//! `diff`: compare two snapshot directories (old stack vs Rust stack) and fail
//! on any difference.
//!
//! Scenario format:
//! ```json
//! { "name": "auth-flow",
//!   "steps": [
//!     { "method": "POST", "path": "/api/v1/auth/login",
//!       "json": { "username": "admin", "password": "${PASSWORD}" },
//!       "expect_status": 200,
//!       "capture": { "token": "/access_token" } },
//!     { "method": "GET", "path": "/api/v1/ppt/presentation/${id}", "sse": false,
//!       "drop": ["/created_at"] }
//!   ] }
//! ```
//! `${var}` is substituted from captures and `--var k=v`. `sse: true` parses an
//! event stream into an array of `data` payloads. `auth: "none"` sends no cookie.
//!
//! Other step keys:
//! - `multipart`: `[{"name": "files", "file": "${FIXTURES}/a.pdf"}, {"name": "x", "text": "1"}]`
//! - `poll`: `{"pointer": "/status", "until": ["completed", "error"], "timeout_s": 300}`
//!   repeats the request until the value at `pointer` is one of `until`.
//! - `download`: treat the body as a file. PPTX is normalised with `pptx-inspect`, PDF
//!   is summarised (pages, page sizes, text tokens), anything else gives type + sha256.
//! - In JSON bodies, `"${b64:<path>}"` inlines a file as base64, and a string that is
//!   exactly `"${name}"` whose captured value is a JSON object/array becomes that JSON.
//! - `text`: raw request body (set `Content-Type` in `headers`).
//! - `capture` with `"header:<name>"` reads a response header.
//! - `capture` with `"pointer|basename"` keeps only the last path segment;
//!   `"pointer|after:<text>"` keeps what follows the first `<text>`;
//!   `"pointer|query:<name>"` extracts a query parameter (raw, still percent-encoded).

mod mask;
mod pptx_deviations;
mod preview;
mod reqs;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use reqwest::{Method, cookie::Jar};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run scenarios and write snapshots.
    Run {
        #[arg(long, env = "PARITY_BASE_URL")]
        base: String,
        /// Scenario files or directories (run in sorted order).
        #[arg(long, required = true, num_args = 1..)]
        scenarios: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
        /// Extra substitution variables, `key=value`.
        #[arg(long = "var")]
        vars: Vec<String>,
        /// Replace this literal (e.g. the app-data dir) with `<NAME>` in snapshots: `NAME=literal`.
        #[arg(long)]
        redact: Vec<String>,
        /// The mock's record directory: after each scenario, append the line
        /// ranges of the requests it made to `<dir>/marks.jsonl`.
        #[arg(long)]
        rec_dir: Option<PathBuf>,
    },
    /// Diff the outbound (LLM + third-party) requests of a run, per
    /// scenario, against the golden recordings.
    ReqDiff {
        /// Golden directory (`llm-requests.jsonl`, `ext-requests.jsonl`, `request-marks.jsonl`).
        #[arg(long)]
        golden: PathBuf,
        /// The run's record directory (`requests.jsonl`, `ext-requests.jsonl`, `marks.jsonl`).
        #[arg(long)]
        actual: PathBuf,
        /// `NAME=literal` replaced by `<NAME>` in the run's recordings.
        #[arg(long)]
        redact: Vec<String>,
        /// Scenario names (default: every scenario of the run).
        scenarios: Vec<String>,
    },
    /// Diff two snapshot directories.
    Diff {
        a: PathBuf,
        b: PathBuf,
        /// Golden directory whose LLM requests hold the preview images of the
        /// `export-preview-raster` deviation (see `preview`).
        #[arg(long, default_value = "goldens/contract")]
        golden: PathBuf,
    },
    /// Print the perceptual similarity of two PNGs (`export-preview-raster`).
    Similarity { a: PathBuf, b: PathBuf },
    /// Re-apply the current masks to existing snapshot files in place.
    Remask { files: Vec<PathBuf> },
}

#[derive(Deserialize)]
struct Scenario {
    name: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    method: String,
    path: String,
    #[serde(default)]
    json: Option<Value>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    expect_status: Option<u16>,
    #[serde(default)]
    capture: BTreeMap<String, String>,
    #[serde(default)]
    sse: bool,
    #[serde(default)]
    drop: Vec<String>,
    #[serde(default)]
    auth: Option<String>,
    /// Only record status (body not compared), e.g. for nondeterministic payloads.
    #[serde(default)]
    status_only: bool,
    #[serde(default)]
    multipart: Vec<Part>,
    #[serde(default)]
    poll: Option<Poll>,
    #[serde(default)]
    download: bool,
    /// Raw request body (send `Content-Type` via `headers`).
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct Part {
    name: String,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    content_type: Option<String>,
}

#[derive(Deserialize)]
struct Poll {
    pointer: String,
    until: Vec<String>,
    #[serde(default = "default_poll_timeout")]
    timeout_s: u64,
}

const fn default_poll_timeout() -> u64 {
    300
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Run { base, scenarios, out, vars, redact, rec_dir } => {
            run(&base, &scenarios, &out, &vars, &redact, rec_dir.as_deref()).await
        }
        Cmd::ReqDiff { golden, actual, redact, scenarios } => reqs::reqdiff(&golden, &actual, &redact, &scenarios),
        Cmd::Diff { a, b, golden } => diff(&a, &b, &golden),
        Cmd::Similarity { a, b } => {
            let (a, b) = (std::fs::read(a)?, std::fs::read(b)?);
            match preview::similarity(&a, &b) {
                Some(s) => println!("{s:.4} (threshold {}, {})", preview::THRESHOLD, if preview::accepts(&a, &b) { "accepted" } else { "rejected" }),
                None => println!("not comparable (undecodable or different sizes)"),
            }
            Ok(())
        }
        Cmd::Remask { files } => {
            for f in files {
                let mut steps: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&f)?)?;
                for step in &mut steps {
                    if let Some(body) = step.get_mut("body") {
                        *body = mask::mask(body);
                    }
                }
                std::fs::write(&f, serde_json::to_string_pretty(&steps)? + "\n")?;
            }
            Ok(())
        }
    }
}

fn scenario_files(inputs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for p in inputs {
        if p.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(p)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| e == "json"))
                .collect();
            entries.sort();
            files.extend(entries);
        } else {
            files.push(p.clone());
        }
    }
    Ok(files)
}

fn substitute(s: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = s.to_owned();
    for (k, v) in vars {
        out = out.replace(&format!("${{{k}}}"), v);
    }
    out
}

fn substitute_value(v: &Value, vars: &BTreeMap<String, String>) -> Value {
    match v {
        Value::String(s) => {
            if let Some(path) = s.strip_prefix("${b64:").and_then(|r| r.strip_suffix('}')) {
                use base64::Engine;
                let path = substitute(path, vars);
                return std::fs::read(&path).map_or_else(
                    |e| Value::String(format!("unreadable {path}: {e}")),
                    |b| Value::String(base64::engine::general_purpose::STANDARD.encode(b)),
                );
            }
            // A string that is exactly `${name}` whose value is a JSON object/array is
            // inserted as that JSON (e.g. a captured layout sent back in a PATCH).
            if let Some(name) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}'))
                && let Some(raw) = vars.get(name)
                && let Ok(parsed @ (Value::Object(_) | Value::Array(_))) = serde_json::from_str::<Value>(raw)
            {
                return parsed;
            }
            Value::String(substitute(s, vars))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| substitute_value(x, vars)).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), substitute_value(x, vars))).collect()),
        other => other.clone(),
    }
}

fn parse_sse(text: &str) -> Value {
    let events: Vec<Value> = text
        .split("\n\n")
        .filter_map(|block| {
            let data: Vec<&str> = block.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect();
            if data.is_empty() {
                return None;
            }
            let joined = data.join("\n");
            Some(serde_json::from_str(&joined).unwrap_or(Value::String(joined)))
        })
        .collect();
    Value::Array(events)
}

async fn run(
    base: &str,
    inputs: &[PathBuf],
    out: &Path,
    extra: &[String],
    redact: &[String],
    rec_dir: Option<&Path>,
) -> Result<()> {
    let redact: Vec<(String, String)> = redact
        .iter()
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (format!("<{k}>"), v.to_owned())))
        .collect();
    std::fs::create_dir_all(out)?;
    let jar = Arc::new(Jar::default());
    let authed = reqwest::Client::builder().cookie_provider(jar).build()?;
    let anon = reqwest::Client::new();
    let mut vars: BTreeMap<String, String> = extra
        .iter()
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect();
    let mut failures = 0usize;

    let mut rec_start = rec_dir.map(reqs::counts);
    for file in scenario_files(inputs)? {
        let sc: Scenario = serde_json::from_str(&std::fs::read_to_string(&file)?)
            .with_context(|| format!("parsing {}", file.display()))?;
        let mut snap = Vec::new();
        for (i, step) in sc.steps.iter().enumerate() {
            let path = substitute(&step.path, &vars);
            if let Some(start) = path.find("${") {
                failures += 1;
                let missing = &path[start..path[start..].find('}').map_or(path.len(), |e| start + e + 1)];
                eprintln!("FAIL {} step {i} {} {}: unresolved {missing}", sc.name, step.method, step.path);
                snap.push(json!({ "step": i, "method": step.method, "path": mask::mask_str(&step.path),
                    "status": 0, "body": format!("unresolved {missing}") }));
                continue;
            }
            let client = if step.auth.as_deref() == Some("none") { &anon } else { &authed };
            let url = format!("{}{path}", base.trim_end_matches('/'));
            let deadline = step.poll.as_ref().map(|p| std::time::Instant::now() + std::time::Duration::from_secs(p.timeout_s));
            let mut resp_headers: BTreeMap<String, String>;
            let (status, mut body) = loop {
                let resp = send(client, step, &url, &vars).await.with_context(|| format!("{} step {i}: {path}", sc.name))?;
                let status = resp.status().as_u16();
                let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
                resp_headers = resp.headers().iter()
                    .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
                    .collect();
                let bytes = resp.bytes().await?;
                let body = if step.download && status < 400 {
                    // Downloaded PNGs are kept for the perceptual check of
                    // `export-preview-raster` (`diff` reads `<out>/files/`).
                    if bytes.starts_with(b"\x89PNG") {
                        let dir = out.join("files");
                        std::fs::create_dir_all(&dir)?;
                        std::fs::write(dir.join(format!("{}.png", preview::sha256_hex(&bytes))), &bytes)?;
                    }
                    file_summary(&ctype, &bytes)
                } else {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    if step.sse { parse_sse(&text) } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) }
                };
                let Some(poll) = &step.poll else { break (status, body) };
                let cur = body.pointer(&poll.pointer).and_then(Value::as_str).unwrap_or_default();
                if poll.until.iter().any(|u| u == cur) || status >= 400 {
                    break (status, body);
                }
                if deadline.is_some_and(|d| std::time::Instant::now() > d) {
                    bail!("{} step {i}: poll timed out (last {} = {cur:?})", sc.name, poll.pointer);
                }
                tokio::time::sleep(std::time::Duration::from_millis(750)).await;
            };
            capture(&step.capture, &body, &resp_headers, &mut vars);
            for ptr in &step.drop {
                mask::drop_pointer(&mut body, ptr);
            }
            if step.status_only {
                body = Value::Null;
            }
            let ok = step.expect_status.is_none_or(|e| e == status);
            if !ok {
                failures += 1;
                eprintln!("FAIL {} step {i} {} {path}: status {status}", sc.name, step.method);
            }
            snap.push(json!({
                "step": i, "method": step.method, "path": mask::mask_str(&step.path),
                "status": status, "body": mask::mask(&body),
            }));
        }
        let out_file = out.join(format!("{}.json", sc.name));
        let mut text = serde_json::to_string_pretty(&snap)? + "\n";
        for (token, literal) in &redact {
            text = text.replace(literal.as_str(), token);
        }
        std::fs::write(&out_file, text)?;
        println!("{:<40} {} steps -> {}", sc.name, sc.steps.len(), out_file.display());
        if let (Some(dir), Some(start)) = (rec_dir, rec_start) {
            // Let requests made by background work of the last step land.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let end = reqs::counts(dir);
            reqs::write_mark(dir, &sc.name, start, end)?;
            rec_start = Some(end);
        }
    }
    if failures > 0 {
        bail!("{failures} step(s) had unexpected status");
    }
    Ok(())
}

/// Apply a step's `capture` specs to the response, storing results in `vars`.
fn capture(
    specs: &BTreeMap<String, String>,
    body: &Value,
    headers: &BTreeMap<String, String>,
    vars: &mut BTreeMap<String, String>,
) {
    for (name, spec) in specs {
        let (ptr, modifier) = spec.split_once('|').unwrap_or((spec.as_str(), ""));
        if let Some(h) = ptr.strip_prefix("header:") {
            if let Some(v) = headers.get(&h.to_ascii_lowercase()) {
                vars.insert(name.clone(), v.clone());
            }
            continue;
        }
        if let Some(v) = body.pointer(ptr) {
            let mut s = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            if modifier == "basename" {
                s = s.rsplit('/').next().map(str::to_owned).unwrap_or_default();
            } else if let Some(key) = modifier.strip_prefix("query:") {
                s = s.split_once('?').map_or("", |(_, q)| q).split('&')
                    .filter_map(|kv| kv.split_once('='))
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_owned())
                    .unwrap_or_default();
            } else if let Some(after) = modifier.strip_prefix("after:") {
                let after = substitute(after, vars);
                s = s.split_once(after.as_str()).map_or(s.clone(), |(_, t)| t.to_owned());
            }
            vars.insert(name.clone(), s);
        }
    }
}

async fn send(
    client: &reqwest::Client,
    step: &Step,
    url: &str,
    vars: &BTreeMap<String, String>,
) -> Result<reqwest::Response> {
    let mut req = client.request(Method::from_bytes(step.method.as_bytes())?, url);
    for (k, v) in &step.headers {
        req = req.header(k, substitute(v, vars));
    }
    if let Some(j) = &step.json {
        req = req.json(&substitute_value(j, vars));
    }
    if let Some(t) = &step.text {
        req = req.body(substitute(t, vars));
    }
    if !step.multipart.is_empty() {
        let mut form = reqwest::multipart::Form::new();
        for part in &step.multipart {
            let p = if let Some(f) = &part.file {
                let path = PathBuf::from(substitute(f, vars));
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mime = part.content_type.clone()
                    .unwrap_or_else(|| mime_guess::from_path(&path).first_or_octet_stream().to_string());
                let data = std::fs::read(&path).with_context(|| format!("fixture {}", path.display()))?;
                reqwest::multipart::Part::bytes(data).file_name(name).mime_str(&mime)?
            } else {
                reqwest::multipart::Part::text(substitute(part.text.as_deref().unwrap_or_default(), vars))
            };
            form = form.part(part.name.clone(), p);
        }
        req = req.multipart(form);
    }
    Ok(req.send().await?)
}

/// Stable description of a downloaded file.
fn file_summary(ctype: &str, bytes: &[u8]) -> Value {
    use sha2::Digest;
    if bytes.starts_with(b"PK")
        && let Ok(mut v) = pptx_inspect::inspect(std::io::Cursor::new(bytes))
    {
        if let Some(o) = v.as_object_mut() {
            o.remove("parts");
        }
        return json!({ "kind": "pptx", "pptx": v });
    }
    if bytes.starts_with(b"%PDF") {
        return json!({ "kind": "pdf", "pdf": pdf_summary(bytes) });
    }
    json!({ "kind": ctype.split(';').next().unwrap_or_default(), "bytes": bytes.len(),
            "sha256": format!("{:x}", sha2::Sha256::digest(bytes)) })
}

/// Page count and page boxes of a PDF (structure only; text depends on the producer's
/// font subsetting and is compared visually elsewhere).
fn pdf_summary(bytes: &[u8]) -> Value {
    let text = String::from_utf8_lossy(bytes);
    let page_re = regex::Regex::new(r"/Type\s*/Page[^s]").expect("static regex");
    let box_re = regex::Regex::new(r"/MediaBox\s*\[\s*([\d.\s-]+)\]").expect("static regex");
    let boxes: std::collections::BTreeSet<String> = box_re
        .captures_iter(&text)
        .map(|c| c[1].split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    json!({ "pages": page_re.find_iter(&text).count(), "media_boxes": boxes })
}

/// Apply [`mask::normalize_mcp_text`] to both snapshots; re-render them only
/// when it changed either, so other snapshots are compared byte for byte.
fn normalized_pair(left: String, right: String) -> (String, String) {
    let (Ok(mut l), Ok(mut r)) = (serde_json::from_str::<Value>(&left), serde_json::from_str::<Value>(&right)) else {
        return (left, right);
    };
    let changed_l = mask::normalize_mcp_text(&mut l);
    let changed_r = mask::normalize_mcp_text(&mut r);
    let changed_l = pptx_deviations::accept(&mut l, &r) || changed_l;
    if !(changed_l || changed_r) {
        return (left, right);
    }
    let render = |v: &Value| serde_json::to_string_pretty(v).map(|t| t + "\n");
    match (render(&l), render(&r)) {
        (Ok(a), Ok(b)) => (a, b),
        _ => (left, right),
    }
}

fn diff(a: &Path, b: &Path, golden: &Path) -> Result<()> {
    let mut names: Vec<_> = std::fs::read_dir(a)?.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
    names.sort();
    let mut differing = 0;
    let mut preview_images = None;
    for name in names {
        let mut left = std::fs::read_to_string(a.join(&name))?;
        let Ok(right) = std::fs::read_to_string(b.join(&name)) else {
            println!("MISSING in {}: {}", b.display(), name.to_string_lossy());
            differing += 1;
            continue;
        };
        let stem = name.to_string_lossy().trim_end_matches(".json").to_owned();
        if preview::covers(&stem) && left != right {
            let images = preview_images.get_or_insert_with(|| reqs::golden_preview_images(golden));
            if let (Ok(mut l), Ok(r)) = (serde_json::from_str::<Value>(&left), serde_json::from_str::<Value>(&right))
                && preview::accept_snapshot(&mut l, &r, images, &b.join("files"))
            {
                left = serde_json::to_string_pretty(&l)? + "\n";
                // Re-render the actual side the same way, so only values differ.
                let right_v: Value = serde_json::from_str(&right)?;
                let right = serde_json::to_string_pretty(&right_v)? + "\n";
                let (left, right) = normalized_pair(left, right);
                report(&name, &left, &right, &mut differing);
                continue;
            }
        }
        let (left, right) = normalized_pair(left, right);
        report(&name, &left, &right, &mut differing);
    }
    if differing > 0 {
        bail!("{differing} snapshot(s) differ");
    }
    println!("snapshots identical");
    Ok(())
}

fn report(name: &std::ffi::OsStr, left: &str, right: &str, differing: &mut usize) {
    if left != right {
        *differing += 1;
        println!("DIFF {}", name.to_string_lossy());
        let d = similar::TextDiff::from_lines(left, right);
        print!("{}", d.unified_diff().context_radius(3));
    }
}
