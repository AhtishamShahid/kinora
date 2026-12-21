//! `/api/v1/ppt` and `/api/v1/async-tasks` (filled in as phase 1 proceeds).

use axum::Json;
use axum::extract::{Path, State};
use axum::routing::get;
use serde_json::Value;

use crate::auth::principal::Principal;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/presentation/all", get(list_presentations))
        .route("/api/v1/async-tasks/status/{id}", get(task_status))
}

async fn list_presentations(State(_state): State<AppState>, _p: Principal) -> ApiResult<Json<Value>> {
    // TODO(phase 1b): presentations CRUD; no presentations exist before generation lands.
    Ok(Json(Value::Array(Vec::new())))
}

async fn task_status(State(_state): State<AppState>, _p: Principal, Path(_id): Path<String>) -> ApiResult<Json<Value>> {
    // TODO(phase 1b): async task store.
    Err(ApiError::not_found("No async task found"))
}
