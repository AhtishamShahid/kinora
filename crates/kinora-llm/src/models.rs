//! Bundled model metadata (port of `llmai/models.py`).
//!
//! The catalog is llmai's models.dev snapshot reduced to the fields the
//! lookups read (`tools/llm/compact_models.py`), gzip-compressed into the
//! binary and parsed on first use.

use std::io::Read as _;
use std::sync::OnceLock;

use serde_json::Value;

/// `DEFAULT_CONTEXT_WINDOW`.
pub const DEFAULT_CONTEXT_WINDOW: i64 = 4_000;

static DATA: &[u8] = include_bytes!("../data/models.json.gz");

/// One model entry.
#[derive(Debug)]
pub struct ModelRecord {
    pub key: String,
    id: Option<String>,
    name: Option<String>,
    pub context: Option<Value>,
    pub output: Option<Value>,
    pub reasoning: Value,
    pub tool_call: Value,
    pub reasoning_options: Value,
    pub interleaved: Value,
    pub last_updated: Value,
}

impl ModelRecord {
    #[must_use]
    pub fn id(&self) -> &str {
        self.id.as_deref().unwrap_or(&self.key)
    }

    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_else(|| self.id())
    }
}

/// One provider entry.
#[derive(Debug)]
pub struct ProviderRecord {
    pub key: String,
    id: Option<String>,
    name: Option<String>,
    pub models: Vec<ModelRecord>,
}

impl ProviderRecord {
    #[must_use]
    pub fn id(&self) -> &str {
        self.id.as_deref().unwrap_or(&self.key)
    }

    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_else(|| self.id())
    }
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

fn catalog() -> &'static [ProviderRecord] {
    static CATALOG: OnceLock<Vec<ProviderRecord>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut raw = Vec::new();
        if flate2::read::GzDecoder::new(DATA).read_to_end(&mut raw).is_err() {
            return Vec::new();
        }
        let Ok(Value::Array(providers)) = serde_json::from_slice::<Value>(&raw) else {
            return Vec::new();
        };
        providers
            .into_iter()
            .filter_map(|p| {
                let Value::Array(p) = p else { return None };
                let models = p.get(3).and_then(Value::as_array)?;
                Some(ProviderRecord {
                    key: opt_str(p.first())?,
                    id: opt_str(p.get(1)),
                    name: opt_str(p.get(2)),
                    models: models
                        .iter()
                        .filter_map(|m| {
                            let m = m.as_array()?;
                            let field = |i: usize| m.get(i).cloned().unwrap_or(Value::Null);
                            let nonnull = |i: usize| m.get(i).filter(|v| !v.is_null()).cloned();
                            Some(ModelRecord {
                                key: opt_str(m.first())?,
                                id: opt_str(m.get(1)),
                                name: opt_str(m.get(2)),
                                context: nonnull(3),
                                output: nonnull(4),
                                reasoning: field(5),
                                tool_call: field(6),
                                reasoning_options: field(7),
                                interleaved: field(8),
                                last_updated: field(9),
                            })
                        })
                        .collect(),
                })
            })
            .collect()
    })
}

/// `_normalize`: `str(value).strip().casefold()`.
#[must_use]
pub fn normalize(value: &str) -> String {
    let lower = value.trim().to_lowercase();
    if lower.contains('ß') { lower.replace('ß', "ss") } else { lower }
}

/// `MODELS_DEV_PROVIDER_ALIASES`.
fn alias(provider: &str) -> &str {
    match provider {
        "bedrock" => "amazon-bedrock",
        "chatgpt" | "codex" => "openai",
        "fireworks" => "fireworks-ai",
        "together" => "togetherai",
        "vertex" => "google-vertex",
        other => other,
    }
}

fn provider_matches(p: &ProviderRecord, wanted: Option<&str>) -> bool {
    let Some(wanted) = wanted else { return true };
    let wanted = normalize(wanted);
    let wanted = alias(&wanted);
    wanted == normalize(&p.key) || wanted == normalize(p.id()) || wanted == normalize(p.name())
}

/// Cheap pre-check: every candidate ends with the model id or name, so a
/// wanted string that ends with neither cannot match (ASCII, untrimmed
/// values only; anything else takes the full comparison).
fn may_match(wanted: &str, s: &str) -> bool {
    if !s.is_ascii() || s.trim() != s {
        return true;
    }
    let (w, n) = (wanted.as_bytes(), s.as_bytes());
    w.len() >= n.len() && w[w.len() - n.len()..].eq_ignore_ascii_case(n)
}

fn exact_match(p: &ProviderRecord, m: &ModelRecord, wanted: &str) -> bool {
    let (pid, pname, mid, mname) = (p.id(), p.name(), m.id(), m.name());
    if !may_match(wanted, mid) && !may_match(wanted, mname) {
        return false;
    }
    let candidates = [
        mid.to_owned(),
        mname.to_owned(),
        format!("{pid}:{mid}"),
        format!("{pid}/{mid}"),
        format!("{pname}:{mid}"),
        format!("{pname}/{mid}"),
        format!("{pid}:{mname}"),
        format!("{pid}/{mname}"),
    ];
    candidates.iter().any(|c| normalize(c) == wanted)
}

/// A matched model with its provider.
#[derive(Debug, Clone, Copy)]
pub struct ModelMatch {
    pub provider: &'static ProviderRecord,
    pub model: &'static ModelRecord,
}

impl ModelMatch {
    /// `provider_id:model_id`.
    #[must_use]
    pub fn reference(&self) -> String {
        format!("{}:{}", self.provider.id(), self.model.id())
    }

    /// `context_window` (validated `limit.context`, else the default).
    #[must_use]
    pub fn context_window(&self) -> i64 {
        match &self.model.context {
            Some(Value::Number(n)) => n.as_i64().filter(|c| *c > 0).unwrap_or(DEFAULT_CONTEXT_WINDOW),
            _ => DEFAULT_CONTEXT_WINDOW,
        }
    }
}

/// `query_models(reference, provider=..., exact=True)`.
#[must_use]
pub fn exact_matches(reference: &str, provider: Option<&str>) -> Vec<ModelMatch> {
    if reference.trim().is_empty() {
        return Vec::new();
    }
    let wanted = normalize(reference);
    let mut out = Vec::new();
    for p in catalog() {
        if !provider_matches(p, provider) {
            continue;
        }
        for m in &p.models {
            if exact_match(p, m, &wanted) {
                out.push(ModelMatch { provider: p, model: m });
            }
        }
    }
    out
}

/// Why `get_model_metadata` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupError {
    NotFound,
    Ambiguous(Vec<String>),
}

/// `get_model_metadata`: one model by ID, name or provider-qualified
/// reference.
pub fn get_model_metadata(reference: &str, provider: Option<&str>) -> Result<ModelMatch, LookupError> {
    let matches = exact_matches(reference, provider);
    match matches.len() {
        0 => Err(LookupError::NotFound),
        1 => Ok(matches[0]),
        _ => {
            let mut refs: Vec<String> = matches.iter().map(ModelMatch::reference).collect();
            refs.sort();
            Err(LookupError::Ambiguous(refs))
        }
    }
}

fn candidates(reference: &str) -> Vec<&str> {
    let mut out = vec![reference];
    if reference.to_lowercase().starts_with("models/")
        && let Some((_, rest)) = reference.split_once('/')
    {
        out.push(rest);
    }
    out
}

/// `get_model_metadata` with the Google `models/` prefix fallback used by
/// capability lookups.
#[must_use]
pub fn lookup(model: &str, provider: Option<&str>) -> Option<ModelMatch> {
    candidates(model).into_iter().find_map(|c| get_model_metadata(c, provider).ok())
}

/// `get_context_window`.
#[must_use]
pub fn get_context_window(reference: &str, provider: Option<&str>, default: i64) -> i64 {
    for candidate in candidates(reference) {
        if let Ok(m) = get_model_metadata(candidate, provider) {
            return m.context_window();
        }
        if provider.is_some() {
            let mut windows: Vec<i64> = exact_matches(candidate, None).iter().map(ModelMatch::context_window).collect();
            windows.sort_unstable();
            windows.dedup();
            if windows.len() == 1 {
                return windows[0];
            }
        }
    }
    default
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups() {
        let m = lookup("gpt-4.1", Some("openai")).expect("gpt-4.1");
        assert_eq!(m.model.output, Some(serde_json::json!(32768)));
        assert!(lookup("models/gemini-2.5-flash", Some("google")).is_some());
        assert!(lookup("us.anthropic.claude-haiku-4-5-20251001-v1:0", Some("bedrock")).is_some());
        assert!(matches!(get_model_metadata("gpt-4.1", None), Err(LookupError::Ambiguous(_))));
        assert_eq!(get_context_window("nope-model", Some("openai"), DEFAULT_CONTEXT_WINDOW), 4000);
        assert_eq!(get_context_window("gpt-4.1", Some("openai"), 4000), 1_047_576);
    }
}
