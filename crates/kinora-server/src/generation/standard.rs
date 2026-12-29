//! Standard (template) generation: `/prepare`, `/stream`, `/generate`
//! (sync and async), `/edit` and `/derive` of `endpoints/presentation.py`.

use std::time::Duration;

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue};
use serde_json::{Map, Value, json};

use super::assets::{self, ImageTargetSizes};
use super::hydrate::{apply_content_to_ui, hydrate_slide_ui};
use super::layout::{self, PresentationLayout, template_slide_ui};
use super::outline::{
    OutlineEvent, OutlineParams, generate_ppt_outline, images_from_outline, normalize_outline_payload, outline_dump, outline_from_payload,
    outline_slides, outline_with_toc, outlines_to_generate, title_from_outline, toc_required_for_outlines,
};
use super::slide_content::{SlideContentOptions, generate_slide_content};
use super::structure::generate_presentation_structure;
use super::{GenError, GenResult, hooks, sse};
use crate::async_tasks::{self, AsyncTask};
use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::image_generation::ImageGenerator;
use crate::llm::utils::DisconnectChecker;
use crate::presentations::{self as pres, MAX_NUMBER_OF_SLIDES, Presentation, Slide};
use crate::py::{py_str, py_truthy};
use crate::pyjson::dumps;
use crate::state::AppState;

/// `MAX_NUMBER_OF_SLIDES` as a length.
const MAX_SLIDES: usize = 50;

pub const TASK_TYPE: &str = "presentation.generate";
pub const EVENT_COMPLETED: &str = "presentation.generation.completed";
pub const EVENT_FAILED: &str = "presentation.generation.failed";

/// `_normalize_presentation_structure`.
#[must_use]
pub fn normalize_structure(structure: &[i64], outline_count: usize, layout_count: usize) -> Vec<i64> {
    let max = i64::try_from(layout_count).unwrap_or(i64::MAX);
    let mut out: Vec<i64> = structure.iter().take(outline_count).copied().collect();
    while out.len() < outline_count {
        out.push(random_index(max));
    }
    out.into_iter().map(|i| if (0..max).contains(&i) { i } else { random_index(max) }).collect()
}

/// `random.randrange(n)`.
fn random_index(n: i64) -> i64 {
    rand::random::<u64>().checked_rem(u64::try_from(n.max(1)).unwrap_or(1)).and_then(|v| i64::try_from(v).ok()).unwrap_or(0)
}

/// `_insert_toc_layouts`.
pub fn insert_toc_layouts(structure: &mut Vec<i64>, n_toc: i64, title_slide: bool, toc_index: i64) {
    if n_toc <= 0 || toc_index == -1 {
        return;
    }
    let at = usize::from(title_slide);
    for i in 0..usize::try_from(n_toc).unwrap_or(0) {
        structure.insert((at + i).min(structure.len()), toc_index);
    }
}

fn structure_value(slides: &[i64]) -> Value {
    json!({"slides": slides})
}

fn stored_structure(v: &Value) -> Option<Vec<i64>> {
    v.get("slides")?.as_array()?.iter().map(Value::as_i64).collect()
}

/// `presentation_task_progress_data`.
#[must_use]
pub fn progress(created: i64, remaining: i64, id: Option<uuid::Uuid>) -> Value {
    let mut m = Map::new();
    m.insert("created_slides".into(), json!(created.max(0)));
    m.insert("remaining_slides".into(), json!(remaining.max(0)));
    if let Some(id) = id {
        m.insert("presentation_id".into(), json!(id.hyphenated().to_string()));
    }
    Value::Object(m)
}

/// `SlideModel.model_dump_json()` of a slide built during generation
/// (no `properties`, pydantic field order).
#[must_use]
pub fn generated_slide_value(s: &Slide) -> Value {
    json!({
        "presentation": s.presentation.hyphenated().to_string(),
        "layout_group": s.layout_group,
        "layout": s.layout,
        "index": s.index,
        "content": s.content,
        "speaker_note": s.speaker_note,
        "ui": s.ui,
        "id": s.id.hyphenated().to_string(),
        "html_content": s.html_content,
    })
}

/// `PresentationWithSlides` of freshly generated slides.
#[must_use]
pub fn presentation_with_generated_slides(p: &Presentation, slides: &[Slide]) -> Value {
    let mut v = p.with_slides(&[]);
    v["slides"] = Value::Array(slides.iter().map(generated_slide_value).collect());
    v
}

// ------------------------------------------------------------------ prepare

/// `prepare_presentation`.
pub async fn prepare(state: &AppState, owner: Owner, id: uuid::Uuid, outlines: Vec<String>, layout: &str, title: Option<String>) -> GenResult<Value> {
    if outlines.is_empty() {
        return Err(ApiError::http(400, "Outlines are required").into());
    }
    if outlines.len() > MAX_SLIDES {
        return Err(ApiError::http(400, format!("Number of outlines cannot be greater than {MAX_NUMBER_OF_SLIDES}")).into());
    }
    let p = pres::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))?;
    let (payload, structure_layout, fonts) = layout::resolve_prepare_layout(state, owner, layout).await?;
    let total_layouts = layout::layout_count(&payload);
    if total_layouts < 1 {
        return Err(ApiError::http(400, "Layout must contain at least one slide layout").into());
    }
    let mut outline = outlines;
    let total = outline.len();
    let structure = if structure_layout.ordered {
        (0..structure_layout.slides.len()).map(|i| i64::try_from(i).unwrap_or(0)).collect()
    } else {
        generate_presentation_structure(state, &outline, &structure_layout, p.instructions.as_deref(), false, Some(&p.content), None).await?
    };
    let mut structure = normalize_structure(&structure, total, total_layouts);
    if p.include_table_of_contents {
        let n_toc = toc_required_for_outlines(i64::try_from(total).unwrap_or(0), p.include_title_slide, (p.n_slides > 0).then_some(p.n_slides));
        let toc_index = structure_layout.toc_or_list_index();
        insert_toc_layouts(&mut structure, n_toc, p.include_title_slide, toc_index);
        if toc_index != -1 && n_toc > 0 {
            outline = outline_with_toc(&outline, n_toc, p.include_title_slide);
        }
    }
    let p = pres::change(&state.db, p.id, |p| {
        p.outlines = outline_dump(&outline);
        if let Some(t) = title.filter(|t| !t.is_empty()) {
            p.title = Some(t);
        }
        p.language = String::new();
        p.layout = payload;
        p.fonts = fonts;
        p.structure = structure_value(&structure);
    })
    .await?;
    hooks::memory(p.id, hooks::Memory::StoreOutlines(&p.outlines)).await;
    Ok(json!({"presentation_id": p.id.hyphenated().to_string()}))
}

// ------------------------------------------------------------------ stream

/// What `/stream/{id}` checks before it starts streaming.
pub struct StreamPlan {
    pub presentation: Presentation,
    pub layout: PresentationLayout,
    pub structure: Vec<i64>,
    pub outline: Vec<String>,
}

/// The validation part of `stream_presentation` (standard decks).
pub async fn plan_stream(state: &AppState, mut p: Presentation) -> GenResult<StreamPlan> {
    if !py_truthy(&p.structure) {
        return Err(ApiError::http(400, "Presentation not prepared for stream").into());
    }
    if !py_truthy(&p.outlines) {
        return Err(ApiError::http(400, "Outlines can not be empty").into());
    }
    let invalid = || GenError::Http(ApiError::http(400, "Presentation has invalid generated data"));
    let structure = stored_structure(&p.structure).ok_or_else(invalid)?;
    let layout = layout::stream_layout(&p.layout).map_err(|_| invalid())?;
    let outline = outline_slides(&p.outlines).ok_or_else(invalid)?;
    if layout.slides.is_empty() {
        return Err(ApiError::http(400, "Presentation layout has no slides").into());
    }
    let normalized = normalize_structure(&structure, outline.len(), layout.slides.len());
    if normalized != structure {
        tracing::warn!("Repairing invalid prepared presentation structure: presentation_id={} old={structure:?} new={normalized:?}", p.id);
        p = pres::change(&state.db, p.id, |p| p.structure = structure_value(&normalized)).await?;
    }
    Ok(StreamPlan { presentation: p, layout, structure: normalized, outline })
}

struct PendingAssets {
    index: usize,
    task: tokio::task::JoinHandle<(Value, Result<assets::FetchedAssets, crate::image_generation::ImageError>)>,
}

/// The body of `stream_presentation` for standard decks.
pub async fn stream(state: AppState, owner: Owner, plan: StreamPlan, sink: sse::Sink) {
    let fallback = "Failed to generate presentation slides. Please try again.";
    match stream_inner(&state, owner, plan, &sink).await {
        Ok(()) | Err(GenError::Cancelled) => {}
        Err(e) => {
            sink.send(sse::error(&e, fallback, None)).await;
        }
    }
}

async fn stream_inner(state: &AppState, owner: Owner, plan: StreamPlan, sink: &sse::Sink) -> GenResult<()> {
    let StreamPlan { presentation: p, layout, structure, outline } = plan;
    let images = ImageGenerator::from_settings(state, owner).await?;
    let images = std::sync::Arc::new(images);
    let image_urls = images_from_outline(&outline);
    let disconnect = sink.disconnect_checker();
    if !sink.send(sse::chunk("{ \"slides\": [ ")).await {
        return Err(GenError::Cancelled);
    }
    let mut slides: Vec<Slide> = Vec::new();
    let mut warnings: Vec<Vec<Value>> = Vec::new();
    let mut generated_assets = Vec::new();
    let mut pending: Vec<PendingAssets> = Vec::new();

    for (i, &li) in structure.iter().enumerate() {
        let sl = &layout.slides[usize::try_from(li).unwrap_or(0)];
        let opts = SlideContentOptions {
            language: Some(&p.language),
            tone: p.tone.as_deref(),
            verbosity: p.verbosity.as_deref(),
            instructions: p.instructions.as_deref(),
            slide_number: Some(i + 1),
        };
        let content = match generate_slide_content(state, sl, &outline[i], &opts, None).await {
            Ok(c) => c,
            Err(GenError::Cancelled) => return Err(GenError::Cancelled),
            Err(e @ GenError::Http(ApiError::Internal(_))) => return Err(e),
            Err(e) => {
                sink.send(sse::error(&e, "The request failed. Please try again.", None)).await;
                return Ok(());
            }
        };
        let speaker_note = content.get("__speaker_note__").map_or_else(String::new, py_str);
        let mut slide = Slide {
            id: uuid::Uuid::new_v4(),
            owner_id: owner.0,
            presentation: p.id,
            layout_group: layout.name.clone(),
            layout: sl.id.clone(),
            index: i64::try_from(i).unwrap_or(0),
            content: Value::Object(content),
            html_content: None,
            speaker_note: Some(speaker_note),
            properties: Value::Null,
            ui: template_slide_ui(&p.layout, &sl.id).unwrap_or(Value::Null),
        };
        assets::add_placeholder_assets(state, &mut slide.content, &slide.ui);
        slide.ui = apply_content_to_ui(&slide.ui, &slide.content);
        let sizes = assets::image_target_sizes(&slide.ui, &slide.content);
        let urls = image_urls.get(i).cloned().unwrap_or_default();
        let fetches = assets::has_fetches(&slide.content, &urls);
        warnings.push(Vec::new());
        {
            let (state2, images2, mut content, ui) = (state.clone(), images.clone(), slide.content.clone(), slide.ui.clone());
            let weight = layout.icon_type.clone();
            let task = tokio::spawn(async move {
                let r = assets::fetch_slide_assets(&state2, &images2, &mut content, &ui, &urls, &weight, &sizes).await;
                (content, r)
            });
            pending.push(PendingAssets { index: i, task });
        }
        let chunk_json = serde_json::to_string(&generated_slide_value(&slide)).unwrap_or_default();
        slides.push(slide);
        if !sink.send(sse::chunk(&chunk_json)).await {
            return Err(GenError::Cancelled);
        }
        if disconnect().await {
            return Err(GenError::Cancelled);
        }
        // Report finished asset work: asset fetches overlap the next slide's
        // LLM call, and a slide without fetches is done once its chunk is out.
        let mut done: Vec<usize> = pending.iter().map(|x| x.index).filter(|&j| j < i).collect();
        if !fetches {
            done.push(i);
        }
        for j in done {
            emit_assets(state, &mut pending, &mut slides, &mut warnings, &mut generated_assets, j, sink).await?;
        }
    }
    if !sink.send(sse::chunk(" ] }")).await {
        return Err(GenError::Cancelled);
    }
    while let Some(j) = pending.first().map(|x| x.index) {
        emit_assets(state, &mut pending, &mut slides, &mut warnings, &mut generated_assets, j, sink).await?;
    }
    for s in &mut slides {
        s.ui = apply_content_to_ui(&s.ui, &s.content);
    }
    let mut change = pres::Change::begin(&state.db).await?;
    change.clear(owner, p.id).await?;
    let p = change.presentation(p.id, |_| {}).await?;
    change.add(&slides).await?;
    change.pictures(&generated_assets).await?;
    change.commit().await?;
    sink.send(sse::complete("presentation", presentation_with_generated_slides(&p, &slides))).await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn emit_assets(
    _state: &AppState,
    pending: &mut Vec<PendingAssets>,
    slides: &mut [Slide],
    warnings: &mut [Vec<Value>],
    generated: &mut Vec<crate::images::ImageAsset>,
    index: usize,
    sink: &sse::Sink,
) -> GenResult<()> {
    let Some(pos) = pending.iter().position(|x| x.index == index) else { return Ok(()) };
    let item = pending.remove(pos);
    if let Ok((content, Ok(fetched))) = item.task.await {
        slides[index].content = content;
        warnings[index].extend(fetched.warnings);
        generated.extend(fetched.assets);
    } else {
        tracing::error!("Slide asset generation failed: slide_index={index}");
        warnings[index].push(json!({"type": "asset_generation_failed", "message": "Some slide assets could not be generated."}));
    }
    slides[index].ui = apply_content_to_ui(&slides[index].ui, &slides[index].content);
    let ev = json!({
        "type": "slide_assets",
        "slide_index": index,
        "slide": generated_slide_value(&slides[index]),
        "warnings": warnings[index],
    });
    if !sink.send(sse::event(&ev)).await {
        return Err(GenError::Cancelled);
    }
    Ok(())
}

// ------------------------------------------------------------------ generate

/// `GeneratePresentationRequest`.
#[derive(Debug, Clone)]
pub struct GenerateRequest {
    pub content: String,
    pub slides_markdown: Option<Vec<String>>,
    pub instructions: Option<String>,
    pub tone: String,
    pub verbosity: String,
    pub web_search: bool,
    pub n_slides: Option<i64>,
    pub language: Option<String>,
    pub template: String,
    pub include_table_of_contents: bool,
    pub include_title_slide: bool,
    pub files: Option<Vec<String>>,
    pub export_as: String,
}

impl GenerateRequest {
    fn requested_slide_count(&self) -> i64 {
        match &self.slides_markdown {
            Some(m) if !m.is_empty() => i64::try_from(m.len()).unwrap_or(0),
            _ => self.n_slides.unwrap_or(0),
        }
    }
}

/// `check_if_api_request_is_valid` (also normalizes `template`).
pub async fn check_request(state: &AppState, owner: Owner, req: &mut GenerateRequest) -> GenResult<uuid::Uuid> {
    let id = uuid::Uuid::new_v4();
    let has_markdown = req.slides_markdown.as_ref().is_some_and(|m| !m.is_empty());
    let has_files = req.files.as_ref().is_some_and(|f| !f.is_empty());
    if req.content.is_empty() && !has_markdown && !has_files {
        return Err(ApiError::http(400, "Either content or slides markdown or files is required to generate presentation").into());
    }
    if req.n_slides.is_some_and(|n| n <= 0) {
        return Err(ApiError::http(400, "Number of slides must be greater than 0").into());
    }
    let too_many = || GenError::Http(ApiError::http(400, format!("Number of slides cannot be greater than {MAX_NUMBER_OF_SLIDES}")));
    if req.n_slides.is_some_and(|n| n > MAX_NUMBER_OF_SLIDES) {
        return Err(too_many());
    }
    if req.slides_markdown.as_ref().is_some_and(|m| m.len() > MAX_SLIDES) {
        return Err(too_many());
    }
    if req.include_table_of_contents && req.n_slides.is_some_and(|n| n < 3) {
        return Err(ApiError::http(400, "Number of slides cannot be less than 3 if table of contents is included").into());
    }
    let not_found = || GenError::Http(ApiError::http(400, "Template not found. Please use a valid template."));
    if let Some(tid) = layout::extract_template_id(Some(&req.template)) {
        if let Some(t) = crate::templates::get(&state.db, owner, &tid).await? {
            req.template = t.id;
            return Ok(id);
        }
        if crate::template_v2::resolve_default_template_id(&req.template, &state.config.templates_dir).is_some() {
            return Ok(id);
        }
        return Err(not_found());
    }
    if crate::template_v2::resolve_default_template_id(&req.template, &state.config.templates_dir).is_some() {
        return Ok(id);
    }
    Err(not_found())
}

/// `PresentationPathAndEditPath`.
#[must_use]
pub fn path_and_edit_path(file: &hooks::ExportedFile) -> Value {
    json!({
        "presentation_id": file.presentation_id.hyphenated().to_string(),
        "path": file.path,
        "edit_path": format!("/presentation?id={}", file.presentation_id.hyphenated()),
    })
}

async fn save_task(state: &AppState, task: Option<&mut AsyncTask>, f: impl FnOnce(&mut AsyncTask)) -> GenResult<()> {
    if let Some(t) = task {
        f(t);
        t.updated_at = crate::time::now();
        async_tasks::save(&state.db, t).await?;
    }
    Ok(())
}

const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(30);

/// `WebhookService.send_webhook` (fire and forget).
pub fn send_webhook(state: &AppState, owner: Owner, event: &'static str, data: Value) {
    let state = state.clone();
    tokio::spawn(async move {
        let subs = match async_tasks::webhooks::for_event(&state.db, owner, event).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("webhook lookup failed: {e}");
                return;
            }
        };
        let body = dumps(&data);
        let sends = subs.into_iter().filter_map(|s| {
            let mut headers = HeaderMap::from_iter([(CONTENT_TYPE, HeaderValue::from_static("application/json"))]);
            let secret = s.secret.filter(|x| !x.is_empty());
            if let Some(secret) = secret {
                let Ok(value) = HeaderValue::from_str(&format!("Bearer {secret}")) else {
                    tracing::warn!("Webhook {} is not sent: its secret has characters that a header cannot have", s.id);
                    return None;
                };
                headers.insert(AUTHORIZATION, value);
            }
            let (foreign, body) = (state.foreign.clone(), body.clone());
            Some(async move {
                if let Err(e) = foreign.send(reqwest::Method::POST, &s.url, headers, body, WEBHOOK_TIMEOUT).await {
                    tracing::warn!("Error sending request to webhook {}: {e}", s.id);
                }
            })
        });
        futures::future::join_all(sends).await;
    });
}

/// `APIErrorModel.from_exception(e).model_dump()`.
fn api_error_model(e: &GenError) -> Value {
    let (status, detail) = match e {
        GenError::Cancelled | GenError::Http(ApiError::Internal(_)) => (500, json!("Presentation generation failed")),
        other => other.status_detail(),
    };
    let detail = match detail {
        Value::String(s) => Value::String(s),
        other => Value::String(py_str(&other)),
    };
    json!({"status_code": status, "detail": detail})
}

/// Everything `generate_presentation_handler` needs besides the request.
pub struct GenerateContext<'a> {
    pub state: &'a AppState,
    pub owner: Owner,
    pub cookie_header: Option<String>,
    pub disconnect: Option<DisconnectChecker>,
}

/// `generate_presentation_handler`: errors are reported through the task
/// (and the failure webhook); without a task they are returned.
pub async fn generate_handler(ctx: &GenerateContext<'_>, req: GenerateRequest, id: uuid::Uuid, mut task: Option<AsyncTask>) -> GenResult<Value> {
    match generate_inner(ctx, &req, id, task.as_mut()).await {
        Ok(v) => Ok(v),
        Err(e) => {
            let model = api_error_model(&e);
            send_webhook(ctx.state, ctx.owner, EVENT_FAILED, model.clone());
            if let Some(t) = task.as_mut() {
                t.status = "error".into();
                t.message = Some("Presentation generation failed".into());
                t.error = model;
                t.updated_at = crate::time::now();
                async_tasks::save(&ctx.state.db, t).await?;
                return Ok(Value::Null);
            }
            Err(match e {
                GenError::Http(ApiError::Internal(_)) | GenError::Cancelled => GenError::Http(ApiError::http(500, "Presentation generation failed")),
                other => other,
            })
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn generate_inner(ctx: &GenerateContext<'_>, req: &GenerateRequest, id: uuid::Uuid, mut task: Option<&mut AsyncTask>) -> GenResult<Value> {
    let state = ctx.state;
    let owner = ctx.owner;
    let disconnect = ctx.disconnect.as_ref();
    let check_disconnect = || async {
        match disconnect {
            Some(d) if d().await => Err(GenError::Cancelled),
            _ => Ok(()),
        }
    };
    check_disconnect().await?;
    let language = req.language.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let mut n_slides = req.n_slides;
    let markdown = req.slides_markdown.clone().filter(|m| !m.is_empty());
    let using_markdown = markdown.is_some();
    let mut outline: Vec<String>;
    if let Some(md) = &markdown {
        if md.len() > MAX_SLIDES {
            return Err(ApiError::http(400, format!("Number of slides cannot be greater than {MAX_NUMBER_OF_SLIDES}")).into());
        }
        n_slides = Some(i64::try_from(md.len()).unwrap_or(0));
        outline = md.iter().map(|s| super::outline::normalize_outline_content(&Value::String(s.clone()))).collect();
        hooks::memory(id, hooks::Memory::StoreGenerationContext { system: None, user: None, documents: None, content: &req.content, instructions: req.instructions.as_deref() }).await;
    } else {
        save_task(state, task.as_deref_mut(), |t| {
            t.message = Some("Generating presentation outlines".into());
            t.data = progress(0, req.requested_slide_count(), Some(id));
        })
        .await?;
        let mut additional_context = String::new();
        if let Some(files) = req.files.as_ref().filter(|f| !f.is_empty()) {
            let docs = hooks::load_documents(state, owner, files, req.language.as_deref()).await?;
            if !docs.is_empty() {
                additional_context = docs.join("\n\n");
            }
        }
        let n_to_generate = match n_slides {
            Some(n) if req.include_table_of_contents => Some(outlines_to_generate(n, true, req.include_title_slide)),
            other => other,
        };
        let params = OutlineParams {
            content: req.content.clone(),
            n_slides: n_to_generate,
            language: language.clone(),
            additional_context: additional_context.clone(),
            tone: Some(req.tone.clone()),
            verbosity: Some(req.verbosity.clone()),
            instructions: req.instructions.clone(),
            include_title_slide: req.include_title_slide,
            web_search: req.web_search,
            include_table_of_contents: req.include_table_of_contents,
        };
        let (system, user) = hooks::outline_prompts(&params);
        hooks::memory(id, hooks::Memory::StoreGenerationContext { system: system.as_deref(), user: user.as_deref(), documents: Some(&additional_context), content: &req.content, instructions: req.instructions.as_deref() }).await;
        let mut text = String::new();
        let mut failure = None;
        generate_ppt_outline(state, &params, false, disconnect, &mut |ev| match ev {
            OutlineEvent::Chunk(c) => text.push_str(&c),
            OutlineEvent::Error(e) => failure = Some(e),
            OutlineEvent::Status(_) => {}
        })
        .await?;
        if let Some(e) = failure {
            return Err(e);
        }
        let Some(Value::Object(parsed)) = crate::llm::utils::dirtyjson::loads(&text) else {
            return Err(ApiError::http(400, "Failed to generate presentation outlines. Please try again.").into());
        };
        outline = outline_from_payload(&normalize_outline_payload(&parsed, MAX_SLIDES))?;
        if let Some(n) = n_to_generate {
            let n = usize::try_from(n).unwrap_or(0);
            if outline.len() < n {
                return Err(ApiError::http(400, "Failed to generate presentation outlines with requested number of slides. Please try again.").into());
            }
            outline.truncate(n);
        }
    }
    let total_outlines = outline.len();
    hooks::memory(id, hooks::Memory::StoreOutlines(&outline_dump(&outline))).await;
    save_task(state, task.as_deref_mut(), |t| t.message = Some("Selecting layout for each slide".into())).await?;

    let resolved = layout::resolve_generation_layout(state, owner, &req.template).await?;
    let layout_model = &resolved.layout;
    let structure = if layout_model.ordered {
        (0..layout_model.slides.len()).map(|i| i64::try_from(i).unwrap_or(0)).collect()
    } else {
        generate_presentation_structure(state, &outline, layout_model, req.instructions.as_deref(), using_markdown, Some(&req.content), disconnect).await?
    };
    let mut structure = normalize_structure(&structure, total_outlines, layout_model.slides.len());
    if req.include_table_of_contents && !using_markdown {
        let n_toc = toc_required_for_outlines(i64::try_from(total_outlines).unwrap_or(0), req.include_title_slide, n_slides);
        let toc_index = layout_model.toc_or_list_index();
        insert_toc_layouts(&mut structure, n_toc, req.include_title_slide, toc_index);
        if toc_index != -1 && n_toc > 0 {
            outline = outline_with_toc(&outline, n_toc, req.include_title_slide);
        }
    }
    let final_n = n_slides.unwrap_or_else(|| i64::try_from(outline.len()).unwrap_or(0));
    let mut p = Presentation::new(owner, req.content.clone(), final_n, language.clone().unwrap_or_default());
    p.id = id;
    p.title = Some(title_from_outline(&outline));
    p.outlines = outline_dump(&outline);
    p.layout = resolved.payload.clone();
    p.structure = structure_value(&structure);
    p.tone = Some(req.tone.clone());
    p.verbosity = Some(req.verbosity.clone());
    p.instructions.clone_from(&req.instructions);
    p.fonts = resolved.fonts.clone();
    p.theme = resolved.theme.clone();
    save_task(state, task.as_deref_mut(), |t| {
        t.message = Some("Generating slides".into());
        t.data = progress(0, final_n, Some(id));
    })
    .await?;

    let images = std::sync::Arc::new(ImageGenerator::from_settings(state, owner).await?);
    let slide_layouts: Vec<_> = structure.iter().map(|&i| layout_model.slides[usize::try_from(i).unwrap_or(0)].clone()).collect();
    let total = slide_layouts.len();
    let mut slides: Vec<Slide> = Vec::new();
    let mut asset_tasks = Vec::new();
    for start in (0..total).step_by(10) {
        check_disconnect().await?;
        let end = (start + 10).min(total);
        let futs = (start..end).map(|i| {
            let opts = SlideContentOptions {
                language: language.as_deref(),
                tone: Some(&req.tone),
                verbosity: Some(&req.verbosity),
                instructions: req.instructions.as_deref(),
                slide_number: Some(i + 1),
            };
            let sl = &slide_layouts[i];
            let o = &outline[i];
            async move { generate_slide_content(state, sl, o, &opts, disconnect).await }
        });
        let contents = futures::future::join_all(futs).await;
        let mut batch = Vec::new();
        for (offset, content) in contents.into_iter().enumerate() {
            let content = content?;
            let i = start + offset;
            let sl = &slide_layouts[i];
            let slide = Slide {
                id: uuid::Uuid::new_v4(),
                owner_id: owner.0,
                presentation: id,
                layout_group: layout_model.name.clone(),
                layout: sl.id.clone(),
                index: i64::try_from(i).unwrap_or(0),
                speaker_note: content.get("__speaker_note__").map(py_str),
                content: Value::Object(content),
                html_content: None,
                properties: Value::Null,
                ui: template_slide_ui(&resolved.payload, &sl.id).unwrap_or(Value::Null),
            };
            batch.push(slides.len());
            slides.push(slide);
        }
        let created = i64::try_from(slides.len()).unwrap_or(0);
        save_task(state, task.as_deref_mut(), |t| t.data = progress(created, i64::try_from(total).unwrap_or(0) - created, Some(id))).await?;
        let urls_for_batch = if using_markdown { images_from_outline(&outline[start..end]) } else { vec![Vec::new(); batch.len()] };
        for (offset, &si) in batch.iter().enumerate() {
            let s = &slides[si];
            let sizes: ImageTargetSizes = assets::image_target_sizes(&s.ui, &s.content);
            let (st, im, mut content, ui) = (state.clone(), images.clone(), s.content.clone(), s.ui.clone());
            let urls = urls_for_batch.get(offset).cloned().unwrap_or_default();
            let weight = layout_model.icon_type.clone();
            asset_tasks.push((
                si,
                tokio::spawn(async move {
                    let r = assets::fetch_slide_assets(&st, &im, &mut content, &ui, &urls, &weight, &sizes).await;
                    (content, r)
                }),
            ));
        }
    }
    let created = i64::try_from(slides.len()).unwrap_or(0);
    save_task(state, task.as_deref_mut(), |t| {
        t.message = Some("Fetching assets for slides".into());
        t.data = progress(created, 0, Some(id));
    })
    .await?;
    let mut generated_assets = Vec::new();
    for (si, handle) in asset_tasks {
        let (content, r) = handle.await.map_err(|e| GenError::Http(ApiError::Internal(e.into())))?;
        let fetched = r.map_err(ApiError::from)?;
        for w in &fetched.warnings {
            tracing::warn!("Slide image generation warning: presentation_id={id} detail={}", w.get("detail").map(py_str).unwrap_or_default());
        }
        slides[si].content = content;
        generated_assets.extend(fetched.assets);
    }
    for s in &mut slides {
        s.ui = hydrate_slide_ui(&s.ui, &s.layout, &s.content, &resolved.payload);
    }
    pres::create(&state.db, &p, &slides).await?;
    for a in &generated_assets {
        crate::images::insert(&state.db, a).await?;
    }
    save_task(state, task.as_deref_mut(), |t| t.message = Some("Exporting presentation".into())).await?;
    let title = p.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let exported = hooks::export_presentation(state, owner, id, &title, &req.export_as, ctx.cookie_header.as_deref()).await?;
    let response = path_and_edit_path(&exported);
    save_task(state, task, |t| {
        t.message = Some("Presentation generation completed".into());
        t.status = "completed".into();
        let mut data = progress(created, 0, Some(id));
        data["path"] = response["path"].clone();
        data["edit_path"] = response["edit_path"].clone();
        t.data = data;
    })
    .await?;
    send_webhook(state, owner, EVENT_COMPLETED, response.clone());
    Ok(response)
}

/// `_run_generate_presentation_task`.
pub async fn run_generate_task(state: AppState, owner: Owner, req: GenerateRequest, id: uuid::Uuid, task_id: String, cookie: Option<String>) {
    let Ok(Some(mut task)) = async_tasks::get(&state.db, owner, &task_id).await else {
        tracing::warn!("[presentation.generate.async] task missing task_id={task_id}");
        return;
    };
    task.status = "pending".into();
    task.message = Some("Starting presentation generation".into());
    task.data = progress(0, req.requested_slide_count(), Some(id));
    task.updated_at = crate::time::now();
    if async_tasks::save(&state.db, &mut task).await.is_err() {
        return;
    }
    let ctx = GenerateContext { state: &state, owner, cookie_header: cookie, disconnect: None };
    if let Err(e) = generate_handler(&ctx, req, id, Some(task)).await {
        tracing::error!("async presentation generation failed: {:?}", ApiError::from(e));
    }
}

/// `MCP` result links made absolute (`absolute_mcp_result_links`).
#[must_use]
pub fn absolute_mcp_links(headers: &HeaderMap, mut v: Value) -> Value {
    if headers.get("X-Kinora-MCP-Request").and_then(|h| h.to_str().ok()).map(str::trim) != Some("1") {
        return v;
    }
    let origin = std::env::var("KINORA_PUBLIC_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"));
    let first = |name: &str| headers.get(name).and_then(|h| h.to_str().ok()).map(|s| s.split(',').next().unwrap_or("").trim().to_owned()).filter(|s| !s.is_empty());
    let prefix = origin.or_else(|| {
        let scheme = first("x-forwarded-proto").filter(|s| s == "http" || s == "https").unwrap_or_else(|| "http".into());
        let host = first("x-forwarded-host").or_else(|| first("host"))?;
        Some(format!("{scheme}://{host}"))
    });
    let Some(prefix) = prefix else { return v };
    if let Value::Object(m) = &mut v {
        for k in ["path", "edit_path", "preview_url"] {
            if let Some(Value::String(s)) = m.get(k)
                && s.starts_with('/')
            {
                let n = format!("{prefix}{s}");
                m.insert(k.into(), Value::String(n));
            }
        }
    }
    v
}

// ------------------------------------------------------------------ edit / derive

/// `deep_update`.
pub fn deep_update(original: &mut Value, updates: &Value) {
    let (Value::Object(orig), Value::Object(upd)) = (original, updates) else { return };
    for (k, v) in upd {
        match orig.get_mut(k) {
            Some(o) => match (o, v) {
                (o @ Value::Object(_), Value::Object(_)) => deep_update(o, v),
                (Value::Array(oa), Value::Array(va)) => {
                    if va.is_empty() {
                        continue;
                    }
                    if va.len() == 1 && va[0].is_object() {
                        if oa.first().is_some_and(Value::is_object) {
                            deep_update(&mut oa[0], &va[0]);
                        } else if !oa.is_empty() {
                            oa[0] = va[0].clone();
                        }
                        // Python indexes `original[key][0]` of an empty list: IndexError.
                    } else {
                        for i in 0..oa.len().min(va.len()) {
                            if oa[i].is_object() && va[i].is_object() {
                                deep_update(&mut oa[i], &va[i]);
                            } else {
                                oa[i] = va[i].clone();
                            }
                        }
                    }
                }
                (o, v) if !v.is_object() && !v.is_array() => *o = v.clone(),
                _ => {}
            },
            None => {
                if !v.is_object() && !v.is_array() {
                    orig.insert(k.clone(), v.clone());
                }
            }
        }
    }
}

/// `EditPresentationRequest.slides`: `(index, content)`.
pub type SlideUpdates = Vec<(i64, Value)>;

fn new_slide(s: &Slide, presentation: uuid::Uuid, content: Option<Value>) -> Slide {
    let mut n = s.duplicate(presentation);
    if let Some(c) = content.filter(py_truthy) {
        n.content = c;
    }
    n
}

/// `edit_presentation_with_new_content` / `derive_presentation_from_existing_one`.
pub async fn edit_or_derive(state: &AppState, owner: Owner, id: uuid::Uuid, updates: &SlideUpdates, export_as: &str, cookie: Option<&str>, derive: bool) -> GenResult<Value> {
    let p = pres::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))?;
    let rows = sqlx::query("SELECT id FROM slides WHERE presentation = ? AND (? IS NULL OR owner_id = ?) ORDER BY rowid")
        .bind(crate::db::uuid_db(id))
        .bind(owner.db())
        .bind(owner.db())
        .fetch_all(&state.db)
        .await?;
    let ids: Vec<String> = rows.iter().filter_map(|r| sqlx::Row::try_get::<String, _>(r, "id").ok()).collect();
    let all = pres::slides(&state.db, owner, id).await?;
    let ordered: Vec<&Slide> = ids.iter().filter_map(|i| all.iter().find(|s| crate::db::uuid_db(s.id) == *i)).collect();
    let target = if derive { p.duplicate() } else { p.clone() };
    let mut new_slides = Vec::new();
    let mut to_delete = Vec::new();
    for s in ordered {
        let upd = updates.iter().find(|(i, _)| *i == s.index).map(|(_, c)| {
            let mut c2 = s.content.clone();
            deep_update(&mut c2, c);
            c2
        });
        if !derive && upd.is_none() {
            continue;
        }
        let mut n = new_slide(s, target.id, upd);
        n.ui = hydrate_slide_ui(&n.ui, &n.layout, &n.content, &target.layout);
        if !derive {
            to_delete.push(s.id);
        }
        new_slides.push(n);
    }
    if derive {
        pres::create(&state.db, &target, &new_slides).await?;
    } else {
        let mut change = pres::Change::begin(&state.db).await?;
        for sid in to_delete {
            // Read with the owner above.
            change.delete(sid).await?;
        }
        change.add(&new_slides).await?;
        change.commit().await?;
    }
    let title = target.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let exported = hooks::export_presentation(state, owner, target.id, &title, export_as, cookie).await?;
    Ok(path_and_edit_path(&exported))
}
