//! `/api/v2/ppt/presentation/generate/smart` (`api/v2/ppt/endpoints/presentation.py`).

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use serde_json::Value;

use crate::async_tasks::{self, AsyncTask};
use crate::auth::principal::Owner;
use crate::error::ApiResult;
use crate::generation::smart::{self, SmartRequest};
use crate::generation::{GenError, standard};
use crate::state::AppState;
use crate::validate::{Fields, JsonBody};

const TONES: &[&str] = &["default", "casual", "professional", "funny", "educational", "sales_pitch"];
const VERBOSITIES: &[&str] = &["concise", "standard", "text-heavy"];

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v2/ppt/presentation/generate/smart", post(generate_sync))
        .route("/api/v2/ppt/presentation/generate/smart/async", post(generate_async))
}

fn parse(body: &serde_json::Map<String, Value>) -> ApiResult<SmartRequest> {
    let mut f = Fields::new(body);
    let content = if body.contains_key("content") { f.string("content").get() } else { Some(String::new()) };
    let n_slides = f.int("n_slides").optional().ge(1).get();
    let language = f.string("language").optional().get();
    let instructions = f.string("instructions").optional().get();
    let tone = f.choice("tone", TONES, "enum", "default");
    let verbosity = f.choice("verbosity", VERBOSITIES, "enum", "standard");
    let web_search = f.bool("web_search", Some(false));
    let toc = f.bool("include_table_of_contents", Some(false));
    let title_slide = f.bool("include_title_slide", Some(true));
    let files = f.str_list("files");
    let community = f.int_list("community_design_ids");
    let export_as = f.choice("export_as", &["pptx", "pdf"], "literal_error", "pptx");
    f.finish()?;
    Ok(SmartRequest {
        content: content.unwrap_or_default(),
        n_slides,
        language,
        instructions,
        tone: tone.unwrap_or_default(),
        verbosity: verbosity.unwrap_or_default(),
        web_search: web_search.unwrap_or(false),
        include_table_of_contents: toc.unwrap_or(false),
        include_title_slide: title_slide.unwrap_or(true),
        files,
        community_design_ids: community,
        export_as: export_as.unwrap_or_default(),
    })
}

async fn generate_sync(State(state): State<AppState>, owner: Owner, headers: HeaderMap, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let req = parse(&body)?;
    let p = smart::create_presentation(&state, owner, &req).await?;
    let cookie = super::presentation_gen::export_cookie(&headers);
    let r = smart::generate_and_export(&state, owner, p, &req.export_as, cookie.as_deref(), None).await;
    let mut v = r.map_err(|e| match e {
        GenError::Cancelled => GenError::Http(crate::error::ApiError::http(500, "Smart presentation generation failed")),
        other => other,
    })?;
    let links = standard::absolute_mcp_links(&headers, serde_json::json!({"path": v["path"], "edit_path": v["edit_path"]}));
    v["path"] = links["path"].clone();
    v["edit_path"] = links["edit_path"].clone();
    Ok(Json(v))
}

async fn generate_async(State(state): State<AppState>, owner: Owner, headers: HeaderMap, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let req = parse(&body)?;
    let p = smart::create_presentation(&state, owner, &req).await?;
    let mut task = AsyncTask::new(owner, smart::TASK_TYPE, "pending", Some("Queued for Smart presentation generation".into()));
    task.data = standard::progress(0, smart::resolve_slide_count(p.n_slides), Some(p.id));
    async_tasks::insert(&state.db, &task).await?;
    let cookie = super::presentation_gen::export_cookie(&headers);
    tokio::spawn(smart::run_task(state.clone(), owner, task.id.clone(), p.id, req.export_as.clone(), cookie));
    Ok(Json(task.model()))
}
