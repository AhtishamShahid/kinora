//! `utils/ollama.py` and `constants/supported_ollama_models.py`: the tested
//! Ollama model list, the local model listing and the pull stream.

use std::sync::OnceLock;
use std::time::Duration;

use futures::{Stream, StreamExt};
use regex::Regex;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::llm::env::LlmEnv;
use crate::llm::urls::{checked_base_url, discovery_url_re, has_forbidden_chars, urlsplit};

pub const DEFAULT_OLLAMA_URL: &str = "http://localhost:11434";

/// `TESTED_OLLAMA_MODELS` (= `SUPPORTED_OLLAMA_MODELS`): (label, value, size).
pub const TESTED_OLLAMA_MODELS: &[(&str, &str, &str)] = &[
    ("Llama 3:8b", "llama3:8b", "4.7GB"),
    ("Llama 3:70b", "llama3:70b", "40GB"),
    ("Llama 3.1:8b", "llama3.1:8b", "4.9GB"),
    ("Llama 3.1:70b", "llama3.1:70b", "43GB"),
    ("Llama 3.1:405b", "llama3.1:405b", "243GB"),
    ("Llama 3.2:1b", "llama3.2:1b", "1.3GB"),
    ("Llama 3.2:3b", "llama3.2:3b", "2GB"),
    ("Llama 3.3:70b", "llama3.3:70b", "43GB"),
    ("Llama 4:16x17b", "llama4:16x17b", "67GB"),
    ("Llama 4:128x17b", "llama4:128x17b", "245GB"),
    ("Gemma 3:1b", "gemma3:1b", "815MB"),
    ("Gemma 3:4b", "gemma3:4b", "3.3GB"),
    ("Gemma 3:12b", "gemma3:12b", "8.1GB"),
    ("Gemma 3:27b", "gemma3:27b", "17GB"),
    ("DeepSeek R1:1.5b", "deepseek-r1:1.5b", "1.1GB"),
    ("DeepSeek R1:7b", "deepseek-r1:7b", "4.7GB"),
    ("DeepSeek R1:8b", "deepseek-r1:8b", "5.2GB"),
    ("DeepSeek R1:14b", "deepseek-r1:14b", "9GB"),
    ("DeepSeek R1:32b", "deepseek-r1:32b", "20GB"),
    ("DeepSeek R1:70b", "deepseek-r1:70b", "43GB"),
    ("DeepSeek R1:671b", "deepseek-r1:671b", "404GB"),
    ("Qwen 3:0.6b", "qwen3:0.6b", "523MB"),
    ("Qwen 3:1.7b", "qwen3:1.7b", "1.4GB"),
    ("Qwen 3:4b", "qwen3:4b", "2.6GB"),
    ("Qwen 3:8b", "qwen3:8b", "5.2GB"),
    ("Qwen 3:14b", "qwen3:14b", "9.3GB"),
    ("Qwen 3:30b", "qwen3:30b", "19GB"),
    ("Qwen 3:32b", "qwen3:32b", "20GB"),
    ("Qwen 3:235b", "qwen3:235b", "142GB"),
    ("GPT-OSS 20b", "gpt-oss:20b", "14GB"),
    ("GPT-OSS 120b", "gpt-oss:120b", "65GB"),
    ("Gemma 4:latest", "gemma4:latest", "9.6GB"),
    ("Gemma 4:e2b", "gemma4:e2b", "7.2GB"),
    ("Gemma 4:e4b", "gemma4:e4b", "9.6GB"),
    ("Gemma 4:26b", "gemma4:26b", "18GB"),
    ("Gemma 4:31b", "gemma4:31b", "20GB"),
    ("Gemma 4:e2b-it-q4_K_M", "gemma4:e2b-it-q4_K_M", "7.2GB"),
    ("Gemma 4:e2b-it-q8_0", "gemma4:e2b-it-q8_0", "8.1GB"),
    ("Gemma 4:e2b-it-bf16", "gemma4:e2b-it-bf16", "10GB"),
    ("Gemma 4:e4b-it-q4_K_M", "gemma4:e4b-it-q4_K_M", "9.6GB"),
    ("Gemma 4:e4b-it-q8_0", "gemma4:e4b-it-q8_0", "12GB"),
    ("Gemma 4:e4b-it-bf16", "gemma4:e4b-it-bf16", "16GB"),
    ("Gemma 4:26b-a4b-it-q4_K_M", "gemma4:26b-a4b-it-q4_K_M", "18GB"),
    ("Gemma 4:26b-a4b-it-q8_0", "gemma4:26b-a4b-it-q8_0", "28GB"),
    ("Gemma 4:31b-it-q4_K_M", "gemma4:31b-it-q4_K_M", "20GB"),
    ("Gemma 4:31b-it-q8_0", "gemma4:31b-it-q8_0", "34GB"),
    ("Gemma 4:31b-it-bf16", "gemma4:31b-it-bf16", "63GB"),
    ("Qwen 3.5:latest", "qwen3.5:latest", "6.6GB"),
    ("Qwen 3.5:2b", "qwen3.5:2b", "2.7GB"),
    ("Qwen 3.5:4b", "qwen3.5:4b", "3.4GB"),
    ("Qwen 3.5:9b", "qwen3.5:9b", "6.6GB"),
    ("Qwen 3.5:27b", "qwen3.5:27b", "17GB"),
    ("Qwen 3.5:35b", "qwen3.5:35b", "24GB"),
    ("Qwen 3.5:122b", "qwen3.5:122b", "81GB"),
];

/// `OllamaModelMetadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaModelMetadata {
    pub label: String,
    pub value: String,
    pub size: String,
    pub tested: bool,
}

impl OllamaModelMetadata {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({"label": self.label, "value": self.value, "size": self.size, "tested": self.tested})
    }
}

/// `OllamaModelStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaModelStatus {
    pub name: String,
    pub parameters: Option<String>,
    pub size: Option<i64>,
    pub downloaded: Option<i64>,
    pub status: String,
    pub done: bool,
    pub error: Option<String>,
}

impl OllamaModelStatus {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "parameters": self.parameters,
            "size": self.size,
            "downloaded": self.downloaded,
            "status": self.status,
            "done": self.done,
            "error": self.error,
        })
    }
}

fn supported(model: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    TESTED_OLLAMA_MODELS.iter().find(|(_, value, _)| *value == model)
}

/// `format_ollama_model_size`.
#[must_use]
pub fn format_ollama_model_size(size_bytes: Option<i64>) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let Some(bytes) = size_bytes else { return "Unknown size".into() };
    #[allow(clippy::cast_precision_loss)]
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        #[allow(clippy::cast_possible_truncation)]
        return format!("{}{}", size as i64, UNITS[unit]);
    }
    format!("{size:.1}{}", UNITS[unit])
}

/// `get_supported_ollama_models(pulled_models)`.
#[must_use]
pub fn get_supported_ollama_models(pulled: &[OllamaModelStatus]) -> Vec<OllamaModelMetadata> {
    let mut models: Vec<OllamaModelMetadata> = TESTED_OLLAMA_MODELS
        .iter()
        .map(|(label, value, size)| OllamaModelMetadata {
            label: (*label).into(),
            value: (*value).into(),
            size: (*size).into(),
            tested: true,
        })
        .collect();
    let mut seen: Vec<String> = TESTED_OLLAMA_MODELS.iter().map(|(_, v, _)| (*v).to_owned()).collect();
    for p in pulled {
        if p.name.is_empty() || seen.contains(&p.name) {
            continue;
        }
        models.push(OllamaModelMetadata {
            label: p.name.clone(),
            value: p.name.clone(),
            size: format_ollama_model_size(p.size),
            tested: false,
        });
        seen.push(p.name.clone());
    }
    models
}

/// `_extract_ollama_parameter_suffix`.
#[must_use]
pub fn extract_parameter_suffix(model_ref: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i):((?:[0-9]+(?:\.[0-9]+)?(?:x[0-9]+(?:\.[0-9]+)?)?)b)\b").expect("regex"));
    re.captures(model_ref).and_then(|c| c.get(1)).map_or_else(String::new, |m| m.as_str().to_uppercase())
}

/// `get_ollama_library_models()` (`OLLAMA_LIBRARY_MODELS`).
#[must_use]
pub fn get_ollama_library_models() -> Vec<Value> {
    let mut rows: Vec<&(&str, &str, &str)> = TESTED_OLLAMA_MODELS.iter().collect();
    rows.sort_by(|a, b| a.1.cmp(b.1));
    rows.into_iter()
        .map(|(label, value, size)| {
            let parameters = extract_parameter_suffix(value);
            json!({
                "name": value,
                "description": label,
                "parameters": if parameters.is_empty() { Value::Null } else { Value::String(parameters) },
                "size": size,
            })
        })
        .collect()
}

fn invalid_ollama_url() -> ApiError {
    ApiError::http(400, "Invalid Ollama URL")
}

/// `_get_ollama_url(ollama_url)`.
pub fn get_ollama_url(env: &LlmEnv, ollama_url: Option<&str>) -> Result<String, ApiError> {
    let value = ollama_url.filter(|v| !v.is_empty()).or_else(|| env.non_empty("OLLAMA_URL")).unwrap_or(DEFAULT_OLLAMA_URL);
    if has_forbidden_chars(value) {
        return Err(invalid_ollama_url());
    }
    let mut value = presenton_llm::error::py_strip(value).to_owned();
    if value.is_empty() {
        value = DEFAULT_OLLAMA_URL.into();
    }
    if urlsplit(&value).map_err(|_| invalid_ollama_url())?.scheme.is_empty() {
        value = format!("http://{value}");
    }
    let resolved = checked_base_url(&value).map_err(|_| invalid_ollama_url())?;
    let resolved = resolved.trim_end_matches('/');
    if !discovery_url_re().is_match(resolved) {
        return Err(invalid_ollama_url());
    }
    Ok(resolved.to_owned())
}

/// `_ollama_unreachable_error`.
fn unreachable_error(env: &LlmEnv, ollama_url: Option<&str>) -> ApiError {
    match get_ollama_url(env, ollama_url) {
        Ok(url) => ApiError::http(
            503,
            format!(
                "Could not connect to Ollama at {url}. Make sure Ollama is running and reachable from Presenton. When Presenton runs in Docker, use host.docker.internal instead of localhost."
            ),
        ),
        Err(e) => e,
    }
}

/// `_extract_ollama_parameter_count`.
fn parameter_count(model_name: &str, details: Option<&Value>) -> String {
    if let Some(Value::String(s)) = details.and_then(|d| d.get("parameter_size"))
        && !s.trim().is_empty()
    {
        return s.trim().to_uppercase();
    }
    let from_name = extract_parameter_suffix(model_name);
    if !from_name.is_empty() {
        return from_name;
    }
    supported(&model_name.to_lowercase()).map_or_else(String::new, |(_, value, _)| extract_parameter_suffix(value))
}

fn int_or_zero(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| {
            #[allow(clippy::cast_possible_truncation)]
            let i = f as i64;
            i
        })).unwrap_or(0),
        Some(Value::Bool(true)) => 1,
        _ => 0,
    }
}

/// `list_available_ollama_models(ollama_url)`.
pub async fn list_available_ollama_models(env: &LlmEnv, ollama_url: Option<&str>) -> Result<Vec<OllamaModelStatus>, ApiError> {
    let base = get_ollama_url(env, ollama_url)?;
    let url = format!("{base}/api/tags");
    let response = crate::outbound::no_redirect_client()
        .get(crate::outbound::url(&url).as_ref())
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| unreachable_error(env, ollama_url))?;
    let status = response.status().as_u16();
    if (300..400).contains(&status) {
        return Err(ApiError::http(502, "Ollama redirects are not allowed; configure the final API URL"));
    }
    match status {
        200 => {
            let body = tokio::time::timeout(Duration::from_secs(10), response.bytes())
                .await
                .map_err(|_| unreachable_error(env, ollama_url))?
                .map_err(|_| unreachable_error(env, ollama_url))?;
            let data: Value = serde_json::from_slice(&body).map_err(|_| unreachable_error(env, ollama_url))?;
            let Some(Value::Array(models)) = data.as_object().and_then(|m| m.get("models")) else {
                return Err(ApiError::http(502, "Ollama returned an invalid models response"));
            };
            let mut out = Vec::new();
            for m in models {
                let Value::Object(obj) = m else { continue };
                let name = match obj.get("model") {
                    Some(v) if crate::llm::utils::py_truthy(v) => v,
                    _ => match obj.get("name") {
                        Some(v) if crate::llm::utils::py_truthy(v) => v,
                        _ => continue,
                    },
                };
                let Value::String(name) = name else {
                    return Err(ApiError::Internal(anyhow::anyhow!("Ollama model name is not a string")));
                };
                let parameters = parameter_count(name, obj.get("details").filter(|d| d.is_object()));
                let size = int_or_zero(obj.get("size"));
                out.push(OllamaModelStatus {
                    name: name.clone(),
                    parameters: (!parameters.is_empty()).then_some(parameters),
                    size: Some(size),
                    downloaded: Some(size),
                    status: "pulled".into(),
                    done: true,
                    error: None,
                });
            }
            Ok(out)
        }
        403 => Err(ApiError::http(403, "Forbidden: Please check your Ollama Configuration")),
        other => Err(ApiError::http(other, format!("Failed to list Ollama models: {other}"))),
    }
}

fn sse(event: &str, data: &Value) -> String {
    format!("event: {event}\ndata: {}\n\n", presenton_llm::pyjson::dumps(data))
}

/// One pulled line turned into SSE (`None` skips it; `Some((text, done))`).
fn pull_event(line: &[u8], model_name: &str) -> Option<(String, bool)> {
    let decoded = String::from_utf8_lossy(line);
    let decoded = presenton_llm::error::py_strip(&decoded);
    if decoded.is_empty() {
        return None;
    }
    let data: Value = serde_json::from_str(decoded).ok()?;
    let Value::Object(map) = &data else {
        // `data.get(...)` on a non-dict raises: the stream ends.
        return Some((String::new(), true));
    };
    if let Some(err) = map.get("error").filter(|e| crate::llm::utils::py_truthy(e)) {
        return Some((sse("error", &json!({"detail": err})), true));
    }
    let status = map.get("status").cloned().unwrap_or_else(|| Value::String(String::new()));
    if status == "success" {
        return Some((sse("response", &json!({"type": "complete", "status": "success", "model": model_name})), true));
    }
    let total = map.get("total").filter(|t| crate::llm::utils::py_truthy(t));
    let completed = map.get("completed").filter(|c| !c.is_null());
    if let (Some(total), Some(completed)) = (total, completed)
        && let (Some(t), Some(c)) = (total.as_f64(), completed.as_f64())
    {
        let progress = crate::llm::utils::py_round(c / t * 100.0, 1);
        let event = json!({"type": "progress", "status": status, "total": total, "completed": completed, "progress": progress});
        return Some((sse("response", &event), false));
    }
    Some((sse("response", &json!({"type": "status", "status": status})), false))
}

/// `pull_ollama_model(model_name, ollama_url)`: SSE text chunks.
pub fn pull_ollama_model(base_url: String, model_name: String) -> impl Stream<Item = String> + Send {
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(16);
    tokio::spawn(async move {
        let unreachable = || sse("error", &json!({"detail": format!("Could not connect to Ollama at {base_url}")}));
        let url = format!("{base_url}/api/pull");
        let body = presenton_llm::pyjson::dumps(&json!({"name": model_name, "stream": true, "insecure": false}));
        let response = match crate::outbound::no_redirect_client()
            .post(crate::outbound::url(&url).as_ref())
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("Ollama pull error: {e}");
                let _ = tx.send(unreachable()).await;
                return;
            }
        };
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let detail = "Ollama redirects are not allowed; configure the final API URL";
            let _ = tx.send(sse("error", &json!({"detail": detail}))).await;
            return;
        }
        if status != 200 {
            let text = response.text().await.unwrap_or_default();
            let detail = if text.is_empty() { "Pull failed".to_owned() } else { text };
            let _ = tx.send(sse("error", &json!({"detail": detail}))).await;
            return;
        }
        let mut body = response.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let chunk = match body.next().await {
                Some(Ok(c)) => c,
                Some(Err(e)) => {
                    tracing::error!("Ollama pull error: {e}");
                    let _ = tx.send(unreachable()).await;
                    return;
                }
                None => break,
            };
            buf.extend_from_slice(&chunk);
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                if let Some((text, done)) = pull_event(&line, &model_name) {
                    if !text.is_empty() && tx.send(text).await.is_err() {
                        return;
                    }
                    if done {
                        return;
                    }
                }
            }
        }
        if let Some((text, _)) = pull_event(&buf, &model_name)
            && !text.is_empty()
        {
            let _ = tx.send(text).await;
        }
    });
    futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn model_tables() {
        assert_eq!(TESTED_OLLAMA_MODELS.len(), 54);
        assert_eq!(extract_parameter_suffix("llama3.2:3b"), "3B");
        assert_eq!(extract_parameter_suffix("mixtral:8x7b"), "8X7B");
        assert_eq!(extract_parameter_suffix("gemma4:e2b"), "");
        assert_eq!(format_ollama_model_size(Some(2_019_393_189)), "1.9GB");
        assert_eq!(format_ollama_model_size(Some(12)), "12B");
        let lib = get_ollama_library_models();
        assert_eq!(lib[0]["name"], "deepseek-r1:1.5b");
        assert_eq!(lib[0]["parameters"], "1.5B");
    }

    #[test]
    fn ollama_urls() {
        let env = LlmEnv::from_values(HashMap::new());
        assert_eq!(get_ollama_url(&env, None).ok().as_deref(), Some("http://localhost:11434"));
        assert_eq!(get_ollama_url(&env, Some("host:1")).ok(), None, "'host' parses as a scheme");
        assert_eq!(get_ollama_url(&env, Some(" h.local/x/ ")).ok().as_deref(), Some("http://h.local/x"));
        assert!(get_ollama_url(&env, Some("ftp://x")).is_err());
    }

    #[test]
    fn pull_events() {
        let (s, done) = pull_event(br#"{"status":"downloading","total":100,"completed":50}"#, "m").expect("event");
        assert_eq!(s, "event: response\ndata: {\"type\": \"progress\", \"status\": \"downloading\", \"total\": 100, \"completed\": 50, \"progress\": 50.0}\n\n");
        assert!(!done);
        assert!(pull_event(b"  ", "m").is_none());
        assert!(pull_event(br#"{"status":"success"}"#, "m").is_some_and(|(_, d)| d));
    }
}
