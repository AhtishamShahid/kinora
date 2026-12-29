//! `/api/v1/async-tasks`, `/api/v1/webhook` and `/api/v1/mock`.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query as AxQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use chrono::NaiveDateTime;
use serde_json::{Value, json};

use crate::async_tasks::{self as tasks, Filter, STATUSES, webhooks};
use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::public_urls;
use crate::state::AppState;
use crate::validate::{Fields, JsonBody, OptJsonBody, Query};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/async-tasks", get(list))
        .route("/api/v1/async-tasks/status/{id}", get(status))
        .route("/api/v1/webhook/subscribe", post(subscribe))
        .route("/api/v1/webhook/unsubscribe", delete(unsubscribe))
        .route("/api/v1/mock/presentation-generation-completed", get(mock_completed))
        .route("/api/v1/mock/presentation-generation-failed", get(mock_failed))
}

/// A pydantic `datetime` query value (ISO 8601 or a Unix timestamp). An
/// offset is dropped, as SQLAlchemy's SQLite `DateTime` binds local fields.
fn query_datetime(q: &mut Query<'_>, name: &str) -> Option<NaiveDateTime> {
    let raw = q.str(name)?;
    let s = raw.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&s.replace(' ', "T")) {
        return Some(dt.naive_local());
    }
    if let Some(t) = crate::time::from_db(s) {
        return Some(t);
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return d.and_hms_opt(0, 0, 0);
    }
    if let Ok(n) = s.parse::<f64>() {
        // pydantic: values above 2e10 are milliseconds.
        let secs = if n.abs() > 2e10 { n / 1000.0 } else { n };
        #[allow(clippy::cast_possible_truncation)]
        if let Some(dt) = chrono::DateTime::from_timestamp_micros((secs * 1e6).round() as i64) {
            return Some(dt.naive_utc());
        }
    }
    q.error(name, &format!("Input should be a valid datetime or date, {}", speedate_error(s)), "datetime_from_date_parsing");
    None
}

/// The reason pydantic (speedate) gives for an unparseable date/datetime.
fn speedate_error(s: &str) -> &'static str {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r).is_some_and(|x| x.iter().all(u8::is_ascii_digit));
    if b.len() < 10 {
        "input is too short"
    } else if !digits(0..4) {
        "invalid character in year"
    } else if b[4] != b'-' || b[7] != b'-' {
        "invalid date separator, expected `-`"
    } else if !digits(5..7) {
        "invalid character in month"
    } else if !digits(8..10) {
        "invalid character in day"
    } else {
        "unexpected extra characters at the end of the input"
    }
}

async fn list(State(state): State<AppState>, owner: Owner, AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let mut q = Query::new(&raw);
    let status = q.choice("status", STATUSES, "enum");
    let created_at = query_datetime(&mut q, "created_at");
    let created_from = query_datetime(&mut q, "created_at_from");
    let created_to = query_datetime(&mut q, "created_at_to");
    let order_by = q.choice("order_by", &["created_at", "updated_at"], "literal_error");
    let order = q.choice("order", &["asc", "desc"], "literal_error");
    let limit = q.int("limit", 50, Some(1), Some(200));
    let offset = q.int("offset", 0, Some(0), None);
    q.finish()?;
    let filter = Filter {
        kind: raw.get("type").cloned(),
        status,
        created_from: created_from.or(created_at),
        created_to,
        order_by_updated: order_by.as_deref() == Some("updated_at"),
        ascending: order.as_deref() == Some("asc"),
        limit,
        offset,
    };
    let rows = tasks::list(&state.db, owner, &filter).await?;
    Ok(Json(rows.iter().map(tasks::AsyncTask::model).collect()))
}

async fn status(State(state): State<AppState>, owner: Owner, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let task = tasks::get(&state.db, owner, &id).await?.ok_or_else(|| ApiError::not_found("No async task found"))?;
    let mut out = task.model();
    let has_data = match &task.data {
        Value::Object(m) => !m.is_empty(),
        _ => false,
    };
    if has_data {
        out["data"] = public_urls::absolute_mcp_result_links(&headers, &task.data);
    }
    Ok(Json(out))
}

async fn subscribe(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Response> {
    let mut f = Fields::new(&body);
    let url = f.string("url").get();
    let secret = f.string("secret").optional().get();
    let event = match body.get("event") {
        None => {
            f.push("event", "Field required", "missing");
            None
        }
        Some(_) => f.choice("event", webhooks::EVENTS, "enum", ""),
    };
    f.finish()?;
    let (Some(url), Some(event)) = (url, event) else { return Err(ApiError::http(422, "invalid body")) };
    // Other faults of the address show when it is used, as they always did.
    if let Ok(target) = url.parse()
        && let Err(e @ crate::foreign::Refused::Private(_)) = state.foreign.check(&target).await
    {
        return Err(ApiError::http(400, format!("Webhook address refused: {e}")));
    }
    let id = webhooks::subscribe(&state.db, owner, &url, secret.as_deref(), &event).await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))).into_response())
}

async fn unsubscribe(State(state): State<AppState>, owner: Owner, OptJsonBody(body): OptJsonBody) -> ApiResult<StatusCode> {
    let mut f = Fields::new(&body);
    let id = f.string("id").get();
    f.finish()?;
    let Some(id) = id else { return Err(ApiError::http(422, "invalid body")) };
    if !webhooks::unsubscribe(&state.db, owner, &id).await? {
        return Err(ApiError::not_found("Webhook subscription not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn mock_completed() -> Json<Value> {
    Json(json!([{
        "presentation_id": uuid::Uuid::new_v4().hyphenated().to_string(),
        "path": public_urls::asset_url("/app_data/exports/test.pdf"),
        "edit_path": "/presentation?id=123",
    }]))
}

async fn mock_failed() -> Json<Value> {
    Json(json!([{ "status_code": 500, "detail": "Presentation generation failed" }]))
}
