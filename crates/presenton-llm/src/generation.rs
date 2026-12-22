//! Generation defaults, reasoning controls and model capabilities (port of
//! `llmai/shared/{generation,reasoning}.py` and `llmai/capabilities.py`).

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::error::{LlmError, Result};
use crate::models;

/// `ReasoningEffortValue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Default,
}

impl Effort {
    pub const RANK: [&'static str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
            Self::Default => "default",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "none" => Self::None,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::Xhigh,
            "max" => Self::Max,
            "default" => Self::Default,
            _ => return None,
        })
    }
}

/// `ReasoningSummary`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Summary {
    Auto,
    Concise,
    Detailed,
}

impl Summary {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Concise => "concise",
            Self::Detailed => "detailed",
        }
    }
}

/// `ReasoningTraceMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraceMode {
    #[default]
    Auto,
    Summary,
    Full,
    None,
}

/// `ReasoningHistoryMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryMode {
    #[default]
    ProviderDefault,
    Disabled,
    Interleaved,
    Preserved,
}

/// `ReasoningEffort`: the low-level per-request reasoning parameters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReasoningEffort {
    pub effort: Option<Effort>,
    pub tokens: Option<i64>,
    pub summary: Option<Summary>,
    pub include_trace: Option<bool>,
}

const F_ENABLED: u8 = 1;
const F_EFFORT: u8 = 2;
const F_BUDGET: u8 = 4;
const F_TRACE: u8 = 8;
const F_HISTORY: u8 = 16;

/// `ReasoningConfig`: provider-neutral thinking controls.
///
/// Like pydantic's `model_fields_set`, the config remembers which fields
/// were set explicitly: only those override the client defaults.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReasoningConfig {
    enabled: Option<bool>,
    effort: Option<Effort>,
    budget_tokens: Option<i64>,
    trace: TraceMode,
    history: HistoryMode,
    set: u8,
}

impl ReasoningConfig {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn enabled(mut self, v: Option<bool>) -> Self {
        self.enabled = v;
        self.set |= F_ENABLED;
        self
    }

    #[must_use]
    pub fn effort(mut self, v: Option<Effort>) -> Self {
        self.effort = v;
        self.set |= F_EFFORT;
        self
    }

    #[must_use]
    pub fn budget_tokens(mut self, v: Option<i64>) -> Self {
        self.budget_tokens = v;
        self.set |= F_BUDGET;
        self
    }

    #[must_use]
    pub fn trace(mut self, v: TraceMode) -> Self {
        self.trace = v;
        self.set |= F_TRACE;
        self
    }

    #[must_use]
    pub fn history(mut self, v: HistoryMode) -> Self {
        self.history = v;
        self.set |= F_HISTORY;
        self
    }

    /// The pydantic validator.
    pub fn validate(&self) -> Result<()> {
        if self.budget_tokens.is_some_and(|b| b < 0) {
            return Err(LlmError::value_error("budget_tokens must be greater than or equal to 0"));
        }
        if self.enabled == Some(false) {
            if self.budget_tokens.is_some_and(|b| b != 0) {
                return Err(LlmError::value_error("reasoning budget cannot be set when reasoning is disabled"));
            }
            if !matches!(self.effort, None | Some(Effort::None | Effort::Default)) {
                return Err(LlmError::value_error("reasoning effort cannot be enabled when reasoning is disabled"));
            }
        }
        if self.enabled == Some(true) && self.effort == Some(Effort::None) {
            return Err(LlmError::value_error("reasoning effort 'none' conflicts with enabled=True"));
        }
        Ok(())
    }

    #[must_use]
    pub fn get_enabled(&self) -> Option<bool> {
        self.enabled
    }

    #[must_use]
    pub fn get_effort(&self) -> Option<Effort> {
        self.effort
    }

    #[must_use]
    pub fn get_budget_tokens(&self) -> Option<i64> {
        self.budget_tokens
    }

    #[must_use]
    pub fn get_trace(&self) -> TraceMode {
        self.trace
    }

    #[must_use]
    pub fn get_history(&self) -> HistoryMode {
        self.history
    }

    /// `bool(model_fields_set)`.
    #[must_use]
    pub fn has_explicit_fields(&self) -> bool {
        self.set != 0
    }
}

/// `GenerationProfile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    Fast,
    #[default]
    Balanced,
    Deep,
    ModelMax,
}

impl Profile {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "fast" => Self::Fast,
            "balanced" => Self::Balanced,
            "deep" => Self::Deep,
            "model_max" => Self::ModelMax,
            _ => return None,
        })
    }
}

/// `ValidationMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ValidationMode {
    #[default]
    Adaptive,
    Strict,
    Off,
}

/// `CapabilityStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilityStatus {
    Supported,
    Unsupported,
    #[default]
    Unknown,
}

/// `CapabilitySource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilitySource {
    Application,
    Live,
    Bundled,
    Inferred,
    #[default]
    Unknown,
}

/// `CapabilityValue`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Capability {
    pub status: CapabilityStatus,
    pub value: Value,
    pub source: CapabilitySource,
    pub fresh: bool,
}

impl Capability {
    fn from_value(value: Value, source: CapabilitySource) -> Self {
        match value {
            Value::Bool(b) => Self {
                status: if b { CapabilityStatus::Supported } else { CapabilityStatus::Unsupported },
                value: Value::Bool(b),
                source,
                fresh: false,
            },
            Value::Null => Self::default(),
            v => Self { status: CapabilityStatus::Supported, value: v, source, fresh: false },
        }
    }

    /// `supported`: tri-state.
    #[must_use]
    pub fn supported(&self) -> Option<bool> {
        match self.status {
            CapabilityStatus::Supported => Some(true),
            CapabilityStatus::Unsupported => Some(false),
            CapabilityStatus::Unknown => None,
        }
    }

    /// Positive integer value (`isinstance(v, int) and v > 0`).
    #[must_use]
    pub fn positive_int(&self) -> Option<i64> {
        match &self.value {
            Value::Number(n) => n.as_i64().filter(|v| *v > 0),
            _ => None,
        }
    }

    fn set_live(&mut self, value: Value) {
        match &value {
            Value::Bool(b) => {
                self.status = if *b { CapabilityStatus::Supported } else { CapabilityStatus::Unsupported };
            }
            Value::Null => {}
            _ => self.status = CapabilityStatus::Supported,
        }
        self.value = value;
        self.source = CapabilitySource::Live;
        self.fresh = true;
    }
}

/// `ModelCapabilities`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelCapabilities {
    pub provider: Option<String>,
    pub model: String,
    pub max_output_tokens: Capability,
    pub reasoning: Capability,
    pub reasoning_levels: Capability,
    pub reasoning_budget: Capability,
    pub reasoning_interleaved: Capability,
    pub tool_call: Capability,
    pub parallel_tool_calls: Capability,
    pub streaming_tool_calls: Capability,
    /// `raw["reasoning_options"]`.
    pub reasoning_options: Value,
    /// `raw["last_updated"]`.
    pub last_updated: Value,
    /// Whether bundled metadata was found (`bool(raw)`).
    pub has_metadata: bool,
}

impl ModelCapabilities {
    /// `reasoning_levels.value` as strings (empty if not a list).
    #[must_use]
    pub fn levels(&self) -> Vec<String> {
        match &self.reasoning_levels.value {
            Value::Array(items) => items.iter().map(py_str).collect(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn budget_limits(&self) -> Option<&Map<String, Value>> {
        self.reasoning_budget.value.as_object()
    }
}

fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Null => "None".to_owned(),
        other => other.to_string(),
    }
}

/// Application capability overrides (`capability_overrides`): keys are
/// `provider:model`, `provider/model` or `model`.
pub type CapabilityOverrides = HashMap<String, Map<String, Value>>;

/// `get_model_capabilities` (bundled metadata + application overrides).
#[must_use]
pub fn get_model_capabilities(
    model: &str,
    provider: Option<&str>,
    overrides: Option<&CapabilityOverrides>,
) -> ModelCapabilities {
    let found = models::lookup(model, provider);
    let empty = Map::new();
    let override_map: &Map<String, Value> = overrides
        .and_then(|o| {
            let mut cands = Vec::new();
            if let Some(p) = provider.filter(|p| !p.is_empty()) {
                cands.push(format!("{p}:{model}"));
                cands.push(format!("{p}/{model}"));
            }
            cands.push(model.to_owned());
            cands.iter().find_map(|c| o.get(c))
        })
        .unwrap_or(&empty);
    let source = if found.is_some() { CapabilitySource::Bundled } else { CapabilitySource::Unknown };
    let rec = found.map(|m| m.model);
    let reasoning_options = rec.map_or(Value::Null, |r| r.reasoning_options.clone());
    let mut levels: Vec<Value> = Vec::new();
    let mut budget: Option<Map<String, Value>> = None;
    if let Value::Array(options) = &reasoning_options {
        for option in options {
            let Value::Object(o) = option else { continue };
            let ty = o.get("type").and_then(Value::as_str);
            if ty == Some("effort")
                && let Some(Value::Array(values)) = o.get("values")
            {
                levels.extend(values.iter().map(|v| Value::String(py_str(v))));
            }
            if ty == Some("budget_tokens") {
                let mut b = Map::new();
                for key in ["min", "max"] {
                    if let Some(Value::Number(n)) = o.get(key)
                        && let Some(i) = n.as_i64()
                    {
                        b.insert(key.to_owned(), Value::from(i));
                    }
                }
                budget = Some(b);
            }
        }
    }
    let mut levels_inferred = false;
    if budget.is_some() && levels.is_empty() {
        levels = ["minimal", "low", "medium", "high", "xhigh", "max"].iter().map(|s| Value::from(*s)).collect();
        levels_inferred = true;
    }
    let metadata_value = |key: &str| -> Value {
        let Some(r) = rec else { return Value::Null };
        match key {
            "reasoning" => r.reasoning.clone(),
            "tool_call" => r.tool_call.clone(),
            "max_output_tokens" => r.output.clone().unwrap_or(Value::Null),
            _ => Value::Null,
        }
    };
    let selected = |key: &str, fallback: Value| -> Capability {
        if let Some(v) = override_map.get(key) {
            return Capability::from_value(v.clone(), CapabilitySource::Application);
        }
        let v = metadata_value(key);
        Capability::from_value(if v.is_null() { fallback } else { v }, source)
    };
    let mut reasoning_levels =
        selected("reasoning_levels", if levels.is_empty() { Value::Null } else { Value::Array(levels) });
    if levels_inferred && !override_map.contains_key("reasoning_levels") {
        reasoning_levels.source = CapabilitySource::Inferred;
    }
    ModelCapabilities {
        provider: provider.map(str::to_owned).or_else(|| found.map(|m| m.provider.id().to_owned())),
        model: model.to_owned(),
        max_output_tokens: selected("max_output_tokens", Value::Null),
        reasoning: selected("reasoning", Value::Null),
        reasoning_levels,
        reasoning_budget: selected("reasoning_budget", budget.map_or(Value::Null, Value::Object)),
        reasoning_interleaved: selected("reasoning_interleaved", rec.map_or(Value::Null, |r| r.interleaved.clone())),
        tool_call: selected("tool_call", Value::Null),
        parallel_tool_calls: selected("parallel_tool_calls", Value::Null),
        streaming_tool_calls: selected("streaming_tool_calls", Value::Null),
        reasoning_options,
        last_updated: rec.map_or(Value::Null, |r| r.last_updated.clone()),
        has_metadata: found.is_some(),
    }
}

impl ModelCapabilities {
    /// Apply live-discovered values (`BaseClient.get_model_capabilities`).
    pub(crate) fn apply_live(&mut self, live: &Map<String, Value>, app_override: &Map<String, Value>) {
        for (key, value) in live {
            if app_override.contains_key(key) {
                continue;
            }
            let target = match key.as_str() {
                "max_output_tokens" => &mut self.max_output_tokens,
                "reasoning" => &mut self.reasoning,
                "reasoning_levels" => &mut self.reasoning_levels,
                "reasoning_budget" => &mut self.reasoning_budget,
                "reasoning_interleaved" => &mut self.reasoning_interleaved,
                "tool_call" => &mut self.tool_call,
                "parallel_tool_calls" => &mut self.parallel_tool_calls,
                "streaming_tool_calls" => &mut self.streaming_tool_calls,
                _ => continue,
            };
            target.set_live(value.clone());
        }
    }

    /// `_bundled_capabilities_are_stale`.
    pub(crate) fn is_stale(&self, max_age_days: i64) -> bool {
        let Value::String(updated) = &self.last_updated else { return true };
        let Some(date) = parse_iso_date(updated) else { return true };
        let today = chrono::Utc::now().date_naive();
        (today - date).num_days() > max_age_days
    }
}

fn parse_iso_date(s: &str) -> Option<chrono::NaiveDate> {
    let head = s.get(..10)?;
    let date = chrono::NaiveDate::parse_from_str(head, "%Y-%m-%d").ok()?;
    let rest = &s[10..];
    if rest.is_empty() || rest.starts_with(['T', ' ']) {
        Some(date)
    } else {
        None
    }
}

/// `GenerationDefaults`: per-client generation policy.
#[derive(Debug, Clone)]
pub struct GenerationDefaults {
    pub profile: Profile,
    pub max_output_tokens: Option<i64>,
    pub max_output_tokens_cap: Option<i64>,
    pub reasoning: ReasoningConfig,
    pub validation: ValidationMode,
    pub discover_capabilities: bool,
    pub discovery_success_ttl_seconds: u64,
    pub discovery_failure_ttl_seconds: u64,
    pub bundled_metadata_max_age_days: i64,
    pub capability_overrides: CapabilityOverrides,
}

impl Default for GenerationDefaults {
    fn default() -> Self {
        Self {
            profile: Profile::Balanced,
            max_output_tokens: None,
            max_output_tokens_cap: None,
            reasoning: ReasoningConfig::default(),
            validation: ValidationMode::Adaptive,
            discover_capabilities: true,
            discovery_success_ttl_seconds: 3600,
            discovery_failure_ttl_seconds: 300,
            bundled_metadata_max_age_days: 7,
            capability_overrides: HashMap::new(),
        }
    }
}

/// `GenerationWarning`.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationWarning {
    pub code: &'static str,
    pub message: String,
    pub parameter: &'static str,
}

/// `PreparedGeneration`.
#[derive(Debug, Clone)]
pub struct PreparedGeneration {
    pub model: String,
    pub provider: Option<String>,
    pub max_output_tokens: i64,
    pub reasoning: ReasoningConfig,
    pub capabilities: ModelCapabilities,
    pub warnings: Vec<GenerationWarning>,
    pub max_output_tokens_explicit: bool,
    pub reasoning_explicit: bool,
    pub reasoning_summary: Option<Summary>,
    pub include_trace: Option<bool>,
}

impl PreparedGeneration {
    /// `reasoning_effort` property: the provider-level parameters, or `None`
    /// when nothing about reasoning was requested.
    #[must_use]
    pub fn reasoning_effort(&self) -> Option<ReasoningEffort> {
        let c = &self.reasoning;
        if c.enabled.is_none() && c.effort.is_none() && c.budget_tokens.is_none() && c.trace == TraceMode::Auto {
            return None;
        }
        let effort = if c.enabled == Some(false) { Some(Effort::None) } else { c.effort };
        Some(ReasoningEffort {
            effort,
            tokens: c.budget_tokens,
            summary: self.reasoning_summary,
            include_trace: self.include_trace,
        })
    }
}

/// Inputs of `prepare_generation`.
#[derive(Debug, Clone, Default)]
pub struct GenerationParams<'a> {
    pub profile: Option<Profile>,
    pub max_tokens: Option<i64>,
    pub max_output_tokens: Option<i64>,
    pub reasoning: Option<&'a ReasoningConfig>,
    pub reasoning_effort: Option<&'a ReasoningEffort>,
    pub tools_requested: bool,
}

fn profile_limit(profile: Profile, advertised: Option<i64>) -> i64 {
    match (profile, advertised) {
        (Profile::Fast, Some(a)) => a.min(4_096),
        (Profile::Fast, None) => 4_096,
        (Profile::Deep, Some(a)) => a.min(65_536),
        (Profile::Deep | Profile::ModelMax, None) => 32_768,
        (Profile::ModelMax, Some(a)) => a,
        (Profile::Balanced, Some(a)) => a.min(32_768),
        (Profile::Balanced, None) => 8_192,
    }
}

fn merge_reasoning(
    base: &ReasoningConfig,
    explicit: Option<&ReasoningConfig>,
    legacy: Option<&ReasoningEffort>,
    profile: Profile,
) -> ReasoningConfig {
    let mut r = base.clone();
    if profile == Profile::Fast && r.enabled.is_none() {
        r.enabled = Some(false);
    } else if profile == Profile::Deep && r.enabled.is_none() {
        r.enabled = Some(true);
        r.effort = r.effort.or(Some(Effort::High));
    }
    if let Some(l) = legacy {
        if let Some(e) = l.effort {
            r.effort = Some(e);
            r.enabled = Some(e != Effort::None);
        }
        if let Some(t) = l.tokens {
            r.budget_tokens = Some(t);
            r.enabled = Some(t > 0);
        }
    }
    if let Some(e) = explicit {
        if e.set & F_ENABLED != 0 {
            r.enabled = e.enabled;
        }
        if e.set & F_EFFORT != 0 {
            r.effort = e.effort;
        }
        if e.set & F_BUDGET != 0 {
            r.budget_tokens = e.budget_tokens;
        }
        if e.set & F_TRACE != 0 {
            r.trace = e.trace;
        }
        if e.set & F_HISTORY != 0 {
            r.history = e.history;
        }
    }
    r
}

fn bint(map: &Map<String, Value>, key: &str, default: i64) -> i64 {
    match map.get(key) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(default),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => default,
    }
}

/// `prepare_generation`: resolve output limits and reasoning controls.
#[allow(clippy::too_many_lines)]
pub fn prepare_generation(
    model: &str,
    provider: Option<&str>,
    defaults: &GenerationDefaults,
    params: &GenerationParams<'_>,
    capabilities: ModelCapabilities,
) -> Result<PreparedGeneration> {
    if params.max_tokens.is_some() && params.max_output_tokens.is_some() {
        return Err(LlmError::value_error("Pass only one of max_tokens or max_output_tokens"));
    }
    if params.max_tokens.is_some_and(|m| m <= 0) {
        return Err(LlmError::value_error("max_tokens must be greater than zero"));
    }
    let profile = params.profile.unwrap_or(defaults.profile);
    let advertised = capabilities.max_output_tokens.positive_int();
    let explicit_max = params.max_output_tokens.or(params.max_tokens);
    let mut resolved_max =
        explicit_max.filter(|m| *m != 0).or(defaults.max_output_tokens).unwrap_or_else(|| profile_limit(profile, advertised));
    if let Some(cap) = defaults.max_output_tokens_cap {
        resolved_max = resolved_max.min(cap);
    }
    let mut warnings = Vec::new();
    let mut warn = |code: &'static str, message: String, parameter: &'static str| {
        warnings.push(GenerationWarning { code, message, parameter });
    };
    if let Some(a) = advertised
        && resolved_max > a
    {
        let message =
            format!("Requested {resolved_max} output tokens but bundled metadata advertises a maximum of {a}.");
        match defaults.validation {
            ValidationMode::Strict => return Err(LlmError::value_error(message)),
            ValidationMode::Adaptive => warn("output_limit_exceeds_metadata", message, "max_output_tokens"),
            ValidationMode::Off => {}
        }
    }
    let mut r = merge_reasoning(&defaults.reasoning, params.reasoning, params.reasoning_effort, profile);
    let reasoning_explicit =
        params.reasoning.is_some_and(ReasoningConfig::has_explicit_fields) || params.reasoning_effort.is_some();
    let levels = capabilities.levels();
    match r.effort {
        Some(Effort::Default) => r.effort = None,
        Some(requested) if !levels.is_empty() && (r.enabled != Some(false) || requested != Effort::None) => {
            let value = requested.as_str();
            if !levels.iter().any(|l| l == value) {
                let message = format!(
                    "Reasoning effort {} is not advertised for {}; supported levels are {}.",
                    py_repr(value),
                    py_repr(model),
                    py_list_repr(&levels)
                );
                match defaults.validation {
                    ValidationMode::Strict => return Err(LlmError::value_error(message)),
                    ValidationMode::Adaptive => {
                        let rank_of = |s: &str| Effort::RANK.iter().position(|x| *x == s);
                        let requested_rank = rank_of(value).unwrap_or(0);
                        let distance = |l: &String| match rank_of(l) {
                            Some(i) => i.abs_diff(requested_rank),
                            None => Effort::RANK.len(),
                        };
                        let mut nearest = &levels[0];
                        for l in &levels[1..] {
                            if distance(l) < distance(nearest) {
                                nearest = l;
                            }
                        }
                        r.effort = Effort::parse(nearest);
                        warn(
                            "reasoning_effort_adapted",
                            format!("{message} Using {}.", py_repr(nearest)),
                            "reasoning.effort",
                        );
                    }
                    ValidationMode::Off => {}
                }
            }
        }
        _ => {}
    }
    let budget_limits = capabilities.budget_limits().filter(|m| !m.is_empty()).cloned();
    let supports_toggle = capabilities
        .reasoning_options
        .as_array()
        .is_some_and(|opts| opts.iter().any(|o| o.get("type").and_then(Value::as_str) == Some("toggle")));
    let mandatory = capabilities.reasoning.supported() == Some(true)
        && !supports_toggle
        && ((!levels.is_empty() && !levels.iter().any(|l| l == "none"))
            || budget_limits.as_ref().is_some_and(|b| bint(b, "min", 0) > 0));
    if r.enabled == Some(false) && mandatory {
        let message = format!("Model {} does not advertise a way to disable reasoning.", py_repr(model));
        if defaults.validation == ValidationMode::Strict && reasoning_explicit {
            return Err(LlmError::value_error(message));
        }
        if defaults.validation == ValidationMode::Adaptive {
            r.enabled = Some(true);
            if let Some(first) = levels.first() {
                r.effort = Effort::parse(first);
            } else if let Some(b) = &budget_limits {
                r.budget_tokens = Some(bint(b, "min", 1024));
            }
            warn("reasoning_cannot_be_disabled", message, "reasoning.enabled");
        }
    }
    if r.enabled == Some(true)
        && r.budget_tokens.is_none()
        && r.effort.is_none()
        && let Some(b) = &budget_limits
    {
        let desired = if profile == Profile::Deep { 16_384 } else { 4_096 };
        let minimum = bint(b, "min", 0);
        let maximum = bint(b, "max", desired);
        r.budget_tokens = Some(minimum.max(desired.min(maximum)));
    }
    if r.enabled == Some(true) && capabilities.reasoning.supported() == Some(false) {
        let message = format!("Model {} is marked as not supporting reasoning.", py_repr(model));
        match defaults.validation {
            ValidationMode::Strict => return Err(LlmError::value_error(message)),
            ValidationMode::Adaptive => warn("reasoning_not_supported", message, "reasoning"),
            ValidationMode::Off => {}
        }
    }
    if params.tools_requested && capabilities.tool_call.supported() == Some(false) {
        let message = format!("Model {} is marked as not supporting tool calls.", py_repr(model));
        match defaults.validation {
            ValidationMode::Strict => return Err(LlmError::value_error(message)),
            ValidationMode::Adaptive => warn("tool_call_not_supported", message, "tools"),
            ValidationMode::Off => {}
        }
    }
    if let Some(budget) = r.budget_tokens {
        let maximum_budget = (resolved_max - 1_024).max(0);
        if budget > maximum_budget {
            let message = "reasoning budget must leave at least 1024 tokens for visible output";
            if reasoning_explicit || defaults.validation == ValidationMode::Strict {
                return Err(LlmError::value_error(message));
            }
            r.budget_tokens = Some(maximum_budget);
            warn("reasoning_budget_clamped", message.to_owned(), "reasoning.budget_tokens");
        }
    }
    let legacy = params.reasoning_effort;
    let reasoning_summary = legacy.and_then(|l| l.summary).or(match r.trace {
        TraceMode::Auto => Some(Summary::Auto),
        TraceMode::Summary => Some(Summary::Concise),
        TraceMode::Full => Some(Summary::Detailed),
        TraceMode::None => None,
    });
    let include_trace = legacy.and_then(|l| l.include_trace).or(Some(r.trace != TraceMode::None));
    Ok(PreparedGeneration {
        model: model.to_owned(),
        provider: provider.map(str::to_owned),
        max_output_tokens: resolved_max,
        reasoning: r,
        capabilities,
        warnings,
        max_output_tokens_explicit: explicit_max.is_some(),
        reasoning_explicit,
        reasoning_summary,
        include_trace,
    })
}

/// Python `repr(str)` (single quotes unless the text contains one).
#[must_use]
pub fn py_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn py_list_repr(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|s| py_repr(s)).collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_profiles() {
        let defaults = GenerationDefaults::default();
        let caps = get_model_capabilities("gpt-4.1", Some("openai"), None);
        let p = prepare_generation("gpt-4.1", Some("openai"), &defaults, &GenerationParams::default(), caps)
            .expect("prepare");
        assert_eq!(p.max_output_tokens, 32_768);
        assert!(p.reasoning_effort().is_none());
        let caps = get_model_capabilities("unknown-model", Some("openai"), None);
        let p = prepare_generation("unknown-model", Some("openai"), &defaults, &GenerationParams::default(), caps)
            .expect("prepare");
        assert_eq!(p.max_output_tokens, 8_192);
    }
}
