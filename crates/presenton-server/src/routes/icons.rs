//! `/api/v1/ppt/icons/search`: semantic icon search.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query as AxQuery, State};
use axum::routing::get;
use serde_json::Value;

use crate::error::ApiResult;
use crate::icons::normalize_icon_weight;
use crate::public_urls;
use crate::state::AppState;
use crate::validate::Query;

pub fn router() -> axum::Router<AppState> {
    axum::Router::new().route("/api/v1/ppt/icons/search", get(search))
}

async fn search(State(state): State<AppState>, AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let mut q = Query::new(&raw);
    let query = q.str("query");
    if query.is_none() {
        q.error("query", "Field required", "missing");
    }
    let limit = q.int("limit", 20, None, None);
    let icon_type = q.str("icon_type");
    let icon_weight = q.str("icon_weight");
    q.finish()?;
    // `icon_type or icon_weight or DEFAULT` (empty strings fall through).
    let requested = [icon_type, icon_weight].into_iter().flatten().find(|s| !s.is_empty());
    let weight = normalize_icon_weight(requested.as_deref());
    let k = usize::try_from(limit).unwrap_or(0);
    let urls = state.icons.search(&query.unwrap_or_default(), k, weight, &state.config.static_dir).await;
    Ok(Json(urls.iter().map(|u| Value::String(public_urls::asset_url(u))).collect()))
}
