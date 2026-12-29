//! Template creation and editing endpoints of `api/v1/ppt/endpoints/template.py`:
//! slide previews, init, async create (+ retry), slide layouts (create,
//! prompt, patch), component blocks, metadata and the MCP upload.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{patch, post};
use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::async_tasks::{self, AsyncTask};
use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult, FieldError};
use crate::llm::errors::{Failure, LlmCallError, handle_llm_client_exceptions};
use crate::py::{py_str, py_truthy};
use crate::state::AppState;
use crate::template_schema::{self as ts, LayoutGenerationOptions};
use crate::template_v2::preview::{self, PreviewRequest, Upload};
use crate::template_v2::{certified, export_task, llm as tllm, prompted, pyval, theme};
use crate::templates::{self as tpl, Template};
use crate::validate::{Form, JsonBody, OptJsonBody};

const TASK_TEMPLATE_CREATE: &str = "template.create";
const TASK_TEMPLATE_PREVIEW: &str = "template.preview";
const SLIDE_LAYOUT_GENERATION_MAX_TOKENS: i64 = 16000;
const MCP_TEMPLATE_UPLOAD_MAX_TOTAL_BYTES: usize = 100 * 1024 * 1024;
const MCP_TEMPLATE_UPLOAD_MAX_BASE64_CHARS: usize = 4 * MCP_TEMPLATE_UPLOAD_MAX_TOTAL_BYTES.div_ceil(3) + 4 * 32;
const TEMPLATE_PREVIEW_MAX_PPTX_BYTES: usize = 100 * 1024 * 1024;
const MAX_FONT_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
const PPTX_NOT_FOUND: &str = "PPTX file not found. MCP clients must call upload_template_assets with the PPTX file contents and use the returned pptx_url; a host application attachment ID cannot be used directly.";

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/template/fonts-upload-and-slides-preview", post(preview_sync))
        .route("/api/v1/ppt/template/fonts-upload-and-slides-preview/async", post(preview_async))
        .route("/api/v1/ppt/template/mcp-upload", post(mcp_upload))
        .route("/api/v1/ppt/template/init", post(init))
        .route("/api/v1/ppt/template/async", post(create_async))
        .route("/api/v1/ppt/template/async/{task_id}/retry", post(retry))
        .route("/api/v1/ppt/template/layouts/generate", post(layouts_generate))
        .route("/api/v1/ppt/template/layouts/create", post(layouts_create))
        .route("/api/v1/ppt/template/generate-blocks", post(generate_blocks))
        .route("/api/v1/ppt/template/{id}/layouts", patch(patch_layouts))
        .route("/api/v1/ppt/template/{id}", patch(patch_metadata))
}

fn http(status: u16, detail: impl Into<String>) -> ApiError {
    ApiError::http(status, detail)
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(anyhow::anyhow!("{e}"))
}

fn ferr(loc: Vec<Value>, msg: &str, kind: &str) -> FieldError {
    FieldError { loc, msg: msg.to_owned(), kind: kind.to_owned() }
}

fn body_loc(path: &[&str]) -> Vec<Value> {
    std::iter::once("body").chain(path.iter().copied()).map(|s| json!(s)).collect()
}

fn model_error(msg: &str) -> ApiError {
    ApiError::Validation(vec![ferr(body_loc(&[]), &format!("Value error, {msg}"), "value_error")])
}

/// pyval errors re-rooted under `prefix`.
fn pyval_errors(prefix: &[Value], e: &pyval::ValidationError) -> Vec<FieldError> {
    e.errors
        .iter()
        .map(|x| {
            let mut loc = prefix.to_vec();
            loc.extend(x["loc"].as_array().cloned().unwrap_or_default());
            ferr(loc, x["msg"].as_str().unwrap_or(""), x["type"].as_str().unwrap_or("value_error"))
        })
        .collect()
}

/// `APIErrorModel.from_exception(...)` for a background task.
fn task_error(e: &ApiError, fallback: &str) -> Value {
    match e {
        ApiError::Http { status, detail } => {
            let detail = detail.as_str().map_or_else(|| py_str(detail), str::to_owned);
            json!({"status_code": status.as_u16(), "detail": detail})
        }
        _ => json!({"status_code": 500, "detail": fallback}),
    }
}

// ------------------------------------------------------------ request parsing

/// A lax pydantic `int` (`ge=0` checked by callers).
fn lax_int(v: &Value) -> Result<i64, (&'static str, &'static str)> {
    match v {
        Value::Number(n) if n.is_i64() => Ok(n.as_i64().unwrap_or_default()),
        #[allow(clippy::cast_possible_truncation)]
        Value::Number(n) if n.as_f64().is_some_and(|f| f.fract() == 0.0) => Ok(n.as_f64().unwrap_or_default() as i64),
        Value::Number(_) => Err(("Input should be a valid integer, got a number with a fractional part", "int_from_float")),
        Value::String(s) => s.trim().parse().map_err(|_| ("Input should be a valid integer, unable to parse string as an integer", "int_parsing")),
        Value::Bool(b) => Ok(i64::from(*b)),
        _ => Err(("Input should be a valid integer", "int_type")),
    }
}

fn opt_int(obj: &Map<String, Value>, key: &str, errors: &mut Vec<FieldError>) -> Option<i64> {
    let v = obj.get(key).filter(|v| !v.is_null())?;
    match lax_int(v) {
        Ok(i) if i < 0 => {
            errors.push(ferr(body_loc(&[key]), "Input should be greater than or equal to 0", "greater_than_equal"));
            None
        }
        Ok(i) => Some(i),
        Err((m, k)) => {
            errors.push(ferr(body_loc(&[key]), m, k));
            None
        }
    }
}

fn opt_str(obj: &Map<String, Value>, key: &str, errors: &mut Vec<FieldError>) -> Option<String> {
    match obj.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(ferr(body_loc(&[key]), "Input should be a valid string", "string_type"));
            None
        }
    }
}

/// `template_id` with `AliasChoices("template_id", "id")`.
fn template_id_field(obj: &Map<String, Value>, errors: &mut Vec<FieldError>) -> Option<String> {
    match obj.get("template_id").or_else(|| obj.get("id")) {
        None => {
            errors.push(ferr(body_loc(&["template_id"]), "Field required", "missing"));
            None
        }
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(ferr(body_loc(&["template_id"]), "Input should be a valid string", "string_type"));
            None
        }
    }
}

fn icon_type_error() -> String {
    "Input should be 'bold', 'duotone', 'fill', 'light', 'regular' or 'thin'".into()
}

/// `Optional[IconType]`: `Ok(None)` for null.
fn icon_type_field(v: &Value, loc: Vec<Value>, errors: &mut Vec<FieldError>) -> Option<Value> {
    match v {
        Value::Null => Some(Value::Null),
        Value::String(s) if tpl::ICON_TYPES.contains(&s.as_str()) => Some(v.clone()),
        _ => {
            errors.push(ferr(loc, &icon_type_error(), "enum"));
            None
        }
    }
}

/// `LayoutGenerationOptions` (`extra="forbid", strict=True`): the fields set.
fn generation_options_field(v: &Value, loc: &[&str], errors: &mut Vec<FieldError>) -> Option<Map<String, Value>> {
    let Some(obj) = v.as_object() else {
        errors.push(ferr(body_loc(loc), "Input should be a valid dictionary or instance of LayoutGenerationOptions", "model_type"));
        return None;
    };
    let before = errors.len();
    for (k, val) in obj {
        let mut l: Vec<&str> = loc.to_vec();
        l.push(k);
        if !["text_growth", "visual_replacement", "flexible_grouping"].contains(&k.as_str()) {
            errors.push(ferr(body_loc(&l), "Extra inputs are not permitted", "extra_forbidden"));
        } else if !val.is_boolean() {
            errors.push(ferr(body_loc(&l), "Input should be a valid boolean", "bool_type"));
        }
    }
    (errors.len() == before).then(|| obj.clone())
}

fn apply_options(base: LayoutGenerationOptions, set: &Map<String, Value>) -> LayoutGenerationOptions {
    let mut o = base;
    for (k, v) in set {
        let b = v.as_bool().unwrap_or(true);
        match k.as_str() {
            "text_growth" => o.text_growth = b,
            "visual_replacement" => o.visual_replacement = b,
            "flexible_grouping" => o.flexible_grouping = b,
            _ => {}
        }
    }
    o
}

/// `InitTemplateRequest` / `CreateTemplateRequest`.
#[derive(Debug, Clone)]
struct InitRequest {
    pptx_url: String,
    slide_image_urls: Vec<String>,
    fonts: Map<String, Value>,
    name: Option<String>,
    description: Option<String>,
    icon_type: Value,
    /// `generation_options` when explicitly set.
    generation_options: Option<Map<String, Value>>,
}

impl InitRequest {
    fn parse(obj: &Map<String, Value>) -> ApiResult<Self> {
        let mut errors = Vec::new();
        let pptx_url = match obj.get("pptx_url") {
            None => {
                errors.push(ferr(body_loc(&["pptx_url"]), "Field required", "missing"));
                None
            }
            Some(Value::String(s)) if s.is_empty() => {
                errors.push(ferr(body_loc(&["pptx_url"]), "String should have at least 1 character", "string_too_short"));
                None
            }
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                errors.push(ferr(body_loc(&["pptx_url"]), "Input should be a valid string", "string_type"));
                None
            }
        };
        let slide_image_urls = match obj.get("slide_image_urls") {
            None => {
                errors.push(ferr(body_loc(&["slide_image_urls"]), "Field required", "missing"));
                None
            }
            Some(Value::Array(items)) => {
                let mut out = Vec::new();
                let before = errors.len();
                for (i, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(s) => out.push(s.to_owned()),
                        None => errors.push(ferr(vec![json!("body"), json!("slide_image_urls"), json!(i)], "Input should be a valid string", "string_type")),
                    }
                }
                if errors.len() == before && out.is_empty() {
                    errors.push(ferr(body_loc(&["slide_image_urls"]), "List should have at least 1 item after validation, not 0", "too_short"));
                }
                Some(out)
            }
            Some(_) => {
                errors.push(ferr(body_loc(&["slide_image_urls"]), "Input should be a valid list", "list_type"));
                None
            }
        };
        let fonts = match obj.get("fonts") {
            None => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => {
                errors.push(ferr(body_loc(&["fonts"]), "Input should be a valid dictionary", "dict_type"));
                Map::new()
            }
        };
        let name = opt_str(obj, "name", &mut errors);
        let description = opt_str(obj, "description", &mut errors);
        let icon_type = match obj.get("icon_type") {
            None => json!(tpl::DEFAULT_ICON_TYPE),
            Some(v) => icon_type_field(v, body_loc(&["icon_type"]), &mut errors).unwrap_or(Value::Null),
        };
        let generation_options = obj.get("generation_options").and_then(|v| generation_options_field(v, &["generation_options"], &mut errors));
        if !errors.is_empty() {
            return Err(ApiError::Validation(errors));
        }
        Ok(Self {
            pptx_url: pptx_url.unwrap_or_default(),
            slide_image_urls: slide_image_urls.unwrap_or_default(),
            fonts,
            name,
            description,
            icon_type,
            generation_options,
        })
    }

    /// `model_dump(mode="json", exclude={"generation_options"})` plus the
    /// explicit options.
    fn payload(&self) -> Value {
        let mut m = json!({
            "pptx_url": self.pptx_url,
            "slide_image_urls": self.slide_image_urls,
            "fonts": self.fonts,
            "name": self.name,
            "description": self.description,
            "icon_type": self.icon_type,
        });
        if let Some(o) = &self.generation_options {
            m["generation_options"] = json!(apply_options(LayoutGenerationOptions::default(), o));
        }
        m
    }

    fn options(&self) -> LayoutGenerationOptions {
        self.generation_options.as_ref().map_or_else(LayoutGenerationOptions::default, |o| apply_options(LayoutGenerationOptions::default(), o))
    }

    /// `_template_request_name`.
    fn request_name(&self) -> String {
        let n = self.name.as_deref().unwrap_or("").trim();
        if n.is_empty() { derive_template_name(&self.pptx_url, "") } else { n.to_owned() }
    }

    fn name_for(&self, pptx_path: &str) -> String {
        let n = self.name.as_deref().unwrap_or("").trim();
        if n.is_empty() { derive_template_name(&self.pptx_url, pptx_path) } else { n.to_owned() }
    }

    /// `_template_request_thumbnail`.
    fn thumbnail(&self) -> Option<String> {
        self.slide_image_urls.iter().map(|s| s.trim()).find(|s| !s.is_empty()).map(str::to_owned)
    }

    /// `_template_request_icon_type`.
    fn icon_type(&self) -> String {
        tpl::extract_icon_type(&self.payload())
    }
}

/// `_derive_template_name`.
fn derive_template_name(pptx_url: &str, pptx_path: &str) -> String {
    let url_path = {
        let rest = pptx_url.split_once("://").map_or(pptx_url, |(_, r)| r.find('/').map_or("", |i| &r[i..]));
        let raw = rest.split(['?', '#']).next().unwrap_or("");
        percent_encoding::percent_decode_str(raw).decode_utf8_lossy().into_owned()
    };
    let source = if !pptx_path.is_empty() {
        pptx_path.to_owned()
    } else if !url_path.is_empty() {
        url_path
    } else {
        pptx_url.to_owned()
    };
    let mut base = source.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_owned();
    if base.contains("----") {
        let ext = crate::font_uploads::split_name(&base).1.to_owned();
        base = format!("{}{ext}", base.split("----").next().unwrap_or(""));
    }
    let name = crate::font_uploads::split_name(&base).0.trim().to_owned();
    if name.is_empty() { "Untitled template".into() } else { name }
}

/// `_template_task_progress_data`.
#[allow(clippy::too_many_arguments)]
fn progress_data(created: usize, remaining: usize, name: Option<&str>, thumbnail: Option<&str>, completed: Option<&HashSet<usize>>, task_id: &str, template_id: &Value, attempt: i64) -> Value {
    let total = created + remaining;
    let all: HashSet<usize> = (0..created).collect();
    let completed = completed.unwrap_or(&all);
    let statuses: Vec<Value> = (0..total).map(|i| json!({"index": i, "status": if completed.contains(&i) { "completed" } else { "pending" }})).collect();
    json!({
        "async_task_id": task_id,
        "template_v2_id": template_id,
        "attempt": attempt.max(1),
        "created_layouts": created,
        "remaining_layouts": remaining,
        "slide_layout_statuses": statuses,
        "name": name,
        "thumbnail": thumbnail,
    })
}

/// `_template_task_identity_data`: (template id, attempt).
fn task_identity(task: &AsyncTask) -> (Value, i64) {
    let template_id = task.data.get("template_v2_id").cloned().unwrap_or(Value::Null);
    let attempt = task.data.get("attempt").and_then(Value::as_i64).filter(|_| task.data.get("attempt").is_some_and(Value::is_i64)).unwrap_or(1);
    (template_id, attempt)
}

// ------------------------------------------------------------ helpers

/// `_collect_image_urls_from_layouts`.
fn collect_image_urls(v: &Value) -> Vec<String> {
    fn visit(v: &Value, seen: &mut HashSet<String>, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("image")
                    && let Some(d) = m.get("data").and_then(Value::as_str)
                {
                    let u = d.trim();
                    if !u.is_empty() && seen.insert(u.to_owned()) {
                        out.push(u.to_owned());
                    }
                }
                for c in m.values() {
                    visit(c, seen, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|c| visit(c, seen, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    visit(v, &mut HashSet::new(), &mut out);
    out
}

fn count_icon_types(elements: &[Value], counts: &mut Vec<(String, usize)>) {
    for e in elements {
        if e.get("type").and_then(Value::as_str) == Some("image")
            && let Some(t) = e.get("icon_type").and_then(Value::as_str)
        {
            let n = t.trim().to_lowercase().replace('_', "-");
            if tpl::ICON_TYPES.contains(&n.as_str()) {
                match counts.iter_mut().find(|(k, _)| *k == n) {
                    Some(c) => c.1 += 1,
                    None => counts.push((n, 1)),
                }
            }
        }
        if let Some(c) = e.get("child").filter(|c| c.is_object()) {
            count_icon_types(std::slice::from_ref(c), counts);
        }
        if let Some(children) = e.get("children").and_then(Value::as_array) {
            count_icon_types(children, counts);
        }
    }
}

/// `_most_common_icon_type_in_layouts` (first seen wins ties, like `Counter`).
fn most_common_icon_type(layouts: &Value) -> Option<String> {
    let mut counts = Vec::new();
    for l in layouts["layouts"].as_array().into_iter().flatten() {
        for c in l["components"].as_array().into_iter().flatten() {
            count_icon_types(c["elements"].as_array().map_or(&[][..], Vec::as_slice), &mut counts);
        }
    }
    let mut best: Option<(String, usize)> = None;
    for (k, n) in counts {
        if best.as_ref().is_none_or(|(_, b)| n > *b) {
            best = Some((k, n));
        }
    }
    best.map(|(k, _)| k)
}

fn set_icon_type_asset(assets: &mut Map<String, Value>, layouts: &Value) {
    if let Some(t) = most_common_icon_type(layouts) {
        assets.insert("icon_type".into(), json!(t));
        assets.insert("icon_weight".into(), json!(t));
    }
}

/// `_with_randomized_layout_ids`.
fn randomize_ids(layouts: Vec<Value>) -> Vec<Value> {
    layouts
        .into_iter()
        .map(|mut l| {
            let id = l["id"].as_str().unwrap_or("").to_owned();
            l["id"] = json!(format!("{id}_{}", rand::random_range(1000..=9999)));
            l
        })
        .collect()
}

/// `_coerce_template_slide_layouts`: a `SlideLayouts` dump.
fn coerce_slide_layouts(v: &Value) -> Result<Value, String> {
    let v = if v.is_array() { json!({"layouts": v}) } else { v.clone() };
    ts::normalize_slide_layouts(&v)
}

/// `_layout_indexes_from_assets`.
fn layout_indexes_from_assets(assets: &Value, count: usize) -> Vec<i64> {
    if let Some(idx) = assets.get("layout_indexes").and_then(Value::as_array) {
        let ints: Vec<i64> = idx.iter().filter_map(|v| v.as_i64().filter(|i| *i >= 0 && v.is_i64())).collect();
        let unique: HashSet<i64> = ints.iter().copied().collect();
        if ints.len() == idx.len() && ints.len() == count && unique.len() == count {
            return ints;
        }
    }
    (0..count).map(|i| i64::try_from(i).unwrap_or_default()).collect()
}

fn template_slide_image_urls(t: &Template) -> Vec<Option<String>> {
    t.assets
        .get("slide_image_urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)).collect())
        .unwrap_or_default()
}

/// `_template_generation_options`.
fn template_generation_options(t: &Template, overrides: Option<&Map<String, Value>>) -> LayoutGenerationOptions {
    let saved = t.assets.get("generation_options").filter(|v| py_truthy(v)).cloned().unwrap_or_else(|| json!({}));
    let options = serde_json::from_value::<LayoutGenerationOptions>(saved.clone())
        .ok()
        .filter(|_| saved.as_object().is_some_and(|m| m.values().all(Value::is_boolean)))
        .unwrap_or_else(|| {
            tracing::warn!(template_id = %t.id, "[template.layouts.create] invalid saved generation options; using defaults");
            LayoutGenerationOptions::default()
        });
    overrides.map_or(options, |o| apply_options(options, o))
}

/// `TemplateResponse` validated from the ORM row (`response_model` on a
/// returned model): attributes the row lacks take their defaults.
fn template_model_response(t: &Template) -> Value {
    json!({
        "id": t.id,
        "name": t.name,
        "description": t.description,
        "layout_count": 0,
        "thumbnail": null,
        "preview_url": null,
        "is_default": t.is_default,
        "created_at": crate::time::isoformat(t.created_at),
        "updated_at": crate::time::isoformat(t.updated_at),
        "merged_components": t.merged_components,
        "layouts": t.layouts,
        "theme": tpl::validate_theme(&t.theme).unwrap_or(Value::Null),
        "fonts": {},
    })
}

fn require_private(t: &Template) -> ApiResult<()> {
    if t.is_default { Err(http(403, "Built-in templates are read-only")) } else { Ok(()) }
}

async fn load(state: &AppState, owner: Owner, id: &str) -> ApiResult<Template> {
    tpl::get(&state.db, owner, id).await?.ok_or_else(|| http(404, "Template not found"))
}

/// A `SlideLayout` response dump (`model_dump(mode="json")`, nulls kept).
fn full_layout_dump(layout: &Value) -> ApiResult<Value> {
    pyval::validate("SlideLayout", layout).map_err(internal)
}

/// `_merge_generated_components` (invalid output → no components).
async fn merge_components(state: &AppState, layouts: &Value) -> Value {
    match certified::merge_similar_components(state, layouts).await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, "[template.create] component de-duplication produced invalid output");
            json!({"components": []})
        }
    }
}

/// `asyncio.gather(_merge_generated_components, _generate_generated_theme)`.
async fn merge_and_theme(state: &AppState, layouts: &Value, fonts: &Map<String, Value>) -> (Value, Value) {
    tokio::join!(merge_components(state, layouts), theme::generate_template_theme(state, layouts, fonts))
}

/// `_derive_template_theme`.
#[must_use]
pub fn derive_template_theme(t: &Template) -> Option<Value> {
    if !t.layouts.is_object() {
        return None;
    }
    let layouts = ts::normalize_slide_layouts(&t.layouts).ok()?;
    let profile = theme::build_theme_profile(&layouts, &t.fonts());
    let selection = theme::select_theme_roles_deterministically(&profile);
    Some(theme::materialize_theme(&profile, &selection))
}

// ------------------------------------------------------------ prepare source

struct Source {
    pptx_path: String,
    raw_layouts: Vec<Value>,
    raw_json: Value,
    fonts: Map<String, Value>,
}

/// `_prepare_template_source`.
async fn prepare_source(state: &AppState, owner: Owner, req: &InitRequest, operation: &str) -> ApiResult<Source> {
    tracing::info!(operation, slide_images = req.slide_image_urls.len(), "[template] request received");
    let Some(path) = tllm::resolve_app_path_to_filesystem(state, owner, &req.pptx_url) else {
        return Err(http(400, PPTX_NOT_FOUND));
    };
    let document = export_task::convert_pptx_to_json(state, owner, &path).await?;
    let invalid = || http(500, "PPTX-to-JSON export produced invalid slide layout JSON");
    let layouts = document.get("layouts").and_then(Value::as_array).ok_or_else(invalid)?;
    let mut raw: Vec<Value> = layouts.iter().map(ts::normalize_raw_slide_layout).collect::<Result<_, _>>().map_err(|_| invalid())?;
    if raw.len() > req.slide_image_urls.len() {
        raw.truncate(req.slide_image_urls.len());
    } else if req.slide_image_urls.len() > raw.len() {
        return Err(http(400, "Exactly one slide image is required for each slide layout"));
    }
    let raw_json = json!({"layouts": raw});
    Ok(Source { pptx_path: path.to_string_lossy().into_owned(), raw_layouts: raw, raw_json, fonts: tpl::coerce_font_map(&Value::Object(req.fonts.clone())) })
}

// ------------------------------------------------------------ previews

fn preview_request(form: &Form) -> ApiResult<PreviewRequest> {
    let pptx = form.required_file("pptx_file")?;
    let texts = |name: &str| form.parts.iter().filter(|p| p.name == name && p.filename.is_none()).map(|p| String::from_utf8_lossy(&p.data).into_owned()).collect::<Vec<_>>();
    Ok(PreviewRequest {
        pptx: Some(Upload { filename: pptx.filename.clone().unwrap_or_default(), data: pptx.data.clone() }),
        font_files: form.files("font_files").map(|p| Upload { filename: p.filename.clone().unwrap_or_default(), data: p.data.clone() }).collect(),
        original_font_names: texts("original_font_names"),
        google_font_original_names: texts("google_font_original_names"),
        google_font_replacement_names: texts("google_font_replacement_names"),
        google_font_names: texts("google_font_names"),
        google_font_urls: texts("google_font_urls"),
    })
}

async fn preview_sync(State(state): State<AppState>, owner: Owner, form: Form) -> ApiResult<Json<Value>> {
    let req = preview_request(&form)?;
    let result = preview::upload_fonts_and_preview(&state, owner, &req).await?;
    Ok(Json(result.to_json()))
}

async fn preview_async(State(state): State<AppState>, owner: Owner, form: Form) -> ApiResult<Response> {
    let mut req = preview_request(&form)?;
    let (files, names) = (req.font_files.len(), req.original_font_names.len());
    if files != names {
        return Err(http(
            400,
            if files == 0 || names == 0 {
                "Both font_files and original_font_names must be provided together"
            } else {
                "Number of font files must match number of original font names"
            },
        ));
    }
    preview::selected_google_font_maps(&req)?;
    // `_stage_template_preview_uploads`.
    if let Some(p) = req.pptx.as_mut() {
        p.filename = p.filename.rsplit(crate::temp_files::is_path_syntax).next().unwrap_or("").to_owned();
        if !p.filename.to_lowercase().ends_with(".pptx") {
            return Err(http(400, "Invalid file type. Expected PPTX file"));
        }
        if p.data.len() > TEMPLATE_PREVIEW_MAX_PPTX_BYTES {
            return Err(http(413, crate::fonts::FONT_CHECK_UPLOAD_SIZE_ERROR));
        }
        if p.data.is_empty() {
            return Err(http(400, "The PPTX file is empty"));
        }
    }
    for f in &mut req.font_files {
        if f.data.len() > MAX_FONT_UPLOAD_BYTES {
            return Err(http(413, "Font file exceeded max upload size of 10 MB"));
        }
        let base = f.filename.rsplit(crate::temp_files::is_path_syntax).next().unwrap_or("").to_owned();
        f.filename = if base.is_empty() { "font".into() } else { base };
    }
    let task = AsyncTask::new(owner, TASK_TEMPLATE_PREVIEW, "pending", Some("Queued".into()));
    async_tasks::insert(&state.db, &task).await?;
    let model = task.model();
    let id = task.id.clone();
    tokio::spawn(async move { run_preview_task(state, owner, id, req).await });
    Ok((StatusCode::ACCEPTED, Json(model)).into_response())
}

async fn run_preview_task(state: AppState, owner: Owner, task_id: String, req: PreviewRequest) {
    let Ok(Some(mut task)) = async_tasks::get(&state.db, owner, &task_id).await else {
        tracing::warn!(task_id, "[template.preview.async] task missing");
        return;
    };
    task.status = "pending".into();
    task.message = Some("Rendering slide previews".into());
    task.error = Value::Null;
    if let Err(e) = async_tasks::save(&state.db, &mut task).await {
        tracing::error!("[template.preview.async] could not save task: {e}");
    }
    match preview::upload_fonts_and_preview(&state, owner, &req).await {
        Ok(result) => {
            task.status = "completed".into();
            task.message = Some("Completed".into());
            task.data = result.to_json();
        }
        Err(e) => {
            tracing::error!(task_id, error = %e, "[template.preview.async] slide preview failed");
            task.status = "error".into();
            task.message = Some("Slide preview failed".into());
            task.error = task_error(&e, "Slide preview failed");
        }
    }
    if let Err(e) = async_tasks::save(&state.db, &mut task).await {
        tracing::error!("[template.preview.async] could not save task: {e}");
    }
}

// ------------------------------------------------------------ MCP upload

struct McpUpload {
    filename: String,
    content_base64: String,
    original_font_name: Option<String>,
}

fn parse_mcp_upload(v: &Value, loc: &[Value], errors: &mut Vec<FieldError>) -> Option<McpUpload> {
    let at = |k: &str| {
        let mut l = loc.to_vec();
        l.push(json!(k));
        l
    };
    let Some(obj) = v.as_object() else {
        errors.push(ferr(loc.to_vec(), "Input should be a valid dictionary or instance of McpEncodedUpload", "model_type"));
        return None;
    };
    let before = errors.len();
    let mut string = |k: &str, min: usize, max: usize| -> Option<String> {
        match obj.get(k) {
            None => {
                errors.push(ferr(at(k), "Field required", "missing"));
                None
            }
            Some(Value::String(s)) => {
                let n = s.chars().count();
                if n < min {
                    errors.push(ferr(at(k), &format!("String should have at least {min} character{}", if min == 1 { "" } else { "s" }), "string_too_short"));
                    None
                } else if n > max {
                    errors.push(ferr(at(k), &format!("String should have at most {max} characters"), "string_too_long"));
                    None
                } else {
                    Some(s.clone())
                }
            }
            Some(_) => {
                errors.push(ferr(at(k), "Input should be a valid string", "string_type"));
                None
            }
        }
    };
    let filename = string("filename", 1, 255);
    let content_base64 = string("content_base64", 1, MCP_TEMPLATE_UPLOAD_MAX_BASE64_CHARS);
    let original_font_name = match obj.get("original_font_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(ferr(at("original_font_name"), "Input should be a valid string", "string_type"));
            None
        }
    };
    if errors.len() > before {
        return None;
    }
    Some(McpUpload { filename: filename?, content_base64: content_base64?, original_font_name })
}

/// `_decode_mcp_upload`.
fn decode_mcp_upload(u: &McpUpload, max_bytes: usize) -> ApiResult<Vec<u8>> {
    let content = base64::engine::general_purpose::STANDARD
        .decode(u.content_base64.as_bytes())
        .map_err(|_| http(400, format!("Invalid base64 content for '{}'", u.filename)))?;
    if content.len() > max_bytes {
        return Err(http(413, format!("'{}' exceeds the allowed upload size", u.filename)));
    }
    Ok(content)
}

async fn mcp_upload(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut errors = Vec::new();
    let pptx = match body.get("pptx") {
        None => {
            errors.push(ferr(body_loc(&["pptx"]), "Field required", "missing"));
            None
        }
        Some(v) => parse_mcp_upload(v, &body_loc(&["pptx"]), &mut errors),
    };
    let mut fonts = Vec::new();
    match body.get("fonts") {
        None => {}
        Some(Value::Array(items)) => {
            if items.len() > 32 {
                errors.push(ferr(body_loc(&["fonts"]), &format!("List should have at most 32 items after validation, not {}", items.len()), "too_long"));
            }
            for (i, item) in items.iter().enumerate() {
                if let Some(f) = parse_mcp_upload(item, &[json!("body"), json!("fonts"), json!(i)], &mut errors) {
                    fonts.push(f);
                }
            }
        }
        Some(_) => errors.push(ferr(body_loc(&["fonts"]), "Input should be a valid list", "list_type")),
    }
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let pptx = pptx.ok_or_else(|| internal("missing pptx"))?;
    let encoded = pptx.content_base64.len() + fonts.iter().map(|f| f.content_base64.len()).sum::<usize>();
    if encoded > MCP_TEMPLATE_UPLOAD_MAX_BASE64_CHARS {
        return Err(model_error("Combined template upload exceeds 100 MiB"));
    }
    let content = decode_mcp_upload(&pptx, 100 * 1024 * 1024)?;
    if !pptx.filename.to_lowercase().ends_with(".pptx") {
        return Err(http(400, "The template file must be a PPTX"));
    }
    let mut total = content.len();
    let mut req = PreviewRequest { pptx: Some(Upload { filename: pptx.filename.clone(), data: content.into() }), ..PreviewRequest::default() };
    for f in &fonts {
        let data = decode_mcp_upload(f, MAX_FONT_UPLOAD_BYTES)?;
        total += data.len();
        if total > MCP_TEMPLATE_UPLOAD_MAX_TOTAL_BYTES {
            return Err(http(413, "Combined template upload exceeds 100 MiB"));
        }
        req.font_files.push(Upload { filename: f.filename.clone(), data: data.into() });
        let explicit = f.original_font_name.as_deref().unwrap_or("").trim().to_owned();
        let name = if explicit.is_empty() {
            let base = f.filename.rsplit(crate::temp_files::is_path_syntax).next().unwrap_or("");
            crate::font_uploads::split_name(base).0.to_owned()
        } else {
            explicit
        };
        req.original_font_names.push(name);
    }
    let result = preview::upload_fonts_and_preview(&state, owner, &req).await?;
    Ok(Json(json!({"pptx_url": result.modified_pptx_url, "slide_image_urls": result.slide_image_urls, "fonts": result.fonts.to_json()})))
}

// ------------------------------------------------------------ init / create

async fn init(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Response> {
    let req = InitRequest::parse(&body)?;
    let src = prepare_source(&state, owner, &req, "init").await?;
    let icon_type = req.icon_type();
    let mut assets = Map::new();
    if let Some(o) = &req.generation_options {
        assets.insert("generation_options".into(), json!(apply_options(LayoutGenerationOptions::default(), o)));
    }
    assets.insert("pptx_url".into(), json!(req.pptx_url));
    assets.insert("icon_type".into(), json!(icon_type));
    assets.insert("icon_weight".into(), json!(icon_type));
    assets.insert("fonts".into(), Value::Object(src.fonts.clone()));
    assets.insert("slide_image_urls".into(), json!(req.slide_image_urls));
    assets.insert("images".into(), json!(collect_image_urls(&src.raw_json)));
    assets.insert("layout_indexes".into(), json!([]));
    let now = crate::time::now();
    let t = Template {
        id: uuid::Uuid::new_v4().hyphenated().to_string(),
        owner_id: owner.db(),
        name: req.name_for(&src.pptx_path),
        description: req.description.clone(),
        raw_layouts: src.raw_json,
        components: Value::Null,
        merged_components: Value::Null,
        layouts: Value::Null,
        theme: Value::Null,
        assets: Value::Object(assets),
        is_default: false,
        created_at: now,
        updated_at: now,
    };
    tpl::insert(&state.db, &t).await?;
    tracing::info!(template_id = %t.id, slides = src.raw_layouts.len(), "[template.init] template persisted");
    Ok((StatusCode::CREATED, Json(json!(t.id))).into_response())
}

async fn create_async(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Response> {
    let req = InitRequest::parse(&body)?;
    if tllm::resolve_app_path_to_filesystem(&state, owner, &req.pptx_url).is_none() {
        return Err(http(400, PPTX_NOT_FOUND));
    }
    let template_id = uuid::Uuid::new_v4().hyphenated().to_string();
    let mut task = AsyncTask::new(owner, TASK_TEMPLATE_CREATE, "pending", Some("Queued for template creation".into()));
    task.payload = req.payload();
    task.data = progress_data(0, req.slide_image_urls.len(), Some(&req.request_name()), req.thumbnail().as_deref(), None, &task.id, &json!(template_id), 1);
    async_tasks::insert(&state.db, &task).await?;
    let model = task.model();
    let id = task.id.clone();
    tokio::spawn(async move { run_create_task(state, owner, id).await });
    Ok((StatusCode::CREATED, Json(model)).into_response())
}

async fn retry(State(state): State<AppState>, owner: Owner, Path(task_id): Path<String>) -> ApiResult<Response> {
    let mut task = async_tasks::get(&state.db, owner, &task_id).await?.ok_or_else(|| http(404, "No async task found"))?;
    if task.kind != TASK_TEMPLATE_CREATE {
        return Err(http(400, "Only template creation tasks can be retried"));
    }
    if task.status != "error" {
        return Err(http(409, "Only failed template creation tasks can be retried"));
    }
    let Some(payload) = task.payload.as_object().cloned() else {
        return Err(http(409, "Template task does not contain retry data"));
    };
    let (template_id, attempt) = task_identity(&task);
    let Some(tid) = template_id.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned) else {
        return Err(http(409, "Template task does not contain a template id"));
    };
    if tpl::get(&state.db, owner, &tid).await?.is_some() {
        return Err(http(409, "Template has already been created"));
    }
    let req = InitRequest::parse(&payload).map_err(|_| http(409, "Template task contains invalid retry data"))?;
    task.status = "pending".into();
    task.message = Some("Queued for template creation retry".into());
    task.error = Value::Null;
    task.data = progress_data(0, req.slide_image_urls.len(), Some(&req.request_name()), req.thumbnail().as_deref(), None, &task.id, &json!(tid), attempt + 1);
    async_tasks::save(&state.db, &mut task).await?;
    let model = task.model();
    let id = task.id.clone();
    tokio::spawn(async move { run_create_task(state, owner, id).await });
    Ok((StatusCode::ACCEPTED, Json(model)).into_response())
}

/// `_run_create_template_task`.
async fn run_create_task(state: AppState, owner: Owner, task_id: String) {
    let Ok(Some(mut task)) = async_tasks::get(&state.db, owner, &task_id).await else {
        tracing::warn!(task_id, "[template.create.async] task missing");
        return;
    };
    if let Err(e) = create_task_body(&state, owner, &mut task).await {
        tracing::error!(task_id, error = %e, "[template.create.async] template creation failed");
        task.status = "error".into();
        task.message = Some("Template creation failed".into());
        task.error = task_error(&e, "Template creation failed");
        if let Err(e) = async_tasks::save(&state.db, &mut task).await {
            tracing::error!("[template.create.async] could not save task: {e}");
        }
    }
}

fn create_task_body<'a>(state: &'a AppState, owner: Owner, task: &'a mut AsyncTask) -> futures::future::BoxFuture<'a, ApiResult<()>> {
    futures::FutureExt::boxed(create_task_inner(state, owner, task))
}

async fn create_task_inner(state: &AppState, owner: Owner, task: &mut AsyncTask) -> ApiResult<()> {
    let Some(payload) = task.payload.as_object().cloned() else {
        return Err(http(409, "Template task does not contain retry data"));
    };
    let req = InitRequest::parse(&payload).map_err(|_| http(500, "Template creation failed"))?;
    let (template_id, attempt) = task_identity(task);
    let Some(tid) = template_id.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned) else {
        return Err(http(409, "Template task does not contain a template id"));
    };
    task.status = "pending".into();
    task.message = Some("Creating template".into());
    task.error = Value::Null;
    task.data = progress_data(0, req.slide_image_urls.len(), Some(&req.request_name()), req.thumbnail().as_deref(), None, &task.id, &template_id, attempt);
    async_tasks::save(&state.db, task).await?;
    task.message = Some("Generating slide layouts".into());

    // `_create_template_with_task_progress`.
    let src = prepare_source(state, owner, &req, "create").await?;
    let name = req.name_for(&src.pptx_path);
    let thumbnail = req.thumbnail();
    let total = src.raw_layouts.len();
    let progress = Progress { total, name: name.clone(), thumbnail: thumbnail.clone(), template_id: template_id.clone(), attempt };
    progress.apply(task, &HashSet::new());
    async_tasks::save(&state.db, task).await?;
    let layouts = generate_with_progress(state, owner, &src, &req, task, &progress).await?;
    let layouts_json = json!({"layouts": layouts});
    let (merged, generated_theme) = merge_and_theme(state, &layouts_json, &src.fonts).await;
    let icon_type = most_common_icon_type(&layouts_json).unwrap_or_else(|| req.icon_type());
    let mut assets = Map::new();
    if let Some(o) = &req.generation_options {
        assets.insert("generation_options".into(), json!(apply_options(LayoutGenerationOptions::default(), o)));
    }
    assets.insert("icon_type".into(), json!(icon_type));
    assets.insert("icon_weight".into(), json!(icon_type));
    assets.insert("fonts".into(), Value::Object(src.fonts.clone()));
    assets.insert("slide_image_urls".into(), json!(req.slide_image_urls));
    assets.insert("images".into(), json!(collect_image_urls(&src.raw_json)));
    let now = crate::time::now();
    let t = Template {
        id: tid,
        owner_id: owner.db(),
        name: name.clone(),
        description: req.description.clone(),
        raw_layouts: src.raw_json.clone(),
        components: Value::Null,
        merged_components: merged,
        layouts: layouts_json,
        theme: generated_theme,
        assets: Value::Object(assets),
        is_default: false,
        created_at: now,
        updated_at: now,
    };
    tpl::insert(&state.db, &t).await?;
    tracing::info!(task_id = %task.id, template_id = %t.id, "[template.create.async] template persisted");
    let created = t.layout_count();
    task.status = "completed".into();
    task.message = Some("Template creation completed".into());
    task.data = progress_data(created, req.slide_image_urls.len().saturating_sub(created), Some(&t.name), t.thumbnail().as_deref(), None, &task.id, &template_id, attempt);
    async_tasks::save(&state.db, task).await?;
    Ok(())
}

struct Progress {
    total: usize,
    name: String,
    thumbnail: Option<String>,
    template_id: Value,
    attempt: i64,
}

impl Progress {
    /// `_commit_template_task_progress` (the caller saves).
    fn apply(&self, task: &mut AsyncTask, done: &HashSet<usize>) {
        task.data = progress_data(done.len(), self.total - done.len(), Some(&self.name), self.thumbnail.as_deref(), Some(done), &task.id, &self.template_id, self.attempt);
    }
}

/// `_generate_slide_layouts_with_task_progress`.
async fn generate_with_progress(
    state: &AppState,
    owner: Owner,
    src: &Source,
    req: &InitRequest,
    task: &mut AsyncTask,
    progress: &Progress,
) -> ApiResult<Vec<Value>> {
    use futures::StreamExt as _;
    let invalid = || http(500, "Slide layout generation produced invalid output");
    let count = src.raw_layouts.len();
    if count == 0 || req.slide_image_urls.len() != count {
        return Err(invalid());
    }
    let options = req.options();
    let fonts = &src.fonts;
    let mut jobs: Vec<futures::future::BoxFuture<'_, (usize, Result<Value, String>)>> = Vec::new();
    for (i, l) in src.raw_layouts.iter().enumerate() {
        let url = req.slide_image_urls[i].as_str();
        jobs.push(futures::FutureExt::boxed(async move {
            (i, certified::generate_slide_layout(state, owner, l, i, url, fonts, Some(SLIDE_LAYOUT_GENERATION_MAX_TOKENS), options).await)
        }));
    }
    let mut stream = futures::stream::iter(jobs).buffer_unordered(certified::MAX_PARALLEL_SLIDE_LAYOUTS.min(count));
    let mut by_index: BTreeMap<usize, Value> = BTreeMap::new();
    let mut done = HashSet::new();
    while let Some((i, r)) = stream.next().await {
        let layout = r.and_then(|v| ts::normalize_slide_layout(&v)).map_err(|e| {
            tracing::error!(error = %e, "[template.create.async] slide layout generation produced invalid output");
            invalid()
        })?;
        by_index.insert(i, layout);
        done.insert(i);
        progress.apply(task, &done);
        async_tasks::save(&state.db, task).await?;
    }
    let ordered: Vec<Value> = by_index.into_values().collect();
    Ok(randomize_ids(ensure_unique_async_ids(ordered)))
}

/// `_ensure_unique_async_slide_layout_ids`.
fn ensure_unique_async_ids(layouts: Vec<Value>) -> Vec<Value> {
    let mut used: HashSet<String> = HashSet::new();
    layouts
        .into_iter()
        .enumerate()
        .map(|(i, mut l)| {
            let id = l["id"].as_str().unwrap_or("").to_owned();
            if used.insert(id.clone()) {
                return l;
            }
            let mut suffix = i + 1;
            let mut candidate = format!("{id}_{suffix}");
            while used.contains(&candidate) {
                suffix += 1;
                candidate = format!("{id}_{suffix}");
            }
            used.insert(candidate.clone());
            l["id"] = json!(candidate);
            l
        })
        .collect()
}

// ------------------------------------------------------------ layouts

async fn layouts_generate(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut errors = Vec::new();
    let template_id = template_id_field(&body, &mut errors);
    let prompt = match body.get("prompt") {
        None => {
            errors.push(ferr(body_loc(&["prompt"]), "Field required", "missing"));
            None
        }
        Some(Value::String(s)) => {
            let n = s.chars().count();
            if n < 1 {
                errors.push(ferr(body_loc(&["prompt"]), "String should have at least 1 character", "string_too_short"));
                None
            } else if n > 8000 {
                errors.push(ferr(body_loc(&["prompt"]), "String should have at most 8000 characters", "string_too_long"));
                None
            } else {
                Some(s.clone())
            }
        }
        Some(_) => {
            errors.push(ferr(body_loc(&["prompt"]), "Input should be a valid string", "string_type"));
            None
        }
    };
    for key in body.keys() {
        if !["template_id", "id", "prompt"].contains(&key.as_str()) {
            errors.push(ferr(body_loc(&[key]), "Extra inputs are not permitted", "extra_forbidden"));
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let template_id = template_id.unwrap_or_default().trim().to_owned();
    let prompt = prompt.unwrap_or_default().trim().to_owned();
    if template_id.is_empty() {
        return Err(model_error("Template ID cannot be empty"));
    }
    if prompt.is_empty() {
        return Err(model_error("Prompt cannot be empty"));
    }
    let t = load(&state, owner, &template_id).await?;
    if t.layouts.is_null() {
        return Err(http(400, "Template layouts are unavailable"));
    }
    let layouts = coerce_slide_layouts(&t.layouts).map_err(|_| http(500, "Template layouts are invalid"))?;
    let merged = if t.merged_components.is_null() {
        None
    } else {
        ts::normalize_merged_components(&t.merged_components)
            .inspect_err(|_| tracing::warn!(template_id, "[template.layouts.generate] ignoring invalid merged components"))
            .ok()
    };
    let resolved = crate::llm::configured::resolve_configured_llm(&state, false).await.map_err(|e| handle_llm_client_exceptions(e, false)).map_err(llm_http)?;
    let codex = resolved.provider == crate::llm::provider::LlmProvider::Codex;
    let llm = tllm::TemplateLlm { client: resolved.client, model: resolved.model.unwrap_or_default() };
    let layout = prompted::generate_prompted_slide_layout(
        &llm,
        &prompt,
        layouts["layouts"].as_array().map_or(&[][..], Vec::as_slice),
        merged.as_ref().and_then(|m| m["components"].as_array()).map(Vec::as_slice),
        Some(&t.name),
        t.description.as_deref(),
        &t.fonts(),
    )
    .await
    .map_err(|e| {
        tracing::error!(template_id, error = %e, "[template.layouts.generate] prompted layout generation failed");
        llm_http(handle_llm_client_exceptions(LlmCallError::Provider(Box::new(Failure::default().text(e.to_string()))), codex))
    })?;
    let id = layout["id"].as_str().unwrap_or("").replace('_', " ");
    Ok(Json(json!({"layout": full_layout_dump(&layout)?, "response": format!("Created the {id} template layout.")})))
}

fn llm_http(e: crate::llm::errors::LlmHttpError) -> ApiError {
    e.into()
}

#[allow(clippy::too_many_lines)]
async fn layouts_create(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut errors = Vec::new();
    let template_id = template_id_field(&body, &mut errors);
    let index = opt_int(&body, "index", &mut errors);
    let indices: Option<Vec<i64>> = match body.get("indices") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for (i, v) in items.iter().enumerate() {
                match lax_int(v) {
                    Ok(n) => out.push(n),
                    Err((m, k)) => errors.push(ferr(vec![json!("body"), json!("indices"), json!(i)], m, k)),
                }
            }
            Some(out)
        }
        Some(_) => {
            errors.push(ferr(body_loc(&["indices"]), "Input should be a valid list", "list_type"));
            None
        }
    };
    let overrides = match body.get("generation_options") {
        None | Some(Value::Null) => None,
        Some(v) => generation_options_field(v, &["generation_options"], &mut errors),
    };
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let has_indices = body.get("indices").is_some_and(|v| !v.is_null());
    if index.is_none() && !has_indices {
        return Err(model_error("Either index or indices is required"));
    }
    if index.is_some() && has_indices {
        return Err(model_error("Use either index or indices, not both"));
    }
    let values: Vec<i64> = indices.unwrap_or_else(|| index.into_iter().collect());
    if values.is_empty() {
        return Err(model_error("At least one slide index is required"));
    }
    if values.len() > certified::MAX_PARALLEL_SLIDE_LAYOUTS {
        return Err(model_error(&format!("At most {} slide layouts can be created at once", certified::MAX_PARALLEL_SLIDE_LAYOUTS)));
    }
    if values.iter().any(|i| *i < 0) {
        return Err(model_error("Slide indices must be non-negative"));
    }
    if values.iter().collect::<HashSet<_>>().len() != values.len() {
        return Err(model_error("Slide indices must be unique"));
    }
    let template_id = template_id.unwrap_or_default();
    let t = load(&state, owner, &template_id).await?;
    require_private(&t)?;
    if !t.raw_layouts.is_object() {
        return Err(http(400, "Template raw layouts are unavailable"));
    }
    let raw: Vec<Value> = t.raw_layouts["layouts"]
        .as_array()
        .ok_or(())
        .and_then(|a| a.iter().map(ts::normalize_raw_slide_layout).collect::<Result<_, _>>().map_err(|_| ()))
        .map_err(|()| http(500, "Template raw layouts are invalid"))?;
    let indices: Vec<usize> = values.iter().map(|i| usize::try_from(*i).unwrap_or(usize::MAX)).collect();
    if indices.iter().any(|i| *i >= raw.len()) {
        return Err(http(400, "Invalid slide index"));
    }
    let urls = template_slide_image_urls(&t);
    if indices.iter().any(|i| urls.get(*i).is_none_or(Option::is_none)) {
        return Err(http(400, "Slide image URL is unavailable for requested slide index"));
    }
    let fonts = t.fonts();
    let options = template_generation_options(&t, overrides.as_ref());
    let generated = {
        use futures::StreamExt as _;
        let raw = &raw;
        let urls = &urls;
        let fonts = &fonts;
        let state = &state;
        let mut jobs: Vec<futures::future::BoxFuture<'_, (usize, Result<Value, String>)>> = Vec::new();
        for &i in &indices {
            let url = urls[i].clone().unwrap_or_default();
            let layout = &raw[i];
            jobs.push(futures::FutureExt::boxed(async move {
                (i, certified::generate_slide_layout(state, owner, layout, i, &url, fonts, Some(SLIDE_LAYOUT_GENERATION_MAX_TOKENS), options).await)
            }));
        }
        let mut stream = futures::stream::iter(jobs).buffer_unordered(certified::MAX_PARALLEL_SLIDE_LAYOUTS.min(indices.len()));
        let mut by_index = HashMap::new();
        while let Some((i, r)) = stream.next().await {
            let layout = r.and_then(|v| ts::normalize_slide_layout(&v)).map_err(|e| {
                tracing::error!(template_id, error = %e, "[template.layouts.create] slide layout creation produced invalid output");
                http(500, "Slide layout creation produced invalid output")
            })?;
            by_index.insert(i, layout);
        }
        indices.iter().map(|i| by_index.remove(i).unwrap_or_default()).collect::<Vec<_>>()
    };
    let randomized = randomize_ids(generated);
    let mut out = Vec::new();
    for (i, layout) in indices.iter().zip(&randomized) {
        out.push(json!({"index": i, "layout": full_layout_dump(layout)?}));
    }
    Ok(Json(json!({"layouts": out})))
}

async fn generate_blocks(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut errors = Vec::new();
    let template_id = template_id_field(&body, &mut errors);
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let template_id = template_id.unwrap_or_default();
    let t = load(&state, owner, &template_id).await?;
    require_private(&t)?;
    if t.layouts.is_null() {
        return Err(http(400, "Template layouts are unavailable"));
    }
    let layouts = coerce_slide_layouts(&t.layouts).map_err(|_| http(500, "Template layouts are invalid"))?;
    let (merged, generated_theme) = merge_and_theme(&state, &layouts, &t.fonts()).await;
    let t = tpl::change(&state.db, &t.id, |t| {
        t.merged_components = merged;
        if !generated_theme.is_null() {
            t.theme = generated_theme;
        }
    })
    .await?;
    Ok(Json(template_model_response(&t)))
}

static PATCH_LOCKS: LazyLock<std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);

fn patch_lock(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = PATCH_LOCKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.entry(id.to_owned()).or_default().clone()
}

/// A `SlideLayout` request field: the `exclude_none` dump.
fn layout_field(v: &Value, loc: &[Value], errors: &mut Vec<FieldError>) -> Option<Value> {
    match pyval::validate("SlideLayout", v) {
        Ok(full) => Some(crate::template_v2::schema::without_none_values(&full)),
        Err(e) => {
            errors.extend(pyval_errors(loc, &e));
            None
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn patch_layouts(State(state): State<AppState>, owner: Owner, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut errors = Vec::new();
    let index = opt_int(&body, "index", &mut errors);
    let layout = body.get("layout").filter(|v| !v.is_null()).and_then(|v| layout_field(v, &body_loc(&["layout"]), &mut errors));
    let has_layout = body.get("layout").is_some_and(|v| !v.is_null());
    let has_index = body.get("index").is_some_and(|v| !v.is_null());
    let mut items: Option<Vec<(i64, Value)>> = None;
    match body.get("layouts") {
        None | Some(Value::Null) => {}
        Some(Value::Array(list)) => {
            let mut out = Vec::new();
            for (i, item) in list.iter().enumerate() {
                let loc = vec![json!("body"), json!("layouts"), json!(i)];
                let Some(obj) = item.as_object() else {
                    errors.push(ferr(loc, "Input should be a valid dictionary or instance of PatchTemplateSlideLayoutItem", "model_type"));
                    continue;
                };
                let at = |k: &str| {
                    let mut l = loc.clone();
                    l.push(json!(k));
                    l
                };
                let idx = match obj.get("index") {
                    None => {
                        errors.push(ferr(at("index"), "Field required", "missing"));
                        None
                    }
                    Some(v) => match lax_int(v) {
                        Ok(n) if n < 0 => {
                            errors.push(ferr(at("index"), "Input should be greater than or equal to 0", "greater_than_equal"));
                            None
                        }
                        Ok(n) => Some(n),
                        Err((m, k)) => {
                            errors.push(ferr(at("index"), m, k));
                            None
                        }
                    },
                };
                let lay = match obj.get("layout") {
                    None => {
                        errors.push(ferr(at("layout"), "Field required", "missing"));
                        None
                    }
                    Some(v) => layout_field(v, &at("layout"), &mut errors),
                };
                if let (Some(i), Some(l)) = (idx, lay) {
                    out.push((i, l));
                }
            }
            items = Some(out);
        }
        Some(_) => errors.push(ferr(body_loc(&["layouts"]), "Input should be a valid list", "list_type")),
    }
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let has_single = has_index || has_layout;
    let has_batch = items.is_some();
    if has_single && has_batch {
        return Err(model_error("Use either a single layout or layouts, not both"));
    }
    if has_single && !(has_index && has_layout) {
        return Err(model_error("Both index and layout are required"));
    }
    if !has_single && !has_batch {
        return Err(model_error("Either a single layout or layouts is required"));
    }
    let items = match items {
        Some(list) => {
            if list.is_empty() {
                return Err(model_error("At least one layout is required"));
            }
            if list.iter().map(|(i, _)| *i).collect::<HashSet<_>>().len() != list.len() {
                return Err(model_error("Layout indices must be unique"));
            }
            list
        }
        None => vec![(index.unwrap_or_default(), layout.unwrap_or_default())],
    };

    let lock = patch_lock(&id);
    let _guard = lock.lock().await;
    let t = load(&state, owner, &id).await?;
    require_private(&t)?;
    // `_merge_template_layout_items`.
    let existing: Option<Vec<Value>> = if t.layouts.is_null() {
        None
    } else {
        Some(coerce_slide_layouts(&t.layouts).map_err(|_| http(500, "Template layouts are invalid"))?["layouts"].as_array().cloned().unwrap_or_default())
    };
    let existing_items = existing.clone().unwrap_or_default();
    let indexes = layout_indexes_from_assets(&t.assets, existing_items.len());
    let mut by_index: BTreeMap<i64, Value> = indexes.into_iter().zip(existing_items).collect();
    let raw_count = t.raw_layouts.get("layouts").and_then(Value::as_array).filter(|_| t.raw_layouts.is_object()).map(Vec::len);
    let max_count = match (raw_count, &existing) {
        (None, e) => e.as_ref().map(Vec::len),
        (Some(r), Some(e)) => Some(r.max(e.len())),
        (Some(r), None) => Some(r),
    };
    for (i, l) in &items {
        if max_count.is_some_and(|m| usize::try_from(*i).unwrap_or(usize::MAX) >= m) {
            return Err(http(400, "Invalid slide index"));
        }
        by_index.insert(*i, l.clone());
    }
    let ordered: Vec<i64> = by_index.keys().copied().collect();
    let updated = json!({"layouts": by_index.into_values().collect::<Vec<_>>()});
    let updated = ts::normalize_slide_layouts(&updated).map_err(|_| http(400, "Patched template layouts are invalid"))?;
    let mut assets = t.assets.as_object().cloned().unwrap_or_default();
    assets.insert("layout_indexes".into(), json!(ordered));
    set_icon_type_asset(&mut assets, &updated);
    let t = tpl::change(&state.db, &t.id, |t| {
        t.layouts = updated;
        t.assets = Value::Object(assets);
    })
    .await?;
    Ok(Json(template_model_response(&t)))
}

#[allow(clippy::too_many_lines)]
async fn patch_metadata(State(state): State<AppState>, owner: Owner, Path(id): Path<String>, OptJsonBody(body): OptJsonBody) -> ApiResult<Json<Value>> {
    let mut errors = Vec::new();
    let body_id = opt_str(&body, "id", &mut errors);
    let name = opt_str(&body, "name", &mut errors);
    let description = opt_str(&body, "description", &mut errors);
    let _ = opt_int(&body, "layout_count", &mut errors);
    let thumbnail = opt_str(&body, "thumbnail", &mut errors);
    for key in ["merged_components", "layouts"] {
        if body.get(key).is_some_and(|v| !v.is_null() && !v.is_object()) {
            errors.push(ferr(body_loc(&[key]), "Input should be a valid dictionary", "dict_type"));
        }
    }
    let theme = match body.get("theme") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let t = tpl::validate_theme(v);
            if t.is_none() {
                errors.push(ferr(body_loc(&["theme"]), "Input should be a valid dictionary or instance of PresentationThemeData", "model_type"));
            }
            t
        }
    };
    let fonts = match body.get("fonts") {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => {
            for (k, v) in m {
                if !v.is_string() {
                    errors.push(ferr(vec![json!("body"), json!("fonts"), json!(k)], "Input should be a valid string", "string_type"));
                }
            }
            Some(Value::Object(m.clone()))
        }
        Some(_) => {
            errors.push(ferr(body_loc(&["fonts"]), "Input should be a valid dictionary", "dict_type"));
            None
        }
    };
    let icon_type = body.get("icon_type").and_then(|v| icon_type_field(v, body_loc(&["icon_type"]), &mut errors));
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    if body_id.as_ref().is_some_and(|b| *b != id) {
        return Err(http(400, "Template ID in path does not match request body ID"));
    }
    let lock = patch_lock(&id);
    let _guard = lock.lock().await;
    let mut t = load(&state, owner, &id).await?;
    require_private(&t)?;
    let mut has_updates = false;
    if body.contains_key("name") {
        let n = name.as_deref().unwrap_or("").trim().to_owned();
        if n.is_empty() {
            return Err(http(400, "Template name is required"));
        }
        t.name = n;
        has_updates = true;
    }
    if body.contains_key("description") {
        let d = description.as_deref().unwrap_or("").trim().to_owned();
        t.description = (!d.is_empty()).then_some(d);
        has_updates = true;
    }
    if let Some(m) = body.get("merged_components") {
        t.merged_components = if m.is_null() { Value::Null } else { ts::normalize_merged_components(m).map_err(|_| http(400, "Template merged components are invalid"))? };
        has_updates = true;
    }
    if let Some(l) = body.get("layouts") {
        let mut assets = t.assets.as_object().cloned().unwrap_or_default();
        if l.is_null() {
            t.layouts = Value::Null;
            assets.insert("layout_indexes".into(), json!([]));
        } else {
            let layouts = coerce_slide_layouts(l).map_err(|_| http(400, "Template layouts are invalid"))?;
            let count = layouts["layouts"].as_array().map_or(0, Vec::len);
            let idx = layout_indexes_from_assets(&Value::Object(assets.clone()), count);
            assets.insert("layout_indexes".into(), json!(idx));
            set_icon_type_asset(&mut assets, &layouts);
            t.layouts = layouts;
        }
        t.assets = Value::Object(assets);
        has_updates = true;
    }
    if body.contains_key("theme") {
        t.theme = theme.unwrap_or(Value::Null);
        has_updates = true;
    }
    if body.contains_key("thumbnail") {
        let mut assets = t.assets.as_object().cloned().unwrap_or_default();
        let th = thumbnail.as_deref().unwrap_or("").trim().to_owned();
        if th.is_empty() {
            assets.shift_remove("thumbnail");
        } else {
            assets.insert("thumbnail".into(), json!(th));
        }
        t.assets = Value::Object(assets);
        has_updates = true;
    }
    if body.contains_key("fonts") {
        let mut assets = t.assets.as_object().cloned().unwrap_or_default();
        assets.insert("fonts".into(), Value::Object(tpl::coerce_font_map(&fonts.unwrap_or(Value::Null))));
        t.assets = Value::Object(assets);
        has_updates = true;
    }
    if body.contains_key("icon_type") {
        let mut assets = t.assets.as_object().cloned().unwrap_or_default();
        let it = tpl::extract_icon_type(&json!({"icon_type": icon_type.unwrap_or(Value::Null)}));
        assets.insert("icon_type".into(), json!(it));
        assets.insert("icon_weight".into(), json!(it));
        t.assets = Value::Object(assets);
        has_updates = true;
    }
    if has_updates {
        let new = t;
        let has = |k: &str| body.contains_key(k);
        t = tpl::change(&state.db, &id, |t| {
            if has("name") {
                t.name = new.name;
            }
            if has("description") {
                t.description = new.description;
            }
            if has("merged_components") {
                t.merged_components = new.merged_components;
            }
            if has("layouts") {
                t.layouts = new.layouts;
            }
            if has("theme") {
                t.theme = new.theme;
            }
            if ["layouts", "thumbnail", "fonts", "icon_type"].into_iter().any(has) {
                t.assets = new.assets;
            }
        })
        .await?;
    }
    Ok(Json(template_model_response(&t)))
}
