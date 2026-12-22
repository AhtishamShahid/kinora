//! Replays the llmai fixtures recorded by `tools/llm/capture_fixtures.py`:
//! every case must send the same requests (method, URL, relevant headers,
//! JSON body including key order) and produce the same results, events,
//! model lists or errors as the Python implementation.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use futures::StreamExt;
use presenton_llm::generation::{Effort, GenerationDefaults, Profile, ReasoningConfig, TraceMode};
use presenton_llm::http::{MockResponse, MockTransport};
use presenton_llm::types::{Content, ContentPart, Redacted};
use presenton_llm::{
    AssistantMessage, Client, GenerateRequest, LlmTool, Message, ProviderConfig, ReasoningItem, Response,
    ResponseFormat, StreamEvent, Tool, ToolCall, ToolChoice, ToolChoiceMode,
};
use serde_json::{Map, Value, json};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn s(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

fn config(provider: &str, c: &Map<String, Value>) -> ProviderConfig {
    let g = |k: &str| s(c.get(k));
    let key = || g("api_key").unwrap_or_default();
    let api_type = || match g("api_type").as_deref() {
        Some("responses") => presenton_llm::ApiType::Responses,
        _ => presenton_llm::ApiType::Completions,
    };
    match provider {
        "openai" => ProviderConfig::OpenAi {
            api_key: key(),
            base_url: g("base_url"),
            api_type: api_type(),
            system_as_instructions: c.get("provide_system_message_as_instructions") == Some(&json!(true)),
        },
        "azure" => ProviderConfig::Azure {
            api_type: presenton_llm::ApiType::Responses,
            api_key: g("api_key"),
            azure_ad_token: None,
            endpoint: g("endpoint"),
            base_url: g("base_url"),
            api_version: g("api_version").unwrap_or_default(),
            deployment: g("deployment"),
        },
        "vertex" => ProviderConfig::Vertex {
            api_key: g("api_key"),
            base_url: g("base_url"),
            project: g("project"),
            location: g("location"),
            credentials: presenton_llm::VertexCredentials::Default,
        },
        "chatgpt" => ProviderConfig::ChatGpt {
            access_token: g("access_token").unwrap_or_default(),
            base_url: g("base_url"),
            account_id: g("account_id"),
            session_id: g("session_id"),
            parallel_tool_calls: None,
            supports_reasoning_summary: None,
        },
        "deepseek" => ProviderConfig::DeepSeek { api_key: key(), base_url: g("base_url") },
        "openrouter" => ProviderConfig::OpenRouter { api_key: key(), base_url: g("base_url") },
        "cerebras" => ProviderConfig::Cerebras { api_key: key(), base_url: g("base_url") },
        "fireworks" => ProviderConfig::Fireworks { api_key: key(), base_url: g("base_url") },
        "togetherai" => ProviderConfig::Together { api_key: key(), base_url: g("base_url") },
        "lmstudio" => ProviderConfig::LmStudio { api_key: g("api_key"), base_url: g("base_url") },
        "google" => ProviderConfig::Google { api_key: key(), base_url: g("base_url") },
        "anthropic" => ProviderConfig::Anthropic { api_key: key(), base_url: g("base_url") },
        "bedrock" => ProviderConfig::Bedrock {
            region: g("region").unwrap_or_default(),
            api_key: g("api_key"),
            aws_access_key_id: g("aws_access_key_id"),
            aws_secret_access_key: g("aws_secret_access_key"),
            aws_session_token: g("aws_session_token"),
            profile_name: None,
        },
        "litellm" => ProviderConfig::LiteLlm {
            api_key: g("api_key"),
            base_url: g("base_url"),
            api_type: api_type(),
            extra_kwargs: c.get("extra_kwargs").and_then(Value::as_object).cloned().unwrap_or_default(),
        },
        other => panic!("unknown provider {other}"),
    }
}

fn defaults(g: Option<&Value>) -> GenerationDefaults {
    let mut d = GenerationDefaults::default();
    let Some(Value::Object(g)) = g else { return d };
    if let Some(p) = g.get("profile").and_then(Value::as_str) {
        d.profile = Profile::parse(p).expect("profile");
    }
    if let Some(m) = g.get("max_output_tokens").and_then(Value::as_i64) {
        d.max_output_tokens = Some(m);
    }
    if let Some(Value::Object(r)) = g.get("reasoning") {
        let mut rc = ReasoningConfig::new();
        if let Some(e) = r.get("enabled") {
            rc = rc.enabled(e.as_bool());
        }
        if let Some(e) = r.get("effort") {
            rc = rc.effort(e.as_str().and_then(Effort::parse));
        }
        if let Some(b) = r.get("budget_tokens") {
            rc = rc.budget_tokens(b.as_i64());
        }
        if let Some(t) = r.get("trace").and_then(Value::as_str) {
            rc = rc.trace(match t {
                "summary" => TraceMode::Summary,
                "full" => TraceMode::Full,
                "none" => TraceMode::None,
                _ => TraceMode::Auto,
            });
        }
        d.reasoning = rc;
    }
    d
}

fn part(p: &Value) -> ContentPart {
    if let Some(t) = p.as_str() {
        return ContentPart::text(t);
    }
    if p.get("type").and_then(Value::as_str) == Some("text") {
        return ContentPart::text(p["text"].as_str().unwrap_or_default());
    }
    if let Some(d) = p.get("data_b64").and_then(Value::as_str) {
        let data = base64::engine::general_purpose::STANDARD.decode(d).expect("b64");
        return ContentPart::Image { url: None, data: Some(data), mime_type: s(p.get("mime_type")) };
    }
    ContentPart::image_url(p["url"].as_str().unwrap_or_default(), s(p.get("mime_type")))
}

fn parts(v: Option<&Value>) -> Option<Vec<ContentPart>> {
    match v {
        Some(Value::Array(a)) => Some(a.iter().map(part).collect()),
        Some(Value::String(t)) => Some(vec![ContentPart::text(t.clone())]),
        _ => None,
    }
}

fn message(m: &Value) -> Message {
    match m["role"].as_str().unwrap_or_default() {
        "system" => Message::system(m["content"].as_str().unwrap_or_default()),
        "user" => match &m["content"] {
            Value::String(t) => Message::User { content: Content::Text(t.clone()) },
            other => Message::User { content: Content::Parts(parts(Some(other)).unwrap_or_default()) },
        },
        "tool" => Message::Tool { id: m["id"].as_str().unwrap_or_default().to_owned(), content: parts(m.get("content")) },
        _ => Message::Assistant(AssistantMessage {
            id: s(m.get("id")),
            content: parts(m.get("content")),
            thinking: m.get("thinking").and_then(Value::as_array).filter(|a| !a.is_empty()).map(|items| {
                items
                    .iter()
                    .map(|t| ReasoningItem {
                        id: s(t.get("id")),
                        summary: t
                            .get("summary")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
                            .unwrap_or_default(),
                        encrypted_content: s(t.get("encrypted_content")),
                        signature: s(t.get("signature")),
                        redacted_content: s(t.get("redacted_content")).map(Redacted::Text),
                        provider: s(t.get("provider")),
                        raw: t.get("raw").filter(|r| !r.is_null()).cloned(),
                    })
                    .collect()
            }),
            tool_calls: m
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|t| ToolCall {
                    id: t["id"].as_str().unwrap_or_default().to_owned(),
                    name: t["name"].as_str().unwrap_or_default().to_owned(),
                    arguments: s(t.get("arguments")),
                    thought_signature: t
                        .get("thought_signature_b64")
                        .and_then(Value::as_str)
                        .map(|b| base64::engine::general_purpose::STANDARD.decode(b).expect("b64")),
                })
                .collect(),
        }),
    }
}

fn request(r: &Value) -> GenerateRequest {
    let mut req = GenerateRequest::new(
        r["model"].as_str().unwrap_or_default(),
        r["messages"].as_array().into_iter().flatten().map(message).collect(),
    );
    if let Some(Value::Array(tools)) = r.get("tools") {
        req.tools = Some(
            tools
                .iter()
                .map(|t| {
                    if t.get("type").and_then(Value::as_str) == Some("web_search") {
                        LlmTool::WebSearch
                    } else {
                        LlmTool::Function(Tool {
                            name: t["name"].as_str().unwrap_or_default().to_owned(),
                            description: t["description"].as_str().unwrap_or_default().to_owned(),
                            strict: t.get("strict") == Some(&json!(true)),
                            schema: t.get("schema").filter(|v| !v.is_null()).cloned(),
                        })
                    }
                })
                .collect(),
        );
    }
    if let Some(Value::Object(c)) = r.get("tool_choice") {
        req.tool_choice = Some(ToolChoice {
            mode: c.get("mode").and_then(Value::as_str).map(|m| {
                if m == "required" { ToolChoiceMode::Required } else { ToolChoiceMode::Auto }
            }),
            tools: c
                .get("tools")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()),
        });
    }
    if let Some(Value::Object(f)) = r.get("response_format") {
        req.response_format = Some(match f["type"].as_str().unwrap_or_default() {
            "json_schema" => ResponseFormat::JsonSchema {
                name: s(f.get("name")),
                strict: f.get("strict") == Some(&json!(true)),
                schema: f["json_schema"].clone(),
            },
            "json_object" => ResponseFormat::JsonObject,
            _ => ResponseFormat::Text,
        });
    }
    req.max_tokens = r.get("max_tokens").and_then(Value::as_i64);
    req.temperature = r.get("temperature").and_then(Value::as_f64);
    req.extra_body = r.get("extra_body").and_then(Value::as_object).cloned();
    req
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

fn es_header(name: &str, value: &str) -> Vec<u8> {
    let mut out = vec![u8::try_from(name.len()).expect("len")];
    out.extend_from_slice(name.as_bytes());
    out.push(7);
    out.extend_from_slice(&u16::try_from(value.len()).expect("len").to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    out
}

fn py_dumps(v: &Value) -> String {
    presenton_llm::pyjson::dumps(v)
}

fn response_bytes(spec: &Value) -> MockResponse {
    let status = u16::try_from(spec.get("status").and_then(Value::as_u64).unwrap_or(200)).expect("status");
    let mut headers: Vec<(String, String)> = spec
        .get("headers")
        .and_then(Value::as_object)
        .map(|h| h.iter().map(|(k, v)| (k.to_lowercase(), v.as_str().unwrap_or_default().to_owned())).collect())
        .unwrap_or_default();
    let mut ct = |v: &str| {
        if !headers.iter().any(|(k, _)| k == "content-type") {
            headers.push(("content-type".into(), v.into()));
        }
    };
    let body = if let Some(j) = spec.get("json") {
        ct("application/json");
        py_dumps(j).into_bytes()
    } else if let Some(Value::Array(evs)) = spec.get("sse") {
        ct("text/event-stream");
        let mut out = String::new();
        for ev in evs {
            if let Some(raw) = ev.as_str() {
                out.push_str(raw);
                out.push_str("\n\n");
                continue;
            }
            let mut lines = Vec::new();
            if let Some(e) = ev.get("event").and_then(Value::as_str).filter(|e| !e.is_empty()) {
                lines.push(format!("event: {e}"));
            }
            let data = &ev["data"];
            lines.push(format!("data: {}", data.as_str().map_or_else(|| py_dumps(data), str::to_owned)));
            let _ = write!(out, "{}\n\n", lines.join("\n"));
        }
        out.into_bytes()
    } else if let Some(Value::Array(evs)) = spec.get("eventstream") {
        ct("application/vnd.amazon.eventstream");
        let mut out = Vec::new();
        for ev in evs {
            let et = ev["event_type"].as_str().unwrap_or_default();
            let mt = ev.get("message_type").and_then(Value::as_str).unwrap_or("event");
            let headers = if mt == "exception" {
                [es_header(":exception-type", et), es_header(":content-type", "application/json"), es_header(":message-type", "exception")]
                    .concat()
            } else {
                [es_header(":event-type", et), es_header(":content-type", "application/json"), es_header(":message-type", mt)]
                    .concat()
            };
            let payload = py_dumps(&ev["payload"]).into_bytes();
            let total = u32::try_from(12 + headers.len() + payload.len() + 4).expect("len");
            let mut msg = Vec::new();
            msg.extend_from_slice(&total.to_be_bytes());
            msg.extend_from_slice(&u32::try_from(headers.len()).expect("len").to_be_bytes());
            let pc = crc32(&msg);
            msg.extend_from_slice(&pc.to_be_bytes());
            msg.extend_from_slice(&headers);
            msg.extend_from_slice(&payload);
            let mc = crc32(&msg);
            msg.extend_from_slice(&mc.to_be_bytes());
            out.extend_from_slice(&msg);
        }
        out
    } else {
        spec.get("text").and_then(Value::as_str).unwrap_or_default().as_bytes().to_vec()
    };
    MockResponse { status, headers, body }
}

fn mask(text: &str) -> String {
    // call_<uuid hex> and tool_<uuid hex> ids are random.
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        let prefix = ["call_", "tool_"].into_iter().find(|p| rest.starts_with(p));
        if let Some(p) = prefix {
            let hex = &rest[p.len()..];
            if hex.len() >= 32 && hex.as_bytes()[..32].iter().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
                out.push_str(p);
                out.push_str("<uuid>");
                i += p.len() + 32;
                continue;
            }
        }
        let ch = rest.chars().next().expect("char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn dump_thinking(t: Option<&Vec<ReasoningItem>>) -> Value {
    match t {
        Some(items) if !items.is_empty() => Value::Array(
            items
                .iter()
                .map(|i| {
                    json!({"id": i.id, "summary": i.summary, "encrypted_content": i.encrypted_content,
                        "signature": i.signature,
                        "redacted_content": match &i.redacted_content {
                            None => Value::Null,
                            Some(Redacted::Text(t)) => json!(t),
                            Some(Redacted::Bytes(b)) => json!({"$bytes": base64::engine::general_purpose::STANDARD.encode(b)}),
                        },
                        "provider": i.provider})
                })
                .collect(),
        ),
        _ => Value::Null,
    }
}

fn dump_tool(t: &ToolCall) -> Value {
    json!({"id": t.id, "name": t.name, "arguments": t.arguments,
        "thought_signature": t.thought_signature.as_ref().map(|b| json!({"$bytes": base64::engine::general_purpose::STANDARD.encode(b)}))})
}

fn dump_content(c: Option<&presenton_llm::Output>) -> Value {
    c.map_or(Value::Null, presenton_llm::Output::to_value)
}

fn dump_result(r: &Response, ty: &str) -> Value {
    let last = r.assistant().map_or(Value::Null, |a| {
        json!({"id": a.id, "content": a.content.as_ref().map_or(Value::Null, |p| serde_json::to_value(p).expect("dump")),
            "thinking": dump_thinking(a.thinking.as_ref()), "tool_calls": a.tool_calls.iter().map(dump_tool).collect::<Vec<_>>()})
    });
    json!({
        "type": ty,
        "content": dump_content(r.content.as_ref()),
        "thinking": dump_thinking(r.thinking.as_ref()),
        "tool_calls": r.tool_calls.iter().map(dump_tool).collect::<Vec<_>>(),
        "usage": r.usage.as_ref().map(|u| serde_json::to_value(u).expect("dump")),
        "finish_reason": r.finish_reason,
        "reasoning_state": r.reasoning_state.as_ref().map(|s| {
            // Google thought signatures are bytes in Python (base64 strings here).
            let mut v = serde_json::to_value(s).expect("dump");
            if let Some(Value::Array(sigs)) = v.get_mut("signatures") {
                for sig in sigs.iter_mut() {
                    *sig = json!({"$bytes": sig.clone()});
                }
            }
            v
        }),
        "messages_len": r.messages.len(),
        "last_message": last,
    })
}

fn dump_event(e: &StreamEvent) -> Value {
    match e {
        StreamEvent::Span { chunk_type, event, tool } => {
            json!({"type": "event", "chunk_type": chunk_type, "event": event, "tool": tool})
        }
        StreamEvent::Content { chunk } => json!({"type": "content", "chunk": chunk}),
        StreamEvent::Thinking { chunk, thinking_tokens } => {
            json!({"type": "thinking", "chunk": chunk, "thinking_tokens": thinking_tokens})
        }
        StreamEvent::Tool { id, tool, chunk } => json!({"id": id, "type": "tool", "tool": tool, "chunk": chunk}),
        StreamEvent::ToolComplete { id, tool, arguments } => {
            json!({"id": id, "type": "tool_complete", "tool": tool, "arguments": arguments})
        }
        StreamEvent::Completion(r) => dump_result(r, "completion"),
    }
}

/// Compare JSON values ignoring object key order (results come from
/// Python dicts whose order is not part of the contract).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

const KEEP_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "api-key",
    "x-goog-api-key",
    "anthropic-version",
    "anthropic-beta",
    "content-type",
    "accept",
    "openai-beta",
    "originator",
    "chatgpt-account-id",
    "x-opencode-session",
    "x-amz-date",
    "x-amz-security-token",
    "x-amz-content-sha256",
    "x-goog-user-project",
];

#[allow(clippy::too_many_lines)]
async fn run_case(path: &std::path::Path) -> Result<(), String> {
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let provider = fixture["provider"].as_str().unwrap_or_default();
    let expected = &fixture["expected"];
    let transport = Arc::new(MockTransport::new(
        fixture["responses"].as_array().into_iter().flatten().map(response_bytes).collect(),
    ));
    let cfg = config(provider, fixture["config"].as_object().unwrap_or(&Map::new()));
    let mut got = Map::new();
    match Client::new(cfg, defaults(fixture.get("generation")), transport.clone()) {
        Err(e) => {
            got.insert("error".into(), json!({"class": e.kind.class_name(), "status_code": e.status_code, "message": e.message}));
        }
        Ok(client) => {
            if fixture.get("op").and_then(Value::as_str) == Some("list_models") {
                match client.list_available_models().await {
                    Ok(m) => {
                        got.insert("models".into(), json!(m));
                    }
                    Err(e) => {
                        got.insert("error".into(), json!({"class": e.kind.class_name(), "status_code": e.status_code, "message": e.message}));
                    }
                }
            } else {
                let req = request(&fixture["request"]);
                if fixture["request"].get("stream") == Some(&json!(true)) {
                    let mut stream = client.stream(req);
                    let mut events = Vec::new();
                    while let Some(ev) = stream.next().await {
                        match ev {
                            Ok(ev) => events.push(dump_event(&ev)),
                            Err(e) => {
                                got.insert("error".into(), json!({"class": e.kind.class_name(), "status_code": e.status_code, "message": e.message}));
                                break;
                            }
                        }
                    }
                    if !got.contains_key("error") {
                        got.insert("events".into(), Value::Array(events));
                    }
                } else {
                    match client.generate(&req).await {
                        Ok(r) => {
                            got.insert("result".into(), dump_result(&r, "content"));
                        }
                        Err(e) => {
                            got.insert("error".into(), json!({"class": e.kind.class_name(), "status_code": e.status_code, "message": e.message}));
                        }
                    }
                }
            }
        }
    }
    let mut problems = Vec::new();
    // Requests.
    let sent = transport.sent();
    let want = expected["requests"].as_array().cloned().unwrap_or_default();
    if sent.len() != want.len() {
        problems.push(format!("sent {} requests, expected {}", sent.len(), want.len()));
    }
    for (i, (s, w)) in sent.iter().zip(&want).enumerate() {
        if s.method != w["method"].as_str().unwrap_or_default() {
            problems.push(format!("req {i}: method {} != {}", s.method, w["method"]));
        }
        if s.url != w["url"].as_str().unwrap_or_default() {
            problems.push(format!("req {i}: url\n  got  {}\n  want {}", s.url, w["url"].as_str().unwrap_or_default()));
        }
        if provider != "bedrock" {
            let mut got_h = Map::new();
            for (k, v) in &s.headers {
                let k = k.to_lowercase();
                if KEEP_HEADERS.contains(&k.as_str()) {
                    got_h.insert(k, json!(v));
                }
            }
            if !same(&Value::Object(got_h.clone()), &w["headers"]) {
                problems.push(format!("req {i}: headers\n  got  {}\n  want {}", Value::Object(got_h), w["headers"]));
            }
        }
        let body: Value = match &s.body {
            None => Value::Null,
            Some(b) => serde_json::from_slice(b).unwrap_or_else(|_| json!(String::from_utf8_lossy(b))),
        };
        let gb = serde_json::to_string(&body).unwrap_or_default();
        let wb = serde_json::to_string(&w["body"]).unwrap_or_default();
        if mask(&gb) != mask(&wb) {
            problems.push(format!("req {i}: body\n  got  {gb}\n  want {wb}"));
        }
    }
    // Outcome.
    for key in ["result", "events", "models", "error"] {
        let w = expected.get(key);
        let g = got.get(key);
        let (w, g) = match (w, g) {
            (None, None) => continue,
            (Some(w), Some(g)) => (w.clone(), g.clone()),
            (w, g) => {
                problems.push(format!("{key}: got {} want {}", g.map_or("none".into(), Value::to_string), w.map_or("none".into(), Value::to_string)));
                continue;
            }
        };
        let w = if key == "error" {
            json!({"class": w["class"], "status_code": w.get("status_code").cloned().unwrap_or(Value::Null), "message": w["message"]})
        } else {
            w
        };
        let gm: Value = serde_json::from_str(&mask(&g.to_string())).unwrap_or(Value::Null);
        let wm: Value = serde_json::from_str(&mask(&w.to_string())).unwrap_or(Value::Null);
        if !same(&gm, &wm) {
            problems.push(format!("{key}:\n  got  {gm}\n  want {wm}"));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("\n")) }
}

#[tokio::test]
async fn llmai_fixtures() {
    let only = std::env::var("ONLY").ok();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(fixtures_dir())
        .expect("fixtures dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    let mut failures = Vec::new();
    let mut count = 0;
    for path in &paths {
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
        if let Some(only) = &only
            && !only.split(',').any(|o| name.starts_with(o))
        {
            continue;
        }
        count += 1;
        if let Err(e) = run_case(path).await {
            failures.push(format!("== {name}\n{e}"));
        }
    }
    assert!(count > 0, "no fixtures ran");
    assert!(failures.is_empty(), "{} of {count} fixtures differ:\n{}", failures.len(), failures.join("\n"));
}
