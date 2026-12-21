//! Reply scripts: ordered rules, first match wins.
//!
//! ```json
//! { "rules": [
//!   { "user": "(?i)outline", "reply": { "text": "{\"slides\": []}" } },
//!   { "system": "chat assistant", "times": 1,
//!     "reply": { "tool_calls": [{ "name": "getSlideAtIndex", "arguments": { "index": 0 } }] } },
//!   { "schema_title": "PresentationOutline", "reply": { "json": { "slides": [] } } }
//! ] }
//! ```
//! `times` limits how many requests a rule answers (useful for tool loops:
//! first a tool call, then a final text answer).

use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub enum Reply {
    Text(String),
    ToolCalls(Vec<ToolCall>),
    SmartDeck,
    SingletonClusters,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolCall {
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Deserialize)]
struct RawScript {
    rules: Vec<RawRule>,
}

#[derive(Deserialize)]
struct RawRule {
    user: Option<String>,
    system: Option<String>,
    schema_title: Option<String>,
    times: Option<u64>,
    reply: RawReply,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawReply {
    Text(String),
    Json(Value),
    ToolCalls(Vec<ToolCall>),
    /// Generate a Smart-mode deck sized from the prompt (see `smart.rs`).
    SmartDeck(#[allow(dead_code)] bool),
    /// One similarity group per component listed in the user JSON (`{"components": [..]}`).
    SingletonClusters(#[allow(dead_code)] bool),
}

struct Rule {
    user: Option<Regex>,
    system: Option<Regex>,
    schema_title: Option<String>,
    times: Option<u64>,
    used: AtomicU64,
    reply: Reply,
}

#[derive(Default)]
pub struct Script {
    rules: Vec<Rule>,
}

impl Script {
    pub fn load(path: &Path) -> Result<Self> {
        let raw: RawScript = serde_json::from_str(
            &std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?,
        )?;
        let rules = raw
            .rules
            .into_iter()
            .map(|r| {
                Ok(Rule {
                    user: r.user.as_deref().map(Regex::new).transpose()?,
                    system: r.system.as_deref().map(Regex::new).transpose()?,
                    schema_title: r.schema_title,
                    times: r.times,
                    used: AtomicU64::new(0),
                    reply: match r.reply {
                        RawReply::Text(t) => Reply::Text(t),
                        RawReply::Json(v) => Reply::Text(v.to_string()),
                        RawReply::ToolCalls(c) => Reply::ToolCalls(c),
                        RawReply::SmartDeck(_) => Reply::SmartDeck,
                        RawReply::SingletonClusters(_) => Reply::SingletonClusters,
                    },
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self { rules })
    }

    pub fn select(&self, user: &str, system: &str, schema: Option<&Value>) -> Option<Reply> {
        let title = schema.and_then(|s| s.get("title")).and_then(Value::as_str);
        self.rules.iter().find_map(|r| {
            let matches = r.user.as_ref().is_none_or(|re| re.is_match(user))
                && r.system.as_ref().is_none_or(|re| re.is_match(system))
                && r.schema_title.as_deref().is_none_or(|t| Some(t) == title);
            if !matches {
                return None;
            }
            let n = r.used.fetch_add(1, Ordering::SeqCst);
            if r.times.is_some_and(|max| n >= max) {
                return None;
            }
            Some(match &r.reply {
                Reply::SmartDeck => Reply::Text(crate::smart::deck(user)),
                Reply::SingletonClusters => {
                    let n = serde_json::from_str::<Value>(user)
                        .ok()
                        .and_then(|v| v.get("components").and_then(Value::as_array).map(Vec::len))
                        .unwrap_or(0);
                    let groups: Vec<Value> = (0..n).map(|i| json!({ "indices": [i] })).collect();
                    Reply::Text(json!({ "similar_components": groups }).to_string())
                }
                other => other.clone(),
            })
        })
    }
}

/// Chat Completions `tool_calls` array for a scripted reply.
pub fn chat_tool_calls(calls: &[ToolCall]) -> Value {
    Value::Array(
        calls
            .iter()
            .enumerate()
            .map(|(i, c)| {
                json!({ "index": i, "id": format!("call_{i}"), "type": "function",
                    "function": { "name": c.name, "arguments": c.arguments.to_string() } })
            })
            .collect(),
    )
}
