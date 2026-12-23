//! `/api/v1/ppt/slide/*` (`api/v1/ppt/endpoints/slide.py`).

use axum::Json;
use axum::extract::State;
use axum::routing::post;
use serde_json::Value;

use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::generation::assets;
use crate::generation::edit::{EditOptions, edit_slide_content, edit_slide_html, select_layout_on_edit};
use crate::generation::hydrate::hydrate_slide_ui;
use crate::generation::layout::{is_template_payload, stream_layout, template_slide_ui};
use crate::generation::{GenError, hooks};
use crate::image_generation::ImageGenerator;
use crate::presentations::{self as pres, Slide};
use crate::py::py_str;
use crate::state::AppState;
use crate::validate::{Fields, JsonBody};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new().route("/api/v1/ppt/slide/edit", post(edit)).route("/api/v1/ppt/slide/edit-html", post(edit_html))
}

async fn load(state: &AppState, owner: Owner, id: uuid::Uuid) -> Result<(Slide, pres::Presentation), GenError> {
    let slide = pres::get_slide(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Slide not found"))?;
    let p = pres::get(&state.db, owner, slide.presentation).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))?;
    Ok((slide, p))
}

/// Give a slide row a new id (`slide.id = uuid4(); commit()`).
async fn save_with_new_id(state: &AppState, slide: &mut Slide) -> Result<(), GenError> {
    let old = slide.id;
    slide.id = uuid::Uuid::new_v4();
    sqlx::query("UPDATE slides SET id = ? WHERE id = ?")
        .bind(crate::db::uuid_db(slide.id))
        .bind(crate::db::uuid_db(old))
        .execute(&state.db)
        .await?;
    pres::save_slide(&state.db, slide).await?;
    Ok(())
}

async fn edit(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let mut f = Fields::new(&body);
    let id = f.uuid("id");
    let prompt = f.string("prompt").get();
    f.finish()?;
    let (Some(id), Some(prompt)) = (id, prompt) else { return Err(ApiError::http(422, "invalid request").into()) };
    let (mut slide, p) = load(&state, owner, id).await?;
    let memory = hooks::memory(p.id, hooks::Memory::RetrieveContext(&prompt)).await;
    let layout = stream_layout(&p.layout)?;
    let slide_layout = select_layout_on_edit(&state, &prompt, &layout, &slide.layout, &slide.content, &memory).await?;
    let opts = EditOptions {
        language: Some(&p.language),
        tone: p.tone.as_deref(),
        verbosity: p.verbosity.as_deref(),
        instructions: p.instructions.as_deref(),
        memory_context: &memory,
    };
    let mut edited = Value::Object(edit_slide_content(&state, &prompt, &slide.content, &slide_layout, &opts).await?);
    let images = ImageGenerator::from_settings(&state, owner).await?;
    let template = is_template_payload(&p.layout) || slide.ui.is_object();
    let old_ui = template_slide_ui(&p.layout, &slide.layout).unwrap_or_else(|| slide.ui.clone());
    let old_sizes = assets::image_target_sizes(&old_ui, &slide.content);
    let new_sizes = assets::image_target_sizes(&template_slide_ui(&p.layout, &slide_layout.id).unwrap_or(Value::Null), &edited);
    let fetched = assets::fetch_changed_assets(&state, &images, &slide.content, &mut edited, &layout.icon_type, template, &old_sizes, &new_sizes).await;
    for w in &fetched.warnings {
        tracing::warn!("Slide edit image generation warning: presentation_id={} detail={:?}", p.id, w.get("detail"));
    }
    slide.content = edited.clone();
    if slide.layout != slide_layout.id && is_template_payload(&p.layout) {
        slide.ui = template_slide_ui(&p.layout, &slide_layout.id).unwrap_or(Value::Null);
    }
    slide.layout.clone_from(&slide_layout.id);
    slide.ui = hydrate_slide_ui(&slide.ui, &slide.layout, &slide.content, &p.layout);
    slide.speaker_note = Some(edited.get("__speaker_note__").map_or_else(String::new, py_str));
    save_with_new_id(&state, &mut slide).await?;
    for a in &fetched.assets {
        crate::images::insert(&state.db, a).await?;
    }
    hooks::memory(p.id, hooks::Memory::StoreSlideEdit { index: slide.index, prompt: &prompt, content: &edited }).await;
    Ok(Json(slide.model()))
}

async fn edit_html(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> Result<Json<Value>, GenError> {
    let mut f = Fields::new(&body);
    let id = f.uuid("id");
    let prompt = f.string("prompt").get();
    let html = f.string("html").optional().get();
    f.finish()?;
    let (Some(id), Some(prompt)) = (id, prompt) else { return Err(ApiError::http(422, "invalid request").into()) };
    let (mut slide, p) = load(&state, owner, id).await?;
    let html = html.filter(|h| !h.is_empty()).or_else(|| slide.html_content.clone().filter(|h| !h.is_empty()));
    let Some(html) = html else { return Err(ApiError::http(400, "No HTML to edit").into()) };
    let memory = hooks::memory(p.id, hooks::Memory::RetrieveContext(&prompt)).await;
    let edited = edit_slide_html(&state, &prompt, &html, &memory).await?;
    slide.html_content = Some(edited.clone());
    save_with_new_id(&state, &mut slide).await?;
    hooks::memory(p.id, hooks::Memory::StoreSlideEdit { index: slide.index, prompt: &prompt, content: &Value::String(edited) }).await;
    Ok(Json(slide.model()))
}
