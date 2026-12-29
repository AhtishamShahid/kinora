//! The writers of `services/chat/memory_layer.py`: `save_slide` (template
//! content, schema validation, asset fetching), `save_html_slide`,
//! `generate_image` / `generate_icon` and the slide-UI element/component
//! editors.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::chat::memory::{ChatMemory, MAX_NUMBER_OF_SLIDES, ToolResult, db_err, extract_template_id};
use crate::chat::template_content::{self, Ctx};
use crate::chat::ui_edit::{self as ui, ContentUpdate, Obj};
use crate::chat::{jsonschema, mem0, py};
use crate::generation::assets;
use crate::image_generation::{GeneratedImage, ImageError, ImageGenerator, ImagePrompt};
use crate::presentations::{self, Change, Presentation, Slide};
use crate::py::{py_len, py_prefix, py_str, py_strip, py_truthy};

const PLACEHOLDER_ICON: &str = "/static/icons/placeholder.svg";

fn image_error_text(e: &ImageError) -> String {
    match e {
        ImageError::Http { status, detail } | ImageError::Provider { status, detail, .. } => format!("{status}: {detail}"),
    }
}

/// `_strip_runtime_fields` (`__speaker_note__`).
fn strip_runtime_fields(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| k.as_str() != "__speaker_note__").map(|(k, v)| (k.clone(), strip_runtime_fields(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip_runtime_fields).collect()),
        other => other.clone(),
    }
}

fn speaker_note(content: &Value) -> String {
    content.get("__speaker_note__").and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn raw_layout_from_payload(payload: &Value, layout_id: &str) -> Option<Value> {
    payload
        .get("layouts")?
        .as_array()?
        .iter()
        .find(|l| l.is_object() && py_str(l.get("id").unwrap_or(&Value::Null)) == layout_id)
        .cloned()
}

/// `image_target_sizes_from_template(layout, content,
/// self._apply_template_content_to_ui)`: the chat variant hydrates with the
/// memory layer's template application (no theme). DEDUP: the marker and
/// visit logic copy `generation::assets::image_target_sizes`.
fn image_target_sizes(layout: &Value, content: &Value, app_data: &std::path::Path) -> assets::ImageTargetSizes {
    use crate::generation::schema::{JsonPath, at_path_mut};
    use std::collections::HashMap;
    fn visit(v: &Value, markers: &HashMap<String, JsonPath>, sizes: &mut assets::ImageTargetSizes) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| visit(x, markers, sizes)),
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("image")
                    && let Some(path) = m.get("data").and_then(Value::as_str).and_then(|d| markers.get(d))
                    && let Some(Value::Object(size)) = m.get("size")
                {
                    let w = size.get("width").and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0);
                    let h = size.get("height").and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0);
                    if let (Some(w), Some(h)) = (w, h) {
                        sizes.insert(path.clone(), (w, h));
                    }
                }
                m.values().for_each(|x| visit(x, markers, sizes));
            }
            _ => {}
        }
    }
    if !layout.is_object() || !content.is_object() {
        return HashMap::new();
    }
    let mut tagged = content.clone();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let mut markers: HashMap<String, JsonPath> = HashMap::new();
    for (i, (path, _)) in assets::assets_with_prompt(content, assets::IMAGE_PROMPT_KEYS).into_iter().enumerate() {
        let marker = format!("https://kinora.invalid/image-slot/{nonce}/{i}");
        if let Some(Value::Object(a)) = at_path_mut(&mut tagged, &path) {
            a.insert("image_url".into(), json!(marker));
            for k in ["data", "url"] {
                if a.contains_key(k) {
                    a.insert(k.into(), json!(marker));
                }
            }
        }
        markers.insert(marker, path);
    }
    let mut hydrated = layout.clone();
    if template_content::apply_content_to_ui(&mut hydrated, &tagged, Ctx { theme: None, app_data }).is_err() {
        return HashMap::new();
    }
    let mut sizes = HashMap::new();
    visit(&hydrated, &markers, &mut sizes);
    sizes
}

fn not_found(key: &str, index: i64) -> Value {
    json!({key: false, "message": format!("No slide found at index {}.", index.max(0))})
}

fn no_ui(key: &str) -> Value {
    json!({key: false, "message": "This slide has no editable ui layout; use saveSlide instead."})
}

fn component_position(components: &[Value], id: &str) -> Option<usize> {
    components.iter().position(|c| c.is_object() && c.get("id").and_then(Value::as_str) == Some(id))
}

impl ChatMemory {
    fn app_data(&self) -> &std::path::Path {
        &self.state.config.app_data_dir
    }

    async fn current_theme(&self) -> Result<Option<Value>, String> {
        Ok(self.presentation().await?.map(|p| p.theme).filter(Value::is_object))
    }

    /// `_get_presentation_icon_weight`.
    async fn icon_weight(&self, p: Option<&Presentation>) -> Result<String, String> {
        Ok(self.layout_model(p).await?.map_or_else(|| crate::generation::layout::DEFAULT_ICON_TYPE.to_owned(), |(_, w)| w))
    }

    /// `generate_image`.
    pub async fn generate_image(&self, prompt: &str) -> Result<String, String> {
        let generator = ImageGenerator::from_settings(&self.state, self.owner).await.map_err(|e| e.to_string())?;
        let image = generator
            .generate(&ImagePrompt { prompt: prompt.to_owned(), theme_prompt: None, target_width: None, target_height: None })
            .await
            .map_err(|e| image_error_text(&e))?;
        match image {
            GeneratedImage::Asset(a) => {
                crate::images::insert(&self.state.db, &a).await.map_err(|e| db_err(&e))?;
                Ok(crate::images::app_data_url(&a.path, self.app_data()))
            }
            GeneratedImage::Url(u) => Ok(ui::normalize_asset_url(&u, self.app_data())),
        }
    }

    /// `generate_icon`.
    pub async fn generate_icon(&self, query: &str) -> Result<String, String> {
        let p = self.presentation().await?;
        let weight = self.icon_weight(p.as_ref()).await?;
        let icons = self.state.icons.search(query, 1, &weight, &self.state.config.static_dir).await;
        Ok(ui::normalize_asset_url(icons.first().map_or(PLACEHOLDER_ICON, String::as_str), self.app_data()))
    }

    /// `_get_template_raw_layout_by_id`.
    async fn template_raw_layout(&self, p: &Presentation, layout_id: &str) -> Result<Option<Value>, String> {
        if !p.layout.is_object() {
            return Ok(None);
        }
        if let Some(l) = raw_layout_from_payload(&p.layout, layout_id) {
            return Ok(Some(l));
        }
        for key in ["name", "template_id"] {
            let Some(id) = extract_template_id(p.layout.get(key)) else { continue };
            let Some(t) = crate::templates::get(&self.state.db, self.owner, &id).await.map_err(|e| db_err(&e))? else { continue };
            if t.layouts.is_object()
                && let Some(l) = raw_layout_from_payload(&t.layouts, layout_id)
            {
                return Ok(Some(l));
            }
        }
        Ok(None)
    }

    /// `_build_template_slide_ui`.
    async fn build_template_slide_ui(&self, p: &Presentation, layout_id: &str, content: &Value) -> Result<Value, String> {
        let Some(mut ui) = self.template_raw_layout(p, layout_id).await? else { return Ok(Value::Null) };
        let theme = p.theme.is_object().then_some(&p.theme);
        template_content::apply_content_to_ui(&mut ui, content, Ctx { theme, app_data: self.app_data() })?;
        ui::sync_ui_text_fields(&mut ui);
        ui::normalize_chart_tree(&mut ui, theme)?;
        Ok(ui)
    }

    /// `save_slide`.
    #[allow(clippy::too_many_lines)]
    pub async fn save_slide(&self, content: Value, layout_id: &str, index: i64, replace: bool) -> ToolResult {
        let Some(p) = self.presentation().await? else {
            return Ok(json!({"saved": false, "message": "Presentation not found.", "validation_errors": []}));
        };
        let model = self.layout_model(Some(&p)).await?;
        let Some(layout) = model.as_ref().and_then(|(l, _)| l.iter().find(|l| l.id == layout_id)) else {
            return Ok(json!({
                "saved": false,
                "message": format!("Layout '{layout_id}' was not found in this presentation."),
                "validation_errors": [format!("Unknown layout_id '{layout_id}'.")],
            }));
        };
        let icon_weight = model.as_ref().map_or_else(|| crate::generation::layout::DEFAULT_ICON_TYPE.to_owned(), |(_, w)| w.clone());
        let layout_group = Self::resolve_layout_group(&p);
        let errors = jsonschema::slide_content_errors(&layout.json_schema, &strip_runtime_fields(&content));
        if !errors.is_empty() {
            return Ok(json!({"saved": false, "message": "Slide content failed schema validation.", "validation_errors": errors}));
        }
        let target = index.max(0);
        let db = &self.state.db;
        let images = ImageGenerator::from_settings(&self.state, self.owner).await.map_err(|e| e.to_string())?;
        let slides = self.slides().await?;

        if replace {
            let Some(existing) = slides.iter().find(|s| s.index == target).cloned() else {
                return Ok(json!({"saved": false, "message": format!("No existing slide found at index {target} to replace."), "validation_errors": []}));
            };
            let mut updated = content.clone();
            let old_layout = self.template_raw_layout(&p, &existing.layout).await?;
            let new_layout = self.template_raw_layout(&p, layout_id).await?.unwrap_or(Value::Null);
            let template = crate::chat::memory::is_template_layout_payload(&p.layout)
                || existing.ui.is_object()
                || existing.layout_group.starts_with(crate::chat::memory::CUSTOM_TEMPLATE_PREFIX);
            let old_ref = old_layout.unwrap_or_else(|| existing.ui.clone());
            let old_content = if existing.content.is_null() { json!({}) } else { existing.content.clone() };
            let old_sizes = image_target_sizes(&old_ref, &old_content, self.app_data());
            let new_sizes = image_target_sizes(&new_layout, &updated, self.app_data());
            let fetched = assets::fetch_changed_assets(&self.state, &images, &old_content, &mut updated, &icon_weight, template, &old_sizes, &new_sizes).await;
            for w in &fetched.warnings {
                tracing::warn!("Chat slide replacement image generation warning: slide_index={target} detail={}", w.get("detail").map(py_str).unwrap_or_default());
            }
            let new_ui = self.build_template_slide_ui(&p, layout_id, &updated).await?;
            let replaced = async {
                let mut change = Change::begin(db).await?;
                let slide = change
                    .slide(existing.id, |s| {
                        s.id = uuid::Uuid::new_v4();
                        layout_id.clone_into(&mut s.layout);
                        s.layout_group = layout_group;
                        s.ui = new_ui;
                        s.speaker_note = Some(speaker_note(&updated));
                        s.content = updated.clone();
                    })
                    .await?;
                change.pictures(&fetched.assets).await?;
                change.commit().await?;
                Ok(slide)
            };
            let existing = replaced.await.map_err(|e| db_err(&e))?;
            mem0::presentation_store_slide_edit(self.presentation_id, target, &format!("[chat_tool_save_slide_replace] layout_id={layout_id}"), &updated).await;
            return Ok(json!({
                "saved": true,
                "action": "replaced",
                "message": format!("Slide at index {target} was replaced successfully."),
                "slide_id": existing.id.hyphenated().to_string(),
                "index": target,
            }));
        }

        if slides.len() >= MAX_NUMBER_OF_SLIDES {
            return Ok(json!({
                "saved": false,
                "message": format!("Slide limit reached. You can have at most {MAX_NUMBER_OF_SLIDES} slides."),
                "validation_errors": [],
                "slide_count": slides.len(),
                "max_slide_count": MAX_NUMBER_OF_SLIDES,
            }));
        }
        let insert_index = slides.iter().map(|s| s.index).max().map_or(0, |m| target.min(m + 1));
        let mut new_content = content.clone();
        let source_layout = self.template_raw_layout(&p, layout_id).await?.unwrap_or(Value::Null);
        let sizes = image_target_sizes(&source_layout, &new_content, self.app_data());
        let fetched = assets::fetch_slide_assets(&self.state, &images, &mut new_content, &Value::Null, &[], &icon_weight, &sizes)
            .await
            .map_err(|e| image_error_text(&e))?;
        for w in &fetched.warnings {
            tracing::warn!("Chat slide image generation warning: detail={}", w.get("detail").map(py_str).unwrap_or_default());
        }
        let ui_value = self.build_template_slide_ui(&p, layout_id, &new_content).await?;
        let mut slide = Slide {
            id: uuid::Uuid::new_v4(),
            owner_id: self.owner.0,
            presentation: self.presentation_id,
            layout_group,
            layout: layout_id.to_owned(),
            index: insert_index,
            speaker_note: Some(speaker_note(&new_content)),
            content: new_content.clone(),
            html_content: None,
            properties: Value::Null,
            ui: ui_value,
        };
        let shifted = self.insert_slide(&mut slide, false, &fetched.assets).await.map_err(|e| db_err(&e))?;
        let insert_index = slide.index;
        mem0::presentation_store_slide_edit(self.presentation_id, insert_index, &format!("[chat_tool_save_slide_new] layout_id={layout_id}"), &new_content).await;
        Ok(json!({
            "saved": true,
            "action": "created",
            "message": format!("New slide saved at index {insert_index}."),
            "slide_id": slide.id.hyphenated().to_string(),
            "index": insert_index,
            "shifted_slide_count": shifted,
        }))
    }

    /// `save_html_slide`.
    pub async fn save_html_slide(&self, html: &str, index: i64, replace: bool, speaker: Option<&str>) -> ToolResult {
        let Some(p) = self.presentation().await? else {
            return Ok(json!({"saved": false, "message": "Presentation not found.", "validation_errors": []}));
        };
        if p.generation_mode != "smart" {
            return Ok(json!({"saved": false, "message": "Only Smart presentations can save HTML slides.", "validation_errors": []}));
        }
        let normalized = match crate::generation::smart::normalize_slide_html(html) {
            Ok(h) => h,
            Err(crate::generation::GenError::Http(crate::error::ApiError::Http { detail, .. })) => {
                return Ok(json!({
                    "saved": false,
                    "message": "Smart slide HTML failed validation.",
                    "validation_errors": [py_str(&detail)],
                }));
            }
            Err(e) => return Err(crate::error::ApiError::from(e).to_string()),
        };
        let target = index.max(0);
        let title = crate::chat::memory::smart_slide_title(&normalized, target);
        let slides = self.slides().await?;
        if replace {
            let Some(slide) = slides.into_iter().find(|s| s.index == target) else {
                return Ok(json!({"saved": false, "message": format!("No Smart slide found at index {target}."), "validation_errors": []}));
            };
            let slide = presentations::change_slide(&self.state.db, slide.id, |s| {
                "smart-html".clone_into(&mut s.layout_group);
                "smart-html".clone_into(&mut s.layout);
                s.content = json!({"title": title});
                s.html_content = Some(normalized);
                s.ui = Value::Null;
                if let Some(n) = speaker {
                    s.speaker_note = Some(n.to_owned());
                }
            })
            .await
            .map_err(|e| db_err(&e))?;
            return Ok(json!({
                "saved": true,
                "action": "replaced",
                "message": format!("Smart slide at index {target} was replaced."),
                "slide_id": slide.id.hyphenated().to_string(),
                "index": target,
                "slide_number": target + 1,
            }));
        }
        if slides.len() >= MAX_NUMBER_OF_SLIDES {
            return Ok(json!({
                "saved": false,
                "message": format!("Slide limit reached. You can have at most {MAX_NUMBER_OF_SLIDES} slides."),
                "validation_errors": [],
            }));
        }
        let n = i64::try_from(slides.len()).unwrap_or(0);
        let at = target.min(n);
        let mut slide = Slide {
            id: uuid::Uuid::new_v4(),
            owner_id: self.owner.0,
            presentation: self.presentation_id,
            layout_group: "smart-html".into(),
            layout: "smart-html".into(),
            index: at,
            content: json!({"title": title}),
            html_content: Some(normalized),
            speaker_note: Some(speaker.unwrap_or_default().to_owned()),
            properties: Value::Null,
            ui: Value::Null,
        };
        self.insert_slide(&mut slide, true, &[]).await.map_err(|e| db_err(&e))?;
        let at = slide.index;
        Ok(json!({
            "saved": true,
            "action": "created",
            "message": format!("Smart slide added at index {at}."),
            "slide_id": slide.id.hyphenated().to_string(),
            "index": at,
            "slide_number": at + 1,
        }))
    }

    /// The slide at `max(0, index)` and a copy of its UI layout.
    async fn editable(&self, index: i64, key: &str) -> Result<Result<(Slide, Value), Value>, String> {
        let Some(slide) = self.slide_at(index.max(0)).await? else { return Ok(Err(not_found(key, index))) };
        if !slide.ui.get("components").is_some_and(Value::is_array) {
            return Ok(Err(no_ui(key)));
        }
        let ui = slide.ui.clone();
        Ok(Ok((slide, ui)))
    }

    /// `_save_slide_ui`.
    async fn save_slide_ui(&self, slide: &mut Slide, mut ui: Value) -> Result<(), String> {
        if let Some(Value::Array(components)) = ui.get_mut("components") {
            for c in components.iter_mut().filter_map(Value::as_object_mut) {
                c.shift_remove("size");
            }
        }
        *slide = presentations::change_slide(&self.state.db, slide.id, |s| s.ui = ui).await.map_err(|e| db_err(&e))?;
        Ok(())
    }

    /// `update_slide_ui_element`.
    #[allow(clippy::too_many_lines, clippy::similar_names)]
    pub async fn update_slide_ui_element(
        &self,
        index: i64,
        element_path: &str,
        update: &ContentUpdate<'_>,
        element_patch: Option<&Obj>,
        position: Option<&Obj>,
        size: Option<&Obj>,
    ) -> ToolResult {
        let (mut slide, mut layout) = match self.editable(index, "updated").await? {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        let theme = self.current_theme().await?;
        let theme = theme.as_ref();
        let app_data = self.app_data().to_path_buf();
        // The picture made for this element.
        let mut made: Option<String> = None;
        loop {
            let element = ui::resolve_element_path_mut(&mut layout, element_path)?;
            let mut element_type = element.get("type").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
            let mut element_updated = false;
            if let Some(patch) = element_patch {
                if patch.contains_key("type") && !patch.get("type").is_some_and(Value::is_string) {
                    return Err("element.type must be a string when provided.".into());
                }
                ui::merge_ui_patch(element, patch);
                let mut wrapped = Value::Object(std::mem::take(element));
                ui::sync_ui_text_fields(&mut wrapped);
                if let Value::Object(m) = wrapped {
                    *element = m;
                }
                ui::apply_element_style_patch(element, patch);
                let t = element.get("type").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
                if !t.is_empty() {
                    element_type = t;
                }
                if element_type == "chart" {
                    ui::normalize_chart_element(element, theme)?;
                }
                element_updated = true;
            }
            let requested = ui::content_update_requested(&element_type, update);
            if requested {
                match element_type.as_str() {
                    "text" => ui::update_text_element(element, update.text.ok_or("text is required for text elements.")?)?,
                    "math" => {
                        let text = update.text.ok_or("text is required for math elements.")?;
                        let mut n = py_strip(text).to_owned();
                        let len = py_len(&n);
                        if (n.starts_with("$$") && n.ends_with("$$") || n.starts_with("\\[") && n.ends_with("\\]")) && len > 4 {
                            py_strip(&py::slice(&n, 2, len - 2)).clone_into(&mut n);
                        }
                        if n.is_empty() {
                            return Err("Math expressions cannot be empty.".into());
                        }
                        element.insert("latex".into(), json!(py_prefix(&n, 4000)));
                    }
                    "text-list" => {
                        let items = update.items.ok_or("items is required for text-list elements.")?;
                        let items: Vec<String> = items.iter().map(|v| v.as_str().unwrap_or_default().to_owned()).collect();
                        ui::update_text_list_element(element, &items)?;
                    }
                    "table" => {
                        if let Some(t) = update.table {
                            ui::update_table_element(element, t)?;
                        } else if let Some(c) = update.table_cell {
                            ui::update_table_cell(element, c)?;
                        } else {
                            return Err("table or tableCell is required for table elements.".into());
                        }
                    }
                    "chart" => ui::update_chart_element(element, update.chart.ok_or("chart is required for chart elements.")?, theme)?,
                    "vector" => ui::update_vector_element(element, update.vector.ok_or("vector is required for vector content updates.")?)?,
                    "infographic" => {
                        ui::update_infographic_element(element, update.infographic.ok_or("infographic is required for infographic content updates.")?)?;
                    }
                    "image" => {
                        let Some(payload) = ui::resolve_image_update_payload(update.text, update.items) else {
                            return Err("Image/icon updates require `text` with a URL returned by generateAssets, generateImage, or generateIcon.".into());
                        };
                        match &payload {
                            Value::String(s) if !ui::looks_like_asset_reference(s) => {
                                let is_icon = element.get("is_icon") == Some(&json!(true));
                                let Some(url) = made.take() else {
                                    made = Some(if is_icon { self.generate_icon(s).await? } else { self.generate_image(s).await? });
                                    // That takes long: do it all to the slide as it is now.
                                    let before = slide.id;
                                    (slide, layout) = match self.editable(index, "updated").await? {
                                        Ok(v) => v,
                                        Err(r) => return Ok(r),
                                    };
                                    if slide.id != before {
                                        return Err("The slide was replaced in the meantime. Read it again.".into());
                                    }
                                    continue;
                                };
                                element.insert("data".into(), json!(url));
                                element.insert("prompt".into(), json!(py_strip(s)));
                            }
                            _ => ui::apply_image_element_value(element, &payload, &app_data)?,
                        }
                    }
                    other => return Err(format!("Element type '{other}' is not content-editable.")),
                }
            }
            let geometry = ui::update_ui_element_box(element, position, size)?;
            if !requested && !geometry && !element_updated {
                return Err("No element content or geometry update was provided.".into());
            }
            ui::validate_current_element_model(element)?;
            let position_v = element.get("position").cloned().unwrap_or(Value::Null);
            let size_v = element.get("size").cloned().unwrap_or(Value::Null);
            self.save_slide_ui(&mut slide, layout).await?;
            let component_id = ui::component_id_for_path(&slide.ui, element_path);
            return Ok(json!({
                "updated": true,
                "index": slide.index,
                "slide_number": slide.index + 1,
                "component_id": component_id,
                "element_path": element_path,
                "element_type": element_type,
                "position": position_v,
                "size": size_v,
                "message": format!("Updated {element_type} content on slide {}.", slide.index + 1),
            }));
        }
    }

    /// `update_slide_ui_component`.
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub async fn update_slide_ui_component(
        &self,
        index: i64,
        component_id: &str,
        action: Option<&str>,
        component_ids: Option<&[String]>,
        position: Option<&Obj>,
        size: Option<&Obj>,
        replacement: Option<&Obj>,
    ) -> ToolResult {
        let (mut slide, mut layout) = match self.editable(index, "updated").await? {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        let action = match action.unwrap_or("update") {
            "bringToFront" => "bring-to-front",
            "bringForward" => "bring-forward",
            "sendBackward" => "send-backward",
            "sendToBack" => "send-to-back",
            other => other,
        };
        let n = slide.index;
        let Some(Value::Array(components)) = layout.get_mut("components") else { return Ok(json!({"updated": false, "message": "Slide has no components list."})) };
        let not_found = || json!({"updated": false, "message": format!("Component '{component_id}' was not found.")});
        match action {
            "ungroup" => {
                let Some(ci) = component_position(components, component_id) else { return Ok(not_found()) };
                let mut used: HashSet<String> = components
                    .iter()
                    .enumerate()
                    .filter(|(i, c)| *i != ci && c.is_object())
                    .map(|(_, c)| py_str(c.get("id").unwrap_or(&Value::Null)))
                    .collect();
                let source = components[ci].as_object().cloned().unwrap_or_default();
                let parts = ui::ungrouped_components(&source, ci, &mut used)?;
                if parts.is_empty() {
                    return Err("Component does not contain safely separable elements.".into());
                }
                let ids: Vec<Value> = parts.iter().map(|p| p["id"].clone()).collect();
                components.splice(ci..=ci, parts);
                self.save_slide_ui(&mut slide, layout).await?;
                return Ok(json!({
                    "updated": true,
                    "action": "ungrouped",
                    "index": n,
                    "slide_number": n + 1,
                    "component_id": component_id,
                    "created_component_ids": ids,
                    "message": format!("Ungrouped component '{component_id}' on slide {}.", n + 1),
                }));
            }
            "group" => {
                let mut requested: Vec<String> = Vec::new();
                let extra: Vec<String> = component_ids.map_or_else(|| vec![component_id.to_owned()], <[String]>::to_vec);
                for id in std::iter::once(component_id.to_owned()).chain(extra) {
                    if !id.is_empty() && !requested.contains(&id) {
                        requested.push(id);
                    }
                }
                if requested.len() < 2 {
                    return Err("Grouping requires at least two component ids.".into());
                }
                let selected: Vec<(usize, Obj)> = components
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| {
                        let m = c.as_object()?;
                        let id = m.get("id")?.as_str()?;
                        requested.iter().any(|r| r == id).then(|| (i, m.clone()))
                    })
                    .collect();
                let found: HashSet<String> = selected.iter().map(|(_, c)| py_str(c.get("id").unwrap_or(&Value::Null))).collect();
                let missing: Vec<&str> = requested.iter().filter(|r| !found.contains(*r)).map(String::as_str).collect();
                if !missing.is_empty() {
                    return Err(format!("Component(s) not found: {}", missing.join(", ")));
                }
                let boxes: Vec<Option<ui::Box4>> = selected.iter().map(|(_, c)| ui::component_box(c)).collect();
                if boxes.iter().any(Option::is_none) {
                    return Err("Cannot group components without valid derived bounds.".into());
                }
                let boxes: Vec<ui::Box4> = boxes.into_iter().flatten().collect();
                let left = boxes.iter().map(|b| b.x).fold(f64::INFINITY, f64::min);
                let top = boxes.iter().map(|b| b.y).fold(f64::INFINITY, f64::min);
                let mut grouped: Vec<Value> = Vec::new();
                for ((_, component), b) in selected.iter().zip(&boxes) {
                    let Some(Value::Array(elements)) = component.get("elements") else { continue };
                    for e in elements.iter().filter_map(Value::as_object) {
                        let mut copied = e.clone();
                        let (dx, dy) = match copied.get("position") {
                            Some(Value::Object(p)) => (
                                ui::py_float(p.get("x").filter(|v| py_truthy(v)).unwrap_or(&json!(0)))?,
                                ui::py_float(p.get("y").filter(|v| py_truthy(v)).unwrap_or(&json!(0)))?,
                            ),
                            _ => (0.0, 0.0),
                        };
                        copied.insert("position".into(), json!({"x": ui::fv(b.x + dx - left), "y": ui::fv(b.y + dy - top)}));
                        grouped.push(Value::Object(copied));
                    }
                }
                if grouped.is_empty() {
                    return Err("Cannot group components with no elements.".into());
                }
                let first = selected.iter().map(|(i, _)| *i).min().unwrap_or(0);
                let indices: HashSet<usize> = selected.iter().map(|(i, _)| *i).collect();
                let mut next: Vec<Value> = components.iter().enumerate().filter(|(i, _)| !indices.contains(i)).map(|(_, c)| c.clone()).collect();
                let base = if component_id.is_empty() { "group" } else { component_id };
                let group_id = ui::unique_ui_component_id(base, &next);
                next.insert(first.min(next.len()), json!({
                    "id": group_id,
                    "description": "Grouped component",
                    "position": {"x": ui::fv(left), "y": ui::fv(top)},
                    "elements": grouped,
                }));
                if let Value::Object(l) = &mut layout {
                    l.insert("components".into(), Value::Array(next));
                }
                self.save_slide_ui(&mut slide, layout).await?;
                return Ok(json!({
                    "updated": true,
                    "action": "grouped",
                    "index": n,
                    "slide_number": n + 1,
                    "component_id": group_id,
                    "grouped_component_ids": requested,
                    "message": format!("Grouped {} components on slide {}.", selected.len(), n + 1),
                }));
            }
            "duplicate" => {
                let Some(ci) = component_position(components, component_id) else { return Ok(not_found()) };
                let mut duplicate = components[ci].as_object().cloned().unwrap_or_default();
                let duplicate_id = ui::unique_ui_component_id(&format!("{component_id}_copy"), components);
                duplicate.insert("id".into(), json!(duplicate_id));
                if let Some(Value::Object(pos)) = duplicate.get("position") {
                    let mut moved = pos.clone();
                    let x = ui::py_float(pos.get("x").filter(|v| py_truthy(v)).unwrap_or(&json!(0)))?;
                    let y = ui::py_float(pos.get("y").filter(|v| py_truthy(v)).unwrap_or(&json!(0)))?;
                    moved.insert("x".into(), ui::fv(x + 16.0));
                    moved.insert("y".into(), ui::fv(y + 16.0));
                    duplicate.insert("position".into(), Value::Object(moved));
                }
                components.insert(ci + 1, Value::Object(duplicate));
                self.save_slide_ui(&mut slide, layout).await?;
                return Ok(json!({
                    "updated": true,
                    "action": "duplicated",
                    "index": n,
                    "slide_number": n + 1,
                    "component_id": duplicate_id,
                    "source_component_id": component_id,
                    "message": format!("Duplicated component '{component_id}' on slide {}.", n + 1),
                }));
            }
            "bring-to-front" | "bring-forward" | "send-backward" | "send-to-back" => {
                let Some(ci) = component_position(components, component_id) else { return Ok(not_found()) };
                let count = components.len();
                let target = if count <= 1 {
                    ci
                } else {
                    match action {
                        "send-to-back" => 0,
                        "send-backward" => ci.saturating_sub(1),
                        "bring-forward" => (ci + 1).min(count - 1),
                        _ => count - 1,
                    }
                };
                if target == ci {
                    return Ok(json!({
                        "updated": false,
                        "action": action,
                        "index": n,
                        "slide_number": n + 1,
                        "component_id": component_id,
                        "message": format!("Component '{component_id}' is already at that layer."),
                    }));
                }
                let moved = components.remove(ci);
                components.insert(target, moved);
                self.save_slide_ui(&mut slide, layout).await?;
                return Ok(json!({
                    "updated": true,
                    "action": action,
                    "index": n,
                    "slide_number": n + 1,
                    "component_id": component_id,
                    "component_index": target,
                    "message": format!("Reordered component '{component_id}' on slide {}.", n + 1),
                }));
            }
            _ => {}
        }
        let Some(mut ci) = component_position(components, component_id) else { return Ok(not_found()) };
        let mut updated = false;
        if let Some(rep) = replacement {
            if !rep.get("elements").is_some_and(Value::is_array) {
                return Err("replacement component must include elements.".into());
            }
            let mut replacement_v = Value::Object(rep.clone());
            ui::normalize_image_tree(&mut replacement_v, self.app_data());
            ui::validate_visual_insert_tree(&mut replacement_v, self.app_data())?;
            let Value::Object(mut r) = replacement_v else { return Err("replacement component must include elements.".into()) };
            let original = components[ci].as_object().cloned().unwrap_or_default();
            r.insert("id".into(), json!(component_id));
            r.entry("description").or_insert_with(|| original.get("description").cloned().unwrap_or(Value::Null));
            r.entry("position").or_insert_with(|| original.get("position").cloned().unwrap_or(Value::Null));
            r.shift_remove("size");
            // `components.index(component)`: the first equal entry.
            ci = components.iter().position(|c| c == &Value::Object(original.clone())).unwrap_or(ci);
            let mut wrapped = Value::Object(r);
            ui::sync_ui_text_fields(&mut wrapped);
            let Value::Object(mut r) = wrapped else { return Err("replacement component must include elements.".into()) };
            ui::normalize_added_visual_block(&mut r);
            let theme = self.current_theme().await?;
            let mut wrapped = Value::Object(r);
            ui::normalize_chart_tree(&mut wrapped, theme.as_ref())?;
            let Value::Object(mut r) = wrapped else { return Err("replacement component must include elements.".into()) };
            ui::fit_component_to_stage(&mut r);
            components[ci] = Value::Object(r);
            updated = true;
        }
        let Some(Value::Object(component)) = components.get_mut(ci) else { return Ok(not_found()) };
        if let Some(s) = size
            && ui::scale_component_contents_for_resize(component, ui::pnum(s.get("width")), ui::pnum(s.get("height")))
        {
            updated = true;
        }
        if ui::update_ui_box(component, position, None)? {
            updated = true;
        }
        if !updated {
            return Err("No component geometry update was provided.".into());
        }
        let position_v = component.get("position").cloned().unwrap_or(Value::Null);
        let box_v = ui::component_box(component).map_or(Value::Null, ui::Box4::to_value);
        self.save_slide_ui(&mut slide, layout).await?;
        Ok(json!({
            "updated": true,
            "index": n,
            "slide_number": n + 1,
            "component_id": component_id,
            "position": position_v,
            "box": box_v,
            "message": format!("Updated component '{component_id}' on slide {}.", n + 1),
        }))
    }

    /// `delete_slide_ui_component`.
    pub async fn delete_slide_ui_component(&self, index: i64, component_id: &str) -> ToolResult {
        let (mut slide, mut layout) = match self.editable(index, "deleted").await? {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        let n = slide.index;
        let Some(Value::Array(components)) = layout.get_mut("components") else { return Ok(no_ui("deleted")) };
        let before = components.len();
        components.retain(|c| !(c.is_object() && c.get("id").and_then(Value::as_str) == Some(component_id)));
        if components.len() == before {
            return Ok(json!({"deleted": false, "message": format!("Component '{component_id}' was not found on slide {}.", n + 1)}));
        }
        self.save_slide_ui(&mut slide, layout).await?;
        Ok(json!({
            "deleted": true,
            "index": n,
            "slide_number": n + 1,
            "component_id": component_id,
            "message": format!("Deleted component '{component_id}' from slide {}.", n + 1),
        }))
    }

    /// `delete_slide_ui_element`.
    pub async fn delete_slide_ui_element(&self, index: i64, element_path: &str) -> ToolResult {
        let (mut slide, mut layout) = match self.editable(index, "deleted").await? {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        if !ui::remove_element_at_path(&mut layout, element_path) {
            return Ok(json!({
                "deleted": false,
                "message": format!(
                    "Could not delete element at '{element_path}'. Only indexed elements[] / children[] entries can be removed; to remove a whole component use deleteComponent."
                ),
            }));
        }
        let component_id = ui::component_id_for_path(&layout, element_path);
        let n = slide.index;
        self.save_slide_ui(&mut slide, layout).await?;
        Ok(json!({
            "deleted": true,
            "index": n,
            "slide_number": n + 1,
            "component_id": component_id,
            "element_path": element_path,
            "message": format!("Deleted element '{element_path}' on slide {}.", n + 1),
        }))
    }

    /// `add_slide_ui_component`.
    pub async fn add_slide_ui_component(&self, index: i64, component: &Obj, insert_index: Option<i64>) -> ToolResult {
        let (mut slide, mut layout) = match self.editable(index, "added").await? {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        if component.get("elements").and_then(Value::as_array).is_none_or(Vec::is_empty) {
            return Err("component.elements must be a non-empty list.".into());
        }
        let mut new_v = Value::Object(component.clone());
        ui::normalize_image_tree(&mut new_v, self.app_data());
        ui::validate_visual_insert_tree(&mut new_v, self.app_data())?;
        let theme = self.current_theme().await?;
        let n = slide.index;
        let Some(Value::Array(components)) = layout.get_mut("components") else { return Ok(no_ui("added")) };
        let existing: HashSet<String> = components
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|c| c.get("id").filter(|v| py_truthy(v)).map(py_str))
            .collect();
        let Value::Object(mut new_component) = new_v else { return Err("component must be a JSON object.".into()) };
        let raw_id = new_component.get("id").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
        let mut new_id = py_strip(&raw_id).to_owned();
        if new_id.is_empty() || existing.contains(&new_id) {
            let base = if new_id.is_empty() { "component".to_owned() } else { new_id.clone() };
            let mut suffix = components.len() + 1;
            let mut candidate = format!("{base}_{suffix}");
            while existing.contains(&candidate) {
                suffix += 1;
                candidate = format!("{base}_{suffix}");
            }
            new_id = candidate;
        }
        new_component.insert("id".into(), json!(new_id));
        new_component.entry("description").or_insert_with(|| json!(format!("Component {new_id} added via assistant.")));
        let mut wrapped = Value::Object(new_component);
        ui::sync_ui_text_fields(&mut wrapped);
        let Value::Object(mut new_component) = wrapped else { return Err("component must be a JSON object.".into()) };
        ui::normalize_added_visual_block(&mut new_component);
        let mut wrapped = Value::Object(new_component);
        ui::normalize_chart_tree(&mut wrapped, theme.as_ref())?;
        let Value::Object(mut new_component) = wrapped else { return Err("component must be a JSON object.".into()) };
        ui::fit_component_to_stage(&mut new_component);
        let len = i64::try_from(components.len()).unwrap_or(i64::MAX);
        let at = insert_index.map_or(len, |i| i.max(0).min(len));
        components.insert(usize::try_from(at).unwrap_or(0), Value::Object(new_component));
        self.save_slide_ui(&mut slide, layout).await?;
        Ok(json!({
            "added": true,
            "index": n,
            "slide_number": n + 1,
            "component_id": new_id,
            "component_index": at,
            "message": format!("Added component '{new_id}' to slide {}.", n + 1),
        }))
    }

    /// `add_slide_ui_element`.
    #[allow(clippy::too_many_lines)]
    pub async fn add_slide_ui_element(&self, index: i64, element: &Obj, component_id: Option<&str>, insert_index: Option<i64>) -> ToolResult {
        let (mut slide, mut layout) = match self.editable(index, "added").await? {
            Ok(v) => v,
            Err(r) => return Ok(r),
        };
        let n = slide.index;
        let mut new_v = Value::Object(element.clone());
        ui::normalize_image_tree(&mut new_v, self.app_data());
        ui::validate_visual_insert_tree(&mut new_v, self.app_data())?;
        let Value::Object(mut new_element) = new_v else { return Err("'element' must be a JSON object.".into()) };
        let Some(Value::Array(components)) = layout.get_mut("components") else { return Ok(json!({"added": false, "message": "Slide has no components list."})) };
        let clamp = |i: Option<i64>, len: usize| {
            let len = i64::try_from(len).unwrap_or(i64::MAX);
            usize::try_from(i.map_or(len, |i| i.max(0).min(len))).unwrap_or(0)
        };
        let (cid, path, target): (String, String, (usize, usize));
        if let Some(wanted) = component_id.filter(|c| !c.is_empty()) {
            let Some(ci) = component_position(components, wanted) else {
                return Ok(json!({"added": false, "message": format!("Component '{wanted}' was not found.")}));
            };
            let Some(Value::Object(component)) = components.get_mut(ci) else { return Err("Target component has no elements list.".into()) };
            let elements = component.entry("elements").or_insert_with(|| json!([]));
            let Value::Array(elements) = elements else { return Err("Target component has no elements list.".into()) };
            let at = clamp(insert_index, elements.len());
            elements.insert(at, Value::Object(new_element));
            cid = wanted.to_owned();
            path = format!("components[{ci}].elements[{at}]");
            target = (ci, at);
        } else {
            let position_box = new_element.get("position").and_then(Value::as_object).cloned().unwrap_or_default();
            let size_box = new_element.get("size").and_then(Value::as_object).cloned().unwrap_or_default();
            let is_vector = new_element.get("type").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default().to_lowercase() == "vector";
            let vector_box = if is_vector { ui::vector_element_box(&new_element) } else { None };
            let cx = ui::pnum(position_box.get("x")).or(vector_box.map(|b| b.x)).unwrap_or(128.0);
            let cy = ui::pnum(position_box.get("y")).or(vector_box.map(|b| b.y)).unwrap_or(120.0);
            let id_base = ["name", "type"]
                .iter()
                .find_map(|k| new_element.get(*k).filter(|v| py_truthy(v)).map(py_str))
                .unwrap_or_else(|| "element".into());
            let type_text = new_element.get("type").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
            let new_id = ui::unique_ui_component_id(&id_base, components);
            if is_vector && vector_box.is_some() {
                let target_size = match (ui::pnum(size_box.get("width")), ui::pnum(size_box.get("height"))) {
                    (Some(w), Some(h)) => Some(Map::from_iter([("width".to_owned(), ui::fv(w)), ("height".to_owned(), ui::fv(h))])),
                    _ => None,
                };
                let origin = Map::from_iter([("x".to_owned(), ui::fv(0.0)), ("y".to_owned(), ui::fv(0.0))]);
                ui::update_ui_element_box(&mut new_element, Some(&origin), target_size.as_ref())?;
            } else {
                let w = ui::py_float(size_box.get("width").filter(|v| py_truthy(v)).unwrap_or(&json!(320)))?;
                let h = ui::py_float(size_box.get("height").filter(|v| py_truthy(v)).unwrap_or(&json!(120)))?;
                new_element.insert("position".into(), json!({"x": 0, "y": 0}));
                new_element.insert("size".into(), json!({"width": ui::fv(w), "height": ui::fv(h)}));
            }
            let mut component = Map::new();
            component.insert("id".into(), json!(new_id));
            component.insert("description".into(), json!(py_strip(&format!("Element {type_text} added via assistant."))));
            component.insert("position".into(), json!({"x": ui::fv(cx), "y": ui::fv(cy)}));
            component.insert("elements".into(), json!([new_element]));
            ui::normalize_added_visual_block(&mut component);
            ui::fit_component_to_stage(&mut component);
            let at = clamp(insert_index, components.len());
            components.insert(at, Value::Object(component));
            cid = new_id;
            path = format!("components[{at}].elements[0]");
            target = (at, 0);
        }
        // `_sync_ui_text_fields(new_element)` and chart normalization run on
        // the inserted element itself.
        let theme = self.current_theme().await?;
        let Some(Value::Object(component)) = components.get_mut(target.0) else { return Err("Target component has no elements list.".into()) };
        let Some(Value::Array(elements)) = component.get_mut("elements") else { return Err("Target component has no elements list.".into()) };
        let inserted = &mut elements[target.1];
        ui::sync_ui_text_fields(inserted);
        if let Value::Object(m) = inserted
            && m.get("type").and_then(Value::as_str) == Some("chart")
        {
            ui::normalize_chart_element(m, theme.as_ref())?;
        }
        self.save_slide_ui(&mut slide, layout).await?;
        Ok(json!({
            "added": true,
            "index": n,
            "slide_number": n + 1,
            "component_id": cid,
            "element_path": path,
            "message": format!("Added element on slide {}.", n + 1),
        }))
    }
}
