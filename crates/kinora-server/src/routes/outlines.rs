//! `/api/v1/ppt/outlines/*` (`api/v1/ppt/endpoints/outlines.py`).

use axum::Json;
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::get;
use serde_json::{Value, json};

use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::generation::outline::{
    OutlineEvent, OutlineParams, generate_ppt_outline, normalize_outline_content, normalize_outline_payload, outline_dump,
    outline_from_payload, outline_slides, outlines_to_generate, title_from_outline,
};
use crate::generation::{GenError, hooks, sse};
use crate::presentations::{self as pres, MAX_NUMBER_OF_SLIDES, Presentation};
use crate::py::py_truthy;
use crate::state::AppState;
use crate::validate::{Fields, JsonBody, path_uuid};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/outlines/{id}", get(get_outline).put(update_outline))
        .route("/api/v1/ppt/outlines/stream/{id}", get(stream_outlines))
}

pub(crate) async fn load(state: &AppState, owner: Owner, raw_id: &str) -> ApiResult<Presentation> {
    let id = path_uuid("id", raw_id)?;
    pres::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))
}

/// A `List[SlideOutlineModel]` field (max `MAX_NUMBER_OF_SLIDES` when `limit`).
pub(crate) fn outline_list(f: &mut Fields<'_>, name: &'static str, limit: bool) -> Option<Vec<String>> {
    let Some(raw) = f.raw(name) else {
        f.push(name, "Field required", "missing");
        return None;
    };
    let Value::Array(items) = raw else {
        f.push(name, "Input should be a valid list", "list_type");
        return None;
    };
    let mut ok = true;
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if let Value::Object(m) = item {
            if let Some(v) = m.get("content") {
                out.push(normalize_outline_content(v));
            } else {
                f.push_path(&[json!(name), json!(i), json!("content")], "Field required", "missing");
                ok = false;
            }
        } else {
            f.push_path(&[json!(name), json!(i)], "Input should be a valid dictionary or instance of SlideOutlineModel", "model_type");
            ok = false;
        }
    }
    if ok && limit && out.len() > usize::try_from(MAX_NUMBER_OF_SLIDES).unwrap_or(usize::MAX) {
        f.push(name, &format!("List should have at most {MAX_NUMBER_OF_SLIDES} items after validation, not {}", out.len()), "too_long");
        return None;
    }
    ok.then_some(out)
}

async fn get_outline(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let p = load(&state, owner, &id).await?;
    if !py_truthy(&p.outlines) {
        return Ok(Json(json!({"slides": []})));
    }
    let slides = outline_slides(&p.outlines).ok_or_else(|| ApiError::Internal(anyhow::anyhow!("invalid stored outlines")))?;
    Ok(Json(outline_dump(&slides)))
}

async fn update_outline(State(state): State<AppState>, owner: Owner, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let id = path_uuid("id", &id)?;
    let mut f = Fields::new(&body);
    let slides = outline_list(&mut f, "slides", true);
    f.finish()?;
    let slides = slides.unwrap_or_default();
    let p = pres::get(&state.db, owner, id).await?.ok_or_else(|| ApiError::not_found("Presentation not found"))?;
    let p = pres::change(&state.db, p.id, |p| {
        p.outlines = outline_dump(&slides);
        p.n_slides = i64::try_from(slides.len()).unwrap_or(0);
        p.title = Some(title_from_outline(&slides));
    })
    .await?;
    hooks::memory(p.id, hooks::Memory::StoreOutlines(&p.outlines)).await;
    Ok(Json(outline_dump(&slides)))
}

async fn stream_outlines(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Response> {
    let p = load(&state, owner, &id).await?;
    // The endpoint logs `get_web_search_route()` first, which raises the
    // 400 for an unsupported provider before the stream starts.
    let route_env = crate::generation::web_search::request_env(&state).await;
    crate::generation::web_search::web_search_route(&route_env).map_err(ApiError::from)?;
    Ok(sse::stream(move |sink| async move {
        let fallback = "Failed to generate presentation outlines. Please try again.";
        if let Err(e) = outline_stream(&state, owner, p, &sink).await {
            if matches!(e, GenError::Cancelled) {
                return;
            }
            sink.send(sse::error(&e, fallback, None)).await;
        }
    }))
}

async fn outline_stream(state: &AppState, owner: Owner, p: Presentation, sink: &sse::Sink) -> Result<(), GenError> {
    if sink.closed() {
        return Ok(());
    }
    sink.send(sse::status("Preparing your presentation outline")).await;
    let mut additional_context = String::new();
    let file_paths: Vec<String> = p.file_paths.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    if py_truthy(&p.file_paths) {
        let docs = hooks::load_documents(state, owner, &file_paths, Some(&p.language)).await?;
        if !docs.is_empty() {
            additional_context = docs.join("\n\n");
        }
    }
    let n_to_generate = (p.n_slides > 0).then(|| outlines_to_generate(p.n_slides, p.include_table_of_contents, p.include_title_slide));
    let params = OutlineParams {
        content: p.content.clone(),
        n_slides: n_to_generate,
        language: Some(p.language.clone()),
        additional_context: additional_context.clone(),
        tone: p.tone.clone(),
        verbosity: p.verbosity.clone(),
        instructions: p.instructions.clone(),
        include_title_slide: p.include_title_slide,
        web_search: p.web_search,
        include_table_of_contents: p.include_table_of_contents,
    };
    let (system, user) = hooks::outline_prompts(&params);
    hooks::memory(p.id, hooks::Memory::StoreGenerationContext { system: system.as_deref(), user: user.as_deref(), documents: Some(&additional_context), content: &p.content, instructions: p.instructions.as_deref() }).await;

    // Events are forwarded through an unbounded channel so the LLM stream
    // callback stays synchronous.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<OutlineEvent>();
    let disconnect = sink.disconnect_checker();
    let gen_state = state.clone();
    let task = tokio::spawn(async move {
        let mut cb = move |e: OutlineEvent| {
            let _ = tx.send(e);
        };
        generate_ppt_outline(&gen_state, &params, true, Some(&disconnect), &mut cb).await
    });
    let mut text = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            OutlineEvent::Status(s) => {
                sink.send(sse::status(&s)).await;
            }
            OutlineEvent::Error(e) => {
                sink.send(sse::error(&e, "The request failed. Please try again.", None)).await;
                return Ok(());
            }
            OutlineEvent::Chunk(c) => {
                if !sink.send(sse::chunk(&c)).await {
                    return Err(GenError::Cancelled);
                }
                text.push_str(&c);
            }
        }
    }
    task.await.map_err(|e| GenError::Http(ApiError::Internal(e.into())))??;

    let invalid = || {
        sse::event(&json!({
            "type": "error",
            "detail": "The AI returned invalid presentation outlines. Please try again.",
            "code": "provider_invalid_response",
            "retryable": true,
        }))
    };
    let Some(Value::Object(parsed)) = crate::llm::utils::dirtyjson::loads(&text) else {
        sink.send(invalid()).await;
        return Ok(());
    };
    let normalized = normalize_outline_payload(&parsed, usize::try_from(MAX_NUMBER_OF_SLIDES).unwrap_or(usize::MAX));
    let mut slides = outline_from_payload(&normalized)?;
    if let Some(n) = n_to_generate {
        let n = usize::try_from(n).unwrap_or(0);
        if slides.len() < n {
            sink.send(sse::event(&json!({
                "type": "error",
                "detail": "Failed to generate presentation outlines with requested number of slides. Please try again.",
            })))
            .await;
            return Ok(());
        }
        slides.truncate(n);
    }
    let p = pres::change(&state.db, p.id, |p| {
        if p.n_slides <= 0 {
            p.n_slides = i64::try_from(slides.len()).unwrap_or(0);
        }
        p.outlines = outline_dump(&slides);
        p.title = Some(title_from_outline(&slides));
    })
    .await?;
    hooks::memory(p.id, hooks::Memory::StoreOutlines(&p.outlines)).await;
    sink.send(sse::complete("presentation", p.model())).await;
    Ok(())
}
