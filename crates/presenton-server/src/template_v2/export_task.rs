//! `services/export_task_service.py`: runs the Node export runtime
//! (`node <EXPORT_PACKAGE_ROOT>/runner.mjs <task.json>`) for the template
//! pipeline's JSON-to-image slide rendering. The PPTX-to-JSON conversion is
//! native (`presenton_pptx::reader`); its output handling is unchanged.
//!
//! The runtime itself (`presentation-export`, with `@presenton/export-core`
//! and a Chromium for Puppeteer) is the same external program upstream runs;
//! this module reproduces the orchestration: task file, command line, child
//! environment, response file and output-path checks.
//!
//! Environment (as upstream): `EXPORT_PACKAGE_ROOT` (else the
//! `presentation-export` directory found next to the working directory),
//! `LITEPARSE_NODE_BINARY` (default `node`), `PUPPETEER_EXECUTABLE_PATH`,
//! `PUPPETEER_TMP_DIR`, `PUPPETEER_CACHE_DIR`, `PRESENTON_ELECTRON`.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::single_match_else, clippy::unnecessary_wraps)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt as _;

use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::state::AppState;

type Res<T> = Result<T, ApiError>;

const TIMEOUT_SECONDS: u64 = 300;
const LOG_SNIPPET_LIMIT: usize = 600;
const TAIL_LIMIT: usize = 8192;

fn http(status: u16, detail: impl Into<String>) -> ApiError {
    ApiError::http(status, detail)
}

/// `_resolve_export_dir`.
#[must_use]
pub fn export_dir() -> PathBuf {
    if let Ok(root) = std::env::var("EXPORT_PACKAGE_ROOT")
        && !root.trim().is_empty()
    {
        return PathBuf::from(root.trim());
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let candidates = [cwd.join("../../presentation-export"), cwd.join("../presentation-export")];
    candidates.iter().find(|c| c.join("runner.mjs").is_file()).cloned().unwrap_or_else(|| candidates[0].clone())
}

fn node_binary() -> String {
    std::env::var("LITEPARSE_NODE_BINARY").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "node".into())
}

/// `TEMP_DIRECTORY` (or `<tmp>/presenton`), per owner.
fn owner_temp_root(state: &AppState, owner: Owner) -> PathBuf {
    let mut root = state.config.temp_dir.clone();
    if let Some(id) = owner.0 {
        root = root.join(id.hyphenated().to_string());
    }
    root
}

fn build_node_env(state: &AppState, owner: Owner) -> Res<Vec<(String, String)>> {
    let temp = owner_temp_root(state, owner);
    let io = |e: std::io::Error| http(500, format!("Failed to run export task: {e}"));
    std::fs::create_dir_all(&temp).map_err(io)?;
    let puppeteer_tmp = std::env::var("PUPPETEER_TMP_DIR").ok().filter(|s| !s.is_empty()).map_or_else(|| temp.join("puppeteer"), PathBuf::from);
    std::fs::create_dir_all(&puppeteer_tmp).map_err(io)?;
    let puppeteer_cache = std::env::var("PUPPETEER_CACHE_DIR").ok().filter(|s| !s.is_empty()).map_or_else(|| temp.join("puppeteer-cache"), PathBuf::from);
    std::fs::create_dir_all(&puppeteer_cache).map_err(io)?;
    if std::env::var("PRESENTON_ELECTRON").is_ok_and(|v| v.eq_ignore_ascii_case("true")) {
        let exe = std::env::var("PUPPETEER_EXECUTABLE_PATH").unwrap_or_default();
        if exe.trim().is_empty() || !Path::new(exe.trim()).is_file() {
            return Err(http(500, "The pinned Electron Chromium runtime is unavailable. Refusing to download or launch a different browser version."));
        }
    }
    let s = |p: &Path| p.to_string_lossy().into_owned();
    Ok(vec![
        ("APP_DATA_DIRECTORY".into(), s(&state.config.app_data_dir)),
        ("TEMP_DIRECTORY".into(), s(&temp)),
        ("PUPPETEER_TMP_DIR".into(), s(&puppeteer_tmp)),
        ("PUPPETEER_CACHE_DIR".into(), s(&puppeteer_cache)),
        ("ASSETS_BASE_URL".into(), "/app_data".into()),
    ])
}

fn ensure_runtime_ready(dir: &Path) -> Res<()> {
    let entry = dir.join("runner.mjs");
    if !entry.is_file() {
        return Err(http(500, format!("Export runtime not found at {}", entry.display())));
    }
    let package = dir.join("node_modules/@presenton/export-core/dist/index.js");
    if !package.is_file() {
        return Err(http(500, format!("Export package not found at {}", package.display())));
    }
    Ok(())
}

/// `tempfile.mkdtemp(prefix=..., dir=...)`, removed when dropped
/// (`shutil.rmtree(temp_dir, ignore_errors=True)`).
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn create(parent: &Path, prefix: &str) -> std::io::Result<Self> {
        std::fs::create_dir_all(parent)?;
        loop {
            let name = format!("{prefix}{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let path = parent.join(name);
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt as _;
                        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
                    }
                    return Ok(Self(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `_snippet`.
fn snippet(value: &str) -> String {
    let text = value.trim();
    if text.is_empty() {
        return "<empty>".into();
    }
    let n = text.chars().count();
    if n <= LOG_SNIPPET_LIMIT {
        return text.to_owned();
    }
    let head: String = text.chars().take(LOG_SNIPPET_LIMIT).collect();
    format!("{head}... [truncated {} chars]", n - LOG_SNIPPET_LIMIT)
}

/// `BoundedTextBuffer`.
#[derive(Default)]
struct Tail {
    text: String,
    truncated: usize,
}

impl Tail {
    fn append(&mut self, chunk: &[u8]) {
        self.text.push_str(&String::from_utf8_lossy(chunk));
        let n = self.text.chars().count();
        if n > TAIL_LIMIT {
            let overflow = n - TAIL_LIMIT;
            self.truncated += overflow;
            self.text = self.text.chars().skip(overflow).collect();
        }
    }

    fn get(&self) -> String {
        let text = self.text.trim();
        if self.truncated > 0 { format!("... [truncated {} chars]\n{text}", self.truncated).trim().to_owned() } else { text.to_owned() }
    }
}

async fn drain(stream: Option<impl tokio::io::AsyncRead + Unpin>) -> Tail {
    let mut tail = Tail::default();
    if let Some(mut s) = stream {
        let mut buf = vec![0u8; 65536];
        while let Ok(n) = s.read(&mut buf).await {
            if n == 0 {
                break;
            }
            tail.append(&buf[..n]);
        }
    }
    tail
}

/// `_run_task_locked`: write the task file, run the runner, read the response.
pub async fn run_task(state: &AppState, owner: Owner, payload: &Value, response_error_detail: &str) -> Res<Value> {
    let dir = export_dir();
    ensure_runtime_ready(&dir)?;
    let io = |e: std::io::Error| http(500, format!("Failed to run export task: {e}"));
    let temp_root = owner_temp_root(state, owner);
    std::fs::create_dir_all(&temp_root).map_err(io)?;
    let temp = TempDir::create(&temp_root, "export-task-").map_err(io)?;
    let task_path = temp.0.join("export_task.json");
    let response_path = temp.0.join("export_task.response.json");
    std::fs::write(&task_path, crate::template_v2::pyutil::dumps(payload)).map_err(io)?;
    let env = build_node_env(state, owner)?;
    let command = [node_binary(), dir.join("runner.mjs").to_string_lossy().into_owned(), task_path.to_string_lossy().into_owned()];
    let mut child = tokio::process::Command::new(&command[0])
        .args(&command[1..])
        .current_dir(&dir)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(io)?;
    let shown: Vec<String> = command.iter().map(|c| serde_json::Value::String(c.clone()).to_string()).collect();
    tracing::info!(pid = child.id(), command = %shown.join(" "), "[export_runtime] child started");
    let stdout = tokio::spawn(drain(child.stdout.take()));
    let stderr = tokio::spawn(drain(child.stderr.take()));
    let status = match tokio::time::timeout(Duration::from_secs(TIMEOUT_SECONDS), child.wait()).await {
        Ok(status) => status.map_err(io)?,
        Err(_) => {
            let _ = child.kill().await;
            return Err(http(500, format!("Export task timed out after {TIMEOUT_SECONDS} seconds")));
        }
    };
    let stdout = stdout.await.unwrap_or_default().get();
    let stderr = stderr.await.unwrap_or_default().get();
    let code = status.code().unwrap_or(-1);
    tracing::info!(returncode = code, "[export_runtime] child exited");
    if code != 0 {
        tracing::error!(returncode = code, stderr = %stderr, stdout = %snippet(&stdout), "[export_runtime] export task failed");
        return Err(http(500, format!("Export task failed. returncode={code} stderr={} stdout={}", snippet(&stderr), snippet(&stdout))));
    }
    if !response_path.is_file() {
        return Err(http(500, response_error_detail));
    }
    let text = std::fs::read_to_string(&response_path).map_err(io)?;
    serde_json::from_str(&text).map_err(|_| http(500, "Export task produced invalid JSON output"))
}

/// `_resolve_trusted_runtime_path`.
fn trusted_runtime_path(state: &AppState, path_or_url: &str) -> Option<PathBuf> {
    let candidate = match path_or_url.split_once("://") {
        Some((scheme, rest)) if !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) => {
            let raw = rest.find('/').map_or("", |i| &rest[i..]);
            percent_encoding::percent_decode_str(raw.split(['?', '#']).next().unwrap_or("")).decode_utf8_lossy().into_owned()
        }
        _ => path_or_url.to_owned(),
    };
    let resolved = std::fs::canonicalize(&candidate).ok()?;
    [&state.config.app_data_dir, &state.config.temp_dir]
        .into_iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .any(|root| resolved.starts_with(&root) && resolved.is_file())
        .then_some(resolved)
}

/// `_resolve_output_path`.
fn output_path(state: &AppState, response: &Value) -> Res<PathBuf> {
    for key in ["path", "file_path", "url"] {
        if let Some(p) = response.get(key).and_then(Value::as_str).and_then(|v| trusted_runtime_path(state, v)) {
            return Ok(p);
        }
    }
    Err(http(500, "PPTX-to-HTML task completed without a valid output path"))
}

/// `finalize_export_permissions` (group and mode bits of generated files).
pub fn finalize_permissions(path: &Path, recursive: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let set = |p: &Path| {
            if let Ok(meta) = std::fs::symlink_metadata(p) {
                if meta.file_type().is_symlink() {
                    return;
                }
                let mode = if meta.is_dir() { 0o750 | (meta.permissions().mode() & 0o3000) } else { 0o640 };
                let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
            }
        };
        set(path);
        if recursive && path.is_dir() {
            for entry in walk(path) {
                set(&entry);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, recursive);
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() && !p.is_symlink() {
                out.extend(walk(&p));
            }
            out.push(p);
        }
    }
    out
}

fn mime_for(path: &Path) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/vnd.microsoft.icon",
        "tif" | "tiff" => "image/tiff",
        "avif" => "image/avif",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
    .to_owned()
}

/// `_localize_json_image_assets`.
fn localize_image_assets(state: &AppState, value: &Value, cache: &mut std::collections::HashMap<PathBuf, String>) -> Value {
    match value {
        Value::Array(a) => Value::Array(a.iter().map(|v| localize_image_assets(state, v, cache)).collect()),
        Value::Object(m) => {
            let mut localized: Map<String, Value> = m.iter().map(|(k, v)| (k.clone(), localize_image_assets(state, v, cache))).collect();
            if localized.get("type").and_then(Value::as_str) != Some("image") {
                return Value::Object(localized);
            }
            let Some(source) = localized.get("data").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned) else {
                return Value::Object(localized);
            };
            let candidate = if source.starts_with("http://") || source.starts_with("https://") {
                let rest = source.split_once("://").map_or("", |(_, r)| r);
                let raw = rest.find('/').map_or("", |i| &rest[i..]);
                percent_encoding::percent_decode_str(raw.split(['?', '#']).next().unwrap_or("")).decode_utf8_lossy().into_owned()
            } else if !source.contains("://") && (source.starts_with("/app_data/") || source.starts_with("/static/")) {
                source.clone()
            } else {
                return Value::Object(localized);
            };
            if !(candidate.starts_with("/app_data/") || candidate.starts_with("/static/")) {
                return Value::Object(localized);
            }
            let Some(resolved) = super::llm::resolve_app_path_to_filesystem(state, &candidate) else {
                return Value::Object(localized);
            };
            let uri = if let Some(u) = cache.get(&resolved) {
                u.clone()
            } else {
                let Ok(data) = std::fs::read(&resolved) else {
                    return Value::Object(localized);
                };
                let u = format!("data:{};base64,{}", mime_for(&resolved), base64::engine::general_purpose::STANDARD.encode(data));
                cache.insert(resolved, u.clone());
                u
            };
            localized.insert("data".into(), Value::String(uri));
            Value::Object(localized)
        }
        other => other.clone(),
    }
}

/// `render_jsons_to_images`: the rendered PNG paths, one per slide.
pub async fn render_jsons_to_images(state: &AppState, owner: Owner, data: &[Value], width: i64, height: i64, fonts: Option<&Map<String, Value>>) -> Res<Vec<PathBuf>> {
    if data.is_empty() {
        return Err(http(400, "At least one JSON slide is required"));
    }
    if width <= 0 || height <= 0 {
        return Err(http(400, "JSON-to-images dimensions must be positive"));
    }
    let mut cache = std::collections::HashMap::new();
    let mut payload = json!({
        "type": "json-to-images",
        "jsons": data.iter().map(|s| localize_image_assets(state, s, &mut cache)).collect::<Vec<_>>(),
        "width": width,
        "height": height,
    });
    if let Some(f) = fonts.filter(|f| !f.is_empty()) {
        payload["fonts"] = Value::Object(f.clone());
    }
    let response = run_task(state, owner, &payload, "JSON-to-images export task did not produce response files").await?;
    let raw = response.get("file_paths").and_then(Value::as_array).filter(|a| a.len() == data.len()).ok_or_else(|| http(500, "JSON-to-images export task produced invalid output"))?;
    let mut out = Vec::new();
    for p in raw {
        let path = output_path(state, &json!({"file_path": p}))?;
        finalize_permissions(&path, false);
        out.push(path);
    }
    Ok(out)
}

/// `convert_pptx_to_json`: the `{"layouts": [...]}` document.
pub async fn convert_pptx_to_json(state: &AppState, owner: Owner, pptx_path: &Path) -> Res<Value> {
    if !pptx_path.is_file() {
        return Err(http(400, format!("PPTX not found: {}", pptx_path.display())));
    }
    // Native reader (formerly the Node runtime's `pptx-to-json` task): writes
    // `<app_data>/pptx-to-json/<uuid>/{presentation.json,fonts/,images/}`.
    let out_dir = state.config.app_data_dir.join("pptx-to-json").join(uuid::Uuid::new_v4().to_string());
    let source = pptx_path.to_path_buf();
    let out = tokio::task::spawn_blocking(move || presenton_pptx::reader::convert_file(&source, &out_dir))
        .await
        .map_err(|e| http(500, format!("Failed to run export task: {e}")))?
        .map_err(|e| http(500, format!("PPTX-to-JSON conversion failed: {e}")))?;
    let text = std::fs::read_to_string(&out).map_err(|e| http(500, format!("Failed to run export task: {e}")))?;
    let data: Value = serde_json::from_str(&text).map_err(|_| http(500, "PPTX-to-JSON export produced invalid JSON output"))?;
    let data = absolutize_conversion_asset_urls(state, &out, data, "pptx-to-json")?;
    let data = scope_conversion_artifacts(state, owner, &out, data, "pptx-to-json")?;
    // `PptxToJsonDocument(**output_data)`: `layouts: list[dict]`.
    let valid = data.get("layouts").and_then(Value::as_array).is_some_and(|l| l.iter().all(Value::is_object));
    if !valid {
        return Err(http(500, "PPTX-to-JSON export produced invalid output"));
    }
    Ok(json!({"layouts": data["layouts"]}))
}

fn rewrite_strings(v: Value, f: &dyn Fn(&str) -> Option<String>) -> Value {
    match v {
        Value::String(s) => f(&s).map_or(Value::String(s), Value::String),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| rewrite_strings(x, f)).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, x)| (k, rewrite_strings(x, f))).collect()),
        other => other,
    }
}

/// `_absolutize_conversion_asset_urls`.
fn absolutize_conversion_asset_urls(state: &AppState, output: &Path, data: Value, root_name: &str) -> Res<Value> {
    let artifact_dir = std::fs::canonicalize(output.parent().unwrap_or(output)).unwrap_or_default();
    let session_id = artifact_dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let expected_root = std::fs::canonicalize(state.config.app_data_dir.join(root_name)).unwrap_or_default();
    if artifact_dir.parent() != Some(expected_root.as_path()) || session_id == "users" {
        return Ok(data);
    }
    let source_url = format!("/app_data/{root_name}/{session_id}");
    Ok(rewrite_strings(data, &|value| {
        let normalized = value.replace('\\', "/");
        let path_value = normalized.split('#').next().unwrap_or("").split('?').next().unwrap_or("");
        if !(path_value.starts_with("images/") || path_value.starts_with("fonts/")) {
            return None;
        }
        let resolved = normalize_path(&artifact_dir.join(path_value));
        resolved.starts_with(&artifact_dir).then(|| format!("{source_url}/{normalized}"))
    }))
}

/// Lexical `os.path.normpath` (upstream's `realpath`; converter output holds
/// no symlinks).
fn normalize_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// `_scope_conversion_artifacts`: move per-owner conversions under
/// `<root>/users/<owner>/` and rewrite their paths and URLs.
fn scope_conversion_artifacts(state: &AppState, owner: Owner, output: &Path, data: Value, root_name: &str) -> Res<Value> {
    let Some(owner_id) = owner.0 else {
        finalize_permissions(output.parent().unwrap_or(output), true);
        return Ok(data);
    };
    let owner_id = owner_id.hyphenated().to_string();
    let source_dir = std::fs::canonicalize(output.parent().unwrap_or(output)).unwrap_or_default();
    let session_id = source_dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let source_root = std::fs::canonicalize(state.config.app_data_dir.join(root_name)).unwrap_or_else(|_| state.config.app_data_dir.join(root_name));
    let owner_root = source_root.join("users").join(&owner_id);
    let parent = source_dir.parent().map(Path::to_path_buf).unwrap_or_default();
    if (parent != source_root && parent != owner_root) || session_id == "users" {
        return Err(http(500, "Conversion task returned an output outside its asset directory"));
    }
    let target_dir = owner_root.join(&session_id);
    std::fs::create_dir_all(&owner_root).map_err(|e| http(500, format!("Failed to run export task: {e}")))?;
    if target_dir != source_dir {
        std::fs::rename(&source_dir, &target_dir).map_err(|e| http(500, format!("Failed to run export task: {e}")))?;
    }
    finalize_permissions(&target_dir, true);
    let (sd, td) = (source_dir.to_string_lossy().into_owned(), target_dir.to_string_lossy().into_owned());
    let source_url = format!("/app_data/{root_name}/{session_id}");
    let target_url = format!("/app_data/{root_name}/users/{owner_id}/{session_id}");
    Ok(rewrite_strings(data, &|v| {
        let r = v.replace(&sd, &td).replace(&source_url, &target_url);
        (r != v).then_some(r)
    }))
}
