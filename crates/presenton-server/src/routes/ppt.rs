//! `/api/v1/ppt/presentation/*` CRUD and `/api/v1/async-tasks` (generation
//! endpoints arrive in phase 2).

use axum::Json;
use axum::extract::{Path, Query as AxQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use serde_json::{Value, json};
use std::collections::HashMap;

use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::presentations::{self as pres, MAX_NUMBER_OF_SLIDES, Presentation, Slide};
use crate::state::AppState;
use crate::validate::{Fields, OptJsonBody, Query, parse_uuid, path_uuid};
use crate::temp_files;

const TONES: &[&str] = &["default", "casual", "professional", "funny", "educational", "sales_pitch"];
const VERBOSITIES: &[&str] = &["concise", "standard", "text-heavy"];
const VERSIONS: &[&str] = &["v1-standard", "v2-standard"];
const MAX_COMMUNITY_REFERENCES: usize = 3;
/// Upstream answers every `PATCH /presentation/update` that carries slides
/// with a 500 (see `update`). `true` keeps that; `false` saves the slides.
const REPRODUCE_UPDATE_SLIDES_500: bool = true;

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/presentation/all", get(list_presentations))
        .route("/api/v1/ppt/presentation/create", post(create))
        .route("/api/v1/ppt/presentation/create/blank", post(create_blank))
        .route("/api/v1/ppt/presentation/update", patch(update))
        .route("/api/v1/ppt/presentation/{id}", get(get_one).delete(delete_one))
        .route("/api/v1/ppt/presentation/{id}/duplicate", post(duplicate))
}

fn too_many() -> ApiError {
    ApiError::http(400, format!("Number of slides cannot be greater than {MAX_NUMBER_OF_SLIDES}"))
}

async fn list_presentations(
    State(state): State<AppState>,
    owner: Owner,
    AxQuery(raw): AxQuery<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let mut q = Query::new(&raw);
    let version = q.choice("version", VERSIONS, "enum");
    let include_slides = q.bool("include_slides").unwrap_or(true);
    q.finish()?;
    let version = version.as_deref();
    let out: Vec<Value> = if include_slides {
        pres::list_with_first_slide(&state.db, owner, version)
            .await?
            .iter()
            .map(|(p, s)| p.with_slides(std::slice::from_ref(s)))
            .collect()
    } else {
        pres::list(&state.db, owner, version).await?.iter().map(|p| p.with_slides(&[])).collect()
    };
    Ok(Json(Value::Array(out)))
}

async fn load(state: &AppState, owner: Owner, raw_id: &str) -> ApiResult<Presentation> {
    let id = path_uuid("id", raw_id)?;
    pres::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))
}

async fn get_one(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = load(&state, owner, &id).await?;
    let slides = pres::slides(&state.db, owner, p.id).await?;
    Ok(Json(p.with_slides(&slides)))
}

async fn delete_one(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let p = load(&state, owner, &id).await?;
    pres::delete(&state.db, owner, p.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn duplicate(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = load(&state, owner, &id).await?;
    let slides = pres::slides(&state.db, owner, p.id).await?;
    let mut copy = p.duplicate();
    if let Some(t) = copy.title.as_mut().filter(|t| !t.is_empty()) {
        t.push_str(" (Copy)");
    }
    let new_slides: Vec<Slide> = slides.iter().map(|s| s.duplicate(copy.id)).collect();
    pres::create(&state.db, &copy, &new_slides).await?;
    Ok(Json(copy.with_slides(&new_slides)))
}

/// `normalize_community_ids`.
fn normalize_community_ids(ids: &[i64]) -> ApiResult<Vec<i64>> {
    let mut out = Vec::new();
    for &id in ids {
        if id <= 0 {
            return Err(ApiError::http(422, "Community reference IDs must be positive integers"));
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if out.len() > MAX_COMMUNITY_REFERENCES {
        return Err(ApiError::http(422, format!("A maximum of {MAX_COMMUNITY_REFERENCES} community references can be used")));
    }
    Ok(out)
}

fn community_enabled() -> bool {
    match std::env::var("PRESENTON_COMMUNITY_ENABLED") {
        Ok(v) if !v.trim().is_empty() => !matches!(v.trim().to_lowercase().as_str(), "0" | "false" | "no" | "off"),
        _ => true,
    }
}

async fn create(State(state): State<AppState>, owner: Owner, OptJsonBody(body): OptJsonBody) -> ApiResult<Json<Value>> {
    let mut f = Fields::new(&body);
    let content = f.string("content").get();
    let n_slides = f.int("n_slides").optional().get();
    let language = f.string("language").optional().get();
    let file_paths = f.str_list("file_paths");
    let tone = f.choice("tone", TONES, "enum", "default");
    let verbosity = f.choice("verbosity", VERBOSITIES, "enum", "standard");
    let instructions = f.string("instructions").optional().get();
    let toc = f.bool("include_table_of_contents", Some(false));
    let title_slide = f.bool("include_title_slide", Some(true));
    let web_search = f.bool("web_search", Some(false));
    let mode = f.choice("generation_mode", &["standard", "smart"], "literal_error", "standard");
    let community = f.int_list("community_design_ids");
    f.finish()?;
    let (Some(content), Some(tone), Some(verbosity), Some(toc), Some(title_slide), Some(web_search), Some(mode)) =
        (content, tone, verbosity, toc, title_slide, web_search, mode)
    else {
        return Err(ApiError::http(422, "invalid body"));
    };

    if n_slides.is_some_and(|n| n < 1) {
        return Err(ApiError::http(400, "Number of slides must be greater than 0"));
    }
    if n_slides.is_some_and(|n| n > MAX_NUMBER_OF_SLIDES) {
        return Err(too_many());
    }
    if toc && n_slides.is_some_and(|n| n < 3) {
        return Err(ApiError::http(400, "Number of slides cannot be less than 3 if table of contents is included"));
    }
    let community = normalize_community_ids(community.as_deref().unwrap_or_default())?;
    if !community.is_empty() && !community_enabled() {
        return Err(ApiError::http(422, "Community references are disabled"));
    }
    if mode != "smart" && !community.is_empty() {
        return Err(ApiError::http(400, "Community references are available only in Smart mode"));
    }
    let has_files = file_paths.as_ref().is_some_and(|v| !v.is_empty());
    if mode == "smart" && content.trim().is_empty() && !has_files && community.is_empty() {
        return Err(ApiError::http(400, "A prompt, document, or community reference is required"));
    }
    let file_paths = match file_paths.filter(|v| !v.is_empty()) {
        Some(paths) => json!(temp_files::resolve_existing(&state.config.temp_dir, owner, &paths)?),
        None => Value::Null,
    };

    let mut p = Presentation::new(owner, content, n_slides.unwrap_or(0), language.unwrap_or_default().trim().to_owned());
    p.file_paths = file_paths;
    p.tone = Some(tone);
    p.verbosity = Some(verbosity);
    p.instructions = instructions;
    p.include_table_of_contents = toc;
    p.include_title_slide = title_slide;
    p.web_search = web_search;
    p.generation_mode = mode;
    p.community_design_ids = if community.is_empty() { Value::Null } else { json!(community) };
    pres::create(&state.db, &p, &[]).await?;
    Ok(Json(p.model()))
}

async fn create_blank(State(state): State<AppState>, owner: Owner, OptJsonBody(body): OptJsonBody) -> ApiResult<Response> {
    let mut f = Fields::new(&body);
    let template_id = f.string("template_id").optional().get();
    f.finish()?;
    let template = match template_id {
        Some(name) => Some(resolve_template(&state, owner, &name).await?),
        None => None,
    };
    let mut p = Presentation::new(owner, String::new(), 1, "English".into());
    p.title = Some("Untitled Presentation".into());
    p.include_title_slide = false;
    p.tone = None;
    p.verbosity = None;
    if let Some(t) = &template {
        let fonts = t.fonts();
        p.fonts = if fonts.is_empty() { Value::Null } else { Value::Object(fonts) };
    }
    let group = template.as_ref().map_or(pres::BLANK_LAYOUT_GROUP, |t| t.id.as_str());
    let slide = Slide::blank(owner, p.id, group);
    pres::create(&state.db, &p, std::slice::from_ref(&slide)).await?;
    Ok((StatusCode::CREATED, Json(p.with_slides(&[slide]))).into_response())
}

/// `_resolve_requested_template` as `create/blank` uses it: a visible
/// template (an optional `custom-` prefix is ignored) or a 400.
async fn resolve_template(state: &AppState, owner: Owner, name: &str) -> ApiResult<crate::templates::Template> {
    let not_found = || ApiError::http(400, "Template not found. Please use a valid template.");
    let trimmed = name.trim();
    let id = trimmed.strip_prefix("custom-").map_or(trimmed, str::trim);
    if id.is_empty() {
        return Err(not_found());
    }
    crate::templates::get(&state.db, owner, id).await?.ok_or_else(not_found)
}

/// One `SlideModel` from an update body (table models are not validated
/// upstream, so this only checks what the database needs).
fn slide_from_json(v: &Value, owner: Owner) -> ApiResult<Slide> {
    let bad = || ApiError::Internal(anyhow::anyhow!("invalid slide in update body"));
    let o = v.as_object().ok_or_else(bad)?;
    let id = match o.get("id").and_then(Value::as_str) {
        Some(s) => parse_uuid(s).map_err(|_| bad())?,
        None => uuid::Uuid::new_v4(),
    };
    let presentation = o.get("presentation").and_then(Value::as_str).ok_or_else(bad).and_then(|s| parse_uuid(s).map_err(|_| bad()))?;
    let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(Slide {
        id,
        owner_id: owner.0,
        presentation,
        layout_group: text("layout_group").ok_or_else(bad)?,
        layout: text("layout").ok_or_else(bad)?,
        index: o.get("index").and_then(Value::as_i64).ok_or_else(bad)?,
        content: o.get("content").cloned().unwrap_or(Value::Null),
        html_content: text("html_content"),
        speaker_note: text("speaker_note"),
        properties: o.get("properties").cloned().unwrap_or(Value::Null),
        ui: o.get("ui").cloned().unwrap_or(Value::Null),
    })
}

async fn update(State(state): State<AppState>, owner: Owner, OptJsonBody(body): OptJsonBody) -> ApiResult<Json<Value>> {
    let mut f = Fields::new(&body);
    let id = f.uuid("id");
    let n_slides = f.int("n_slides").optional().get();
    let title = f.string("title").optional().get();
    let slides_raw = f.raw("slides").cloned();
    if let Some(v) = &slides_raw
        && !v.is_array()
    {
        f.push("slides", "Input should be a valid list", "list_type");
    }
    f.finish()?;
    let Some(id) = id else { return Err(ApiError::http(422, "invalid body")) };
    let mut p = pres::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))?;

    let mut dirty = false;
    if let Some(n) = n_slides {
        if n < 1 {
            return Err(ApiError::http(400, "Number of slides must be greater than 0"));
        }
        if n > MAX_NUMBER_OF_SLIDES {
            return Err(too_many());
        }
        dirty |= p.n_slides != n;
        p.n_slides = n;
    }
    if let Some(t) = title.filter(|t| !t.is_empty()) {
        dirty |= p.title.as_deref() != Some(t.as_str());
        p.title = Some(t);
    }
    let items = slides_raw.as_ref().and_then(Value::as_array).filter(|a| !a.is_empty());
    let slides = match items {
        Some(items) => {
            if i64::try_from(items.len()).unwrap_or(i64::MAX) > MAX_NUMBER_OF_SLIDES {
                return Err(too_many());
            }
            let slides = items.iter().map(|v| slide_from_json(v, owner)).collect::<ApiResult<Vec<_>>>()?;
            // Parity: upstream re-wraps the already-parsed ids with
            // `uuid.UUID(...)`, which raises, so any request carrying slides
            // fails with a 500 before anything is committed.
            // See `presentation-update-slides` in parity/deviations.toml.
            if REPRODUCE_UPDATE_SLIDES_500 {
                return Err(ApiError::Internal(anyhow::anyhow!("AttributeError: 'UUID' object has no attribute 'replace'")));
            }
            Some(slides)
        }
        None => None,
    };
    pres::update(&state.db, owner, &mut p, dirty, slides.as_deref()).await?;
    Ok(Json(p.with_slides(slides.as_deref().unwrap_or_default())))
}
