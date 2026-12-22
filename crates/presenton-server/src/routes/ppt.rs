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
    // Upstream resolves the search route only for its log line, after the
    // commit: an unsupported provider is a 400 with the presentation saved.
    crate::generation::web_search::web_search_route(&crate::generation::web_search::request_env(&state).await)
        .map_err(ApiError::from)?;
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

/// One `SlideModel` from an update body, validated like pydantic would
/// (errors at `body/slides/<i>/<field>`). The slide is always attached to
/// `presentation`, whatever the item says (see deviation
/// `presentation-update-slides`).
fn slide_from_json(f: &mut Fields<'_>, idx: usize, item: &Value, owner: Owner, presentation: uuid::Uuid) -> Option<Slide> {
    let at = |k: &str| [json!("slides"), json!(idx), json!(k)];
    let Some(obj) = item.as_object() else {
        f.push_path(&[json!("slides"), json!(idx)], "Input should be a valid dictionary or object to extract fields from", "model_attributes_type");
        return None;
    };
    let mut ok = true;
    let id = match obj.get("id") {
        None | Some(Value::Null) => uuid::Uuid::new_v4(),
        Some(Value::String(s)) => parse_uuid(s).unwrap_or_else(|e| {
            f.push_path(&at("id"), &format!("Input should be a valid UUID, {e}"), "uuid_parsing");
            ok = false;
            uuid::Uuid::nil()
        }),
        Some(_) => {
            f.push_path(&at("id"), "UUID input should be a string, bytes or UUID object", "uuid_type");
            ok = false;
            uuid::Uuid::nil()
        }
    };
    let mut req_str = |f: &mut Fields<'_>, k: &str| match obj.get(k) {
        Some(Value::String(s)) => Some(s.clone()),
        None => {
            f.push_path(&at(k), "Field required", "missing");
            ok = false;
            None
        }
        Some(_) => {
            f.push_path(&at(k), "Input should be a valid string", "string_type");
            ok = false;
            None
        }
    };
    let layout_group = req_str(f, "layout_group");
    let layout = req_str(f, "layout");
    let index = match obj.get("index") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        None => {
            f.push_path(&at("index"), "Field required", "missing");
            None
        }
        Some(_) => {
            f.push_path(&at("index"), "Input should be a valid integer", "int_type");
            None
        }
    };
    let opt_str = |f: &mut Fields<'_>, k: &str| match obj.get(k) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            f.push_path(&at(k), "Input should be a valid string", "string_type");
            None
        }
    };
    let html_content = opt_str(f, "html_content");
    let speaker_note = opt_str(f, "speaker_note");
    let dict = |f: &mut Fields<'_>, k: &str, required: bool| match obj.get(k) {
        Some(v @ Value::Object(_)) => Some(v.clone()),
        None | Some(Value::Null) if !required => Some(Value::Null),
        None => {
            f.push_path(&at(k), "Field required", "missing");
            None
        }
        Some(_) => {
            f.push_path(&at(k), "Input should be a valid dictionary", "dict_type");
            None
        }
    };
    let content = dict(f, "content", true);
    let properties = dict(f, "properties", false);
    let ui = dict(f, "ui", false);
    Some(Slide {
        id: ok.then_some(id)?,
        owner_id: owner.0,
        presentation,
        layout_group: layout_group?,
        layout: layout?,
        index: index?,
        content: content?,
        html_content,
        speaker_note,
        properties: properties?,
        ui: ui?,
    })
}

async fn update(State(state): State<AppState>, owner: Owner, OptJsonBody(body): OptJsonBody) -> ApiResult<Json<Value>> {
    let mut f = Fields::new(&body);
    let id = f.uuid("id");
    let n_slides = f.int("n_slides").optional().get();
    let title = f.string("title").optional().get();
    let slides_raw = f.raw("slides").cloned();
    let mut parsed = Vec::new();
    match &slides_raw {
        Some(Value::Array(items)) => {
            let target = id.unwrap_or_default();
            for (i, v) in items.iter().enumerate() {
                parsed.extend(slide_from_json(&mut f, i, v, owner, target));
            }
        }
        Some(_) => f.push("slides", "Input should be a valid list", "list_type"),
        None => {}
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
    // Deviation `presentation-update-slides`: upstream fails every request
    // that carries slides with a 500; here they replace the deck's slides.
    let slides = if parsed.is_empty() {
        None
    } else {
        if i64::try_from(parsed.len()).unwrap_or(i64::MAX) > MAX_NUMBER_OF_SLIDES {
            return Err(too_many());
        }
        Some(parsed)
    };
    pres::update(&state.db, owner, &mut p, dirty, slides.as_deref()).await?;
    Ok(Json(p.with_slides(slides.as_deref().unwrap_or_default())))
}
