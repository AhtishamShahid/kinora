//! Provider implementations.

pub mod anthropic;
pub mod bedrock;
pub mod chatgpt;
pub mod deepseek;
pub mod google;
pub mod openai;

use std::collections::VecDeque;

use futures::{Stream, StreamExt};
use serde_json::{Map, Value};

use crate::client::EventStream;
use crate::error::{LlmError, Result};
use crate::types::{ContentPart, Output, ResponseFormat, StreamEvent};

/// A provider stream parser: consumes wire items, emits events.
pub(crate) trait Machine: Send + 'static {
    type Item: Send;
    /// Handle one item. Return `Ok(false)` to stop reading (e.g. `[DONE]`).
    fn on_item(&mut self, item: Self::Item, out: &mut Vec<StreamEvent>) -> Result<bool>;
    /// Called once the input ends.
    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()>;
}

/// Drive a [`Machine`] over an input stream.
pub(crate) fn drive<M, S>(input: S, machine: M) -> EventStream
where
    M: Machine,
    S: Stream<Item = Result<M::Item>> + Send + 'static,
{
    struct St<S, M> {
        input: std::pin::Pin<Box<S>>,
        machine: M,
        pending: VecDeque<Result<StreamEvent>>,
        done: bool,
    }
    let st = St { input: Box::pin(input), machine, pending: VecDeque::new(), done: false };
    Box::pin(futures::stream::unfold(st, |mut st| async move {
        loop {
            if let Some(ev) = st.pending.pop_front() {
                return Some((ev, st));
            }
            if st.done {
                return None;
            }
            let mut out = Vec::new();
            let step = match st.input.next().await {
                Some(Ok(item)) => match st.machine.on_item(item, &mut out) {
                    Ok(true) => Ok(()),
                    Ok(false) => {
                        st.done = true;
                        st.machine.finish(&mut out)
                    }
                    Err(e) => {
                        st.done = true;
                        Err(e)
                    }
                },
                Some(Err(e)) => {
                    st.done = true;
                    Err(e)
                }
                None => {
                    st.done = true;
                    st.machine.finish(&mut out)
                }
            };
            st.pending.extend(out.into_iter().map(Ok));
            if let Err(e) = step {
                st.pending.push_back(Err(e));
            }
        }
    }))
}

/// `BaseClient._dump_value` / pydantic `model_dump(exclude_none=True)` of a
/// provider object: drop null members recursively.
pub(crate) fn dump(value: &Value) -> Value {
    match value {
        Value::Object(m) => {
            Value::Object(m.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), dump(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(dump).collect()),
        other => other.clone(),
    }
}

pub(crate) fn dump_map(value: Option<&Value>) -> Map<String, Value> {
    match value.map(dump) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// `_final_content` for OpenAI-style providers: parse JSON for structured
/// output, else the message parts.
pub(crate) fn final_content(text: Option<&str>, parts: Option<Vec<ContentPart>>, rf: Option<&ResponseFormat>) -> Result<Option<Output>> {
    if let Some(t) = text
        && !t.is_empty()
        && rf.is_some_and(ResponseFormat::is_json)
    {
        return parse_json_output(t).map(|v| Some(Output::Json(v)));
    }
    Ok(parts.map(Output::Parts))
}

/// `json.loads` (errors map to an LLM error like `raise_llm_error` does).
pub(crate) fn parse_json_output(text: &str) -> Result<Value> {
    // `raise ... from JSONDecodeError`: the cause marks an invalid response.
    serde_json::from_str(text).map_err(|e| LlmError::llm(500, py_json_error(&e)).with_cause(crate::error::Cause::Decode).with_detection(text.to_owned()))
}

/// Python `json.JSONDecodeError` message shape (best effort).
fn py_json_error(e: &serde_json::Error) -> String {
    format!("Expecting value: line {} column {} (char {})", e.line(), e.column(), e.column().saturating_sub(1))
}

pub(crate) fn as_i64(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_i64)
}

/// `getattr(obj, key, None)` truthiness for strings.
pub(crate) fn nonempty_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Join a base URL and a path like the SDKs' httpx URL merge.
pub(crate) fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// Merge `extra_body` into a request body (`{**body, **extra_body}`).
pub(crate) fn merge_extra(body: &mut Map<String, Value>, extra: Option<&Map<String, Value>>) {
    if let Some(extra) = extra {
        for (k, v) in extra {
            body.insert(k.clone(), v.clone());
        }
    }
}
