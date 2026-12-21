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

mod mask;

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
        #[arg(long, required = true)]
        scenarios: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
        /// Extra substitution variables, `key=value`.
        #[arg(long = "var")]
        vars: Vec<String>,
    },
    /// Diff two snapshot directories.
    Diff { a: PathBuf, b: PathBuf },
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
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Run { base, scenarios, out, vars } => run(&base, &scenarios, &out, &vars).await,
        Cmd::Diff { a, b } => diff(&a, &b),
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
        Value::String(s) => Value::String(substitute(s, vars)),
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

async fn run(base: &str, inputs: &[PathBuf], out: &Path, extra: &[String]) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let jar = Arc::new(Jar::default());
    let authed = reqwest::Client::builder().cookie_provider(jar).build()?;
    let anon = reqwest::Client::new();
    let mut vars: BTreeMap<String, String> = extra
        .iter()
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect();
    let mut failures = 0usize;

    for file in scenario_files(inputs)? {
        let sc: Scenario = serde_json::from_str(&std::fs::read_to_string(&file)?)
            .with_context(|| format!("parsing {}", file.display()))?;
        let mut snap = Vec::new();
        for (i, step) in sc.steps.iter().enumerate() {
            let path = substitute(&step.path, &vars);
            let client = if step.auth.as_deref() == Some("none") { &anon } else { &authed };
            let method = Method::from_bytes(step.method.as_bytes())?;
            let mut req = client.request(method, format!("{}{path}", base.trim_end_matches('/')));
            for (k, v) in &step.headers {
                req = req.header(k, substitute(v, &vars));
            }
            if let Some(j) = &step.json {
                req = req.json(&substitute_value(j, &vars));
            }
            let resp = req.send().await.with_context(|| format!("{} step {i}: {path}", sc.name))?;
            let status = resp.status().as_u16();
            let text = resp.text().await?;
            let mut body = if step.sse {
                parse_sse(&text)
            } else {
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            };
            for (name, ptr) in &step.capture {
                if let Some(v) = body.pointer(ptr) {
                    let s = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                    vars.insert(name.clone(), s);
                }
            }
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
        std::fs::write(&out_file, serde_json::to_string_pretty(&snap)? + "\n")?;
        println!("{:<40} {} steps -> {}", sc.name, sc.steps.len(), out_file.display());
    }
    if failures > 0 {
        bail!("{failures} step(s) had unexpected status");
    }
    Ok(())
}

fn diff(a: &Path, b: &Path) -> Result<()> {
    let mut names: Vec<_> = std::fs::read_dir(a)?.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
    names.sort();
    let mut differing = 0;
    for name in names {
        let left = std::fs::read_to_string(a.join(&name))?;
        let Ok(right) = std::fs::read_to_string(b.join(&name)) else {
            println!("MISSING in {}: {}", b.display(), name.to_string_lossy());
            differing += 1;
            continue;
        };
        if left != right {
            differing += 1;
            println!("DIFF {}", name.to_string_lossy());
            let d = similar::TextDiff::from_lines(&left, &right);
            print!("{}", d.unified_diff().context_radius(3));
        }
    }
    if differing > 0 {
        bail!("{differing} snapshot(s) differ");
    }
    println!("snapshots identical");
    Ok(())
}
