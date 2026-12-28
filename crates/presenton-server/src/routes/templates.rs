//! `/api/v1/ppt/template/*`: listing, detail, theme, clone and delete.
//! (Template creation and editing arrive with generation in phase 2.)

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query as AxQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::public_urls;
use crate::state::AppState;
use crate::templates::{self as tpl, Template};
use crate::validate::Query;

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/template/all", get(list))
        .route("/api/v1/ppt/template/{id}", get(detail).delete(delete))
        .route("/api/v1/ppt/template/{id}/theme", get(theme))
        .route("/api/v1/ppt/template/{id}/clone", post(clone))
}

/// `urllib.parse.quote_plus`.
fn quote_plus(s: &str) -> String {
    s.bytes().fold(String::new(), |mut out, b| {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
        out
    })
}

/// `_build_template_preview_url`.
fn preview_url(h: &HeaderMap, id: &str) -> String {
    let configured = if public_urls::is_mcp_request(h) {
        std::env::var("PRESENTON_PUBLIC_URL")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_owned())
            .filter(|v| v.starts_with("http://") || v.starts_with("https://"))
    } else {
        None
    };
    let base = configured.unwrap_or_else(|| {
        let first = |n: &str| {
            h.get(n)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.split(',').next().unwrap_or("").trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let scheme = first("x-forwarded-proto").filter(|p| p == "http" || p == "https").unwrap_or_else(|| "http".into());
        let host = first("x-forwarded-host").or_else(|| h.get("host").and_then(|v| v.to_str().ok()).map(str::to_owned)).unwrap_or_default();
        format!("{scheme}://{host}").trim_end_matches('/').to_owned()
    });
    format!("{base}/template-preview?templateV2Id={}", quote_plus(id))
}

async fn list(State(state): State<AppState>, owner: Owner, headers: HeaderMap, AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let mut q = Query::new(&raw);
    let page = q.int("page", 1, Some(1), None);
    let page_size = q.int("page_size", 20, Some(1), Some(100));
    let default = q.bool("default");
    q.finish()?;
    let items: Vec<Value> = tpl::list(&state.db, owner, default)
        .await?
        .iter()
        .filter(|t| t.layout_count() > 0)
        .map(|t| t.list_item(&preview_url(&headers, &t.id)))
        .collect();
    let total = items.len();
    let start = usize::try_from((page - 1).saturating_mul(page_size)).unwrap_or(usize::MAX);
    let take = usize::try_from(page_size).unwrap_or(usize::MAX);
    let page_items: Vec<Value> = items.into_iter().skip(start).take(take).collect();
    Ok(Json(json!({ "items": page_items, "total": total, "page": page, "page_size": page_size })))
}

async fn load(state: &AppState, owner: Owner, id: &str) -> ApiResult<Template> {
    tpl::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Template not found"))
}

async fn detail(State(state): State<AppState>, owner: Owner, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let t = load(&state, owner, &id).await?;
    Ok(Json(t.detail(&preview_url(&headers, &t.id))))
}

async fn theme(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let mut t = load(&state, owner, &id).await?;
    let mut theme = tpl::validate_theme(&t.theme);
    if theme.is_none() {
        theme = super::template_v2::derive_template_theme(&t);
        if let Some(derived) = &theme {
            t.theme = derived.clone();
            tpl::save(&state.db, &mut t).await?;
        }
    }
    Ok(Json(json!({ "template_id": t.id, "theme": theme })))
}

async fn clone(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Response> {
    let t = load(&state, owner, &id).await?;
    if !t.is_default {
        return Err(ApiError::http(400, "Only built-in templates can be copied"));
    }
    if t.id.is_empty() || t.id == "." || t.id == ".." || t.id.contains('/') || t.id.contains('\\') {
        return Err(ApiError::http(400, "Invalid built-in template ID"));
    }
    let app_data = state.config.app_data_dir.clone();
    let source_root = crate::temp_files::canonicalize(app_data.join("templates")).unwrap_or_else(|_| app_data.join("templates"));
    let source = source_root.join(&t.id).join("static");
    if !crate::temp_files::canonicalize(&source).unwrap_or_else(|_| source.clone()).starts_with(&source_root) {
        return Err(ApiError::http(400, "Invalid built-in template asset path"));
    }
    let new_id = uuid::Uuid::new_v4().hyphenated().to_string();
    let base = tpl::owned_dir(&app_data, "pptx-to-json", owner).map_err(|e| ApiError::Internal(e.into()))?;
    let destination = base.join(&new_id);
    let relative = destination.strip_prefix(&app_data).unwrap_or(&destination).to_string_lossy().into_owned();
    let source_prefix = format!("/app_data/templates/{}/static/", t.id);
    let target_prefix = public_urls::asset_url(&format!("/app_data/{relative}/"));
    let rw = |v: &Value| tpl::rewrite_prefix(v, &source_prefix, &target_prefix);
    let mut assets = rw(&t.assets);
    if let Value::Object(m) = &mut assets {
        m.insert("template_id".into(), Value::String(new_id.clone()));
    }
    let now = crate::time::now();
    let custom = Template {
        id: new_id.clone(),
        owner_id: owner.db(),
        name: format!("{} (copy)", t.name),
        description: t.description.clone(),
        raw_layouts: rw(&t.raw_layouts),
        components: rw(&t.components),
        merged_components: rw(&t.merged_components),
        layouts: rw(&t.layouts),
        theme: rw(&t.theme),
        assets,
        is_default: false,
        created_at: now,
        updated_at: now,
    };
    let (src, dst) = (source.clone(), destination.clone());
    let copied = tokio::task::spawn_blocking(move || tpl::copy_tree(&src, &dst)).await.map_err(|e| ApiError::Internal(e.into()))?;
    if let Err(e) = copied {
        tracing::error!("Could not copy built-in template assets: {e}");
        let _ = std::fs::remove_dir_all(&destination);
        return Err(ApiError::http(500, "Could not copy template assets. Please try again."));
    }
    if let Err(e) = tpl::insert(&state.db, &custom).await {
        let _ = std::fs::remove_dir_all(&destination);
        return Err(e.into());
    }
    Ok((StatusCode::CREATED, Json(Value::String(new_id))).into_response())
}

async fn delete(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let t = load(&state, owner, &id).await?;
    if t.is_default {
        return Err(ApiError::http(403, "Built-in templates are read-only"));
    }
    tpl::delete(&state.db, &t.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
