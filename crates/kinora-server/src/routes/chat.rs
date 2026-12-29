//! `/api/v1/ppt/chat/*` (`api/v1/ppt/endpoints/chat.py`).

use std::collections::HashMap;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query as AxQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde_json::{Map, Value, json};

use crate::auth::principal::Owner;
use crate::chat::history::{self, Resource};
use crate::chat::service::{ChatAttachment, ChatEvent, ChatService};
use crate::error::{ApiError, ApiResult, SERVER_ERROR_MESSAGE};
use crate::generation::GenError;
use crate::py::py_len;
use crate::pyjson::dumps;
use crate::state::AppState;
use crate::validate::{Fields, JsonBody, Query, parse_uuid};

const STREAM_ERROR_DETAIL: &str = "The AI editor could not complete this request. Please try again.";

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/chat/conversations", get(list_conversations))
        .route("/api/v1/ppt/chat/history", get(get_history))
        .route("/api/v1/ppt/chat/conversation", delete(delete_conversation))
        .route("/api/v1/ppt/chat/message", post(message))
        .route("/api/v1/ppt/chat/message/stream", post(message_stream))
}

fn query_uuid(q: &mut Query<'_>, raw: &HashMap<String, String>, name: &str) -> Option<uuid::Uuid> {
    let Some(s) = raw.get(name) else {
        q.error(name, "Field required", "missing");
        return None;
    };
    match parse_uuid(s) {
        Ok(u) => Some(u),
        Err(e) => {
            q.error(name, &format!("Input should be a valid UUID, {e}"), "uuid_parsing");
            None
        }
    }
}

fn ids(raw: &HashMap<String, String>, conversation: bool) -> ApiResult<(uuid::Uuid, Option<uuid::Uuid>)> {
    let mut q = Query::new(raw);
    let p = query_uuid(&mut q, raw, "presentation_id");
    let c = if conversation { query_uuid(&mut q, raw, "conversation_id") } else { None };
    q.finish()?;
    Ok((p.unwrap_or_default(), c))
}

async fn list_conversations(State(state): State<AppState>, owner: Owner, AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let (pid, _) = ids(&raw, false)?;
    let items = history::list_conversations(&state.db, owner, &Resource::Presentation(pid)).await?;
    Ok(Json(Value::Array(
        items
            .into_iter()
            .map(|i| json!({"conversation_id": i.conversation_id, "updated_at": i.updated_at, "last_message_preview": i.last_message_preview}))
            .collect(),
    )))
}

async fn get_history(State(state): State<AppState>, owner: Owner, AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let (pid, cid) = ids(&raw, true)?;
    let cid = cid.unwrap_or_default();
    let resource = Resource::Presentation(pid);
    let mut rows = history::load_messages_with_meta(&state.db, owner, &resource, cid).await?;
    if rows.is_empty() && !history::load_history(&state.db, owner, &resource, cid).await?.is_empty() {
        rows = history::load_messages_with_meta(&state.db, owner, &resource, cid).await?;
    }
    Ok(Json(json!({
        "presentation_id": pid.hyphenated().to_string(),
        "conversation_id": cid.hyphenated().to_string(),
        "messages": rows.into_iter().map(|m| json!({"role": m.role, "content": m.content, "created_at": m.created_at})).collect::<Vec<_>>(),
    })))
}

async fn delete_conversation(State(state): State<AppState>, owner: Owner, AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<StatusCode> {
    let (pid, cid) = ids(&raw, true)?;
    history::delete_conversation(&state.db, owner, &Resource::Presentation(pid), cid.unwrap_or_default()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `ChatMessageRequest`.
struct ChatRequest {
    presentation_id: uuid::Uuid,
    smart: bool,
    message: String,
    conversation_id: Option<uuid::Uuid>,
    attachments: Vec<ChatAttachment>,
}

fn str_field(f: &mut Fields<'_>, path: &[Value], v: Option<&Value>, min: usize, max: usize, required: bool) -> Option<String> {
    let Some(v) = v else {
        if required {
            f.push_path(path, "Field required", "missing");
        }
        return None;
    };
    let Value::String(s) = v else {
        if !required && v.is_null() {
            return None;
        }
        f.push_path(path, "Input should be a valid string", "string_type");
        return None;
    };
    let n = py_len(s);
    let plural = |n: usize| if n == 1 { "character" } else { "characters" };
    if n < min {
        f.push_path(path, &format!("String should have at least {min} {}", plural(min)), "string_too_short");
        return None;
    }
    if n > max {
        f.push_path(path, &format!("String should have at most {max} {}", plural(max)), "string_too_long");
        return None;
    }
    Some(s.clone())
}

fn parse_request(body: &Map<String, Value>) -> ApiResult<ChatRequest> {
    let mut f = Fields::new(body);
    let presentation_id = f.uuid("presentation_id");
    let presentation_type = f.choice("presentation_type", &["standard", "smart"], "literal_error", "standard");
    let message = f.string("message").min(1).max(8000).get();
    let conversation_id = match body.get("conversation_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match parse_uuid(s) {
            Ok(u) => Some(u),
            Err(e) => {
                f.push("conversation_id", &format!("Input should be a valid UUID, {e}"), "uuid_parsing");
                None
            }
        },
        Some(_) => {
            f.push("conversation_id", "UUID input should be a string, bytes or UUID object", "uuid_type");
            None
        }
    };
    let mut attachments = Vec::new();
    match body.get("attachments") {
        None => {}
        Some(Value::Array(items)) => {
            let mut ok = true;
            for (i, item) in items.iter().enumerate() {
                let base = vec![json!("attachments"), json!(i)];
                let at = |k: &str| {
                    let mut p = base.clone();
                    p.push(json!(k));
                    p
                };
                let Value::Object(m) = item else {
                    f.push_path(&base, "Input should be a valid dictionary or instance of ChatAttachment", "model_type");
                    ok = false;
                    continue;
                };
                if let Some(t) = m.get("type")
                    && t != &json!("document")
                {
                    f.push_path(&at("type"), "Input should be 'document'", "literal_error");
                    ok = false;
                }
                let name = str_field(&mut f, &at("name"), m.get("name"), 1, 255, true);
                let file_path = str_field(&mut f, &at("file_path"), m.get("file_path"), 1, 4000, true);
                if m.contains_key("mime_type") && str_field(&mut f, &at("mime_type"), m.get("mime_type"), 0, 255, false).is_none() && !m["mime_type"].is_null() {
                    ok = false;
                }
                for k in m.keys().filter(|k| !matches!(k.as_str(), "type" | "name" | "file_path" | "mime_type")) {
                    f.push_path(&at(k), "Extra inputs are not permitted", "extra_forbidden");
                    ok = false;
                }
                match (name, file_path) {
                    (Some(name), Some(file_path)) => attachments.push(ChatAttachment { name, file_path }),
                    _ => ok = false,
                }
            }
            if ok && items.len() > 8 {
                f.push("attachments", &format!("List should have at most 8 items after validation, not {}", items.len()), "too_long");
            }
        }
        Some(_) => f.push("attachments", "Input should be a valid list", "list_type"),
    }
    for k in body.keys() {
        if !matches!(k.as_str(), "presentation_id" | "presentation_type" | "message" | "conversation_id" | "attachments") {
            f.push(k, "Extra inputs are not permitted", "extra_forbidden");
        }
    }
    f.finish()?;
    Ok(ChatRequest {
        presentation_id: presentation_id.unwrap_or_default(),
        smart: presentation_type.as_deref() == Some("smart"),
        message: message.unwrap_or_default(),
        conversation_id,
        attachments,
    })
}

/// The global handler's answer for an error raised by the chat service.
fn error_response(e: GenError) -> Response {
    match e {
        GenError::Http(ApiError::Http { status, detail }) => {
            let err = GenError::Http(ApiError::Http { status, detail });
            (status, Json(err.payload(SERVER_ERROR_MESSAGE, "server"))).into_response()
        }
        other => other.into_response(),
    }
}

async fn message(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> Response {
    let req = match parse_request(&body) {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let mut service = ChatService::new(state, owner, req.presentation_id, req.conversation_id, req.smart);
    match service.generate_reply(&req.message, &req.attachments).await {
        Ok(result) => Json(result.to_json()).into_response(),
        Err(e) => error_response(e),
    }
}

fn frame(data: &Value) -> String {
    format!("event: response\ndata: {}\n\n", dumps(data))
}

/// `SSEErrorResponse.from_exception(...).to_string()`.
fn error_frame(e: &GenError) -> String {
    let mut payload = e.payload(STREAM_ERROR_DETAIL, "generation");
    if let Some(m) = payload.as_object_mut() {
        if !m.get("detail").is_some_and(Value::is_string) {
            let nested = m.get("detail").and_then(|d| d.get("message")).and_then(Value::as_str).map(str::to_owned);
            m.insert("detail".into(), json!(nested.unwrap_or_else(|| STREAM_ERROR_DETAIL.into())));
        }
        m.retain(|_, v| !v.is_null());
    }
    let mut out = Map::new();
    out.insert("type".into(), json!("error"));
    for key in ["detail", "code", "source", "status_code", "error_type", "retryable", "completed_slides", "total_slides"] {
        if let Some(v) = payload.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    frame(&Value::Object(out))
}

async fn message_stream(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> Response {
    let req = match parse_request(&body) {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ChatEvent>();
    let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<Result<String, std::convert::Infallible>>();
    let mut service = ChatService::new(state, owner, req.presentation_id, req.conversation_id, req.smart);
    tokio::spawn(async move {
        let forward_tx = out_tx.clone();
        let forward = tokio::spawn(async move {
            loop {
                // Ends, and closes the channel of the service, as soon as the client is gone.
                let event = tokio::select! {
                    event = rx.recv() => event,
                    () = forward_tx.closed() => break,
                };
                let Some(event) = event else { break };
                let text = match event {
                    ChatEvent::Chunk(c) => frame(&json!({"type": "chunk", "chunk": c})),
                    ChatEvent::Status(s) => frame(&json!({"type": "status", "status": s})),
                    ChatEvent::Trace(t) => frame(&json!({"type": "trace", "trace": t})),
                    ChatEvent::Complete(r) => frame(&json!({"type": "complete", "chat": r.to_json()})),
                };
                if forward_tx.send(Ok(text)).is_err() {
                    break;
                }
            }
        });
        let result = service.stream_reply(&req.message, &req.attachments, &tx).await;
        drop(tx);
        let _ = forward.await;
        if let Err(e) = result
            && !matches!(e, GenError::Cancelled)
        {
            tracing::error!("SSE stream failed after response started");
            let _ = out_tx.send(Ok(error_frame(&e)));
        }
    });
    let stream = futures::stream::unfold(out_rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) });
    let mut resp = Body::from_stream(stream).into_response();
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    resp
}
