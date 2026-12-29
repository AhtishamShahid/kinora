//! Image generation and stock image search
//! (`services/image_generation_service.py`, `utils/image_provider.py`).
//!
//! Every provider is a raw HTTP call with the same request body the old
//! stack's SDKs sent. Reusable API (also for presentation generation):
//! [`ImageGenerator::from_settings`] then [`ImageGenerator::generate`]; the
//! result is a URL or an unsaved [`ImageAsset`] the caller inserts.

pub mod comfyui;
pub mod errors;

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::auth::principal::Owner;
use crate::images::ImageAsset;
use crate::outbound;
use crate::py::{py_truthy, py_type_name};
use crate::state::AppState;
pub use errors::{Failure, ImageError};

pub const DEFAULT_IMAGE_SIZE: &str = "1024x1024";
const GPT_IMAGE_SIZES: &[&str] = &[DEFAULT_IMAGE_SIZE, "1536x1024", "1024x1536"];
const GEMINI_IMAGE_RATIOS: &[&str] = &["1:1", "2:3", "3:2", "3:4", "4:3", "4:5", "5:4", "9:16", "16:9", "21:9"];
const OPEN_WEBUI_API_PREFIX: &str = "/api/v1";
pub const PLACEHOLDER_PATH: &str = "/static/images/placeholder.jpg";
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const OPENAI_MAX_RETRIES: u32 = 2;

/// `enums/image_provider.py`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Pexels,
    Pixabay,
    GeminiFlash,
    NanobananaPro,
    GptImage2,
    GptImage25Flare,
    GptImage25Sunburst,
    ComfyUi,
    OpenWebUi,
    OpenAiCompatible,
}

pub const PROVIDER_VALUES: &[&str] = &[
    "pexels",
    "pixabay",
    "gemini_flash",
    "nanobanana_pro",
    "gpt-image-2",
    "gpt-image-2.5-flare",
    "gpt-image-2.5-sunburst",
    "comfyui",
    "open_webui",
    "openai_compatible",
];

impl Provider {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pexels" => Self::Pexels,
            "pixabay" => Self::Pixabay,
            "gemini_flash" => Self::GeminiFlash,
            "nanobanana_pro" => Self::NanobananaPro,
            "gpt-image-2" => Self::GptImage2,
            "gpt-image-2.5-flare" => Self::GptImage25Flare,
            "gpt-image-2.5-sunburst" => Self::GptImage25Sunburst,
            "comfyui" => Self::ComfyUi,
            "open_webui" => Self::OpenWebUi,
            "openai_compatible" => Self::OpenAiCompatible,
            _ => return None,
        })
    }

    /// `get_selected_image_provider` on a raw setting (legacy names mapped).
    pub fn selected(value: &str) -> Result<Option<Self>, String> {
        match value {
            "" => Ok(None),
            "dall-e-3" => Ok(Some(Self::GptImage2)),
            "gpt-image-1.5" | "gpt-image-1.5-2025-12-16" => Ok(Some(Self::GptImage25Flare)),
            other => Self::parse(other).map(Some).ok_or_else(|| format!("'{other}' is not a valid ImageProvider")),
        }
    }

    #[must_use]
    pub fn is_stock(self) -> bool {
        matches!(self, Self::Pexels | Self::Pixabay)
    }
}

/// `models/image_prompt.py::ImagePrompt`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImagePrompt {
    pub prompt: String,
    pub theme_prompt: Option<String>,
    pub target_width: Option<f64>,
    pub target_height: Option<f64>,
}

impl ImagePrompt {
    #[must_use]
    pub fn target_size(&self) -> Option<(f64, f64)> {
        Some((self.target_width?, self.target_height?))
    }

    /// `get_image_prompt`: with the theme, Python formats a missing one as `None`.
    #[must_use]
    pub fn text(&self, with_theme: bool) -> String {
        if with_theme { format!("{}, {}", self.prompt, self.theme_prompt.as_deref().unwrap_or("None")) } else { self.prompt.clone() }
    }

    fn extras(&self) -> Value {
        json!({
            "prompt": self.prompt,
            "theme_prompt": self.theme_prompt,
            "target_width": self.target_width,
            "target_height": self.target_height,
        })
    }
}

/// What [`ImageGenerator::generate`] produced.
#[derive(Debug, Clone)]
pub enum GeneratedImage {
    /// A remote (stock) URL, or a `/static`/`/app_data` asset URL such as
    /// the placeholder.
    Url(String),
    /// A file written to the output directory, not yet in the database.
    Asset(ImageAsset),
}

/// Settings lookup: explicit (provider test form) or saved settings with
/// the environment as fallback.
#[derive(Debug, Clone)]
pub struct ImageSettings {
    values: Map<String, Value>,
    explicit: bool,
}

/// Python `str(value)` for scalar settings.
fn setting_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

impl ImageSettings {
    /// The provider test form: values exactly as given (empty stays empty).
    #[must_use]
    pub fn explicit(values: Map<String, Value>) -> Self {
        Self { values: crate::provider_settings::migrate_legacy_image_config(values), explicit: true }
    }

    /// Saved provider settings; an unset value falls back to the process
    /// environment (`update_env_with_user_config` + `get_env`).
    #[must_use]
    pub fn saved(values: Map<String, Value>) -> Self {
        Self { values, explicit: false }
    }

    /// A string setting (`None` when unset).
    #[must_use]
    pub fn get(&self, key: &str) -> Option<String> {
        match self.values.get(key) {
            Some(v) if self.explicit => Some(setting_text(v)),
            Some(v) if py_truthy(v) => Some(setting_text(v)),
            _ if self.explicit => None,
            _ => std::env::var(key).ok(),
        }
    }

    fn non_empty(&self, key: &str) -> Option<String> {
        self.get(key).filter(|s| !s.is_empty())
    }

    /// `is_image_generation_disabled` (never in explicit mode).
    #[must_use]
    pub fn disabled(&self) -> bool {
        if self.explicit {
            return false;
        }
        let raw = match self.values.get("DISABLE_IMAGE_GENERATION") {
            Some(v) if !v.is_null() => Some(setting_text(v)),
            _ => std::env::var("DISABLE_IMAGE_GENERATION").ok(),
        };
        raw.is_some_and(|s| s.to_lowercase() == "true")
    }

    /// The selected provider.
    pub fn provider(&self) -> Result<Option<Provider>, String> {
        if self.explicit {
            return Ok(self.values.get("IMAGE_PROVIDER").and_then(Value::as_str).and_then(Provider::parse));
        }
        Provider::selected(&self.non_empty("IMAGE_PROVIDER").unwrap_or_default())
    }
}

fn target_pixels(size: Option<(f64, f64)>) -> Option<(i64, i64)> {
    #[allow(clippy::cast_possible_truncation)]
    let r = |v: f64| (v.round_ties_even() as i64).max(1);
    size.map(|(w, h)| (r(w), r(h)))
}

fn desired_size(size: Option<(f64, f64)>) -> String {
    target_pixels(size).map_or_else(|| "unspecified".into(), |(w, h)| format!("{w}x{h}"))
}

/// `_closest_ratio_option`: the option whose ratio is closest in log space.
#[must_use]
pub fn closest_ratio(size: Option<(f64, f64)>, options: &[&'static str], sep: char) -> Option<&'static str> {
    let (w, h) = size?;
    let target = w / h;
    let ratio = |o: &str| {
        let (a, b) = o.split_once(sep).unwrap_or((o, "1"));
        a.parse::<f64>().unwrap_or(1.0) / b.parse::<f64>().unwrap_or(1.0)
    };
    let mut best: Option<(&'static str, f64)> = None;
    for o in options {
        let d = (target / ratio(o)).ln().abs();
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((o, d));
        }
    }
    best.map(|(o, _)| o)
}

/// `_openai_image_size`.
#[must_use]
pub fn openai_image_size(model: &str, size: Option<(f64, f64)>) -> &'static str {
    if ["gpt-image-2", "gpt-image-2.5-flare", "gpt-image-2.5-sunburst"].contains(&model) {
        closest_ratio(size, GPT_IMAGE_SIZES, 'x').unwrap_or(DEFAULT_IMAGE_SIZE)
    } else {
        DEFAULT_IMAGE_SIZE
    }
}

/// `_gemini_image_aspect_ratio`.
#[must_use]
pub fn gemini_aspect_ratio(size: Option<(f64, f64)>) -> Option<&'static str> {
    closest_ratio(size, GEMINI_IMAGE_RATIOS, ':')
}

/// `_configured_openai_compat_image_size`: `auto` or `WxH`, else `None`.
#[must_use]
pub fn configured_compat_size(value: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(auto|[1-9][0-9]{1,4}x[1-9][0-9]{1,4})$").expect("regex"));
    let size = value.trim().to_lowercase();
    if size.is_empty() {
        return None;
    }
    if !RE.is_match(&size) {
        tracing::warn!("Ignoring invalid OPENAI_COMPAT_IMAGE_SIZE {value:?}");
        return None;
    }
    Some(size)
}

/// `resolve_open_webui_api_base`: a bare origin gets `/api/v1`.
#[must_use]
pub fn resolve_open_webui_api_base(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    match reqwest::Url::parse(base) {
        Ok(u) if u.path() == "/" || u.path().is_empty() => format!("{base}{OPEN_WEBUI_API_PREFIX}"),
        _ => base.to_owned(),
    }
}

/// `scheme://host[:port]` of a URL.
fn origin(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => {
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{}://{}{port}", u.scheme(), u.host_str().unwrap_or(""))
        }
        Err(_) => String::new(),
    }
}

/// Whether scheme, host and port are the same.
fn same_server(a: &str, b: &str) -> bool {
    matches!((reqwest::Url::parse(a), reqwest::Url::parse(b)), (Ok(a), Ok(b)) if a.origin() == b.origin())
}

fn generic(msg: impl Into<String>) -> ImageError {
    errors::normalize(&Failure::message(msg), "image provider", "image generation")
}

fn transport(e: &reqwest::Error, provider: &str) -> ImageError {
    errors::normalize(&Failure::transport(e), provider, "image generation")
}

/// The shared lock that serializes image requests unless
/// `ENABLE_PARALLEL_IMAGE_GENERATION` is falsey.
static IMAGE_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

fn parallel_enabled() -> bool {
    std::env::var("ENABLE_PARALLEL_IMAGE_GENERATION").map_or(true, |v| crate::config::is_truthy(&v))
}

async fn write_file(path: &Path, data: &[u8]) -> Result<(), ImageError> {
    tokio::fs::write(path, data).await.map_err(|e| generic(e.to_string()))
}

fn new_file(dir: &Path, ext: &str) -> PathBuf {
    dir.join(format!("{}.{ext}", uuid::Uuid::new_v4().hyphenated()))
}

/// `ImageGenerationService`.
pub struct ImageGenerator {
    http: reqwest::Client,
    output_dir: PathBuf,
    owner: Owner,
    settings: ImageSettings,
}

impl ImageGenerator {
    #[must_use]
    pub fn new(http: reqwest::Client, output_dir: PathBuf, owner: Owner, settings: ImageSettings) -> Self {
        Self { http, output_dir, owner, settings }
    }

    /// The saved configuration, writing into the owner's images directory.
    pub async fn from_settings(state: &AppState, owner: Owner) -> anyhow::Result<Self> {
        let values = crate::provider_settings::get(&state.db, &state.user_config_path).await?;
        let dir = crate::app_data::owned_dir(&state.config.app_data_dir, "images", owner)?;
        Ok(Self::new(state.http.clone(), dir, owner, ImageSettings::saved(values)))
    }

    #[must_use]
    pub fn settings(&self) -> &ImageSettings {
        &self.settings
    }

    /// `generate_image`: a URL (stock result, placeholder) or a new asset.
    pub async fn generate(&self, prompt: &ImagePrompt) -> Result<GeneratedImage, ImageError> {
        let placeholder = || GeneratedImage::Url(crate::public_urls::asset_url(PLACEHOLDER_PATH));
        if self.settings.disabled() {
            tracing::info!("Image generation is disabled. Using placeholder image.");
            return Ok(placeholder());
        }
        let provider = self.settings.provider().map_err(|e| ImageError::http(500, e))?;
        let Some(provider) = provider else {
            tracing::info!("No image generation function found. Using placeholder image.");
            return Ok(placeholder());
        };
        let text = prompt.text(!provider.is_stock());
        tracing::info!("Request - Generating Image (desired size: {}): {text}", desired_size(prompt.target_size()));
        let result = if parallel_enabled() {
            self.call_provider(provider, &text, prompt.target_size()).await
        } else {
            let _guard = IMAGE_LOCK.lock().await;
            self.call_provider(provider, &text, prompt.target_size()).await
        };
        let path = match result {
            Ok(p) => p,
            Err(e) => {
                let code = match &e {
                    ImageError::Provider { code, .. } => code.as_str(),
                    ImageError::Http { .. } => "image_error",
                };
                tracing::warn!("Image generation failed: code={code}");
                return Err(e);
            }
        };
        let Some(path) = path.filter(|p| !p.is_empty()) else { return Err(generic("Image not found at None")) };
        if path.starts_with("http") {
            return Ok(GeneratedImage::Url(path));
        }
        if Path::new(&path).exists() {
            return Ok(GeneratedImage::Asset(ImageAsset::new(self.owner, path, false, Some(prompt.extras()))));
        }
        if path.starts_with("/app_data/") || path.starts_with("/static/") {
            return Ok(GeneratedImage::Url(crate::public_urls::asset_url(&path)));
        }
        Err(generic(format!("Image not found at {path}")))
    }

    async fn call_provider(&self, provider: Provider, prompt: &str, size: Option<(f64, f64)>) -> Result<Option<String>, ImageError> {
        let first = |v: Vec<String>| Some(v.into_iter().next().unwrap_or_default());
        match provider {
            Provider::Pexels => self.pexels(prompt, None, 1).await.map(first),
            Provider::Pixabay => self.pixabay(prompt, None, 1).await.map(first),
            Provider::GeminiFlash => self.google(prompt, "gemini-3.1-flash-image", size).await.map(Some),
            Provider::NanobananaPro => self.google(prompt, "gemini-3-pro-image", size).await.map(Some),
            Provider::GptImage2 => {
                let q = self.settings.non_empty("GPT_IMAGE_2_QUALITY").unwrap_or_else(|| "medium".into());
                self.openai(prompt, "gpt-image-2", &q, size).await.map(Some)
            }
            Provider::GptImage25Flare | Provider::GptImage25Sunburst => {
                let model = if provider == Provider::GptImage25Flare { "gpt-image-2.5-flare" } else { "gpt-image-2.5-sunburst" };
                let q = self.settings.non_empty("GPT_IMAGE_2_5_QUALITY").unwrap_or_else(|| "medium".into());
                self.openai(prompt, model, &q, size).await.map(Some)
            }
            Provider::ComfyUi => comfyui::generate(self, prompt, size).await,
            Provider::OpenWebUi => self.open_webui(prompt).await.map(Some),
            Provider::OpenAiCompatible => self.openai_compatible(prompt, size).await.map(Some),
        }
    }

    /// Pexels search: up to `limit` large-image URLs (`limit <= 1`: at most one).
    pub async fn pexels(&self, query: &str, api_key: Option<&str>, limit: i64) -> Result<Vec<String>, ImageError> {
        let per_page = limit.clamp(1, 80);
        let key = api_key.filter(|k| !k.is_empty()).map(str::to_owned).or_else(|| self.settings.get("PEXELS_API_KEY")).unwrap_or_default();
        let key = key.trim();
        let mut req = self
            .http
            .get(outbound::url("https://api.pexels.com/v1/search").as_ref())
            .query(&[("query", query), ("per_page", &per_page.to_string())])
            .timeout(Duration::from_secs(20));
        if !key.is_empty() {
            req = req.header("Authorization", key);
        }
        let resp = req.send().await.map_err(|e| transport(&e, "image provider"))?;
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(ImageError::http(401, "Invalid Pexels API key"));
        }
        let body = resp.text().await.map_err(|e| transport(&e, "image provider"))?;
        if status != 200 {
            return Err(ImageError::http(502, format!("Pexels request failed: {body}")));
        }
        let data: Value = serde_json::from_str(&body).map_err(|e| invalid_json(&e))?;
        let photos = data.get("photos").and_then(Value::as_array).cloned().unwrap_or_default();
        let urls = photos.iter().filter_map(|p| p.get("src")?.get("large")?.as_str().filter(|s| !s.is_empty()).map(str::to_owned));
        Ok(take(urls, limit))
    }

    /// Pixabay search: up to `limit` large-image URLs.
    pub async fn pixabay(&self, query: &str, api_key: Option<&str>, limit: i64) -> Result<Vec<String>, ImageError> {
        let per_page = limit.clamp(3, 200);
        let key = api_key.filter(|k| !k.is_empty()).map(str::to_owned).or_else(|| self.settings.get("PIXABAY_API_KEY")).unwrap_or_default();
        let q: String = query.chars().take(99).collect();
        let resp = self
            .http
            .get(outbound::url("https://pixabay.com/api/").as_ref())
            .query(&[("key", key.trim()), ("q", &q), ("image_type", "photo"), ("per_page", &per_page.to_string())])
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| transport(&e, "image provider"))?;
        let status = resp.status().as_u16();
        let body = resp.text().await.map_err(|e| transport(&e, "image provider"))?;
        match status {
            401 | 403 => return Err(ImageError::http(401, format!("Invalid Pixabay API key: {body}"))),
            400 if body.to_lowercase().contains("api key") => {
                return Err(ImageError::http(401, format!("Invalid Pixabay API key: {body}")));
            }
            400 => return Err(ImageError::http(400, format!("Pixabay request invalid: {body}"))),
            200 => {}
            _ => return Err(ImageError::http(502, format!("Pixabay request failed: {body}"))),
        }
        let data: Value = serde_json::from_str(&body).map_err(|e| invalid_json(&e))?;
        let hits = data.get("hits").and_then(Value::as_array).cloned().unwrap_or_default();
        let urls = hits.iter().filter_map(|h| h.get("largeImageURL")?.as_str().filter(|s| !s.is_empty()).map(str::to_owned));
        Ok(take(urls, limit))
    }

    /// OpenAI image API (gpt-image models).
    async fn openai(&self, prompt: &str, model: &str, quality: &str, size: Option<(f64, f64)>) -> Result<String, ImageError> {
        let key = self.settings.get("OPENAI_API_KEY").unwrap_or_default();
        // The SDK client reads `OPENAI_BASE_URL` from the environment either way.
        let base = std::env::var("OPENAI_BASE_URL").ok().filter(|b| !b.is_empty()).unwrap_or_else(|| OPENAI_BASE_URL.into());
        if key.is_empty() {
            return Err(generic(
                "The api_key client option must be set either by passing api_key to the client or by setting the OPENAI_API_KEY environment variable",
            ));
        }
        let selected = openai_image_size(model, size);
        tracing::info!("OpenAI image API size: {selected}");
        let body = |size: &str| json!({ "prompt": prompt, "model": model, "n": 1, "quality": quality, "size": size });
        let label = if is_openai_host(&base) { "OpenAI" } else { "image provider" };
        let data = match self.openai_request(&base, &key, &body(selected), label).await {
            Err(OpenAiError::BadRequest(text, _)) if selected != DEFAULT_IMAGE_SIZE && mentions_size(&text) => {
                tracing::info!("OpenAI image API rejected {selected}; retrying with {DEFAULT_IMAGE_SIZE}");
                self.openai_request(&base, &key, &body(DEFAULT_IMAGE_SIZE), label).await
            }
            other => other,
        }
        .map_err(|e| e.into_image_error(label))?;
        let b64 = data
            .get("data")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|i| i.get("b64_json"))
            .and_then(Value::as_str)
            .ok_or_else(|| generic("'NoneType' object is not subscriptable"))?;
        let bytes = STANDARD.decode(b64).map_err(|e| generic(e.to_string()))?;
        let path = new_file(&self.output_dir, "png");
        write_file(&path, &bytes).await?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// POST `<base>/images/generations` like the OpenAI SDK (2 retries on
    /// connection errors, 408/409/429/5xx).
    async fn openai_request(&self, base: &str, key: &str, body: &Value, label: &str) -> Result<Value, OpenAiError> {
        let url = format!("{}/images/generations", base.trim_end_matches('/'));
        let mut attempt = 0;
        loop {
            let sent = self
                .http
                .post(outbound::url(&url).as_ref())
                .bearer_auth(key)
                .json(body)
                .timeout(Duration::from_mins(10))
                .send()
                .await;
            let retry_delay = Duration::from_millis(500 * 2u64.pow(attempt)).min(Duration::from_secs(8));
            match sent {
                Err(e) => {
                    if attempt < OPENAI_MAX_RETRIES {
                        attempt += 1;
                        tokio::time::sleep(retry_delay).await;
                        continue;
                    }
                    return Err(OpenAiError::Transport(Failure::transport(&e)));
                }
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let should_retry = matches!(status, 408 | 409 | 429) || status >= 500;
                    if should_retry && attempt < OPENAI_MAX_RETRIES {
                        attempt += 1;
                        tokio::time::sleep(retry_delay).await;
                        continue;
                    }
                    let text = resp.text().await.map_err(|e| OpenAiError::Transport(Failure::transport(&e)))?;
                    if (200..300).contains(&status) {
                        return serde_json::from_str(&text).map_err(|e| OpenAiError::Other(e.to_string()));
                    }
                    let parsed: Option<Value> = serde_json::from_str(&text).ok();
                    let code = parsed.as_ref().and_then(|p| {
                        let err = p.get("error").filter(|e| e.is_object()).unwrap_or(p);
                        err.get("code").filter(|c| py_truthy(c)).map(setting_text)
                    });
                    let message = format!("Error code: {status} - {}", parsed.map_or(text, |p| p.to_string()));
                    tracing::debug!("{label} image API returned {status}");
                    if status == 400 {
                        return Err(OpenAiError::BadRequest(message, code));
                    }
                    return Err(OpenAiError::Status(Failure { status: Some(status), text: message, transport: errors::Transport::None, provider_code: code }));
                }
            }
        }
    }

    /// OpenAI-compatible image endpoint (`OPENAI_COMPAT_IMAGE_*`).
    async fn openai_compatible(&self, prompt: &str, size: Option<(f64, f64)>) -> Result<String, ImageError> {
        let base = self.settings.get("OPENAI_COMPAT_IMAGE_BASE_URL").unwrap_or_default();
        let key = self.settings.get("OPENAI_COMPAT_IMAGE_API_KEY").unwrap_or_default();
        let model = self.settings.get("OPENAI_COMPAT_IMAGE_MODEL").unwrap_or_default();
        if base.is_empty() || key.is_empty() || model.is_empty() {
            return Err(generic(
                "OPENAI_COMPAT_IMAGE_BASE_URL, OPENAI_COMPAT_IMAGE_API_KEY and OPENAI_COMPAT_IMAGE_MODEL must be set.",
            ));
        }
        let origin = origin(&base);
        let selected = configured_compat_size(&self.settings.get("OPENAI_COMPAT_IMAGE_SIZE").unwrap_or_default())
            .unwrap_or_else(|| openai_image_size(&model, size).to_owned());
        tracing::info!("OpenAI-compatible image API size: {selected}");
        let body = |size: &str| json!({ "prompt": prompt, "model": model, "n": 1, "size": size });
        let label = if is_openai_host(&base) { "OpenAI" } else { "image provider" };
        let data = match self.openai_request(&base, &key, &body(&selected), label).await {
            Err(OpenAiError::BadRequest(text, _)) if selected != DEFAULT_IMAGE_SIZE && mentions_size(&text) => {
                tracing::info!("OpenAI-compatible image API rejected {selected}; retrying with {DEFAULT_IMAGE_SIZE}");
                self.openai_request(&base, &key, &body(DEFAULT_IMAGE_SIZE), label).await
            }
            other => other,
        }
        .map_err(|e| e.into_image_error(label))?;
        let item = data
            .get("data")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .cloned()
            .ok_or_else(|| generic("'NoneType' object is not subscriptable"))?;
        let path = new_file(&self.output_dir, "png");
        if let Some(b64) = item.get("b64_json").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let bytes = STANDARD.decode(b64).map_err(|e| generic(e.to_string()))?;
            write_file(&path, &bytes).await?;
        } else if let Some(url) = item.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let relative = url.starts_with('/');
            let url = if relative { format!("{origin}{url}") } else { url.to_owned() };
            let same_origin = relative || self::origin(&url) == origin;
            let mut req = self.http.get(outbound::url(&url).as_ref()).timeout(Duration::from_mins(2));
            if same_origin {
                req = req.bearer_auth(&key);
            }
            let resp = req.send().await.map_err(|e| transport(&e, "image provider"))?;
            let status = resp.status().as_u16();
            if status != 200 {
                return Err(generic(format!("Failed to download image from OpenAI-compatible provider: {status}")));
            }
            let bytes = resp.bytes().await.map_err(|e| transport(&e, "image provider"))?;
            write_file(&path, &bytes).await?;
        } else {
            return Err(generic("OpenAI-compatible provider returned no image data"));
        }
        Ok(path.to_string_lossy().into_owned())
    }

    /// Gemini image models (`generateContent` with `responseModalities: IMAGE`).
    async fn google(&self, prompt: &str, model: &str, size: Option<(f64, f64)>) -> Result<String, ImageError> {
        let key = self.settings.get("GOOGLE_API_KEY").filter(|k| !k.is_empty()).or_else(|| {
            if self.settings.explicit { None } else { std::env::var("GEMINI_API_KEY").ok() }
        });
        let Some(key) = key.filter(|k| !k.is_empty()) else {
            return Err(generic("Missing key inputs argument! To use the Google AI API, provide (`api_key`) arguments."));
        };
        let ratio = gemini_aspect_ratio(size);
        tracing::info!("Gemini image API aspect ratio: {}", ratio.unwrap_or("auto"));
        let mut generation = Map::new();
        generation.insert("responseModalities".into(), json!(["IMAGE"]));
        if let Some(r) = ratio {
            generation.insert("imageConfig".into(), json!({ "aspectRatio": r }));
        }
        let body = json!({ "contents": [{ "parts": [{ "text": prompt }], "role": "user" }], "generationConfig": generation });
        let url = format!("{GEMINI_BASE_URL}/models/{model}:generateContent");
        let resp = self
            .http
            .post(outbound::url(&url).as_ref())
            .header("x-goog-api-key", key)
            .json(&body)
            .timeout(Duration::from_mins(10))
            .send()
            .await
            .map_err(|e| transport(&e, "image provider"))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| transport(&e, "image provider"))?;
        if !(200..300).contains(&status) {
            let failure = Failure { status: Some(status), text: format!("{status} {text}"), transport: errors::Transport::None, provider_code: None };
            return Err(errors::normalize(&failure, "image provider", "image generation"));
        }
        let data: Value = serde_json::from_str(&text).map_err(|e| invalid_json(&e))?;
        let parts = data
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut image_path = None;
        for part in &parts {
            let Some(inline) = part.get("inlineData").filter(|v| v.is_object()) else { continue };
            let mime = inline.get("mimeType").and_then(Value::as_str).unwrap_or("");
            let Some(b64) = inline.get("data").and_then(Value::as_str).filter(|d| !d.is_empty()) else {
                return Err(generic("'NoneType' object has no attribute 'save'"));
            };
            let ext = if mime.starts_with("image/") { mime.rsplit('/').next().unwrap_or("png") } else { "png" };
            let path = new_file(&self.output_dir, ext);
            let bytes = STANDARD.decode(b64).map_err(|e| generic(e.to_string()))?;
            write_file(&path, &bytes).await?;
            image_path = Some(path);
        }
        image_path.map(|p| p.to_string_lossy().into_owned()).ok_or_else(|| ImageError::http(500, format!("No image generated by google {model}")))
    }

    /// Open WebUI's `/images/generations`.
    async fn open_webui(&self, prompt: &str) -> Result<String, ImageError> {
        let Some(base) = self.settings.get("OPEN_WEBUI_IMAGE_URL").filter(|b| !b.is_empty()) else {
            return Err(generic("OPEN_WEBUI_IMAGE_URL environment variable is not set"));
        };
        let base = resolve_open_webui_api_base(&base);
        let key = self.settings.get("OPEN_WEBUI_IMAGE_API_KEY").unwrap_or_default();
        let origin = origin(&base);
        tracing::info!("Open WebUI image API size: {DEFAULT_IMAGE_SIZE}");
        let payload = json!({ "prompt": prompt, "n": 1, "size": DEFAULT_IMAGE_SIZE });
        let mut req = self.http.post(outbound::url(&format!("{base}/images/generations")).as_ref()).json(&payload).timeout(Duration::from_mins(5));
        if !key.is_empty() {
            req = req.bearer_auth(&key);
        }
        let resp = req.send().await.map_err(|e| transport(&e, "image provider"))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| transport(&e, "image provider"))?;
        if status != 200 {
            if status == 404 || status == 405 {
                return Err(errors::provider_exception(
                    status,
                    "Open WebUI could not find the image API endpoint. Set OPEN_WEBUI_IMAGE_URL to the API root ending in /api/v1.",
                    "provider_endpoint_not_found",
                    false,
                ));
            }
            return Err(errors::normalize(&Failure::response(status, &text), "Open WebUI", "image generation"));
        }
        let body: Value = serde_json::from_str(&text).map_err(|e| invalid_json(&e))?;
        let items = match &body {
            Value::Array(a) => a.clone(),
            Value::Object(o) if o.contains_key("data") => o["data"].as_array().cloned().unwrap_or_default(),
            other => return Err(generic(format!("Unexpected response format: <class '{}'>", py_type_name(other)))),
        };
        let Some(item) = items.first() else { return Err(generic("Open WebUI returned empty results")) };
        let path = new_file(&self.output_dir, "png");
        if let Some(b64) = item.get("b64_json").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let bytes = STANDARD.decode(b64).map_err(|e| generic(e.to_string()))?;
            write_file(&path, &bytes).await?;
        } else if let Some(url) = item.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let url = if url.starts_with('/') { format!("{origin}{url}") } else { url.to_owned() };
            let mut req = self.http.get(outbound::url(&url).as_ref()).timeout(Duration::from_mins(2));
            // The key is for this server only, not for another one that its answer names.
            if !key.is_empty() && same_server(&url, &base) {
                req = req.bearer_auth(&key);
            }
            let resp = req.send().await.map_err(|e| transport(&e, "image provider"))?;
            let status = resp.status().as_u16();
            if status != 200 {
                return Err(generic(format!("Failed to download image: {status}")));
            }
            let bytes = resp.bytes().await.map_err(|e| transport(&e, "image provider"))?;
            write_file(&path, &bytes).await?;
        } else {
            return Err(generic("Open WebUI returned no image data"));
        }
        Ok(path.to_string_lossy().into_owned())
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn output_dir(&self) -> &Path {
        &self.output_dir
    }
}

fn invalid_json(e: &serde_json::Error) -> ImageError {
    let f = Failure { transport: errors::Transport::Decode, ..Failure::message(e.to_string()) };
    errors::normalize(&f, "image provider", "image generation")
}

fn take(urls: impl Iterator<Item = String>, limit: i64) -> Vec<String> {
    let n = usize::try_from(limit.max(1)).unwrap_or(1);
    urls.take(n).collect()
}

fn mentions_size(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("size") || t.contains("dimension")
}

fn is_openai_host(url: &str) -> bool {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).is_none_or(|h| h == "openai.com" || h.ends_with(".openai.com"))
}

enum OpenAiError {
    BadRequest(String, Option<String>),
    Status(Failure),
    Transport(Failure),
    Other(String),
}

impl OpenAiError {
    fn into_image_error(self, label: &str) -> ImageError {
        match self {
            Self::BadRequest(text, code) => errors::normalize(
                &Failure { status: Some(400), text, transport: errors::Transport::None, provider_code: code },
                label,
                "image generation",
            ),
            Self::Status(f) => errors::normalize(&f, label, "image generation"),
            Self::Transport(f) => errors::normalize(&f, "image provider", "image generation"),
            Self::Other(msg) => generic(msg),
        }
    }
}

/// MIME type of image bytes as Pillow names it (`Image.MIME`), when they
/// are an image.
#[must_use]
pub fn sniff_mime(data: &[u8]) -> Option<&'static str> {
    use imagesize::{Compression, ImageType};
    imagesize::blob_size(data).ok()?;
    Some(match imagesize::image_type(data).ok()? {
        ImageType::Jpeg => "image/jpeg",
        ImageType::Gif => "image/gif",
        ImageType::Webp => "image/webp",
        ImageType::Bmp => "image/bmp",
        ImageType::Tiff => "image/tiff",
        ImageType::Ico => "image/x-icon",
        ImageType::Heif(Compression::Av1) => "image/avif",
        ImageType::Psd => "image/vnd.adobe.photoshop",
        ImageType::Tga => "image/x-tga",
        // PNG, and formats Pillow has no MIME type for.
        _ => "image/png",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_match_python_fixture() {
        // tools/ported/make_fixtures.py: `_openai_image_size`, `_gemini_image_aspect_ratio`,
        // `_configured_openai_compat_image_size`, `resolve_open_webui_api_base`, `_desired_image_size`.
        let f: Value = serde_json::from_str(include_str!("../../tests/fixtures/image_sizes.json")).expect("fixture");
        for c in f["sizes"].as_array().expect("sizes") {
            let size = c["size"].as_array().map(|s| (s[0].as_f64().unwrap_or_default(), s[1].as_f64().unwrap_or_default()));
            let model = c["model"].as_str().unwrap_or_default();
            assert_eq!(openai_image_size(model, size), c["openai"].as_str().unwrap_or_default(), "{c}");
            assert_eq!(gemini_aspect_ratio(size), c["gemini"].as_str(), "{c}");
            assert_eq!(desired_size(size), c["desired"].as_str().unwrap_or_default(), "{c}");
        }
        for c in f["compat"].as_array().expect("compat") {
            assert_eq!(configured_compat_size(c["input"].as_str().unwrap_or_default()).as_deref(), c["expected"].as_str(), "{c}");
        }
        for c in f["open_webui"].as_array().expect("owui") {
            assert_eq!(resolve_open_webui_api_base(c["input"].as_str().unwrap_or_default()), c["expected"].as_str().unwrap_or_default());
        }
    }

    /// The key for Open `WebUI` goes to its own server, not to another one that its answer names.
    #[tokio::test]
    async fn open_webui_key_stays_with_its_server() {
        use axum::http::HeaderMap;
        type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, bool)>>>;
        async fn server(name: &'static str, picture: Option<String>, seen: Seen) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listener");
            let own = format!("http://{}", listener.local_addr().expect("address"));
            let url = picture.unwrap_or_else(|| "/picture.png".into());
            let app = axum::Router::new().fallback(move |uri: axum::http::Uri, headers: HeaderMap| {
                seen.lock().expect("lock").push((format!("{name}{}", uri.path()), headers.contains_key("authorization")));
                let url = url.clone();
                async move { axum::Json(json!([{ "url": url }])) }
            });
            tokio::spawn(async move { axum::serve(listener, app).await });
            own
        }
        let seen = Seen::default();
        let dir = tempfile::tempdir().expect("directory");
        let other = server("other", None, Seen::clone(&seen)).await;
        for picture in [None, Some(format!("{other}/picture.png"))] {
            let base = server("own", picture, Seen::clone(&seen)).await;
            let settings = json!({"OPEN_WEBUI_IMAGE_URL": base, "OPEN_WEBUI_IMAGE_API_KEY": "secret"});
            let images = ImageGenerator {
                http: reqwest::Client::new(),
                output_dir: dir.path().into(),
                owner: Owner(None),
                settings: ImageSettings::explicit(settings.as_object().cloned().unwrap_or_default()),
            };
            images.open_webui("a lake").await.expect("picture");
        }
        let post = ("own/api/v1/images/generations".to_owned(), true);
        let expected = [post.clone(), ("own/picture.png".into(), true), post, ("other/picture.png".into(), false)];
        assert_eq!(*seen.lock().expect("lock"), expected);
        assert!(same_server("https://a.example/x", "https://a.example:443/api"));
        assert!(!same_server("http://a.example/x", "https://a.example/x") && !same_server("https://a.example.evil/x", "https://a.example/x"));
    }

    #[test]
    fn prompt_and_providers() {
        let p = ImagePrompt { prompt: "A lake".into(), ..ImagePrompt::default() };
        assert_eq!(p.text(true), "A lake, None");
        assert_eq!(p.text(false), "A lake");
        assert_eq!(Provider::selected("dall-e-3"), Ok(Some(Provider::GptImage2)));
        assert_eq!(Provider::selected("gpt-image-1.5"), Ok(Some(Provider::GptImage25Flare)));
        assert!(Provider::selected("nope").is_err());
        let explicit = ImageSettings::explicit(json!({"IMAGE_PROVIDER": "pexels", "PEXELS_API_KEY": ""}).as_object().cloned().unwrap_or_default());
        assert_eq!(explicit.get("PEXELS_API_KEY").as_deref(), Some(""));
        assert_eq!(explicit.get("MISSING"), None);
        assert!(!explicit.disabled());
        let saved = ImageSettings::saved(json!({"DISABLE_IMAGE_GENERATION": true}).as_object().cloned().unwrap_or_default());
        assert!(saved.disabled());
        assert_eq!(sniff_mime(include_bytes!("../../../../parity/fixtures/memo.png")), Some("image/png"));
        assert_eq!(sniff_mime(b"not an image"), None);
    }
}
