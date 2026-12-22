//! `utils/llm_utils.py`: request building, structured generation with
//! retries, streamed-event consumption, token metrics and content
//! extraction helpers shared by the LLM call sites.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use presenton_llm::types::Content;
use presenton_llm::{
    ContentPart, GenerateRequest, LlmError, LlmTool, Message, Output, ReasoningConfig, Response, ResponseFormat, StreamEvent,
};
use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::llm::configured::ResolvedLlm;

/// `CLIENT_DISCONNECT_POLL_SECONDS`.
pub const CLIENT_DISCONNECT_POLL: Duration = Duration::from_millis(100);

/// `DisconnectChecker`: resolves to `true` once the client went away.
pub type DisconnectChecker = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;
/// `get_schema_validation_errors(json_schema, content, strict)`.
pub type SchemaValidator = dyn Fn(&Map<String, Value>) -> Vec<String> + Sync;
/// `TextChunkCallback`.
pub type TextChunkCallback<'c> = dyn FnMut(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + 'c;

/// Why an LLM helper stopped.
#[derive(Debug)]
pub enum LlmUtilError {
    /// `asyncio.CancelledError`: the client disconnected.
    Cancelled,
    /// A provider/client failure (llmai `LLMError`).
    Llm(LlmError),
    /// An `HTTPException` raised by the helper itself.
    Http(ApiError),
}

impl From<LlmError> for LlmUtilError {
    fn from(e: LlmError) -> Self {
        Self::Llm(e)
    }
}

// ------------------------------------------------------------ python helpers

/// Python truthiness of a JSON value.
#[must_use]
pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python `repr` of a JSON value as `json.loads` would have produced it.
#[must_use]
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => presenton_llm::pyjson::float_repr(f),
            _ => n.to_string(),
        },
        Value::String(s) => presenton_llm::generation::py_repr(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter().map(|(k, v)| format!("{}: {}", presenton_llm::generation::py_repr(k), py_repr(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// Python `str()` of a JSON value.
#[must_use]
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// Python `round(x, ndigits)`.
#[must_use]
pub fn py_round(x: f64, ndigits: usize) -> f64 {
    format!("{x:.ndigits$}").parse().unwrap_or(x)
}

// ------------------------------------------------------------ metrics

/// `TextGenerationMetrics`.
#[derive(Debug, Clone, PartialEq)]
pub struct TextGenerationMetrics {
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub tokens_per_second: f64,
    pub duration_seconds: f64,
    pub estimated: bool,
    pub thinking_tokens: Option<i64>,
    pub thinking_tokens_estimated: bool,
    pub supports_thinking: bool,
    pub finish_reason: Option<String>,
}

impl TextGenerationMetrics {
    /// `to_dict()`.
    #[must_use]
    pub fn to_dict(&self) -> Value {
        json!({
            "model": self.model,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "total_tokens": self.total_tokens,
            "tokens_per_second": py_round(self.tokens_per_second, 2),
            "duration_seconds": py_round(self.duration_seconds, 3),
            "estimated": self.estimated,
            "thinking_tokens": self.thinking_tokens,
            "thinking_tokens_estimated": self.thinking_tokens_estimated,
            "supports_thinking": self.supports_thinking,
        })
    }
}

fn i64_len(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// `estimate_text_tokens`: a stable approximation when usage is missing.
#[must_use]
pub fn estimate_text_tokens(value: &str) -> i64 {
    if value.is_empty() {
        return 0;
    }
    let chars = value.chars().count();
    // round(len / 4) with banker's rounding.
    let (q, r) = (chars / 4, chars % 4);
    let rounded = if r > 2 || (r == 2 && q % 2 == 1) { q + 1 } else { q };
    i64_len(rounded).max(1)
}

/// `estimate_thinking_tokens`.
#[must_use]
pub fn estimate_thinking_tokens(value: &str) -> i64 {
    i64_len(value.len().div_ceil(4))
}

/// The text of a message's content (`extract_text(message.content)`).
fn message_text(message: &Message) -> Option<String> {
    match message {
        Message::System { content } => Some(content.clone()),
        Message::User { content } => match content {
            Content::Text(t) => Some(t.clone()),
            Content::Parts(p) => parts_text(p),
        },
        Message::Assistant(a) => a.content.as_deref().and_then(parts_text),
        Message::Tool { content, .. } => content.as_deref().and_then(parts_text),
    }
}

fn parts_text(parts: &[ContentPart]) -> Option<String> {
    let joined: String = parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { text } => Some(text.as_str()),
            ContentPart::Image { .. } => None,
        })
        .collect();
    (!joined.is_empty()).then_some(joined)
}

/// `estimate_message_tokens`.
#[must_use]
pub fn estimate_message_tokens(messages: &[Message]) -> i64 {
    messages.iter().map(|m| estimate_text_tokens(&message_text(m).unwrap_or_default())).sum()
}

/// `build_text_generation_metrics`.
#[must_use]
pub fn build_text_generation_metrics(
    model: &str,
    messages: &[Message],
    content: &str,
    streamed_thinking: &str,
    completion: Option<&Response>,
    started_at: Instant,
    model_supports_thinking: bool,
) -> TextGenerationMetrics {
    let usage = completion.and_then(|c| c.usage.as_ref());
    let exact_input = usage.and_then(|u| u.input_tokens);
    let exact_output = usage.and_then(|u| u.output_tokens);
    let input_tokens = exact_input.unwrap_or_else(|| estimate_message_tokens(messages));
    let output_tokens = exact_output.unwrap_or_else(|| estimate_text_tokens(content));
    let (mut thinking, mut thinking_estimated) = match usage.and_then(|u| u.reasoning.as_ref()) {
        Some(r) if r.billed_tokens.is_some() => (r.billed_tokens, r.billed_estimated),
        Some(r) if r.visible_tokens.is_some() => (r.visible_tokens, true),
        _ => (None, false),
    };
    if thinking.is_none() && !streamed_thinking.is_empty() {
        thinking = Some(estimate_thinking_tokens(streamed_thinking));
        thinking_estimated = true;
    }
    let supports_thinking = model_supports_thinking || thinking.is_some() || !streamed_thinking.is_empty();
    if supports_thinking
        && let Some(exact) = exact_output
        && (thinking.is_none() || thinking_estimated)
    {
        let inferred = (exact - estimate_text_tokens(content)).max(0);
        if thinking.is_none_or(|t| inferred > t) {
            thinking = Some(inferred);
            thinking_estimated = true;
        }
    }
    if supports_thinking && thinking.is_none() {
        thinking = Some(0);
        thinking_estimated = true;
    }
    let mut generated = output_tokens;
    if exact_output.is_none()
        && let Some(t) = thinking
    {
        generated += t;
    }
    let duration = match completion.and_then(|c| c.duration_seconds) {
        Some(d) if d > 0.0 => d,
        _ => started_at.elapsed().as_secs_f64().max(1e-9),
    };
    let total_tokens = usage.and_then(|u| u.total_tokens).unwrap_or(input_tokens + generated);
    #[allow(clippy::cast_precision_loss)]
    let tokens_per_second = generated as f64 / duration;
    TextGenerationMetrics {
        model: model.to_owned(),
        input_tokens,
        output_tokens,
        total_tokens,
        tokens_per_second,
        duration_seconds: duration,
        estimated: exact_input.is_none() || exact_output.is_none(),
        thinking_tokens: thinking,
        thinking_tokens_estimated: thinking_estimated,
        supports_thinking,
        finish_reason: None,
    }
}

// ------------------------------------------------------------ requests

/// `get_generate_kwargs`: the request with the operation's captured
/// provider extras (`_presenton_extra_bodies`).
#[must_use]
pub fn get_generate_kwargs(
    llm: &ResolvedLlm,
    model: &str,
    messages: Vec<Message>,
    max_tokens: Option<i64>,
    tools: Option<Vec<LlmTool>>,
    response_format: Option<ResponseFormat>,
    reasoning: Option<ReasoningConfig>,
) -> GenerateRequest {
    let uses_tools = tools.as_ref().is_some_and(|t| !t.is_empty()) || response_format.is_some();
    let mut req = GenerateRequest::new(model, messages);
    req.max_tokens = max_tokens;
    req.tools = tools.filter(|t| !t.is_empty());
    req.response_format = response_format;
    req.reasoning = reasoning;
    req.extra_body.clone_from(&llm.extra_bodies[usize::from(uses_tools)]);
    req
}

/// `structured_validation_feedback_user_message`.
#[must_use]
pub fn structured_validation_feedback_user_message(content: &Map<String, Value>, validation_errors: &[String]) -> Message {
    const MAX_ERRORS: usize = 10;
    const MAX_JSON_CHARS: usize = 6000;
    let mut errors: Vec<String> = validation_errors.iter().take(MAX_ERRORS).cloned().collect();
    if validation_errors.len() > MAX_ERRORS {
        errors.push(format!("...and {} more validation errors.", validation_errors.len() - MAX_ERRORS));
    }
    let mut previous = presenton_llm::pyjson::dumps_indent_unicode(&Value::Object(content.clone()), 2);
    if previous.chars().count() > MAX_JSON_CHARS {
        previous = previous.chars().take(MAX_JSON_CHARS).collect::<String>() + "\n... (truncated)";
    }
    Message::user(format!(
        "The previous JSON response did not match the required response schema.\n\nValidation errors:\n{}\n\nPrevious invalid JSON:\n```json\n{previous}\n```\n\nReturn corrected JSON only. Make sure it fully matches the required schema.",
        errors.iter().map(|e| format!("- {e}")).collect::<Vec<_>>().join("\n")
    ))
}

async fn disconnected(checker: Option<&DisconnectChecker>) -> bool {
    match checker {
        Some(c) => c().await,
        None => false,
    }
}

/// `stream_generate_events`: consume the client's event stream, polling
/// the disconnect checker, and hand each event to `on_event`.
pub async fn stream_generate_events(
    llm: &ResolvedLlm,
    req: GenerateRequest,
    disconnect: Option<&DisconnectChecker>,
    mut on_event: impl FnMut(StreamEvent) -> Pin<Box<dyn Future<Output = ()> + Send>>,
) -> Result<(), LlmUtilError> {
    let mut stream = llm.client.stream(req);
    loop {
        if disconnected(disconnect).await {
            tracing::info!("LLM stream cancelled because the client disconnected");
            return Err(LlmUtilError::Cancelled);
        }
        let next = if disconnect.is_some() {
            match tokio::time::timeout(CLIENT_DISCONNECT_POLL, stream.next()).await {
                Ok(item) => item,
                Err(_) => continue,
            }
        } else {
            stream.next().await
        };
        match next {
            None => return Ok(()),
            Some(Err(e)) => return Err(LlmUtilError::Llm(e)),
            Some(Ok(event)) => on_event(event).await,
        }
    }
}

/// `_generate_structured_content`: always streamed (see upstream note on
/// the Anthropic non-streaming guard).
async fn generate_structured_content(
    llm: &ResolvedLlm,
    req: GenerateRequest,
    disconnect: Option<&DisconnectChecker>,
    mut text_chunk: Option<&mut TextChunkCallback<'_>>,
) -> Result<Option<Map<String, Value>>, LlmUtilError> {
    let mut completion: Option<Output> = None;
    let mut streamed = String::new();
    let mut chunks: Vec<String> = Vec::new();
    {
        let completion = &mut completion;
        let chunks = &mut chunks;
        stream_generate_events(llm, req, disconnect, |event| {
            match event {
                StreamEvent::Completion(r) => *completion = r.content,
                StreamEvent::Content { chunk } => chunks.push(chunk),
                _ => {}
            }
            Box::pin(async {})
        })
        .await?;
    }
    for chunk in chunks {
        streamed.push_str(&chunk);
        if let Some(cb) = text_chunk.as_mut() {
            cb(chunk).await;
        }
    }
    if let Some(content) = completion.as_ref().and_then(extract_structured_output) {
        if let Some(cb) = text_chunk.as_mut()
            && streamed.is_empty()
            && let Some(serialized) = completion.as_ref().and_then(serialize_structured_output)
        {
            cb(serialized).await;
        }
        return Ok(Some(content));
    }
    Ok(extract_structured_content(&streamed))
}

/// `generate_structured_with_schema_retries`: parse retries (inner loop)
/// plus optional schema-validation feedback loops (outer loop).
/// `validate` returns `get_schema_validation_errors(json_schema, content, strict)`.
#[allow(clippy::too_many_arguments)]
pub async fn generate_structured_with_schema_retries(
    llm: &ResolvedLlm,
    model: &str,
    messages: &[Message],
    response_format: &ResponseFormat,
    validate: Option<&SchemaValidator>,
    validate_schema_max_loop_count: usize,
    disconnect: Option<&DisconnectChecker>,
    mut text_chunk: Option<&mut TextChunkCallback<'_>>,
) -> Result<Map<String, Value>, LlmUtilError> {
    let max_loops = validate_schema_max_loop_count.max(1);
    let mut working: Vec<Message> = messages.to_vec();
    for validation_attempt in 0..max_loops {
        let mut content = None;
        for attempt in 0..3u32 {
            if disconnected(disconnect).await {
                return Err(LlmUtilError::Cancelled);
            }
            let req = get_generate_kwargs(llm, model, working.clone(), None, None, Some(response_format.clone()), None);
            let cb = if validation_attempt == 0 && attempt == 0 { text_chunk.as_deref_mut() } else { None };
            content = generate_structured_content(llm, req, disconnect, cb).await?;
            if content.is_some() {
                break;
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt + 1))).await;
            }
        }
        let Some(content) = content else {
            return Err(LlmUtilError::Http(ApiError::http(400, "LLM did not return any content")));
        };
        let Some(validate) = validate else { return Ok(content) };
        let errors = validate(&content);
        if errors.is_empty() {
            return Ok(content);
        }
        let joined = errors.join(" | ");
        if validation_attempt == max_loops - 1 {
            tracing::warn!("Validation error after max fixes, returning last response: {joined}");
            return Ok(content);
        }
        tracing::warn!("Validation error, attempting fix {}/{}: {joined}", validation_attempt + 1, max_loops - 1);
        working.push(structured_validation_feedback_user_message(&content, &errors));
    }
    Err(LlmUtilError::Http(ApiError::http(400, "LLM did not return any content")))
}

// ------------------------------------------------------------ content

/// `extract_text` of a completion's content.
#[must_use]
pub fn extract_text(content: &Output) -> Option<String> {
    match content {
        Output::Parts(p) => parts_text(p),
        Output::Json(Value::String(s)) => Some(s.clone()),
        Output::Json(_) => None,
    }
}

/// `extract_structured_content` of a completion's content.
#[must_use]
pub fn extract_structured_output(content: &Output) -> Option<Map<String, Value>> {
    if let Output::Json(Value::Object(m)) = content {
        return Some(m.clone());
    }
    extract_text(content).and_then(|t| extract_structured_content(&t))
}

/// `extract_structured_content` of raw text (`dirtyjson.loads`, dicts only).
#[must_use]
pub fn extract_structured_content(raw: &str) -> Option<Map<String, Value>> {
    if raw.is_empty() {
        return None;
    }
    match dirtyjson::loads(raw)? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// `serialize_structured_content`.
#[must_use]
pub fn serialize_structured_output(content: &Output) -> Option<String> {
    if let Some(parsed) = extract_structured_output(content) {
        return Some(presenton_llm::pyjson::dumps_unicode(&Value::Object(parsed)));
    }
    extract_text(content).filter(|t| !t.is_empty())
}

/// `message_content_to_text`.
#[must_use]
pub fn message_content_to_text(content: &Content) -> Option<String> {
    parts_text(&content.parts())
}

/// A port of the lenient parser `dirtyjson` (trailing commas, single
/// quotes, unquoted keys, comments, `NaN`/`Infinity`).
pub mod dirtyjson {
    use serde_json::{Map, Number, Value};

    struct P<'a> {
        s: &'a [u8],
        i: usize,
    }

    impl P<'_> {
        fn ws(&mut self) {
            loop {
                while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                    self.i += 1;
                }
                if self.s[self.i..].starts_with(b"//") {
                    while self.i < self.s.len() && self.s[self.i] != b'\n' {
                        self.i += 1;
                    }
                } else if self.s[self.i..].starts_with(b"/*") {
                    match self.s[self.i + 2..].windows(2).position(|w| w == b"*/") {
                        Some(p) => self.i += p + 4,
                        None => self.i = self.s.len(),
                    }
                } else {
                    return;
                }
            }
        }

        fn peek(&self) -> Option<u8> {
            self.s.get(self.i).copied()
        }

        fn value(&mut self) -> Option<Value> {
            self.ws();
            match self.peek()? {
                b'{' => self.object(),
                b'[' => self.array(),
                b'"' | b'\'' => self.string().map(Value::String),
                _ => self.literal(),
            }
        }

        fn object(&mut self) -> Option<Value> {
            self.i += 1;
            let mut m = Map::new();
            loop {
                self.ws();
                match self.peek()? {
                    b'}' => {
                        self.i += 1;
                        return Some(Value::Object(m));
                    }
                    b'"' | b'\'' => {
                        let k = self.string()?;
                        self.colon_value(&mut m, k)?;
                    }
                    c if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' => {
                        let start = self.i;
                        while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$') {
                            self.i += 1;
                        }
                        let k = String::from_utf8_lossy(&self.s[start..self.i]).into_owned();
                        self.colon_value(&mut m, k)?;
                    }
                    _ => return None,
                }
                self.ws();
                match self.peek()? {
                    b',' => self.i += 1,
                    b'}' => {}
                    _ => return None,
                }
            }
        }

        fn colon_value(&mut self, m: &mut Map<String, Value>, k: String) -> Option<()> {
            self.ws();
            if self.peek()? != b':' {
                return None;
            }
            self.i += 1;
            let v = self.value()?;
            m.insert(k, v);
            Some(())
        }

        fn array(&mut self) -> Option<Value> {
            self.i += 1;
            let mut a = Vec::new();
            loop {
                self.ws();
                if self.peek()? == b']' {
                    self.i += 1;
                    return Some(Value::Array(a));
                }
                a.push(self.value()?);
                self.ws();
                match self.peek()? {
                    b',' => self.i += 1,
                    b']' => {}
                    _ => return None,
                }
            }
        }

        fn string(&mut self) -> Option<String> {
            let quote = self.s[self.i];
            self.i += 1;
            let mut out: Vec<u8> = Vec::new();
            loop {
                let c = self.peek()?;
                self.i += 1;
                if c == quote {
                    return String::from_utf8(out).ok();
                }
                if c != b'\\' {
                    out.push(c);
                    continue;
                }
                let e = self.peek()?;
                self.i += 1;
                match e {
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'r' => out.push(b'\r'),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'/' => out.push(b'/'),
                    b'u' => {
                        let mut code = self.hex4()?;
                        if (0xD800..0xDC00).contains(&code) && self.s[self.i..].starts_with(b"\\u") {
                            self.i += 2;
                            let low = self.hex4()?;
                            code = 0x10000 + ((code - 0xD800) << 10) + (low.wrapping_sub(0xDC00) & 0x3FF);
                        }
                        let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    other => out.push(other),
                }
            }
        }

        fn hex4(&mut self) -> Option<u32> {
            let h = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
            self.i += 4;
            u32::from_str_radix(h, 16).ok()
        }

        fn literal(&mut self) -> Option<Value> {
            for (word, v) in [("true", Value::Bool(true)), ("false", Value::Bool(false)), ("null", Value::Null)] {
                if self.s[self.i..].starts_with(word.as_bytes()) {
                    self.i += word.len();
                    return Some(v);
                }
            }
            for word in ["NaN", "Infinity", "-Infinity"] {
                if self.s[self.i..].starts_with(word.as_bytes()) {
                    self.i += word.len();
                    return Some(Value::Null);
                }
            }
            let start = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E')) {
                self.i += 1;
            }
            let text = std::str::from_utf8(&self.s[start..self.i]).ok()?;
            let text = text.strip_prefix('+').unwrap_or(text);
            if text.is_empty() {
                return None;
            }
            if let Ok(n) = text.parse::<i64>() {
                return Some(Value::Number(n.into()));
            }
            text.parse::<f64>().ok().and_then(Number::from_f64).map(Value::Number)
        }
    }

    /// `dirtyjson.loads(text)`: `None` when the text is not one value.
    #[must_use]
    pub fn loads(text: &str) -> Option<Value> {
        if let Ok(v) = serde_json::from_str(text) {
            return Some(v);
        }
        let mut p = P { s: text.as_bytes(), i: 0 };
        let v = p.value()?;
        p.ws();
        (p.i == p.s.len()).then_some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_estimates() {
        assert_eq!(estimate_text_tokens(""), 0);
        assert_eq!(estimate_text_tokens("ab"), 1);
        assert_eq!(estimate_text_tokens("abcdef"), 2); // round(1.5) == 2
        assert_eq!(estimate_text_tokens("abcdefghij"), 2); // round(2.5) == 2
        assert_eq!(estimate_thinking_tokens("abcde"), 2);
    }

    #[test]
    fn structured_content_is_lenient() {
        assert_eq!(extract_structured_content("{'a': 1, b: [1, 2,], /* c */}"), Some(json!({"a": 1, "b": [1, 2]}).as_object().cloned().unwrap_or_default()));
        assert_eq!(extract_structured_content("[1]"), None);
        assert_eq!(extract_structured_content("nope"), None);
        let out = Output::Json(json!({"x": "é"}));
        assert_eq!(serialize_structured_output(&out).as_deref(), Some("{\"x\": \"é\"}"));
    }

    #[test]
    fn metrics_without_usage() {
        let m = build_text_generation_metrics("m", &[Message::user("abcdefgh")], "abcd", "", None, Instant::now(), false);
        assert_eq!((m.input_tokens, m.output_tokens, m.estimated, m.thinking_tokens), (2, 1, true, None));
        assert_eq!(m.to_dict()["model"], "m");
    }

    #[test]
    fn feedback_message() {
        let content = json!({"a": 1}).as_object().cloned().unwrap_or_default();
        let Message::User { content: Content::Text(t) } = structured_validation_feedback_user_message(&content, &["$.a: bad".into()]) else {
            panic!("user text message");
        };
        assert!(t.contains("- $.a: bad\n\nPrevious invalid JSON:\n```json\n{\n  \"a\": 1\n}\n```"));
    }
}
