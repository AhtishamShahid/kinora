//! `/api/v1/ppt/community/presentations` (`api/v1/ppt/endpoints/community.py`).

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query as AxQuery};
use axum::routing::get;
use serde_json::Value;

use crate::community::{self, ListQuery};
use crate::error::ApiResult;
use crate::state::AppState;
use crate::validate::{Query, param_error};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/community/presentations", get(list))
        .route("/api/v1/ppt/community/presentations/{community_id}", get(get_one))
}

const COUNT_FILTERS: &[&str] = &["views", "views_gt", "views_lt", "likes", "likes_gt", "likes_lt"];

async fn list(AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let mut q = Query::new(&raw);
    let page = q.int("page", 1, Some(1), None);
    let page_size = q.int("page_size", 8, Some(1), Some(24));
    let mut filters: Vec<(&'static str, String)> = Vec::new();
    for name in ["created_at_gt", "created_at_lt"] {
        if let Some(v) = q.str(name) {
            filters.push((name, v));
        }
    }
    for name in COUNT_FILTERS {
        if raw.contains_key(*name) {
            let n = q.int(name, 0, Some(0), None);
            filters.push((name, n.to_string()));
        }
    }
    let order_by = q.choice("order_by", &["created_at", "views", "likes", "priority"], "literal_error").unwrap_or_else(|| "priority".into());
    let order = q.choice("order", &["asc", "desc"], "literal_error").unwrap_or_else(|| "desc".into());
    q.finish()?;
    community::list(&ListQuery { page, page_size, filters, order_by, order }).await.map(Json)
}

async fn get_one(Path(raw): Path<String>) -> ApiResult<Json<Value>> {
    let Ok(id) = raw.trim().parse::<i64>() else {
        return Err(param_error("path", "community_id", "Input should be a valid integer, unable to parse string as an integer", "int_parsing"));
    };
    if id < 1 {
        return Err(param_error("path", "community_id", "Input should be greater than or equal to 1", "greater_than_equal"));
    }
    community::get(id).await.map(|m| Json(Value::Object(m)))
}
