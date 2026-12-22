//! Images and icons of generated slides: `utils/process_slides.py`.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::schema::{Guide, JsonPath, at_path, at_path_mut, paths_with_key};
use crate::image_generation::{GeneratedImage, ImageGenerator, ImagePrompt};
use crate::images::ImageAsset;
use crate::state::AppState;

pub const IMAGE_PROMPT_KEYS: &[&str] = &["__image_prompt__", "image_prompt", "prompt"];
pub const ICON_QUERY_KEYS: &[&str] = &["__icon_query__", "icon_query", "query"];
const TEMPLATE_MARKER_KEYS: &[&str] = &["image_url", "icon_url", "image_prompt", "icon_query"];
const PLACEHOLDER_IMAGE: &str = "/static/images/placeholder.jpg";
const PLACEHOLDER_ICON: &str = "/static/icons/placeholder.svg";

/// Target box sizes of content images, keyed by their content path.
pub type ImageTargetSizes = HashMap<JsonPath, (f64, f64)>;

/// `normalize_slide_asset_url`.
#[must_use]
pub fn normalize_slide_asset_url(state: &AppState, s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    crate::images::app_data_url(s, &state.config.app_data_dir)
}

fn paths_with_any_key(content: &Value, keys: &[&str]) -> Vec<JsonPath> {
    let mut out: Vec<JsonPath> = Vec::new();
    for k in keys {
        for p in paths_with_key(content, k) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

fn prompt_value(parent: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| parent.get(*k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned))
}

/// `_asset_dicts_with_prompt`: `(path, prompt)` of every asset dict.
#[must_use]
pub fn assets_with_prompt(content: &Value, keys: &[&str]) -> Vec<(JsonPath, String)> {
    paths_with_any_key(content, keys)
        .into_iter()
        .filter_map(|p| {
            let prompt = prompt_value(at_path(content, &p)?, keys)?;
            Some((p, prompt))
        })
        .collect()
}

/// `_uses_template_asset_fields`.
#[must_use]
pub fn uses_template_fields(ui: &Value, content: &Value) -> bool {
    if ui.is_object() {
        return true;
    }
    content.is_object() && !paths_with_any_key(content, TEMPLATE_MARKER_KEYS).is_empty()
}

fn set_url(content: &mut Value, path: &[Guide], kind: &str, url: &str, template: bool) {
    let Some(Value::Object(asset)) = at_path_mut(content, path) else { return };
    let key = match (kind, template) {
        ("image", true) => "image_url",
        ("image", false) => "__image_url__",
        (_, true) => "icon_url",
        _ => "__icon_url__",
    };
    asset.insert(key.into(), json!(url));
    if template {
        asset.remove(&format!("__{kind}_url__"));
    }
}

fn get_url(asset: &Value, kind: &str, template: bool) -> Option<String> {
    let primary = match (kind, template) {
        ("image", true) => "image_url",
        ("image", false) => "__image_url__",
        (_, true) => "icon_url",
        _ => "__icon_url__",
    };
    let legacy = format!("__{kind}_url__");
    let keys: Vec<&str> = if template { vec![primary, &legacy] } else { vec![primary] };
    keys.iter().find_map(|k| asset.get(*k).and_then(Value::as_str).map(str::to_owned))
}

fn visit(v: &Value, markers: &HashMap<String, JsonPath>, sizes: &mut ImageTargetSizes) {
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

/// `image_target_sizes_from_template`: hydrate a copy of the layout with
/// marker URLs and read back each image box's size.
#[must_use]
pub fn image_target_sizes(layout: &Value, content: &Value) -> ImageTargetSizes {
    if !layout.is_object() || !content.is_object() {
        return HashMap::new();
    }
    let mut tagged = content.clone();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let mut markers: HashMap<String, JsonPath> = HashMap::new();
    for (i, (path, _)) in assets_with_prompt(content, IMAGE_PROMPT_KEYS).into_iter().enumerate() {
        let marker = format!("https://presenton.invalid/image-slot/{nonce}/{i}");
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
    let hydrated = super::hydrate::apply_content_to_ui(layout, &tagged);
    let mut sizes = HashMap::new();
    visit(&hydrated, &markers, &mut sizes);
    sizes
}

/// What fetching a slide's assets produced.
#[derive(Debug, Default)]
pub struct FetchedAssets {
    pub assets: Vec<ImageAsset>,
    pub warnings: Vec<Value>,
}

fn prompt_for(text: String, size: Option<(f64, f64)>) -> ImagePrompt {
    ImagePrompt { prompt: text, theme_prompt: None, target_width: size.map(|s| s.0), target_height: size.map(|s| s.1) }
}

/// `process_slide_and_fetch_assets` (with `allow_image_fallback=True`).
pub async fn fetch_slide_assets(
    state: &AppState,
    images: &ImageGenerator,
    content: &mut Value,
    ui: &Value,
    outline_image_urls: &[String],
    icon_weight: &str,
    sizes: &ImageTargetSizes,
) -> Result<FetchedAssets, crate::image_generation::ImageError> {
    let template = uses_template_fields(ui, content);
    let image_assets = assets_with_prompt(content, IMAGE_PROMPT_KEYS);
    let icon_assets = assets_with_prompt(content, ICON_QUERY_KEYS);
    let mut image_jobs = Vec::new();
    for (i, (path, prompt)) in image_assets.into_iter().enumerate() {
        if let Some(url) = outline_image_urls.get(i).filter(|u| !u.is_empty()) {
            set_url(content, &path, "image", &normalize_slide_asset_url(state, url), template);
            continue;
        }
        image_jobs.push((path.clone(), prompt_for(prompt, sizes.get(&path).copied())));
    }
    let image_futs = image_jobs.iter().map(|(_, p)| images.generate(p));
    let static_dir = state.config.static_dir.clone();
    let icon_futs = icon_assets.iter().map(|(_, q)| state.icons.search(q, 1, icon_weight, &static_dir));
    let (image_results, icon_results) = futures::future::join(futures::future::join_all(image_futs), futures::future::join_all(icon_futs)).await;
    let mut out = FetchedAssets::default();
    for ((path, _), result) in image_jobs.iter().zip(image_results) {
        let url = match result {
            Err(e) => {
                out.warnings.push(e.warning());
                normalize_slide_asset_url(state, PLACEHOLDER_IMAGE)
            }
            Ok(GeneratedImage::Asset(a)) => {
                let u = crate::images::app_data_url(&a.path, &state.config.app_data_dir);
                out.assets.push(a);
                u
            }
            Ok(GeneratedImage::Url(u)) => normalize_slide_asset_url(state, &u),
        };
        set_url(content, path, "image", &url, template);
    }
    for ((path, _), urls) in icon_assets.iter().zip(icon_results) {
        let url = match urls.first() {
            Some(u) => normalize_slide_asset_url(state, u),
            None => normalize_slide_asset_url(state, PLACEHOLDER_ICON),
        };
        set_url(content, path, "icon", &url, template);
    }
    Ok(out)
}

/// Whether a slide has any image or icon to fetch (beyond outline URLs).
#[must_use]
pub fn has_fetches(content: &Value, outline_image_urls: &[String]) -> bool {
    let images = assets_with_prompt(content, IMAGE_PROMPT_KEYS);
    let from_outline = images.iter().enumerate().filter(|(i, _)| outline_image_urls.get(*i).is_some_and(|u| !u.is_empty())).count();
    images.len() > from_outline || !assets_with_prompt(content, ICON_QUERY_KEYS).is_empty()
}

/// `process_old_and_new_slides_and_fetch_assets` (image fallback on).
#[allow(clippy::too_many_arguments)]
pub async fn fetch_changed_assets(
    state: &AppState,
    images: &ImageGenerator,
    old: &Value,
    new: &mut Value,
    icon_weight: &str,
    template: bool,
    old_sizes: &ImageTargetSizes,
    new_sizes: &ImageTargetSizes,
) -> FetchedAssets {
    let size_key = |s: Option<&(f64, f64)>| s.map(|(w, h)| (w.to_bits(), h.to_bits()));
    let mut old_images = HashMap::new();
    for (p, prompt) in assets_with_prompt(old, IMAGE_PROMPT_KEYS) {
        if let Some(u) = at_path(old, &p).and_then(|a| get_url(a, "image", template)).filter(|u| !u.is_empty()) {
            old_images.insert((prompt, size_key(old_sizes.get(&p))), u);
        }
    }
    let mut old_icons = HashMap::new();
    for (p, q) in assets_with_prompt(old, ICON_QUERY_KEYS) {
        if let Some(u) = at_path(old, &p).and_then(|a| get_url(a, "icon", template)).filter(|u| !u.is_empty()) {
            old_icons.insert(q, u);
        }
    }
    let mut image_jobs = Vec::new();
    for (p, prompt) in assets_with_prompt(new, IMAGE_PROMPT_KEYS) {
        let size = new_sizes.get(&p).copied();
        if let Some(u) = old_images.get(&(prompt.clone(), size_key(size.as_ref()))) {
            set_url(new, &p, "image", u, template);
            continue;
        }
        image_jobs.push((p, prompt_for(prompt, size)));
    }
    let mut icon_jobs = Vec::new();
    for (p, q) in assets_with_prompt(new, ICON_QUERY_KEYS) {
        if let Some(u) = old_icons.get(&q) {
            set_url(new, &p, "icon", u, template);
            continue;
        }
        icon_jobs.push((p, q));
    }
    let static_dir = state.config.static_dir.clone();
    let image_results = futures::future::join_all(image_jobs.iter().map(|(_, p)| images.generate(p))).await;
    let icon_results = futures::future::join_all(icon_jobs.iter().map(|(_, q)| state.icons.search(q, 1, icon_weight, &static_dir))).await;
    let mut out = FetchedAssets::default();
    for ((p, _), r) in image_jobs.iter().zip(image_results) {
        let url = match r {
            Err(e) => {
                out.warnings.push(e.warning());
                normalize_slide_asset_url(state, PLACEHOLDER_IMAGE)
            }
            Ok(GeneratedImage::Asset(a)) => {
                let u = crate::images::app_data_url(&a.path, &state.config.app_data_dir);
                out.assets.push(a);
                u
            }
            Ok(GeneratedImage::Url(u)) => normalize_slide_asset_url(state, &u),
        };
        set_url(new, p, "image", &url, template);
    }
    for ((p, _), urls) in icon_jobs.iter().zip(icon_results) {
        let url = normalize_slide_asset_url(state, urls.first().map_or(PLACEHOLDER_ICON, String::as_str));
        set_url(new, p, "icon", &url, template);
    }
    out
}

/// `process_slide_add_placeholder_assets`.
pub fn add_placeholder_assets(state: &AppState, content: &mut Value, ui: &Value) {
    let template = uses_template_fields(ui, content);
    for p in paths_with_any_key(content, IMAGE_PROMPT_KEYS) {
        set_url(content, &p, "image", &normalize_slide_asset_url(state, PLACEHOLDER_IMAGE), template);
    }
    for p in paths_with_any_key(content, ICON_QUERY_KEYS) {
        set_url(content, &p, "icon", &normalize_slide_asset_url(state, PLACEHOLDER_ICON), template);
    }
}
