//! The account-scoped ChatGPT (Codex) model catalog
//! (`services/codex_models.py`). Responses are never cached.

use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::error::{ApiError, ApiResult};
use crate::outbound;

pub const CODEX_MODELS_URL: &str = "https://chatgpt.com/backend-api/codex/models";
/// The Codex catalog protocol version the parser was reviewed against.
pub const CODEX_CLIENT_VERSION: &str = "0.169.0";
pub const SDK_REASONING_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const AUTH_REQUIRED_DETAIL: &str = "CHATGPT_AUTH_REQUIRED: Please sign in to ChatGPT from Settings.";
/// Header (and value) sent with a 401 [`auth_required`] so the UI offers re-login.
pub const AUTH_ACTION_HEADER: (&str, &str) = ("X-Presenton-Auth-Action", "codex-reauth");

/// One selectable model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CodexModel {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub context_window: Option<i64>,
    pub input_modalities: Option<Vec<String>>,
    pub supported_reasoning_levels: Vec<String>,
    pub default_reasoning_level: Option<String>,
    pub parallel_tool_calls: Option<bool>,
    pub supports_reasoning_summary_parameter: Option<bool>,
}

/// `CodexModelsResponse`.
#[must_use]
pub fn models_response(models: &[CodexModel]) -> Value {
    json!({ "models": models, "client_version": CODEX_CLIENT_VERSION })
}

/// 401 `CHATGPT_AUTH_REQUIRED` (routes add [`AUTH_ACTION_HEADER`]).
#[must_use]
pub fn auth_required() -> ApiError {
    ApiError::http(401, AUTH_REQUIRED_DETAIL)
}

/// Whether `e` is [`auth_required`].
#[must_use]
pub fn is_auth_required(e: &ApiError) -> bool {
    matches!(e, ApiError::Http { status, detail } if status.as_u16() == 401 && detail.as_str() == Some(AUTH_REQUIRED_DETAIL))
}

fn invalid_catalog() -> ApiError {
    ApiError::http(502, "ChatGPT returned an invalid model catalog.")
}

/// A JSON integer that is not a bool (Python `type(v) is int`).
fn exact_int(v: Option<&Value>) -> Option<i64> {
    v.filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64)
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

/// Validate and normalize the upstream catalog: listed models only, sorted
/// by `(priority, id)`.
pub fn parse_catalog(payload: &Value) -> ApiResult<Vec<CodexModel>> {
    let Some(entries) = payload.as_object().and_then(|o| o.get("models")).and_then(Value::as_array) else {
        return Err(invalid_catalog());
    };
    let mut models: Vec<(i64, CodexModel)> = Vec::new();
    for entry in entries {
        let Some(entry) = entry.as_object() else { return Err(invalid_catalog()) };
        if entry.get("visibility").and_then(Value::as_str) != Some("list") {
            continue;
        }
        let slug = entry.get("slug").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let name = entry.get("display_name").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let (Some(slug), Some(name)) = (slug, name) else { return Err(invalid_catalog()) };
        if models.iter().any(|(_, m)| m.id == slug) {
            return Err(invalid_catalog());
        }
        let levels = match entry.get("supported_reasoning_levels") {
            None => Vec::new(),
            Some(Value::Array(levels)) => levels.clone(),
            Some(_) => return Err(invalid_catalog()),
        };
        let mut efforts: Vec<String> = Vec::new();
        for level in &levels {
            if let Some(e) = level.as_object().and_then(|l| l.get("effort")).and_then(Value::as_str).filter(|e| !e.is_empty())
                && !efforts.iter().any(|x| x == e)
            {
                efforts.push(e.to_owned());
            }
        }
        // An opt-in/experimental maximum is not the model's effective context.
        let context_window = exact_int(entry.get("context_window")).filter(|c| *c > 0);
        let input_modalities = entry
            .get("input_modalities")
            .and_then(Value::as_array)
            .filter(|a| a.iter().all(Value::is_string))
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        let priority = exact_int(entry.get("priority")).unwrap_or(0);
        models.push((
            priority,
            CodexModel {
                id: slug.to_owned(),
                name: name.to_owned(),
                description: opt_str(entry.get("description")),
                context_window,
                input_modalities,
                supported_reasoning_levels: efforts,
                default_reasoning_level: opt_str(entry.get("default_reasoning_level")),
                parallel_tool_calls: entry.get("parallel_tool_calls").and_then(Value::as_bool),
                supports_reasoning_summary_parameter: entry.get("supports_reasoning_summary_parameter").and_then(Value::as_bool),
            },
        ));
    }
    models.sort_by(|a, b| (a.0, &a.1.id).cmp(&(b.0, &b.1.id)));
    Ok(models.into_iter().map(|(_, m)| m).collect())
}

/// Fetch and parse the catalog for an account.
pub async fn fetch_catalog(access_token: &str, account_id: Option<&str>) -> ApiResult<Vec<CodexModel>> {
    let url = format!("{CODEX_MODELS_URL}?client_version={CODEX_CLIENT_VERSION}");
    let mut req = outbound::no_redirect_client()
        .get(outbound::url(&url).as_ref())
        .timeout(Duration::from_secs(15))
        .header("Authorization", format!("Bearer {access_token}"))
        .header("User-Agent", "Presenton");
    if let Some(id) = account_id.filter(|a| !a.is_empty()) {
        req = req.header("ChatGPT-Account-ID", id);
    }
    let unavailable = || ApiError::http(503, "ChatGPT model discovery is temporarily unavailable.");
    let response = req.send().await.map_err(|_| unavailable())?;
    match response.status().as_u16() {
        401 | 403 => return Err(auth_required()),
        429 => return Err(ApiError::http(503, "ChatGPT model discovery is temporarily rate limited.")),
        200 => {}
        _ => return Err(ApiError::http(502, "ChatGPT model discovery failed.")),
    }
    let bytes = response.bytes().await.map_err(|_| unavailable())?;
    let payload: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_catalog())?;
    parse_catalog(&payload)
}

fn py_truthy_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True".into() } else { String::new() },
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Check the configured model and generation settings against the catalog.
/// `max_output_known` answers whether the model's maximum output limit is
/// known (asked only for `LLM_GENERATION_PROFILE=model_max`).
pub fn validate_model(
    models: &[CodexModel],
    model: &str,
    config: &Map<String, Value>,
    max_output_known: impl FnOnce(&str) -> bool,
) -> ApiResult<CodexModel> {
    let Some(metadata) = models.iter().find(|m| m.id == model) else {
        return Err(ApiError::http(400, "The selected ChatGPT model is no longer available. Choose a model in Settings."));
    };
    let effort = py_truthy_str(config.get("LLM_REASONING_EFFORT")).trim().to_lowercase();
    if !effort.is_empty()
        && effort != "default"
        && (!SDK_REASONING_EFFORTS.contains(&effort.as_str()) || !metadata.supported_reasoning_levels.contains(&effort))
    {
        return Err(ApiError::http(400, "The selected reasoning effort is not supported by this ChatGPT model and runtime."));
    }
    let budget = config.get("LLM_REASONING_BUDGET_TOKENS");
    let no_budget = match budget {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty() || s == "0",
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        Some(Value::Bool(b)) => !b,
        _ => false,
    };
    if !no_budget {
        return Err(ApiError::http(400, "ChatGPT uses reasoning effort, not a reasoning token budget."));
    }
    match config.get("LLM_CONTEXT_WINDOW") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s.is_empty() => {}
        Some(v) => {
            let n = match v {
                Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(super::credentials::py_int)),
                Value::String(s) => s.trim().parse::<i64>().ok(),
                Value::Bool(b) => Some(i64::from(*b)),
                _ => None,
            };
            if n.is_none_or(|n| n <= 0) {
                return Err(ApiError::http(400, "LLM_CONTEXT_WINDOW must be a positive integer."));
            }
        }
    }
    if config.get("LLM_GENERATION_PROFILE").and_then(Value::as_str) == Some("model_max") && !max_output_known(model) {
        return Err(ApiError::http(
            400,
            "The maximum output limit for this ChatGPT model is unknown. Choose another generation profile.",
        ));
    }
    Ok(metadata.clone())
}

/// Capability overrides for the LLM layer, keyed `chatgpt:<model>`; only the
/// fields the catalog proves.
#[must_use]
pub fn capability_overrides(metadata: &CodexModel) -> Map<String, Value> {
    let mut o = Map::new();
    let levels: Vec<&String> =
        metadata.supported_reasoning_levels.iter().filter(|l| SDK_REASONING_EFFORTS.contains(&l.as_str())).collect();
    if !levels.is_empty() {
        o.insert("reasoning".into(), json!(true));
        o.insert("reasoning_levels".into(), json!(levels));
    }
    if let Some(p) = metadata.parallel_tool_calls {
        o.insert("parallel_tool_calls".into(), json!(p));
    }
    let mut out = Map::new();
    out.insert(format!("chatgpt:{}", metadata.id), Value::Object(o));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_against_python_fixture() {
        // tools/codex/catalog_fixture.py: Python `parse_catalog`/`capability_overrides` on the same inputs.
        let fixture: Value = serde_json::from_str(include_str!("../../tests/fixtures/codex_catalog.json")).expect("fixture");
        for case in fixture.as_array().expect("cases") {
            let got = parse_catalog(&case["input"]);
            match &case["expected"] {
                Value::Null => assert!(got.is_err(), "{}", case["input"]),
                expected => {
                    let got = got.expect("valid catalog");
                    assert_eq!(&serde_json::to_value(&got).expect("json"), expected, "{}", case["input"]);
                    let overrides: Vec<Value> = got.iter().map(|m| Value::Object(capability_overrides(m))).collect();
                    assert_eq!(Value::Array(overrides), case["overrides"]);
                }
            }
        }
    }

    #[test]
    fn validates_model_settings() {
        let models = parse_catalog(&json!({"models": [{"slug": "m", "display_name": "M", "visibility": "list",
            "supported_reasoning_levels": [{"effort": "low"}]}]}))
        .expect("catalog");
        let cfg = |v: Value| v.as_object().cloned().unwrap_or_default();
        let ok = |c: Value| validate_model(&models, "m", &cfg(c), |_| true);
        assert!(ok(json!({"LLM_REASONING_EFFORT": "LOW", "LLM_REASONING_BUDGET_TOKENS": "0"})).is_ok());
        assert!(ok(json!({"LLM_REASONING_EFFORT": "high"})).is_err());
        assert!(ok(json!({"LLM_REASONING_BUDGET_TOKENS": 100})).is_err());
        assert!(ok(json!({"LLM_CONTEXT_WINDOW": "-1"})).is_err());
        assert!(ok(json!({"LLM_CONTEXT_WINDOW": "1000"})).is_ok());
        assert!(validate_model(&models, "x", &Map::new(), |_| true).is_err());
        assert!(validate_model(&models, "m", &cfg(json!({"LLM_GENERATION_PROFILE": "model_max"})), |_| false).is_err());
    }
}
