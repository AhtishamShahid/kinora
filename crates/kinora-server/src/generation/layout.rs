//! Template layouts as the LLM sees them: `templates/presentation_layout.py`,
//! the layout helpers of `endpoints/presentation.py` and `utils/ppt_utils.py`.

use std::fmt::Write as _;

use regex::RegexBuilder;
use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::py::{py_str, py_truthy};
use crate::pyjson::dumps_unicode;
use crate::template_v2::resolve_default_template_id;
use crate::template_v2::schema::get_template_schema;
use crate::template_v2::theme::template_theme_for_presentation;
use crate::templates::Template;

pub const DEFAULT_ICON_TYPE: &str = "bold";
const ICON_TYPES: &[&str] = &["bold", "duotone", "fill", "light", "regular", "thin"];

/// `normalize_icon_weight`.
#[must_use]
pub fn normalize_icon_type(v: Option<&Value>) -> String {
    let Some(Value::String(s)) = v else { return DEFAULT_ICON_TYPE.into() };
    let n = s.trim().to_lowercase().replace('_', "-");
    if ICON_TYPES.contains(&n.as_str()) { n } else { DEFAULT_ICON_TYPE.into() }
}

fn contains_icon_setting(settings: &Map<String, Value>) -> bool {
    settings.contains_key("icon_type")
        || settings.contains_key("icon_weight")
        || settings.get("settings").and_then(Value::as_object).is_some_and(contains_icon_setting)
}

/// `extract_icon_type_from_settings`.
#[must_use]
pub fn icon_type_from_settings(settings: Option<&Map<String, Value>>) -> String {
    let Some(settings) = settings.filter(|s| !s.is_empty()) else { return DEFAULT_ICON_TYPE.into() };
    if let Some(nested) = settings.get("settings").and_then(Value::as_object)
        && contains_icon_setting(nested)
    {
        return icon_type_from_settings(Some(nested));
    }
    if settings.contains_key("icon_type") {
        return normalize_icon_type(settings.get("icon_type"));
    }
    if settings.contains_key("icon_weight") {
        return normalize_icon_type(settings.get("icon_weight"));
    }
    DEFAULT_ICON_TYPE.into()
}

/// `SlideLayoutModel`.
#[derive(Debug, Clone)]
pub struct SlideLayout {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub json_schema: Value,
}

/// `PresentationLayoutModel`.
#[derive(Debug, Clone)]
pub struct PresentationLayout {
    pub name: String,
    pub ordered: bool,
    pub icon_type: String,
    pub slides: Vec<SlideLayout>,
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

impl PresentationLayout {
    /// `to_string(with_schema)`.
    #[must_use]
    pub fn to_string(&self, with_schema: bool) -> String {
        let mut m = String::from("## Presentation Layout\n\n");
        for (i, s) in self.slides.iter().enumerate() {
            let _ = writeln!(m, "### Slide Layout: {i}");
            let name = s.name.clone().or_else(|| s.json_schema.get("title").map(py_str));
            let _ = writeln!(m, "- Name: {}", name.unwrap_or_else(|| "None".into()));
            let _ = writeln!(m, "- Description: {}", s.description.as_deref().unwrap_or("None"));
            if with_schema {
                let _ = writeln!(m, "- Schema: {}", dumps_unicode(&s.json_schema));
            }
            m.push('\n');
        }
        m
    }

    /// `get_slide_layout_index`.
    pub fn index_of(&self, id: &str) -> Result<usize, ApiError> {
        self.slides
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| ApiError::http(404, format!("Slide layout {id} not found")))
    }

    /// `PresentationLayoutModel.model_dump()`.
    #[must_use]
    pub fn dump(&self) -> Value {
        json!({
            "name": self.name,
            "ordered": self.ordered,
            "icon_type": self.icon_type,
            "icon_weight": self.icon_type,
            "slides": self.slides.iter().map(|s| json!({
                "id": s.id, "name": s.name, "description": s.description, "json_schema": s.json_schema,
            })).collect::<Vec<_>>(),
        })
    }

    /// `PresentationLayoutModel(**data)` (legacy layouts stored as the model).
    pub fn parse(data: &Value) -> Result<Self, ApiError> {
        let invalid = || ApiError::Internal(anyhow::anyhow!("invalid presentation layout"));
        let m = data.as_object().ok_or_else(invalid)?;
        let name = m.get("name").and_then(Value::as_str).ok_or_else(invalid)?.to_owned();
        let slides = m
            .get("slides")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?
            .iter()
            .map(|s| {
                Some(SlideLayout {
                    id: s.get("id")?.as_str()?.to_owned(),
                    name: s.get("name").and_then(Value::as_str).map(str::to_owned),
                    description: s.get("description").and_then(Value::as_str).map(str::to_owned),
                    json_schema: s.get("json_schema").filter(|v| v.is_object())?.clone(),
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(invalid)?;
        Ok(Self { name, ordered: m.get("ordered").and_then(Value::as_bool).unwrap_or(false), icon_type: icon_type_from_settings(Some(m)), slides })
    }

    /// `select_toc_or_list_slide_layout_index` (-1 when none).
    #[must_use]
    pub fn toc_or_list_index(&self) -> i64 {
        const TOC: &[&str] = &[
            r"\btable\s*of\s*contents\b",
            r"\btable[- ]?of[- ]?contents\b",
            r"\bagenda\b",
            r"\bcontents\b",
            r"\boutline\b",
            r"\bindex\b",
            r"\btoc\b",
        ];
        const LIST: &[&str] = &[r"\b(bullet(ed)?\s*list|bullets?)\b", r"\b(numbered\s*list|ordered\s*list|unordered\s*list)\b", r"\blist\b"];
        let find = |patterns: &[&str]| -> i64 {
            for p in patterns {
                let Ok(re) = RegexBuilder::new(p).case_insensitive(true).build() else { continue };
                for (i, s) in self.slides.iter().enumerate() {
                    let title = s.json_schema.get("title").and_then(Value::as_str).unwrap_or("");
                    let cands = [s.id.as_str(), s.name.as_deref().unwrap_or(""), s.description.as_deref().unwrap_or(""), title];
                    if cands.iter().any(|t| !t.is_empty() && re.is_match(t)) {
                        return i64::try_from(i).unwrap_or(-1);
                    }
                }
            }
            -1
        };
        let toc = find(TOC);
        if toc == -1 { find(LIST) } else { toc }
    }
}

/// `_is_template_layout_payload`.
#[must_use]
pub fn is_template_payload(payload: &Value) -> bool {
    payload.get("layouts").is_some_and(Value::is_array)
}

/// `_layout_count`.
#[must_use]
pub fn layout_count(payload: &Value) -> usize {
    match payload {
        Value::Object(m) => match m.get("layouts").or_else(|| m.get("slides")) {
            Some(Value::Array(a)) => a.len(),
            _ => 0,
        },
        Value::Array(a) => a.len(),
        _ => 0,
    }
}

/// `_template_slide_ui`.
#[must_use]
pub fn template_slide_ui(payload: &Value, layout_id: &str) -> Option<Value> {
    if !is_template_payload(payload) {
        return None;
    }
    payload["layouts"].as_array()?.iter().find(|l| l.is_object() && py_str(l.get("id").unwrap_or(&Value::Null)) == layout_id).cloned()
}

/// `_build_template_layout_model`.
pub fn build_template_layout_model(payload: &Value, layout_name: &str) -> Result<PresentationLayout, ApiError> {
    let schema = get_template_schema(payload).map_err(|e| ApiError::http(400, format!("Invalid template layout JSON: {e}")))?;
    let empty = Vec::new();
    let sources = payload.get("layouts").and_then(Value::as_array).unwrap_or(&empty);
    let mut slides = Vec::new();
    for (index, sl) in schema.get("layouts").and_then(Value::as_array).unwrap_or(&empty).iter().enumerate() {
        if !sl.is_object() {
            continue;
        }
        let empty_obj = Value::Object(Map::new());
        let source = sources.get(index).filter(|v| v.is_object()).unwrap_or(&empty_obj);
        let id = opt_str(sl.get("layout_id"))
            .or_else(|| source.get("id").filter(|v| py_truthy(v)).map(py_str))
            .unwrap_or_else(|| format!("layout_{}", index + 1));
        let layout_schema = match sl.get("schema") {
            Some(s @ Value::Object(_)) => s.clone(),
            _ => json!({"title": id, "description": source.get("description").cloned().unwrap_or(Value::Null)}),
        };
        slides.push(SlideLayout {
            id,
            name: opt_str(source.get("name")).or_else(|| layout_schema.get("title").and_then(Value::as_str).map(str::to_owned)),
            description: opt_str(source.get("description"))
                .or_else(|| layout_schema.get("description").and_then(Value::as_str).map(str::to_owned)),
            json_schema: layout_schema,
        });
    }
    if slides.is_empty() {
        return Err(ApiError::http(400, "Template layout JSON must contain at least one layout"));
    }
    Ok(PresentationLayout {
        name: layout_name.to_owned(),
        ordered: false,
        icon_type: icon_type_from_settings(payload.as_object()),
        slides,
    })
}

/// `_get_presentation_stream_layout`.
pub fn stream_layout(stored: &Value) -> Result<PresentationLayout, ApiError> {
    if is_template_payload(stored) {
        let name = stored.get("name").filter(|v| py_truthy(v)).map_or_else(|| "template".into(), py_str);
        return build_template_layout_model(stored, &name);
    }
    PresentationLayout::parse(stored)
}

const CUSTOM_TEMPLATE_PREFIX: &str = "custom-";

/// `_extract_template_id`.
#[must_use]
pub fn extract_template_id(value: Option<&str>) -> Option<String> {
    let c = value?.trim();
    let c = c.strip_prefix(CUSTOM_TEMPLATE_PREFIX).map_or(c, str::trim);
    (!c.is_empty()).then(|| c.to_owned())
}

/// `_template_icon_type`.
#[must_use]
pub fn template_icon_type(t: &Template, payload: Option<&Value>) -> String {
    for s in [Some(&t.assets), payload, Some(&t.layouts)].into_iter().flatten() {
        if let Some(m) = s.as_object() {
            let it = icon_type_from_settings(Some(m));
            if it != DEFAULT_ICON_TYPE {
                return it;
            }
        }
    }
    DEFAULT_ICON_TYPE.into()
}

/// `_copy_template_layout_payload`.
pub fn copy_template_layout_payload(t: &Template) -> Result<Value, ApiError> {
    let Value::Object(mut payload) = t.layouts.clone() else {
        return Err(ApiError::http(400, "Template layout JSON must be an object"));
    };
    let icon = template_icon_type(t, Some(&Value::Object(payload.clone())));
    payload.insert("icon_type".into(), Value::String(icon.clone()));
    payload.insert("icon_weight".into(), Value::String(icon));
    payload.insert("name".into(), Value::String(t.id.clone()));
    payload.insert("template_id".into(), Value::String(t.id.clone()));
    Ok(Value::Object(payload))
}

/// `_extract_template_fonts_from_assets`.
#[must_use]
pub fn template_fonts(assets: &Value) -> Value {
    let Some(fonts) = assets.get("fonts").and_then(Value::as_object) else { return Value::Null };
    let mut out = Map::new();
    for (k, v) in fonts {
        if let Value::String(u) = v
            && !k.trim().is_empty()
            && !u.trim().is_empty()
        {
            out.insert(k.trim().to_owned(), Value::String(u.trim().to_owned()));
        }
    }
    if out.is_empty() { Value::Null } else { Value::Object(out) }
}

/// What `_resolve_generation_layout` returns.
pub struct ResolvedTemplate {
    pub payload: Value,
    pub layout: PresentationLayout,
    pub fonts: Value,
    pub theme: Value,
}

/// `_resolve_requested_template` + `_resolve_generation_layout`.
pub async fn resolve_generation_layout(state: &crate::state::AppState, owner: crate::auth::principal::Owner, template_name: &str) -> Result<ResolvedTemplate, ApiError> {
    let not_found = || ApiError::http(400, "Template not found. Please use a valid template.");
    let mut template = None;
    if let Some(id) = extract_template_id(Some(template_name)) {
        template = crate::templates::get(&state.db, owner, &id).await.map_err(|e| ApiError::Internal(e.into()))?;
        if template.is_none() && resolve_default_template_id(template_name, &state.config.templates_dir).is_none() {
            return Err(not_found());
        }
    }
    let template = if let Some(t) = template {
        t
    } else {
        let bundled = resolve_default_template_id(template_name, &state.config.templates_dir).ok_or_else(not_found)?;
        crate::templates::get(&state.db, owner, &bundled).await.map_err(|e| ApiError::Internal(e.into()))?.ok_or_else(|| {
            ApiError::http(
                503,
                format!("Bundled template '{template_name}' is not available. Restart the service to import bundled templates."),
            )
        })?
    };
    let payload = copy_template_layout_payload(&template)?;
    let layout = build_template_layout_model(&payload, &template.id)?;
    Ok(ResolvedTemplate {
        layout,
        fonts: template_fonts(&template.assets),
        theme: template_theme_for_presentation(&template.id, &template.name, template.description.as_deref(), Some(&template.theme))
            .unwrap_or(Value::Null),
        payload,
    })
}

/// `_resolve_prepare_layout`.
pub async fn resolve_prepare_layout(state: &crate::state::AppState, owner: crate::auth::principal::Owner, layout: &str) -> Result<(Value, PresentationLayout, Value), ApiError> {
    let id = extract_template_id(Some(layout)).ok_or_else(|| ApiError::http(400, "Template id is required"))?;
    let t = crate::templates::get(&state.db, owner, &id)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .ok_or_else(|| ApiError::http(404, "Template layout not found"))?;
    let payload = copy_template_layout_payload(&t)?;
    let structure = build_template_layout_model(&payload, &t.id)?;
    Ok((payload, structure, template_fonts(&t.assets)))
}
