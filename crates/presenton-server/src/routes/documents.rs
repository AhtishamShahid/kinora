//! Document upload and parsing: upstream `api/v1/ppt/endpoints/files.py`
//! (`/files/upload`, `/files/mcp-upload`, `/files/decompose`, `/files/update`)
//! and the Next.js route `/api/read-file` (`lib/readable-local-file.ts`).

use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use serde_json::{Map, Value, json};

use crate::auth::principal::{Owner, user_from_cookie};
use crate::documents;
use crate::documents::js;
use crate::error::{ApiError, ApiResult, FieldError};
use crate::state::AppState;
use crate::temp_files;
use crate::validate::{Fields, Form, JsonBody, Part};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/ppt/files/upload", post(upload))
        .route("/api/v1/ppt/files/mcp-upload", post(mcp_upload))
        .route("/api/v1/ppt/files/decompose", post(decompose))
        .route("/api/v1/ppt/files/update", post(update))
        .route("/api/read-file", post(read_file))
}

const MAX_UPLOAD_MB: u64 = 100;
const MCP_MAX_TOTAL_BYTES: usize = 100 * 1024 * 1024;
const MCP_MAX_BASE64_CHARS: usize = 4 * MCP_MAX_TOTAL_BYTES.div_ceil(3) + 4 * 32;

/// `UPLOAD_ACCEPTED_FILE_TYPES` (MIME types, then extensions), in upstream order.
const ACCEPTED_TYPES: &[&str] = &[
    "application/pdf",
    "text/plain",
    "text/markdown",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.ms-word.document.macroenabled.12",
    "application/vnd.oasis.opendocument.text",
    "application/rtf",
    "text/rtf",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.ms-powerpoint.presentation.macroenabled.12",
    "application/vnd.oasis.opendocument.presentation",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.ms-excel.sheet.macroenabled.12",
    "application/vnd.oasis.opendocument.spreadsheet",
    "text/csv",
    "application/csv",
    "text/tab-separated-values",
    "text/tsv",
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/bmp",
    "image/tiff",
    "image/webp",
    ".pdf",
    ".txt",
    ".doc",
    ".docx",
    ".docm",
    ".odt",
    ".rtf",
    ".ppt",
    ".pptx",
    ".pptm",
    ".odp",
    ".xls",
    ".xlsx",
    ".xlsm",
    ".ods",
    ".csv",
    ".tsv",
    ".jpg",
    ".jpeg",
    ".png",
    ".gif",
    ".bmp",
    ".tiff",
    ".tif",
    ".webp",
];

/// An uploaded file as `validate_files` and the writers see it.
struct Upload<'a> {
    filename: Option<&'a str>,
    content_type: Option<&'a str>,
    data: &'a [u8],
}

impl<'a> From<&'a Part> for Upload<'a> {
    fn from(p: &'a Part) -> Self {
        Self { filename: p.filename.as_deref(), content_type: p.content_type.as_deref(), data: &p.data }
    }
}

/// `str(list)` for a list of strings.
fn py_list_repr(items: &[&str]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| format!("'{s}'")).collect();
    format!("[{}]", quoted.join(", "))
}

/// `utils/validators.validate_files` for non-empty uploads.
fn validate_files(files: &[Upload<'_>]) -> ApiResult<()> {
    for f in files {
        let name = f.filename.unwrap_or("None");
        if (MAX_UPLOAD_MB * 1024 * 1024) < f.data.len() as u64 {
            return Err(ApiError::http(400, format!("File '{name}' exceeded max upload size of {MAX_UPLOAD_MB} MB")));
        }
        let ct = documents::py_strip(f.content_type.unwrap_or("")).to_lowercase();
        let ext = documents::office::suffix_lower(Path::new(f.filename.unwrap_or("")));
        let mime_ok = !ct.starts_with('.') && ACCEPTED_TYPES.iter().any(|t| !t.starts_with('.') && *t == ct);
        let ext_ok = ACCEPTED_TYPES.iter().any(|t| t.starts_with('.') && *t == ext);
        if !(mime_ok || ext_ok) {
            return Err(ApiError::http(400, format!("File '{name}' not accepted. Accepted types: {}", py_list_repr(ACCEPTED_TYPES))));
        }
    }
    Ok(())
}

/// `TempFileService.sanitize_upload_filename`.
fn sanitize_upload_filename(name: Option<&str>) -> ApiResult<String> {
    let normalized = name.unwrap_or("").replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or("");
    let safe = documents::py_strip(base);
    if safe.is_empty() || safe == "." || safe == ".." {
        return Err(ApiError::http(400, "Invalid filename"));
    }
    Ok(safe.to_owned())
}

fn internal(e: impl Into<anyhow::Error>) -> ApiError {
    ApiError::Internal(e.into())
}

/// `create_temp_dir(str(uuid4()))` under the owner's temp directory.
fn create_temp_dir(state: &AppState, owner: Owner) -> ApiResult<PathBuf> {
    let base = temp_files::owner_dir(&state.config.temp_dir, owner)?;
    let dir = base.join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).map_err(internal)?;
    Ok(dir)
}

/// `create_temp_file_path(name, dir)`.
fn create_temp_file_path(state: &AppState, owner: Owner, name: Option<&str>, dir: &Path) -> ApiResult<PathBuf> {
    let safe = sanitize_upload_filename(name)?;
    let path = temp_files::resolve(&state.config.temp_dir, owner, &dir.join(safe).to_string_lossy(), false)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(internal)?;
    }
    Ok(path)
}

/// `upload_files(files)` once the request has been validated.
fn store_uploads(state: &AppState, owner: Owner, files: &[Upload<'_>]) -> ApiResult<Vec<String>> {
    if files.is_empty() {
        return Err(ApiError::http(400, "Documents are required"));
    }
    let dir = create_temp_dir(state, owner)?;
    validate_files(files)?;
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let path = create_temp_file_path(state, owner, f.filename, &dir)?;
        std::fs::write(&path, f.data).map_err(internal)?;
        out.push(path.to_string_lossy().into_owned());
    }
    Ok(out)
}

fn field_error(loc: Vec<Value>, msg: &str, kind: &str) -> FieldError {
    FieldError { loc, msg: msg.to_owned(), kind: kind.to_owned() }
}

async fn upload(State(state): State<AppState>, owner: Owner, form: Form) -> ApiResult<Json<Vec<String>>> {
    let parts: Vec<&Part> = form.parts.iter().filter(|p| p.name == "files").collect();
    if parts.is_empty() {
        return Err(ApiError::Validation(vec![field_error(vec![json!("body"), json!("files")], "Field required", "missing")]));
    }
    let errors: Vec<FieldError> = parts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.filename.is_none())
        .map(|(i, _)| {
            field_error(vec![json!("body"), json!("files"), json!(i)], "Expected UploadFile, received: <class 'str'>", "value_error")
        })
        .collect();
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let files: Vec<Upload<'_>> = parts.into_iter().map(Upload::from).collect();
    Ok(Json(store_uploads(&state, owner, &files)?))
}

/// `McpFilesUploadRequest` validation, reported like pydantic.
fn mcp_request(body: &Map<String, Value>) -> ApiResult<Vec<(String, String)>> {
    let mut f = Fields::new(body);
    let Some(raw) = body.get("files") else {
        f.push("files", "Field required", "missing");
        f.finish()?;
        return Ok(Vec::new());
    };
    let Value::Array(items) = raw else {
        f.push("files", "Input should be a valid list", "list_type");
        f.finish()?;
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Value::Object(obj) = item else {
            f.push_path(
                &[json!("files"), json!(i)],
                "Input should be a valid dictionary or instance of McpEncodedFileUpload",
                "model_type",
            );
            continue;
        };
        let mut get = |name: &str, max: usize| -> Option<String> {
            let path = [json!("files"), json!(i), json!(name)];
            match obj.get(name) {
                None => f.push_path(&path, "Field required", "missing"),
                Some(Value::String(s)) => {
                    let n = s.chars().count();
                    if n < 1 {
                        f.push_path(&path, "String should have at least 1 character", "string_too_short");
                    } else if n > max {
                        f.push_path(&path, &format!("String should have at most {max} characters"), "string_too_long");
                    } else {
                        return Some(s.clone());
                    }
                }
                Some(_) => f.push_path(&path, "Input should be a valid string", "string_type"),
            }
            None
        };
        let filename = get("filename", 255);
        let content = get("content_base64", MCP_MAX_BASE64_CHARS);
        if let (Some(a), Some(b)) = (filename, content) {
            out.push((a, b));
        }
    }
    if items.is_empty() {
        f.push("files", "List should have at least 1 item after validation, not 0", "too_short");
    } else if items.len() > 32 {
        f.push("files", &format!("List should have at most 32 items after validation, not {}", items.len()), "too_long");
    }
    f.finish()?;
    let encoded: usize = out.iter().map(|(_, c)| c.chars().count()).sum();
    if encoded > MCP_MAX_BASE64_CHARS {
        let mut f = Fields::new(body);
        f.model_error("Combined file upload exceeds 100 MiB");
        f.finish()?;
    }
    Ok(out)
}

/// `base64.b64decode(s, validate=True)`.
fn b64decode_strict(s: &str) -> Option<Vec<u8>> {
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=') {
        return None;
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    engine.decode(s).ok()
}

async fn mcp_upload(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let files = mcp_request(&body)?;
    let mut decoded = Vec::with_capacity(files.len());
    let mut total = 0usize;
    for (name, content) in &files {
        let Some(bytes) = b64decode_strict(content) else {
            return Err(ApiError::http(400, format!("Invalid base64 content for '{name}'")));
        };
        if bytes.len() > MCP_MAX_TOTAL_BYTES {
            return Err(ApiError::http(413, format!("'{name}' exceeds the allowed upload size")));
        }
        total += bytes.len();
        if total > MCP_MAX_TOTAL_BYTES {
            return Err(ApiError::http(413, "Combined file upload exceeds 100 MiB"));
        }
        decoded.push((name.as_str(), bytes));
    }
    let uploads: Vec<Upload<'_>> =
        decoded.iter().map(|(name, bytes)| Upload { filename: Some(name), content_type: None, data: bytes }).collect();
    let paths = store_uploads(&state, owner, &uploads)?;
    Ok(Json(json!({ "file_paths": paths })))
}

async fn decompose(State(state): State<AppState>, owner: Owner, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut f = Fields::new(&body);
    let file_paths = match body.get("file_paths") {
        None => {
            f.push("file_paths", "Field required", "missing");
            None
        }
        Some(Value::Null) => {
            f.push("file_paths", "Input should be a valid list", "list_type");
            None
        }
        Some(_) => f.str_list("file_paths"),
    };
    let language = match body.get("language") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            f.push("language", "Input should be a valid string", "string_type");
            None
        }
    };
    f.finish()?;
    let file_paths = file_paths.unwrap_or_default();

    let temp_dir = create_temp_dir(&state, owner)?;
    let resolved = temp_files::resolve_existing(&state.config.temp_dir, owner, &file_paths)?;
    // Upstream checks `path.endswith(".txt")`: case-sensitive on purpose.
    #[allow(clippy::case_sensitive_file_extension_comparisons)]
    let (txt, other): (Vec<String>, Vec<String>) = resolved.into_iter().partition(|p| p.ends_with(".txt"));
    let docs = documents::load_documents(&state, owner, &other, language.as_deref()).await?;

    let mut response = Vec::with_capacity(docs.len() + txt.len());
    for (doc, source) in docs.iter().zip(&other) {
        let name = format!("{}.txt", uuid::Uuid::new_v4());
        let path = create_temp_file_path(&state, owner, Some(&name), &temp_dir)?;
        std::fs::write(&path, doc.replace("<br>", "\n")).map_err(internal)?;
        response.push(json!({ "name": file_name(source), "file_path": path.to_string_lossy() }));
    }
    for each in &txt {
        response.push(json!({ "name": file_name(each), "file_path": each }));
    }
    Ok(Json(Value::Array(response)))
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or("").to_owned()
}

async fn update(State(state): State<AppState>, owner: Owner, form: Form) -> ApiResult<Json<Value>> {
    let mut errors = Vec::new();
    let file_path = form.text("file_path");
    if file_path.is_none() {
        errors.push(field_error(vec![json!("body"), json!("file_path")], "Field required", "missing"));
    }
    let file = match form.required_file("file") {
        Ok(p) => Some(p),
        Err(ApiError::Validation(mut e)) => {
            errors.append(&mut e);
            None
        }
        Err(e) => return Err(e),
    };
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let (Some(file_path), Some(file)) = (file_path, file) else { return Err(ApiError::Validation(errors)) };
    validate_files(&[Upload::from(file)])?;
    // `update_temp_file_from_upload`
    if documents::py_strip(&file_path).is_empty() {
        return Err(ApiError::http(400, "Invalid file path"));
    }
    let path = temp_files::resolve(&state.config.temp_dir, owner, &file_path, false)?;
    std::fs::write(&path, &file.data).map_err(internal)?;
    Ok(Json(json!({ "message": "File updated successfully" })))
}

// ---- Next.js `/api/read-file` ------------------------------------------------

fn reply(status: u16, body: Value) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(body)).into_response()
}

/// `authStatusForRequest`: (authenticated, user id, admin).
async fn auth_status(state: &AppState, headers: &HeaderMap) -> (bool, Option<uuid::Uuid>, bool) {
    if state.config.disable_auth {
        return (true, None, true);
    }
    match user_from_cookie(state, headers).await {
        Ok(Some(u)) => (true, Some(u.id), u.is_superuser),
        _ => (false, None, false),
    }
}

struct AccessError(u16, &'static str);

/// Node `path.extname(p).toLowerCase()`.
fn node_extname(p: &Path) -> String {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let trimmed = name.trim_start_matches('.');
    let lead = name.len() - trimmed.len();
    match trimmed.rfind('.') {
        Some(i) => name[lead + i..].to_lowercase(),
        None => String::new(),
    }
}

/// `allowedReadableFileBaseDirs`.
fn allowed_base_dirs(state: &AppState, user: Option<uuid::Uuid>, admin: bool) -> Vec<PathBuf> {
    let app = temp_files::abspath(&state.config.app_data_dir);
    let temp = temp_files::abspath(&state.config.temp_dir);
    let mut dirs = Vec::new();
    if let Some(id) = user {
        let id = id.hyphenated().to_string();
        for d in ["images", "uploads", "exports", "pptx-to-html", "pptx-to-json"] {
            dirs.push(app.join(d).join("users").join(&id));
        }
        dirs.push(temp.join(&id));
        dirs.push(app.join("fonts"));
        dirs.push(app.join("templates"));
        if admin {
            for d in ["images", "uploads", "exports", "pptx-to-html", "pptx-to-json"] {
                dirs.push(app.join(d));
            }
            dirs.push(temp);
        }
    } else {
        for d in ["images", "uploads", "exports", "pptx-to-html", "pptx-to-json", "fonts", "templates"] {
            dirs.push(app.join(d));
        }
        dirs.push(temp);
    }
    dirs.into_iter().map(|d| temp_files::abspath(&d)).collect()
}

/// `resolveBaseDir`: realpath when it exists.
fn resolve_base_dir(d: &Path) -> PathBuf {
    std::fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf())
}

fn assert_not_another_users_file(p: &Path, user: Option<uuid::Uuid>) -> Result<(), AccessError> {
    let Some(id) = user else { return Ok(()) };
    let parts: Vec<String> = p.to_string_lossy().split('/').map(str::to_owned).collect();
    if let Some(i) = parts.iter().rposition(|s| s == "users")
        && let Some(next) = parts.get(i + 1)
        && !next.is_empty()
        && *next != id.hyphenated().to_string()
    {
        return Err(AccessError(403, "Access denied: File belongs to another user"));
    }
    Ok(())
}

fn assert_path_allowed(p: &Path, dirs: &[PathBuf]) -> Result<(), AccessError> {
    let s = p.to_string_lossy();
    for d in dirs {
        let d = d.to_string_lossy();
        if s == d || s.starts_with(&format!("{d}/")) {
            return Ok(());
        }
    }
    Err(AccessError(403, "Access denied: File path not allowed"))
}

fn resolve_readable(state: &AppState, file_path: &Value, user: Option<uuid::Uuid>, admin: bool) -> Result<PathBuf, AccessError> {
    let Value::String(file_path) = file_path else { return Err(AccessError(400, "Invalid file path")) };
    if js::trim(file_path).is_empty() {
        return Err(AccessError(400, "Invalid file path"));
    }
    let requested = temp_files::abspath(Path::new(file_path));
    if node_extname(&requested) != ".txt" {
        return Err(AccessError(403, "Access denied: Only document text is readable"));
    }
    let allowed = allowed_base_dirs(state, user, admin);
    assert_not_another_users_file(&requested, user)?;
    let mut both = allowed.clone();
    both.extend(allowed.iter().map(|d| resolve_base_dir(d)));
    assert_path_allowed(&requested, &both)?;
    let resolved = std::fs::canonicalize(&requested).map_err(|_| AccessError(404, "File not found"))?;
    assert_not_another_users_file(&resolved, user)?;
    let real: Vec<PathBuf> = allowed.iter().map(|d| resolve_base_dir(d)).collect();
    assert_path_allowed(&resolved, &real)?;
    if node_extname(&resolved) != ".txt" {
        return Err(AccessError(403, "Access denied: Only document text is readable"));
    }
    Ok(resolved)
}


async fn read_file(State(state): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let (authenticated, user, admin) = auth_status(&state, &headers).await;
    if !authenticated {
        return reply(401, json!({ "detail": "Unauthorized" }));
    }
    let failed = || reply(500, json!({ "error": "Failed to read file" }));
    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else { return failed() };
    let file_path = match &parsed {
        Value::Object(m) => m.get("filePath").cloned().unwrap_or(Value::Null),
        Value::Null => return failed(),
        _ => Value::Null,
    };
    match resolve_readable(&state, &file_path, user, admin) {
        Ok(path) => match std::fs::read(&path) {
            Ok(bytes) => reply(200, json!({ "content": String::from_utf8_lossy(&bytes) })),
            Err(_) => failed(),
        },
        Err(AccessError(status, msg)) => reply(status, json!({ "error": msg })),
    }
}
