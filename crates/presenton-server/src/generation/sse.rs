//! `models/sse_response.py` and `utils/sse.py`: Server-Sent Events as the
//! old stack framed them (`event: response\ndata: <json.dumps>\n\n`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::GenError;
use crate::llm::utils::DisconnectChecker;
use crate::pyjson::dumps;

/// `SSEResponse(event="response", data=json.dumps(payload)).to_string()`.
#[must_use]
pub fn event(payload: &Value) -> String {
    format!("event: response\ndata: {}\n\n", dumps(payload))
}

#[must_use]
pub fn status(s: &str) -> String {
    event(&json!({"type": "status", "status": s}))
}

#[must_use]
pub fn chunk(s: &str) -> String {
    event(&json!({"type": "chunk", "chunk": s}))
}

#[must_use]
pub fn complete(key: &str, value: Value) -> String {
    let mut m = Map::new();
    m.insert("type".into(), json!("complete"));
    m.insert(key.into(), value);
    event(&Value::Object(m))
}

/// `SSEErrorResponse.from_exception(e, fallback_detail=...).to_string()`,
/// with optional `completed_slides`/`total_slides` metadata.
#[must_use]
pub fn error(e: &GenError, fallback: &str, metadata: Option<(i64, i64)>) -> String {
    let payload = e.payload(fallback, "generation");
    let mut detail = payload.get("detail").cloned().unwrap_or(Value::Null);
    if !detail.is_string() {
        detail = match detail.get("message") {
            Some(Value::String(m)) => json!(m),
            _ => json!(fallback),
        };
    }
    let mut m = Map::new();
    m.insert("type".into(), json!("error"));
    m.insert("detail".into(), detail);
    for k in ["code", "source", "status_code", "error_type", "retryable"] {
        if let Some(v) = payload.get(k).filter(|v| !v.is_null()) {
            m.insert(k.into(), v.clone());
        }
    }
    if let Some((done, total)) = metadata {
        m.insert("completed_slides".into(), json!(done));
        m.insert("total_slides".into(), json!(total));
    }
    event(&Value::Object(m))
}

/// The producer side of a streamed response.
#[derive(Clone)]
pub struct Sink(mpsc::Sender<String>);

impl Sink {
    /// Send one framed event; `false` once the client has gone away.
    pub async fn send(&self, s: String) -> bool {
        self.0.send(s).await.is_ok()
    }

    #[must_use]
    pub fn closed(&self) -> bool {
        self.0.is_closed()
    }

    /// A `DisconnectChecker` that reports the client going away.
    #[must_use]
    pub fn disconnect_checker(&self) -> DisconnectChecker {
        let tx = self.0.clone();
        Arc::new(move || {
            let closed = tx.is_closed();
            Box::pin(async move { closed })
        })
    }
}

/// Run `producer` in the background and stream what it sends.
pub fn stream<F, Fut>(producer: F) -> Response
where
    F: FnOnce(Sink) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<String>(64);
    tokio::spawn(producer(Sink(tx)));
    let body = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|s| (Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(s)), rx))
    });
    let mut resp = Body::from_stream(body).into_response();
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    resp
}
