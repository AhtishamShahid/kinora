//! Deterministic LLM mock for parity testing.
//!
//! Speaks the `OpenAI` Chat Completions and Responses wire formats (streaming and
//! non-streaming), which is what Presenton uses for the `custom`/`openai`
//! providers. Point both the old and the new stack at it and they receive the
//! exact same replies.
//!
//! Replies are chosen by a script of rules (first match wins). When no rule
//! matches and the request carries a JSON schema, a minimal schema-valid
//! instance is synthesised, so structured-output pipelines always complete.
//!
//! Every request is appended to `<record-dir>/requests.jsonl`, so the request
//! bodies the old stack sends can be diffed against the new one. With
//! `--upstream`, requests are forwarded to a real provider and recorded
//! instead (recording-proxy mode).

mod schema;
mod script;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use clap::Parser;
use serde_json::{Value, json};
use tokio::{fs::OpenOptions, io::AsyncWriteExt, sync::Mutex};

use crate::script::{Reply, Script};

#[derive(Parser, Debug)]
struct Args {
    /// Address to listen on.
    #[arg(long, env = "MOCK_LLM_ADDR", default_value = "127.0.0.1:11999")]
    addr: SocketAddr,
    /// Reply script (JSON). Optional.
    #[arg(long, env = "MOCK_LLM_SCRIPT")]
    script: Option<PathBuf>,
    /// Directory for `requests.jsonl`.
    #[arg(long, env = "MOCK_LLM_RECORD_DIR", default_value = "mock-llm-records")]
    record_dir: PathBuf,
    /// Forward to this OpenAI-compatible base URL instead of mocking (recording proxy).
    #[arg(long, env = "MOCK_LLM_UPSTREAM")]
    upstream: Option<String>,
    /// Characters per streamed delta.
    #[arg(long, default_value_t = 24)]
    chunk: usize,
}

struct AppState {
    script: Script,
    record: Mutex<tokio::fs::File>,
    seq: AtomicU64,
    upstream: Option<String>,
    http: reqwest::Client,
    chunk: usize,
}

type Shared = Arc<AppState>;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();
    let args = Args::parse();
    tokio::fs::create_dir_all(&args.record_dir).await?;
    let record = OpenOptions::new()
        .create(true)
        .append(true)
        .open(args.record_dir.join("requests.jsonl"))
        .await?;
    let script = match &args.script {
        Some(p) => Script::load(p)?,
        None => Script::default(),
    };
    let state = Arc::new(AppState {
        script,
        record: Mutex::new(record),
        seq: AtomicU64::new(0),
        upstream: args.upstream,
        http: reqwest::Client::new(),
        chunk: args.chunk.max(1),
    });

    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/models", get(models))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/chat/completions", post(chat_completions))
        .route("/v1/responses", post(responses))
        .route("/responses", post(responses))
        .route("/health", get(|| async { "ok" }))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(args.addr).await?;
    tracing::info!("mock LLM listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}

async fn models() -> Json<Value> {
    Json(json!({
        "object": "list",
        "data": [{ "id": "mock-model", "object": "model", "owned_by": "parity" }]
    }))
}

async fn record(state: &AppState, api: &str, body: &Value) -> u64 {
    let seq = state.seq.fetch_add(1, Ordering::SeqCst);
    let line = json!({ "seq": seq, "api": api, "body": body }).to_string();
    let mut f = state.record.lock().await;
    if let Err(e) = f.write_all(format!("{line}\n").as_bytes()).await {
        tracing::warn!("recording failed: {e}");
    }
    seq
}

async fn proxy(state: &AppState, path: &str, headers: &HeaderMap, body: Bytes) -> Response {
    let Some(base) = &state.upstream else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut req = state.http.post(format!("{}{path}", base.trim_end_matches('/'))).body(body);
    for name in [header::AUTHORIZATION, header::CONTENT_TYPE] {
        if let Some(v) = headers.get(&name) {
            req = req.header(name, v.clone());
        }
    }
    match req.send().await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = resp.headers().get(header::CONTENT_TYPE).cloned();
            let mut out = Response::new(Body::from_stream(resp.bytes_stream()));
            *out.status_mut() = status;
            if let Some(ct) = ct {
                out.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            out
        }
        Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
    }
}

/// The JSON schema a request asks for, if any (Chat Completions or Responses shape).
fn requested_schema(body: &Value) -> Option<&Value> {
    body.pointer("/response_format/json_schema/schema")
        .or_else(|| body.pointer("/text/format/schema"))
}

/// Text of the last user message (Chat Completions `messages` or Responses `input`).
fn last_user_text(body: &Value) -> String {
    let msgs = body
        .get("messages")
        .or_else(|| body.get("input"))
        .and_then(Value::as_array);
    let Some(msgs) = msgs else {
        return body.get("input").and_then(Value::as_str).unwrap_or_default().to_owned();
    };
    msgs.iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(content_text)
        .unwrap_or_default()
}

fn content_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn choose_reply(state: &AppState, body: &Value) -> Reply {
    let text = last_user_text(body);
    let system = body
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|m| m.iter().find(|m| m.get("role").and_then(Value::as_str) == Some("system")))
        .map(content_text)
        .or_else(|| body.get("instructions").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default();
    let schema = requested_schema(body);
    if let Some(reply) = state.script.select(&text, &system, schema) {
        return reply;
    }
    match schema {
        Some(s) => Reply::Text(schema::synthesize(s, s).to_string()),
        None => Reply::Text(format!("mock reply to: {}", text.chars().take(80).collect::<String>())),
    }
}

fn chunks(s: &str, n: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    chars.chunks(n).map(|c| c.iter().collect()).collect()
}

fn sse(events: &[String]) -> Response {
    let body = events.concat();
    (
        [(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-cache")],
        body,
    )
        .into_response()
}

const USAGE: fn() -> Value = || json!({ "prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30 });

async fn chat_completions(State(state): State<Shared>, headers: HeaderMap, raw: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let seq = record(&state, "chat.completions", &body).await;
    if state.upstream.is_some() {
        return proxy(&state, "/chat/completions", &headers, raw).await;
    }
    let id = format!("chatcmpl-mock-{seq}");
    let model = body.get("model").cloned().unwrap_or(json!("mock-model"));
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let reply = choose_reply(&state, &body);

    let (content, tool_calls) = match &reply {
        Reply::Text(t) => (Some(t.clone()), None),
        Reply::ToolCalls(calls) => (None, Some(script::chat_tool_calls(calls))),
    };
    let finish = if tool_calls.is_some() { "tool_calls" } else { "stop" };

    if !stream {
        return Json(json!({
            "id": id, "object": "chat.completion", "created": 0, "model": model,
            "choices": [{ "index": 0, "finish_reason": finish,
                "message": { "role": "assistant", "content": content, "tool_calls": tool_calls } }],
            "usage": USAGE(),
        }))
        .into_response();
    }

    let frame = |delta: Value, finish: Option<&str>| {
        let v = json!({ "id": id, "object": "chat.completion.chunk", "created": 0, "model": model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] });
        format!("data: {v}\n\n")
    };
    let mut events = vec![frame(json!({ "role": "assistant", "content": "" }), None)];
    if let Some(text) = &content {
        events.extend(chunks(text, state.chunk).into_iter().map(|c| frame(json!({ "content": c }), None)));
    }
    if let Some(calls) = &tool_calls {
        events.push(frame(json!({ "tool_calls": calls }), None));
    }
    events.push(frame(json!({}), Some(finish)));
    let usage = json!({ "id": id, "object": "chat.completion.chunk", "created": 0, "model": model, "choices": [], "usage": USAGE() });
    events.push(format!("data: {usage}\n\n"));
    events.push("data: [DONE]\n\n".to_owned());
    sse(&events)
}

async fn responses(State(state): State<Shared>, headers: HeaderMap, raw: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let seq = record(&state, "responses", &body).await;
    if state.upstream.is_some() {
        return proxy(&state, "/responses", &headers, raw).await;
    }
    let id = format!("resp_mock_{seq}");
    let model = body.get("model").cloned().unwrap_or(json!("mock-model"));
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let reply = choose_reply(&state, &body);

    let output: Vec<Value> = match &reply {
        Reply::Text(t) => vec![json!({ "type": "message", "id": format!("msg_{seq}"), "role": "assistant",
            "status": "completed", "content": [{ "type": "output_text", "text": t, "annotations": [] }] })],
        Reply::ToolCalls(calls) => calls
            .iter()
            .enumerate()
            .map(|(i, c)| json!({ "type": "function_call", "id": format!("fc_{seq}_{i}"),
                "call_id": format!("call_{seq}_{i}"), "name": c.name, "arguments": c.arguments.to_string(),
                "status": "completed" }))
            .collect(),
    };
    let usage = json!({ "input_tokens": 10, "output_tokens": 20, "total_tokens": 30 });
    let response = json!({ "id": id, "object": "response", "created_at": 0, "model": model,
        "status": "completed", "output": output, "usage": usage });

    if !stream {
        return Json(response).into_response();
    }
    let ev = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let mut events = vec![ev(
        "response.created",
        json!({ "type": "response.created", "response": { "id": id, "status": "in_progress", "output": [] } }),
    )];
    if let Reply::Text(t) = &reply {
        let item_id = format!("msg_{seq}");
        for c in chunks(t, state.chunk) {
            events.push(ev(
                "response.output_text.delta",
                json!({ "type": "response.output_text.delta", "item_id": item_id, "output_index": 0,
                        "content_index": 0, "delta": c }),
            ));
        }
        events.push(ev(
            "response.output_text.done",
            json!({ "type": "response.output_text.done", "item_id": item_id, "output_index": 0, "content_index": 0, "text": t }),
        ));
    }
    for (i, item) in output.iter().enumerate() {
        events.push(ev(
            "response.output_item.done",
            json!({ "type": "response.output_item.done", "output_index": i, "item": item }),
        ));
    }
    events.push(ev("response.completed", json!({ "type": "response.completed", "response": response })));
    sse(&events)
}
