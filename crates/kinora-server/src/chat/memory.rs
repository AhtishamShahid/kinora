//! `services/chat/memory_layer.py` (`PresentationChatMemoryLayer`, exported
//! as `PresentationContextStore`): the deck reads and edits behind the chat
//! tools. Every SQL read is owner-scoped like the old ORM hooks.
//!
//! This file holds the reads, outline CRUD, blank slide and slide delete;
//! the slide writers and slide-UI editors are in `editor.rs`.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::auth::principal::Owner;
use crate::chat::{py, slide_ui};
use crate::presentations::{self, Change, Presentation, Slide};
use crate::py::{collapse_ws, py_isspace, py_len, py_prefix, py_str, py_strip, py_truthy};
use crate::pyjson::dumps_unicode;
use crate::state::AppState;

pub const MAX_NUMBER_OF_SLIDES: usize = 50;
const DEFAULT_SOURCE_DOCUMENT_CHARS: i64 = 12000;
const MAX_SOURCE_DOCUMENT_CHARS: i64 = 30000;
pub(crate) const CUSTOM_TEMPLATE_PREFIX: &str = "custom-";
pub const BLANK_SLIDE_LAYOUT_ID: &str = "__blank_slide__";

/// `BLANK_TEMPLATE_LAYOUT`.
#[must_use]
pub fn blank_template_layout() -> Value {
    json!({
        "id": BLANK_SLIDE_LAYOUT_ID,
        "description": "Empty slide.",
        "background": "#FFFFFF",
        "components": [],
        "elements": [{
            "type": "vector",
            "shape": "polygon",
            "points": [{"x": 0, "y": 0}, {"x": 1280, "y": 0}, {"x": 1280, "y": 720}, {"x": 0, "y": 720}],
            "closed": true,
            "fill": {"color": "#FFFFFF"},
        }],
    })
}

/// A tool failure: `str(exception)`.
pub type ToolResult = Result<Value, String>;

pub(crate) fn db_err(e: &sqlx::Error) -> String {
    e.to_string()
}

/// One template layout as the chat sees it (`SlideLayoutModel`).
#[derive(Debug, Clone)]
pub struct LayoutEntry {
    pub id: String,
    pub name: Value,
    pub description: Value,
    pub json_schema: Value,
}

/// The chat's view of one presentation.
#[derive(Clone)]
pub struct ChatMemory {
    pub state: AppState,
    pub owner: Owner,
    pub presentation_id: uuid::Uuid,
    /// `"standard"` or `"smart"`.
    pub presentation_type: &'static str,
}

static SCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<script\b[^>]*>.*?</script\b[^>]*>").expect("regex"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("regex"));
static TITLE_ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bdata-slide-title\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("regex"));
static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<h[1-6]\b[^>]*>(.*?)</h[1-6]\s*>").expect("regex"));
static MD_HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#{1,6}\s*(.+?)\s*$").expect("regex"));
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9]{2,}").expect("regex"));
static BLOCK_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9_-]+").expect("regex"));
static BLOCK_ID_JUNK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-zA-Z0-9:_-]+").expect("regex"));

/// `_html_to_text`.
#[must_use]
pub fn html_to_text(html: &str) -> String {
    if html.is_empty() {
        return String::new();
    }
    let without_scripts = SCRIPT.replace_all(html, " ");
    let without_tags = TAG.replace_all(&without_scripts, " ");
    collapse_ws(&without_tags)
}

/// `_smart_slide_title`.
#[must_use]
pub fn smart_slide_title(html: &str, index: i64) -> String {
    if let Some(c) = TITLE_ATTR.captures(html) {
        let raw = c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str());
        let title = py_strip(raw);
        if !title.is_empty() {
            return py_prefix(title, 200).to_owned();
        }
    }
    if let Some(c) = HEADING.captures(html) {
        let text = html_to_text(&c[1]);
        let title = py_strip(&text);
        if !title.is_empty() {
            return py_prefix(title, 200).to_owned();
        }
    }
    format!("Slide {}", index + 1)
}

/// `_build_snippet`.
#[must_use]
pub fn build_snippet(text: &str, query_lower: &str, window: usize) -> String {
    let normalized = collapse_ws(text);
    if normalized.is_empty() {
        return String::new();
    }
    let Some(offset) = py::find(&normalized.to_lowercase(), query_lower) else {
        return py_prefix(&normalized, window).to_owned();
    };
    let start = offset.saturating_sub(window / 3);
    let end = py_len(&normalized).min(start + window);
    py::slice(&normalized, start, end)
}

/// `_trim_document_text`.
#[must_use]
pub fn trim_document_text(text: &str, limit: usize) -> String {
    let normalized = py_strip(text);
    if normalized.is_empty() {
        return String::new();
    }
    if py_len(normalized) <= limit {
        return normalized.to_owned();
    }
    format!("{}\n[Document content truncated]", py_prefix(normalized, limit).trim_end_matches(py_isspace))
}

/// `_extract_title` / `_extract_outline_title` (with their fallbacks).
#[must_use]
pub fn markdown_title(content: &str) -> Option<String> {
    for line in content.lines() {
        let stripped = py_strip(line);
        if stripped.is_empty() {
            continue;
        }
        if let Some(c) = MD_HEADING.captures(stripped) {
            return Some(py_strip(&c[1]).to_owned());
        }
        return Some(py_prefix(stripped, 120).to_owned());
    }
    None
}

/// `_serialize_slide`.
#[must_use]
pub fn serialize_slide(slide: &Slide) -> String {
    let note = slide.speaker_note.as_deref().unwrap_or("");
    if let Some(html) = slide.html_content.as_deref().filter(|h| !h.is_empty()) {
        return format!("slide_index={}\nlayout_id={}\n{}\n{note}", slide.index, slide.layout, html_to_text(html));
    }
    let content = if py_truthy(&slide.content) { slide.content.clone() } else { json!({}) };
    format!("slide_index={}\nlayout_id={}\n{}\n{note}", slide.index, slide.layout, dumps_unicode(&content))
}

fn slide_ui_layout(slide: &Slide) -> Option<&Value> {
    slide.ui.get("components").filter(|c| c.is_array()).map(|_| &slide.ui)
}

fn truthy_str(v: Option<&Value>) -> Option<String> {
    v.filter(|v| py_truthy(v)).map(py_str)
}

/// `_extract_template_id`.
pub(crate) fn extract_template_id(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str().filter(|s| !s.is_empty())?;
    let mut candidate = py_strip(s);
    if let Some(rest) = candidate.strip_prefix(CUSTOM_TEMPLATE_PREFIX) {
        candidate = py_strip(rest);
    }
    (!candidate.is_empty()).then(|| candidate.to_owned())
}

pub(crate) fn is_template_layout_payload(layout: &Value) -> bool {
    layout.get("layouts").is_some_and(Value::is_array)
}

/// `_build_template_layout_model` (the slides only).
fn build_template_layouts(payload: &Value) -> Result<Vec<LayoutEntry>, String> {
    let schema = crate::template_v2::schema::get_template_schema(payload)?;
    let sources = payload.get("layouts").and_then(Value::as_array).cloned().unwrap_or_default();
    let empty = json!({});
    let mut out = Vec::new();
    for (index, schema_layout) in schema.get("layouts").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if !schema_layout.is_object() {
            continue;
        }
        let source = sources.get(index).filter(|s| s.is_object()).unwrap_or(&empty);
        let layout_id = truthy_str(schema_layout.get("layout_id"))
            .or_else(|| truthy_str(source.get("id")))
            .unwrap_or_else(|| format!("layout_{}", index + 1));
        let layout_schema = match schema_layout.get("schema") {
            Some(s @ Value::Object(_)) => s.clone(),
            _ => json!({"title": layout_id, "description": source.get("description").cloned().unwrap_or(Value::Null)}),
        };
        let or = |a: Option<&Value>, b: Option<&Value>| {
            a.filter(|v| py_truthy(v)).or(b).cloned().unwrap_or(Value::Null)
        };
        out.push(LayoutEntry {
            id: layout_id,
            name: or(source.get("name"), layout_schema.get("title")),
            description: or(source.get("description"), layout_schema.get("description")),
            json_schema: layout_schema,
        });
    }
    Ok(out)
}

impl ChatMemory {
    pub(crate) async fn presentation(&self) -> Result<Option<Presentation>, String> {
        presentations::get(&self.state.db, self.owner, self.presentation_id).await.map_err(|e| db_err(&e))
    }

    pub(crate) async fn slides(&self) -> Result<Vec<Slide>, String> {
        presentations::slides(&self.state.db, self.owner, self.presentation_id).await.map_err(|e| db_err(&e))
    }

    pub(crate) async fn slide_at(&self, index: i64) -> Result<Option<Slide>, String> {
        Ok(self.slides().await?.into_iter().find(|s| s.index == index))
    }

    /// `get("presentation_outline")`.
    pub async fn get_outline(&self) -> Result<Option<Value>, String> {
        let slides = self.slides().await?;
        if !slides.is_empty() {
            if self.presentation_type == "smart" {
                return Ok(Some(json!({
                    "source": "slides_table",
                    "format": "html",
                    "slide_count": slides.len(),
                    "slides": slides.iter().map(|s| {
                        let html = s.html_content.as_deref().unwrap_or("");
                        json!({
                            "slide_id": s.id.hyphenated().to_string(),
                            "index": s.index,
                            "content": py_prefix(&html_to_text(html), 1200).to_owned(),
                            "has_html": !py_strip(html).is_empty(),
                        })
                    }).collect::<Vec<_>>(),
                })));
            }
            return Ok(Some(json!({
                "source": "slides_table",
                "slide_count": slides.len(),
                "slides": slides.iter().map(|s| json!({
                    "slide_id": s.id.hyphenated().to_string(),
                    "index": s.index,
                    "layout_id": s.layout,
                    "content": s.content,
                    "speaker_note": s.speaker_note,
                })).collect::<Vec<_>>(),
            })));
        }
        let presentation = self.presentation().await?;
        Ok(presentation.map(|p| p.outlines).filter(py_truthy))
    }

    /// `search`.
    pub async fn search(&self, query: &str, limit: i64) -> Result<Vec<Value>, String> {
        let trimmed = py_strip(query);
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let slides = self.slides().await?;
        let query_lower = trimmed.to_lowercase();
        let mut tokens: Vec<&str> = TOKEN.find_iter(&query_lower).map(|m| m.as_str()).collect();
        tokens.sort_unstable();
        tokens.dedup();
        let mut ranked: Vec<(i64, Value)> = Vec::new();
        for slide in &slides {
            let serialized = serialize_slide(slide);
            let searchable = serialized.to_lowercase();
            let mut score = 0;
            if searchable.contains(&query_lower) {
                score += 8;
            }
            score += i64::try_from(tokens.iter().filter(|t| searchable.contains(*t)).count()).unwrap_or(0);
            if score <= 0 {
                continue;
            }
            ranked.push((
                score,
                json!({
                    "slide_id": slide.id.hyphenated().to_string(),
                    "index": slide.index,
                    "slide_number": slide.index + 1,
                    "layout_id": slide.layout,
                    "snippet": build_snippet(&serialized, &query_lower, 320),
                    "score": score,
                }),
            ));
        }
        ranked.sort_by_key(|(score, v)| (-score, v["index"].as_i64().unwrap_or(0)));
        let take = usize::try_from(limit.max(1)).unwrap_or(1);
        Ok(ranked.into_iter().take(take).map(|(_, v)| v).collect())
    }

    /// `get_slide_at_index`.
    pub async fn get_slide_at_index(
        &self,
        index: i64,
        include_full_content: bool,
        element_path: Option<&str>,
        component_id: Option<&str>,
        element_offset: i64,
        element_limit: i64,
    ) -> Result<Option<Value>, String> {
        let Some(slide) = self.slide_at(index).await? else { return Ok(None) };
        let element_path = element_path.filter(|s| !s.is_empty());
        let component_id = component_id.filter(|s| !s.is_empty());
        if element_path.is_some() || component_id.is_some() {
            if element_path.is_some() && component_id.is_some() {
                return Err("Use either elementPath or componentId, not both.".into());
            }
            let ui = slide_ui_layout(&slide);
            let Some(ui) = ui.filter(|_| self.presentation_type != "smart") else {
                return Err("Targeted reads require a rendered UI slide; use includeFullContent=true.".into());
            };
            let mut target = Map::new();
            target.insert("slide_id".into(), json!(slide.id.hyphenated().to_string()));
            target.insert("index".into(), json!(slide.index));
            if let Some(path) = element_path {
                let element = slide_ui::resolve_element_path(ui, path)?;
                target.insert("element_path".into(), json!(path));
                target.insert("element".into(), element.clone());
            } else if let Some(cid) = component_id {
                let component = ui["components"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|c| c.get("id").and_then(Value::as_str) == Some(cid))
                    .ok_or("Component not found; read slide discovery to find its current ID.")?;
                target.insert("component_id".into(), json!(cid));
                target.insert("component".into(), component.clone());
            }
            return Ok(Some(Value::Object(target)));
        }
        let mut response = Map::new();
        response.insert("slide_id".into(), json!(slide.id.hyphenated().to_string()));
        response.insert("index".into(), json!(slide.index));
        response.insert("slide_number".into(), json!(slide.index + 1));
        response.insert("layout_id".into(), json!(slide.layout));
        response.insert("content_preview".into(), json!(build_snippet(&serialize_slide(&slide), "", 420)));
        response.insert("speaker_note".into(), json!(slide.speaker_note));
        if self.presentation_type == "smart" {
            let html = slide.html_content.as_deref().unwrap_or("");
            response.insert("format".into(), json!("html"));
            response.insert("has_html".into(), json!(!py_strip(html).is_empty()));
            response.insert("html_length".into(), json!(py_len(html)));
            response.insert("html_text_preview".into(), json!(py_prefix(&html_to_text(html), 1200)));
            if include_full_content {
                response.insert("html".into(), json!(html));
            }
            return Ok(Some(Value::Object(response)));
        }
        let ui = slide_ui_layout(&slide).cloned();
        if include_full_content {
            response.insert("content".into(), slide.content.clone());
            response.insert("ui".into(), ui.clone().unwrap_or_else(|| slide.ui.clone()));
        }
        if ui.is_some() {
            let summary = self.slide_ui_elements(&slide, false, !include_full_content, element_offset, element_limit);
            response.insert("ui_summary".into(), summary);
        }
        Ok(Some(Value::Object(response)))
    }

    /// `get_slide_ui_elements`.
    pub async fn get_slide_ui_elements(&self, index: i64, include_full_json: bool, discovery_only: bool, offset: i64, limit: i64) -> ToolResult {
        let Some(slide) = self.slide_at(index.max(0)).await? else {
            return Ok(json!({"found": false, "message": format!("No slide found at index {}.", index.max(0))}));
        };
        Ok(self.slide_ui_elements(&slide, include_full_json, discovery_only, offset, limit))
    }

    #[allow(clippy::unused_self)]
    fn slide_ui_elements(&self, slide: &Slide, include_full_json: bool, discovery_only: bool, offset: i64, limit: i64) -> Value {
        let Some(ui) = slide_ui_layout(slide) else {
            return json!({
                "found": true,
                "editable": false,
                "index": slide.index,
                "slide_number": slide.index + 1,
                "message": "This slide is not a rendered template (ui) slide. Use saveSlide or updateSlide to edit it instead.",
            });
        };
        let editable = slide_ui::collect_editable_elements(ui, true);
        let n_components = ui["components"].as_array().map_or(0, Vec::len);
        let components = slide_ui::compact_components(ui);
        let mut response = Map::new();
        response.insert("found".into(), json!(true));
        response.insert("editable".into(), json!(true));
        response.insert("index".into(), json!(slide.index));
        response.insert("slide_number".into(), json!(slide.index + 1));
        response.insert("layout_id".into(), ui.get("id").cloned().unwrap_or(Value::Null));
        response.insert("description".into(), ui.get("description").cloned().unwrap_or(Value::Null));
        response.insert("component_count".into(), json!(n_components));
        response.insert("components".into(), Value::Array(components.clone()));
        response.insert("editable_count".into(), json!(editable.len()));
        response.insert("elements".into(), Value::Array(editable.iter().cloned().map(Value::Object).collect()));
        response.insert(
            "message".into(),
            json!(format!(
                "Slide {} renders from its ui layout with {n_components} component(s) and {} editable element(s).",
                slide.index + 1,
                editable.len()
            )),
        );
        if include_full_json {
            response.insert("ui".into(), ui.clone());
        }
        if discovery_only {
            let page = py_slice(&editable, offset, offset + limit);
            let elements: Vec<Value> = page
                .iter()
                .map(|e| {
                    let mut m = Map::new();
                    for key in ["path", "component_id", "type", "name", "content_editable", "geometry_editable"] {
                        m.insert(key.into(), e.get(key).cloned().unwrap_or(Value::Null));
                    }
                    let content = e.get("content").cloned().unwrap_or(Value::Null);
                    m.insert("content_preview".into(), json!(py_prefix(&dumps_unicode(&content), 160)));
                    Value::Object(m)
                })
                .collect();
            let ids: Vec<&Value> = page.iter().filter_map(|e| e.get("component_id")).collect();
            let components: Vec<Value> = components.into_iter().filter(|c| ids.contains(&&c["component_id"])).collect();
            response.insert("elements".into(), Value::Array(elements));
            response.insert("components".into(), Value::Array(components));
            let total = i64::try_from(editable.len()).unwrap_or(i64::MAX);
            response.insert("next_offset".into(), if offset + limit < total { json!(offset + limit) } else { Value::Null });
            response.insert(
                "message".into(),
                json!("Discovery previews only. Read elementPath or componentId for complete data before editing."),
            );
        }
        Value::Object(response)
    }

    /// `_get_layout_model` (the slides).
    pub async fn layout_entries(&self, presentation: Option<&Presentation>) -> Result<Option<Vec<LayoutEntry>>, String> {
        Ok(self.layout_model(presentation).await?.map(|(l, _)| l))
    }

    /// `_get_layout_model`: the slides and the model's icon weight.
    pub async fn layout_model(&self, presentation: Option<&Presentation>) -> Result<Option<(Vec<LayoutEntry>, String)>, String> {
        use crate::generation::layout::icon_type_from_settings;
        let Some(p) = presentation else { return Ok(None) };
        if !p.layout.is_object() {
            return Ok(None);
        }
        if is_template_layout_payload(&p.layout) {
            return build_template_layouts(&p.layout).map(|l| Some((l, icon_type_from_settings(p.layout.as_object()))));
        }
        if let Ok(model) = crate::generation::layout::PresentationLayout::parse(&p.layout) {
            let icon = model.icon_type.clone();
            return Ok(Some((
                model
                    .slides
                    .into_iter()
                    .map(|s| LayoutEntry {
                        id: s.id,
                        name: s.name.map_or(Value::Null, Value::String),
                        description: s.description.map_or(Value::Null, Value::String),
                        json_schema: s.json_schema,
                    })
                    .collect(),
                icon,
            )));
        }
        let mut seen: Vec<String> = Vec::new();
        for key in ["name", "template_id"] {
            let Some(id) = extract_template_id(p.layout.get(key)) else { continue };
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            let Some(template) = crate::templates::get(&self.state.db, self.owner, &id).await.map_err(|e| db_err(&e))? else {
                continue;
            };
            let Value::Object(layouts) = &template.layouts else { continue };
            let mut payload = layouts.clone();
            let icon = icon_type_from_settings(template.assets.as_object());
            payload.insert("icon_type".into(), json!(icon));
            payload.insert("icon_weight".into(), json!(icon));
            let icon = icon_type_from_settings(Some(&payload));
            return build_template_layouts(&Value::Object(payload)).map(|l| Some((l, icon)));
        }
        Ok(None)
    }

    /// `get_available_layouts`.
    pub async fn get_available_layouts(&self) -> Result<Vec<Value>, String> {
        let presentation = self.presentation().await?;
        let Some(layouts) = self.layout_entries(presentation.as_ref()).await? else { return Ok(Vec::new()) };
        Ok(layouts.into_iter().map(|l| json!({"id": l.id, "name": l.name, "description": l.description})).collect())
    }

    /// `get_content_schema_from_layout_id`.
    pub async fn get_content_schema_from_layout_id(&self, layout_id: &str) -> Result<Option<Value>, String> {
        let presentation = self.presentation().await?;
        let Some(layouts) = self.layout_entries(presentation.as_ref()).await? else { return Ok(None) };
        Ok(layouts.into_iter().find(|l| l.id == layout_id).map(|l| l.json_schema))
    }

    /// `get_template_theme`.
    pub async fn get_template_theme(&self) -> ToolResult {
        Ok(self.presentation().await?.map(|p| p.theme).filter(Value::is_object).unwrap_or(Value::Null))
    }

    /// `get_smart_presentation_context`.
    pub async fn get_smart_presentation_context(&self, include_slide_html: bool, max_html_chars: i64) -> ToolResult {
        let Some(p) = self.presentation().await? else {
            return Ok(json!({"found": false, "message": "Presentation not found."}));
        };
        let slides = self.slides().await?;
        let rows: Vec<Value> = slides
            .iter()
            .map(|s| {
                let html = s.html_content.as_deref().unwrap_or("");
                let mut row = json!({
                    "slide_id": s.id.hyphenated().to_string(),
                    "index": s.index,
                    "slide_number": s.index + 1,
                    "title": smart_slide_title(html, s.index),
                    "html_length": py_len(html),
                    "html_text_preview": py_prefix(&html_to_text(html), 1200).to_owned(),
                });
                if include_slide_html {
                    let max = usize::try_from(max_html_chars).unwrap_or(0);
                    row["html"] = json!(if max > 0 { py_prefix(html, max).to_owned() } else { html.to_owned() });
                }
                row
            })
            .collect();
        let or_default = |v: &Value, d: Value| if py_truthy(v) { v.clone() } else { d };
        Ok(json!({
            "found": true,
            "stage": if slides.is_empty() { "missing_html_slides" } else { "html_slides" },
            "presentation_id": p.id.hyphenated().to_string(),
            "title": p.title,
            "language": p.language,
            "tone": p.tone,
            "verbosity": p.verbosity,
            "instructions": p.instructions,
            "fonts": or_default(&p.fonts, json!({})),
            "community_design_ids": or_default(&p.community_design_ids, json!([])),
            "outlines": p.outlines,
            "structure": p.structure,
            "slide_count": slides.len(),
            "slides": rows,
        }))
    }

    // ------------------------------------------------------------ outlines

    fn outline_slides(outlines: &Value) -> Vec<String> {
        let Some(raw) = outlines.get("slides").and_then(Value::as_array).filter(|_| outlines.is_object()) else {
            return Vec::new();
        };
        raw.iter()
            .map(|s| {
                let content = if s.is_object() { s.get("content").cloned().unwrap_or(json!("")) } else { s.clone() };
                let text = match content {
                    Value::String(t) => t,
                    Value::Null => String::new(),
                    other => dumps_unicode(&other),
                };
                crate::generation::outline::normalize_outline_content(&Value::String(text))
            })
            .collect()
    }

    async fn save_outline_slides(&self, p: Presentation, slides: &[String]) -> Result<(), String> {
        let before = p.outlines;
        let mut same = false;
        let p = presentations::change(&self.state.db, p.id, |p| {
            same = p.outlines == before;
            if same {
                p.outlines = crate::generation::outline::outline_dump(slides);
                p.n_slides = i64::try_from(slides.len()).unwrap_or(0);
                p.title = Some(crate::generation::outline::title_from_outline(slides));
            }
        })
        .await
        .map_err(|e| db_err(&e))?;
        if !same {
            return Err("The outline was changed in the meantime. Read it again.".into());
        }
        crate::chat::mem0::presentation_store_outlines(p.id, &p.outlines).await;
        Ok(())
    }

    /// `get_outline_draft`.
    pub async fn get_outline_draft(&self) -> ToolResult {
        let Some(p) = self.presentation().await? else {
            return Ok(json!({"found": false, "message": "Presentation not found.", "slide_count": 0, "slides": []}));
        };
        let slides = Self::outline_slides(&p.outlines);
        if slides.is_empty() {
            return Ok(json!({"found": false, "message": "No outline draft is available yet.", "slide_count": 0, "slides": []}));
        }
        Ok(json!({
            "found": true,
            "message": "Outline draft fetched successfully.",
            "slide_count": slides.len(),
            "slides": slides.iter().enumerate().map(|(i, c)| json!({
                "index": i,
                "slide_number": i + 1,
                "title": markdown_title(c).unwrap_or_else(|| "Untitled outline".into()),
                "content": c,
            })).collect::<Vec<_>>(),
        }))
    }

    /// `add_outline`.
    pub async fn add_outline(&self, content: &str, index: Option<i64>) -> ToolResult {
        let Some(p) = self.presentation().await? else { return Ok(json!({"saved": false, "message": "Presentation not found."})) };
        let mut slides = Self::outline_slides(&p.outlines);
        if slides.len() >= MAX_NUMBER_OF_SLIDES {
            return Ok(json!({
                "saved": false,
                "message": format!("Outline slide limit reached. You can have at most {MAX_NUMBER_OF_SLIDES} outlines."),
                "slide_count": slides.len(),
                "max_slide_count": MAX_NUMBER_OF_SLIDES,
            }));
        }
        let n = i64::try_from(slides.len()).unwrap_or(0);
        let at = index.map_or(n, |i| i.max(0).min(n));
        let normalized = crate::generation::outline::normalize_outline_content(&json!(py_strip(content)));
        slides.insert(usize::try_from(at).unwrap_or(0), normalized);
        self.save_outline_slides(p, &slides).await?;
        Ok(json!({
            "saved": true,
            "action": "created",
            "message": format!("Outline slide added at index {at}."),
            "index": at,
            "slide_count": slides.len(),
        }))
    }

    /// `update_outline`.
    pub async fn update_outline(&self, index: i64, content: &str) -> ToolResult {
        let Some(p) = self.presentation().await? else { return Ok(json!({"saved": false, "message": "Presentation not found."})) };
        let mut slides = Self::outline_slides(&p.outlines);
        let target = index.max(0);
        let Some(slot) = usize::try_from(target).ok().and_then(|t| slides.get_mut(t)) else {
            return Ok(json!({
                "saved": false,
                "message": format!("No outline slide found at index {target}."),
                "index": target,
                "slide_count": slides.len(),
            }));
        };
        *slot = crate::generation::outline::normalize_outline_content(&json!(py_strip(content)));
        self.save_outline_slides(p, &slides).await?;
        Ok(json!({
            "saved": true,
            "action": "updated",
            "message": format!("Outline slide at index {target} was updated."),
            "index": target,
            "slide_count": slides.len(),
        }))
    }

    /// `delete_outline`.
    pub async fn delete_outline(&self, index: i64) -> ToolResult {
        let Some(p) = self.presentation().await? else { return Ok(json!({"deleted": false, "message": "Presentation not found."})) };
        let mut slides = Self::outline_slides(&p.outlines);
        let target = index.max(0);
        let Some(t) = usize::try_from(target).ok().filter(|t| *t < slides.len()) else {
            return Ok(json!({
                "deleted": false,
                "message": format!("No outline slide found at index {target}."),
                "index": target,
                "slide_count": slides.len(),
            }));
        };
        slides.remove(t);
        self.save_outline_slides(p, &slides).await?;
        Ok(json!({
            "deleted": true,
            "action": "deleted",
            "message": format!("Outline slide at index {target} was deleted."),
            "index": target,
            "slide_count": slides.len(),
        }))
    }

    // ------------------------------------------------------------ slides

    /// `_resolve_layout_group`.
    pub(crate) fn resolve_layout_group(p: &Presentation) -> String {
        if p.layout.is_object() {
            let name = p.layout.get("name").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
            let name = py_strip(&name);
            if !name.is_empty() {
                return name.to_owned();
            }
            if is_template_layout_payload(&p.layout) {
                return "template".into();
            }
        }
        "presentation".into()
    }

    fn new_slide(&self, layout_group: String, index: i64) -> Slide {
        Slide {
            id: uuid::Uuid::new_v4(),
            owner_id: self.owner.0,
            presentation: self.presentation_id,
            layout_group,
            layout: BLANK_SLIDE_LAYOUT_ID.into(),
            index,
            content: json!({}),
            html_content: None,
            speaker_note: Some(String::new()),
            properties: Value::Null,
            ui: blank_template_layout(),
        }
    }

    /// Adds `slide` at its index and moves the ones after it; returns how many moved. `count` also
    /// updates the deck's number of slides.
    pub(crate) async fn insert_slide(&self, slide: &mut Slide, count: bool, pictures: &[crate::images::ImageAsset]) -> sqlx::Result<u64> {
        let mut change = Change::begin(&self.state.db).await?;
        let moved = change.insert(self.owner, slide).await?;
        if count {
            change.count(self.presentation_id).await?;
        }
        change.pictures(pictures).await?;
        change.commit().await?;
        Ok(moved)
    }

    /// Deletes `slide` and adds `fallback`; returns how many moved.
    async fn remove_slide(&self, slide: &Slide, count: bool, fallback: Option<&Slide>) -> sqlx::Result<u64> {
        let mut change = Change::begin(&self.state.db).await?;
        let moved = change.remove(self.owner, slide).await?;
        change.add(fallback.map(std::slice::from_ref).unwrap_or_default()).await?;
        if count {
            change.count(self.presentation_id).await?;
        }
        change.commit().await?;
        Ok(moved)
    }

    /// `add_blank_slide`.
    pub async fn add_blank_slide(&self, index: Option<i64>) -> ToolResult {
        let Some(p) = self.presentation().await? else { return Ok(json!({"added": false, "message": "Presentation not found."})) };
        let slides = self.slides().await?;
        if slides.len() >= MAX_NUMBER_OF_SLIDES {
            return Ok(json!({
                "added": false,
                "message": format!("Slide limit reached. You can have at most {MAX_NUMBER_OF_SLIDES} slides."),
                "slide_count": slides.len(),
                "max_slide_count": MAX_NUMBER_OF_SLIDES,
            }));
        }
        let n = i64::try_from(slides.len()).unwrap_or(0);
        let at = index.map_or(n, |i| i.max(0).min(n));
        let mut slide = self.new_slide(Self::resolve_layout_group(&p), at);
        self.insert_slide(&mut slide, true, &[]).await.map_err(|e| db_err(&e))?;
        Ok(json!({
            "added": true,
            "message": format!("Blank slide added at index {}.", slide.index),
            "slide_id": slide.id.hyphenated().to_string(),
            "index": slide.index,
            "slide_number": slide.index + 1,
        }))
    }

    /// `delete_slide`.
    pub async fn delete_slide(&self, index: i64) -> ToolResult {
        let target = index.max(0);
        let slides = self.slides().await?;
        let Some(slide) = slides.iter().find(|s| s.index == target).cloned() else {
            return Ok(json!({"deleted": false, "message": format!("No slide found at index {target}."), "index": target}));
        };
        let presentation = self.presentation().await?;
        let deleted_id = slide.id.hyphenated().to_string();
        if slides.len() <= 1 {
            let fallback = if self.presentation_type == "smart" {
                Slide {
                    id: uuid::Uuid::new_v4(),
                    owner_id: slide.owner_id,
                    presentation: self.presentation_id,
                    layout_group: "smart-html".into(),
                    layout: "smart-html".into(),
                    index: 0,
                    content: json!({"title": "Untitled slide"}),
                    html_content: Some(
                        "<section data-slide-type=\"content\" data-slide-title=\"Untitled slide\" class=\"relative h-[720px] \
                         w-[1280px] overflow-hidden bg-white\"><div class=\"flex h-full items-center justify-center p-16\"><h2 \
                         class=\"text-5xl font-semibold text-slate-900\">Untitled slide</h2></div></section>"
                            .into(),
                    ),
                    speaker_note: Some(String::new()),
                    properties: Value::Null,
                    ui: Value::Null,
                }
            } else {
                let mut group = py_strip(&slide.layout_group).to_owned();
                if group.is_empty()
                    && let Some(p) = &presentation
                {
                    group = Self::resolve_layout_group(p);
                }
                if group.is_empty() {
                    group = "presentation".into();
                }
                self.new_slide(group, 0)
            };
            self.remove_slide(&slide, presentation.is_some(), Some(&fallback)).await.map_err(|e| db_err(&e))?;
            return Ok(json!({
                "deleted": true,
                "message": "Deleted the final slide and added a blank fallback slide.",
                "deleted_slide_id": deleted_id,
                "slide_id": fallback.id.hyphenated().to_string(),
                "index": 0,
                "slide_number": 1,
                "shifted_slide_count": 0,
                "blank_fallback": true,
            }));
        }
        let shifted = self.remove_slide(&slide, presentation.is_some(), None).await.map_err(|e| db_err(&e))?;
        Ok(json!({
            "deleted": true,
            "message": format!("Slide at index {target} was deleted successfully."),
            "deleted_slide_id": deleted_id,
            "index": target,
            "shifted_slide_count": shifted,
        }))
    }

    // ------------------------------------------------------------ documents

    /// `read_source_documents`.
    pub async fn read_source_documents(&self, query: Option<&str>, max_chars: Option<i64>) -> ToolResult {
        let Some(p) = self.presentation().await? else {
            return Ok(json!({"found": false, "message": "Presentation not found.", "documents": []}));
        };
        let budget = max_chars.filter(|c| *c != 0).unwrap_or(DEFAULT_SOURCE_DOCUMENT_CHARS).clamp(1000, MAX_SOURCE_DOCUMENT_CHARS);
        let paths: Vec<String> = p
            .file_paths
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !py_strip(s).is_empty())
            .map(str::to_owned)
            .collect();
        let mut documents = Vec::new();
        let mut errors = Vec::new();
        let mut remaining = budget;
        for (i, raw) in paths.iter().enumerate() {
            if remaining <= 0 {
                break;
            }
            let base = raw.rsplit(crate::temp_files::is_path_syntax).next().unwrap_or("");
            let name = if base.is_empty() { format!("Document {}", i + 1) } else { base.to_owned() };
            let parsed = match crate::chat::attachments::load_document(&self.state, self.owner, raw, Some(&p.language)).await {
                Ok(t) => t,
                Err(e) => {
                    errors.push(json!({"name": name, "error": e}));
                    continue;
                }
            };
            let trimmed = trim_document_text(&parsed, usize::try_from(remaining).unwrap_or(0));
            if trimmed.is_empty() {
                errors.push(json!({"name": name, "error": "No text was extracted."}));
                continue;
            }
            let n = i64::try_from(py_len(&trimmed)).unwrap_or(0);
            documents.push(json!({
                "index": i,
                "name": name,
                "content": trimmed,
                "truncated": py_len(py_strip(&parsed)) > py_len(&trimmed),
            }));
            remaining -= n;
        }
        if !documents.is_empty() {
            let omitted = paths.len().saturating_sub(documents.len() + errors.len());
            return Ok(json!({
                "found": true,
                "source": "uploaded_files",
                "count": documents.len(),
                "documents": documents,
                "errors": errors,
                "omitted_count": omitted,
                "message": format!("Read {} source document(s).", documents.len()),
            }));
        }
        let q = query.map(py_strip).filter(|q| !q.is_empty()).unwrap_or("uploaded source document extracted PDF document text summary");
        let fallback = crate::chat::mem0::presentation_retrieve_context(self.presentation_id, q).await;
        if !py_strip(&fallback).is_empty() {
            let limit = usize::try_from(budget).unwrap_or(0);
            return Ok(json!({
                "found": true,
                "source": "presentation_memory",
                "count": 1,
                "documents": [{
                    "index": 0,
                    "name": "Indexed source document context",
                    "content": trim_document_text(&fallback, limit),
                    "truncated": py_len(py_strip(&fallback)) > limit,
                }],
                "errors": errors,
                "message": "Source upload files were unavailable, so indexed document memory was returned instead.",
            }));
        }
        if !paths.is_empty() {
            return Ok(json!({
                "found": false,
                "source": "uploaded_files",
                "count": 0,
                "documents": [],
                "errors": errors,
                "message": "Source document files are recorded for this presentation, but no readable text could be extracted.",
            }));
        }
        Ok(json!({
            "found": false,
            "source": "presentation",
            "count": 0,
            "documents": [],
            "errors": errors,
            "message": "No uploaded source documents are linked to this presentation.",
        }))
    }

    // ------------------------------------------------------------ blocks

    /// `get_available_blocks`.
    pub async fn get_available_blocks(
        &self,
        query: Option<&str>,
        layout_id: Option<&str>,
        element_type: Option<&str>,
        block_id: Option<&str>,
        include_full_content: bool,
        max_results: i64,
    ) -> ToolResult {
        let Some(p) = self.presentation().await? else {
            return Ok(json!({"found": false, "count": 0, "blocks": [], "message": "Presentation not found."}));
        };
        let candidates = self.block_candidates(&p).await?;
        let query_text = py_strip(query.unwrap_or("")).to_lowercase();
        let layout_filter = py_strip(layout_id.unwrap_or(""));
        let element_filter = py_strip(element_type.unwrap_or("")).to_lowercase();
        let block_filter = py_strip(block_id.unwrap_or(""));
        let mut matches: Vec<(i64, usize, &Map<String, Value>)> = Vec::new();
        for (i, c) in candidates.iter().enumerate() {
            if !block_filter.is_empty() && c.get("block_id").and_then(Value::as_str) != Some(block_filter) {
                continue;
            }
            if !layout_filter.is_empty() && c.get("layout_id").and_then(Value::as_str) != Some(layout_filter) {
                continue;
            }
            let types: Vec<String> = c["element_types"].as_array().into_iter().flatten().map(|t| py_str(t).to_lowercase()).collect();
            if !element_filter.is_empty() && !types.contains(&element_filter) {
                continue;
            }
            let score = block_match_score(c, &query_text);
            if !query_text.is_empty() && score <= 0 {
                continue;
            }
            matches.push((score, i, c));
        }
        matches.sort_by_key(|(score, i, c)| (-score, c.get("decorative") == Some(&json!(true)), *i));
        let limit = usize::try_from(max_results.clamp(1, 50)).unwrap_or(1);
        let blocks: Vec<Value> = matches.iter().take(limit).map(|(_, _, c)| format_block(c, include_full_content)).collect();
        Ok(json!({
            "found": !blocks.is_empty(),
            "count": blocks.len(),
            "total_matches": matches.len(),
            "blocks": blocks,
            "truncated": matches.len() > blocks.len(),
            "message": if blocks.is_empty() { "No matching blocks were found.".to_owned() } else { format!("Found {} matching block(s).", blocks.len()) },
        }))
    }

    async fn block_candidates(&self, p: &Presentation) -> Result<Vec<Map<String, Value>>, String> {
        let mut sources: Vec<(&'static str, Value)> = Vec::new();
        if p.layout.is_object() {
            sources.push(("presentation_layout", p.layout.clone()));
            let mut seen: Vec<String> = Vec::new();
            for key in ["name", "template_id"] {
                let Some(id) = extract_template_id(p.layout.get(key)) else { continue };
                if seen.contains(&id) {
                    continue;
                }
                seen.push(id.clone());
                if let Some(t) = crate::templates::get(&self.state.db, self.owner, &id).await.map_err(|e| db_err(&e))? {
                    for (label, payload) in [
                        ("template_merged_components", t.merged_components),
                        ("template_components", t.components),
                        ("template_layouts", t.layouts),
                        ("template_raw_layouts", t.raw_layouts),
                    ] {
                        if payload.is_object() {
                            sources.push((label, payload));
                        }
                    }
                }
            }
        }
        let mut out = Vec::new();
        let mut seen_ids: Vec<String> = Vec::new();
        for (source, payload) in &sources {
            candidates_from_merged(payload, source, &mut seen_ids, &mut out);
            candidates_from_layouts(payload, source, &mut seen_ids, &mut out);
        }
        Ok(out)
    }
}

fn py_slice<T: Clone>(items: &[T], start: i64, end: i64) -> Vec<T> {
    let n = i64::try_from(items.len()).unwrap_or(i64::MAX);
    let norm = |i: i64| if i < 0 { (n + i).max(0) } else { i.min(n) };
    let (s, e) = (norm(start), norm(end));
    if s >= e {
        return Vec::new();
    }
    items[usize::try_from(s).unwrap_or(0)..usize::try_from(e).unwrap_or(0)].to_vec()
}

fn unique_block_id(block_id: &str, seen: &mut Vec<String>) -> String {
    let normalized = BLOCK_ID_JUNK.replace_all(block_id, "_");
    let normalized = normalized.trim_matches('_');
    let normalized = if normalized.is_empty() { "block" } else { normalized };
    let mut candidate = normalized.to_owned();
    let mut suffix = 2;
    while seen.contains(&candidate) {
        candidate = format!("{normalized}:{suffix}");
        suffix += 1;
    }
    seen.push(candidate.clone());
    candidate
}

fn element_walk(component: &Value, key: &str) -> Vec<String> {
    fn visit(e: &Value, key: &str, out: &mut Vec<String>) {
        if !e.is_object() {
            return;
        }
        if let Some(v) = e.get(key).filter(|v| !v.is_null()) {
            let s = py_str(v);
            let s = if key == "name" { py_strip(&s).to_owned() } else { s };
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        }
        if let Some(c @ Value::Object(_)) = e.get("child") {
            visit(c, key, out);
        }
        for c in e.get("children").and_then(Value::as_array).into_iter().flatten() {
            visit(c, key, out);
        }
    }
    let mut out = Vec::new();
    for e in component.get("elements").and_then(Value::as_array).into_iter().flatten() {
        visit(e, key, &mut out);
    }
    out
}

/// `_component_box` (memory layer variant): `{x, y, width, height}` from
/// `position` + `size`.
fn component_box(component: &Value) -> Value {
    let num = |v: Option<&Value>| v.and_then(Value::as_f64);
    let (Some(pos), Some(size)) = (component.get("position"), component.get("size")) else { return Value::Null };
    match (num(pos.get("x")), num(pos.get("y")), num(size.get("width")), num(size.get("height"))) {
        (Some(x), Some(y), Some(w), Some(h)) => json!({"x": x, "y": y, "width": w, "height": h}),
        _ => Value::Null,
    }
}

#[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
fn build_block_candidate(
    source: &str,
    block_id: String,
    layout_id: Option<String>,
    layout_description: Option<String>,
    component: &Value,
    component_id: String,
    description: Value,
    variant: Option<(usize, usize)>,
) -> Map<String, Value> {
    let elements = component.get("elements").and_then(Value::as_array);
    let decorative = elements.is_some_and(|e| !e.is_empty() && e.iter().all(|x| x.get("decorative") == Some(&json!(true))));
    let mut m = Map::new();
    m.insert("block_id".into(), json!(block_id));
    m.insert("source".into(), json!(source));
    m.insert("layout_id".into(), json!(layout_id));
    m.insert("layout_description".into(), json!(layout_description));
    m.insert("component_id".into(), json!(component_id));
    m.insert("description".into(), description);
    m.insert("position".into(), component.get("position").cloned().unwrap_or(Value::Null));
    m.insert("box".into(), component_box(component));
    m.insert("element_count".into(), json!(elements.map_or(0, Vec::len)));
    m.insert("element_types".into(), json!(element_walk(component, "type")));
    m.insert("element_names".into(), json!(element_walk(component, "name")));
    m.insert("decorative".into(), json!(decorative));
    m.insert("component".into(), component.clone());
    if let Some((index, count)) = variant {
        m.insert("variant_index".into(), json!(index));
        m.insert("variant_count".into(), json!(count));
    }
    m
}

fn candidates_from_merged(payload: &Value, source: &str, seen: &mut Vec<String>, out: &mut Vec<Map<String, Value>>) {
    let Some(groups) = payload.get("components").and_then(Value::as_array) else { return };
    for (gi, group) in groups.iter().enumerate() {
        if !group.is_object() {
            continue;
        }
        let variants = match group.get("variants") {
            Some(Value::Array(v)) => v.clone(),
            _ => vec![group.clone()],
        };
        let count = variants.iter().filter(|v| v.is_object()).count();
        for (vi, component) in variants.iter().enumerate() {
            if !component.is_object() {
                continue;
            }
            let component_id = truthy_str(component.get("id"))
                .or_else(|| truthy_str(group.get("id")))
                .unwrap_or_else(|| format!("component_{}", gi + 1));
            let group_id = truthy_str(group.get("id")).unwrap_or_else(|| component_id.clone());
            let block_id = unique_block_id(&format!("merged:{group_id}:{vi}"), seen);
            let description = group
                .get("description")
                .filter(|v| py_truthy(v))
                .or_else(|| component.get("description").filter(|v| py_truthy(v)))
                .cloned()
                .unwrap_or(json!(""));
            out.push(build_block_candidate(source, block_id, None, None, component, component_id, description, Some((vi, count))));
        }
    }
}

fn candidates_from_layouts(payload: &Value, source: &str, seen: &mut Vec<String>, out: &mut Vec<Map<String, Value>>) {
    let Some(layouts) = payload.get("layouts").and_then(Value::as_array) else { return };
    for (li, layout) in layouts.iter().enumerate() {
        let Some(components) = layout.get("components").and_then(Value::as_array).filter(|_| layout.is_object()) else { continue };
        let layout_id = truthy_str(layout.get("id")).unwrap_or_else(|| format!("layout_{}", li + 1));
        let layout_description = layout.get("description").filter(|v| !v.is_null()).map(py_str);
        for (ci, component) in components.iter().enumerate() {
            if !component.is_object() {
                continue;
            }
            let component_id = truthy_str(component.get("id")).unwrap_or_else(|| format!("component_{}", ci + 1));
            let block_id = unique_block_id(&format!("layout:{layout_id}:{component_id}"), seen);
            let description = json!(truthy_str(component.get("description")).unwrap_or_default());
            out.push(build_block_candidate(
                source,
                block_id,
                Some(layout_id.clone()),
                layout_description.clone(),
                component,
                component_id,
                description,
                None,
            ));
        }
    }
}

fn block_match_score(c: &Map<String, Value>, query: &str) -> i64 {
    if query.is_empty() {
        return 1;
    }
    let text = |k: &str| match c.get(k) {
        None | Some(Value::Null) => String::new(),
        Some(v) if !py_truthy(v) => String::new(),
        Some(v) => py_str(v),
    };
    let join = |k: &str| c.get(k).and_then(Value::as_array).into_iter().flatten().map(py_str).collect::<Vec<_>>().join(" ");
    let haystack = [
        text("block_id"),
        text("component_id"),
        text("description"),
        text("layout_id"),
        text("layout_description"),
        join("element_types"),
        join("element_names"),
    ]
    .join(" ")
    .to_lowercase();
    let mut score = 0;
    if haystack.contains(query) {
        score += 10;
    }
    for word in BLOCK_WORD.find_iter(query) {
        if haystack.contains(word.as_str()) {
            score += 1;
        }
    }
    score
}

fn format_block(c: &Map<String, Value>, include_full_content: bool) -> Value {
    const KEYS: [&str; 14] = [
        "block_id", "source", "layout_id", "layout_description", "component_id", "description", "position", "size",
        "element_count", "element_types", "element_names", "decorative", "variant_index", "variant_count",
    ];
    let mut m: Map<String, Value> = KEYS.iter().filter_map(|k| c.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect();
    if include_full_content {
        m.insert("component".into(), c.get("component").cloned().unwrap_or(Value::Null));
    }
    Value::Object(m)
}
