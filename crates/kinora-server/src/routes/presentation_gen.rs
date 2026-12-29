//! Generation endpoints of `/api/v1/ppt/presentation/*`
//! (`api/v1/ppt/endpoints/presentation.py`): prepare, stream, slide_update,
//! regenerate, export, generate (sync/async/status), edit and derive.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use serde_json::{Value, json};

use crate::async_tasks::{self, AsyncTask};
use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::generation::standard::{self, GenerateContext, GenerateRequest, TASK_TYPE, progress};
use crate::generation::{GenError, hooks, smart, sse};
use crate::presentations::{self as pres};
use crate::py::py_truthy;
use crate::state::AppState;
use crate::validate::{Fields, JsonBody, OptJsonBody, path_uuid};

const TONES: &[&str] = &["default", "casual", "professional", "funny", "educational", "sales_pitch"];
const VERBOSITIES: &[&str] = &["concise", "standard", "text-heavy"];
const EXPORT_AS: &[&str] = &["pptx", "pdf"];

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/presentation/prepare", post(prepare))
        .route("/api/v1/ppt/presentation/stream/{id}", get(stream))
        .route("/api/v1/ppt/presentation/slide_update", patch(slide_update))
        .route("/api/v1/ppt/presentation/{id}/regenerate", post(regenerate))
        .route("/api/v1/ppt/presentation/{id}/export", post(export))
        .route("/api/v1/ppt/presentation/generate", post(generate_sync))
        .route("/api/v1/ppt/presentation/generate/async", post(generate_async))
        .route("/api/v1/ppt/presentation/status/{id}", get(status))
        .route("/api/v1/ppt/presentation/edit", post(edit))
        .route("/api/v1/ppt/presentation/derive", post(derive))
}

/// `build_export_cookie_header` (request cookies only; the desktop and
/// internal-session variants belong to export, phase 3).
pub(crate) fn export_cookie(headers: &HeaderMap) -> Option<String> {
    headers.get("cookie").and_then(|c| c.to_str().ok()).map(str::trim).filter(|c| !c.is_empty()).map(str::to_owned)
}

async fn prepare(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let mut f = Fields::new(&body);
    let id = f.uuid("presentation_id");
    let outlines = super::outlines::outline_list(&mut f, "outlines", false);
    let layout = f.string("layout").get();
    let title = f.string("title").optional().get();
    f.finish()?;
    let (Some(id), Some(outlines), Some(layout)) = (id, outlines, layout) else { return Err(ApiError::http(422, "invalid request").into()) };
    Ok(Json(standard::prepare(&state, owner, id, outlines, &layout, title).await?))
}

async fn stream(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> Result<Response, GenError> {
    let p = super::outlines::load(&state, owner, &id).await?;
    if p.generation_mode == "smart" {
        return smart::stream_route(state, owner, p);
    }
    let plan = standard::plan_stream(&state, p).await?;
    Ok(sse::stream(move |sink| standard::stream(state, owner, plan, sink)))
}

async fn slide_update(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut f = Fields::new(&body);
    let slide = match f.raw("slide") {
        Some(Value::Object(m)) => Some(m.clone()),
        Some(_) => {
            f.push("slide", "Input should be a valid dictionary or object to extract fields from", "model_attributes_type");
            None
        }
        None => {
            f.push("slide", "Field required", "missing");
            None
        }
    };
    f.finish()?;
    let slide = slide.unwrap_or_default();
    let as_uuid = |k: &str| slide.get(k).and_then(Value::as_str).and_then(|s| crate::validate::parse_uuid(s).ok());
    let (Some(slide_id), Some(presentation_id)) = (as_uuid("id"), as_uuid("presentation")) else {
        return Err(ApiError::http(422, "Slide and presentation IDs must be valid UUIDs"));
    };
    let mut stored = pres::get_slide(&state.db, owner, slide_id).await?.ok_or_else(|| ApiError::not_found("Slide not found"))?;
    if stored.presentation != presentation_id {
        return Err(ApiError::http(400, "Slide does not belong to the supplied presentation"));
    }
    if let Some(Value::String(s)) = slide.get("layout_group") {
        stored.layout_group.clone_from(s);
    }
    if let Some(Value::String(s)) = slide.get("layout") {
        stored.layout.clone_from(s);
    }
    stored.content = slide.get("content").cloned().unwrap_or(Value::Null);
    stored.html_content = slide.get("html_content").and_then(Value::as_str).map(str::to_owned);
    stored.speaker_note = slide.get("speaker_note").and_then(Value::as_str).map(str::to_owned);
    stored.properties = slide.get("properties").cloned().unwrap_or(Value::Null);
    stored.ui = slide.get("ui").cloned().unwrap_or(Value::Null);
    pres::save_slide(&state.db, &stored).await?;
    Ok(Json(stored.model()))
}

async fn regenerate(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Response> {
    let p = super::outlines::load(&state, owner, &id).await?;
    let settings = crate::provider_settings::get(&state.db, &state.user_config_path).await.map_err(ApiError::Internal)?;
    if settings.get("LLM").and_then(Value::as_str) == Some(crate::upstream::CLOUD_PROVIDER) {
        return Err(ApiError::http(400, format!("{} does not support regeneration", crate::upstream::CLOUD_NAME)));
    }
    if p.generation_mode != "smart" || !p.can_regenerate() {
        return Err(ApiError::http(400, "A generated Smart presentation is required"));
    }
    sqlx::query("DELETE FROM slides WHERE presentation = ? AND owner_id IS ?")
        .bind(crate::db::uuid_db(p.id))
        .bind(owner.db())
        .execute(&state.db)
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT.into_response())
}

async fn export(State(state): State<AppState>, owner: Owner, headers: HeaderMap, Path(id): Path<String>, OptJsonBody(body): OptJsonBody) -> Result<Json<Value>, GenError> {
    let id = path_uuid("id", &id)?;
    let mut f = Fields::new(&body);
    let export_as = f.choice("export_as", EXPORT_AS, "literal_error", "pptx");
    f.finish()?;
    let p = pres::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))?;
    let title = p.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let file = hooks::export_presentation(&state, owner, p.id, &title, &export_as.unwrap_or_default(), export_cookie(&headers).as_deref()).await?;
    Ok(Json(standard::path_and_edit_path(&file)))
}

/// `GeneratePresentationRequest` from a JSON body.
pub(crate) fn parse_generate_request(body: &serde_json::Map<String, Value>) -> ApiResult<GenerateRequest> {
    let mut f = Fields::new(body);
    let content = f.string("content").get();
    let slides_markdown = f.str_list("slides_markdown");
    let instructions = f.string("instructions").optional().get();
    let tone = f.choice("tone", TONES, "enum", "default");
    let verbosity = f.choice("verbosity", VERBOSITIES, "enum", "standard");
    let web_search = f.bool("web_search", Some(false));
    let n_slides = f.int("n_slides").optional().get();
    let language = f.string("language").optional().get();
    let template = if body.contains_key("template") { f.string("template").get() } else { Some("general".into()) };
    let toc = f.bool("include_table_of_contents", Some(false));
    let title_slide = f.bool("include_title_slide", Some(true));
    let files = f.str_list("files");
    let export_as = f.choice("export_as", EXPORT_AS, "literal_error", "pptx");
    let _trigger = f.bool("trigger_webhook", Some(false));
    f.finish()?;
    Ok(GenerateRequest {
        content: content.unwrap_or_default(),
        slides_markdown,
        instructions,
        tone: tone.unwrap_or_default(),
        verbosity: verbosity.unwrap_or_default(),
        web_search: web_search.unwrap_or(false),
        n_slides,
        language,
        template: template.unwrap_or_default(),
        include_table_of_contents: toc.unwrap_or(false),
        include_title_slide: title_slide.unwrap_or(true),
        files,
        export_as: export_as.unwrap_or_default(),
    })
}

async fn generate_sync(State(state): State<AppState>, owner: Owner, headers: HeaderMap, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let mut req = parse_generate_request(&body)?;
    let id = standard::check_request(&state, owner, &mut req).await?;
    let ctx = GenerateContext { state: &state, owner, cookie_header: export_cookie(&headers), disconnect: None };
    let v = standard::generate_handler(&ctx, req, id, None).await?;
    let links = standard::absolute_mcp_links(&headers, json!({"path": v["path"], "edit_path": v["edit_path"]}));
    let mut out = v;
    out["path"] = links["path"].clone();
    out["edit_path"] = links["edit_path"].clone();
    Ok(Json(out))
}

async fn generate_async(State(state): State<AppState>, owner: Owner, headers: HeaderMap, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let mut req = parse_generate_request(&body)?;
    let id = standard::check_request(&state, owner, &mut req).await?;
    let mut task = AsyncTask::new(owner, TASK_TYPE, "pending", Some("Queued for generation".into()));
    task.data = progress(0, requested(&req), Some(id));
    async_tasks::insert(&state.db, &task).await?;
    let (st, task_id, cookie) = (state.clone(), task.id.clone(), export_cookie(&headers));
    tokio::spawn(standard::run_generate_task(st, owner, req, id, task_id, cookie));
    Ok(Json(task.model()))
}

fn requested(req: &GenerateRequest) -> i64 {
    match &req.slides_markdown {
        Some(m) if !m.is_empty() => i64::try_from(m.len()).unwrap_or(0),
        _ => req.n_slides.unwrap_or(0),
    }
}

async fn status(State(state): State<AppState>, owner: Owner, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let t = async_tasks::get(&state.db, owner, &id).await?.ok_or_else(|| ApiError::not_found("No presentation generation task found"))?;
    let mut v = t.model();
    if py_truthy(&v["data"]) {
        v["data"] = standard::absolute_mcp_links(&headers, v["data"].clone());
    }
    Ok(Json(v))
}

fn parse_edit(body: &serde_json::Map<String, Value>) -> ApiResult<(uuid::Uuid, standard::SlideUpdates, String)> {
    let mut f = Fields::new(body);
    let id = f.uuid("presentation_id");
    let mut updates = Vec::new();
    match f.raw("slides") {
        Some(Value::Array(items)) => {
            for (i, it) in items.iter().enumerate() {
                let index = it.get("index").and_then(Value::as_i64);
                let content = it.get("content").filter(|c| c.is_object());
                match (index, content) {
                    (Some(ix), Some(c)) => updates.push((ix, c.clone())),
                    _ => f.push_path(&[json!("slides"), json!(i)], "Input should be a valid dictionary or instance of SlideContentUpdate", "model_type"),
                }
            }
        }
        Some(_) => f.push("slides", "Input should be a valid list", "list_type"),
        None => f.push("slides", "Field required", "missing"),
    }
    let export_as = f.choice("export_as", EXPORT_AS, "literal_error", "pptx");
    f.finish()?;
    Ok((id.unwrap_or_default(), updates, export_as.unwrap_or_default()))
}

async fn edit(State(state): State<AppState>, owner: Owner, headers: HeaderMap, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let (id, updates, export_as) = parse_edit(&body)?;
    Ok(Json(standard::edit_or_derive(&state, owner, id, &updates, &export_as, export_cookie(&headers).as_deref(), false).await?))
}

async fn derive(State(state): State<AppState>, owner: Owner, headers: HeaderMap, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let (id, updates, export_as) = parse_edit(&body)?;
    Ok(Json(standard::edit_or_derive(&state, owner, id, &updates, &export_as, export_cookie(&headers).as_deref(), true).await?))
}
