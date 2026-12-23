//! The MCP server behind both transports: `initialize`, the list methods,
//! `tools/call` and the errors the upstream low-level server answers with.

use axum::http::HeaderMap;
use serde_json::{Map, Value, json};

use super::jsonrpc::{INVALID_PARAMS, METHOD_NOT_FOUND};
use super::tools::{self, Caller, Mode};
use crate::py::py_repr_str;
use crate::state::AppState;

pub const SERVER_NAME: &str = "Presenton API (OpenAPI)";
/// fastmcp's version, which it reports as the server version.
pub const SERVER_VERSION: &str = "4.1.2";

/// Protocol revisions served by the `initialize` handshake.
pub const HANDSHAKE_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const LATEST_HANDSHAKE_VERSION: &str = "2025-11-25";
/// Revisions served per request, without a handshake.
pub const MODERN_VERSIONS: [&str; 1] = ["2026-07-28"];

/// What a method answers.
pub enum Outcome {
    Result(Value),
    Error {
        code: i64,
        message: String,
        data: Option<Value>,
    },
}

fn invalid_params() -> Outcome {
    Outcome::Error {
        code: INVALID_PARAMS,
        message: "Invalid request parameters".into(),
        data: Some(json!("")),
    }
}

fn method_not_found(method: &str) -> Outcome {
    Outcome::Error {
        code: METHOD_NOT_FOUND,
        message: "Method not found".into(),
        data: Some(json!(method)),
    }
}

pub struct Ctx<'a> {
    pub state: &'a AppState,
    pub mode: Mode,
    pub headers: &'a HeaderMap,
    pub caller: &'a Caller,
    /// A 2026-07-28 single-exchange request.
    pub modern: bool,
}

fn server_meta() -> Value {
    json!({ "io.modelcontextprotocol/serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION } })
}

/// A list result: `{key: []}`, or the 2026-07-28 cacheable form.
fn list_result(ctx: &Ctx<'_>, key: &str, items: Vec<Value>) -> Value {
    let mut m = Map::new();
    if ctx.modern {
        // Keys sorted as fastmcp serialises them, `_meta` last.
        let mut pairs: Vec<(String, Value)> = vec![
            ("cacheScope".into(), json!("private")),
            (key.into(), Value::Array(items)),
            ("resultType".into(), json!("complete")),
            ("ttlMs".into(), json!(0)),
        ];
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        m.extend(pairs);
        m.insert("_meta".into(), server_meta());
    } else {
        m.insert(key.into(), Value::Array(items));
    }
    Value::Object(m)
}

/// `params[key]` must be a string or absent/null.
fn optional_str(params: Option<&Map<String, Value>>, key: &str) -> bool {
    params
        .and_then(|p| p.get(key))
        .is_none_or(|v| v.is_null() || v.is_string())
}

/// Answer one request.
pub async fn dispatch(ctx: &Ctx<'_>, method: &str, params: Option<&Map<String, Value>>) -> Outcome {
    let get = |k: &str| params.and_then(|p| p.get(k));
    match method {
        "initialize" if !ctx.modern => initialize(ctx, params),
        "ping" if !ctx.modern => Outcome::Result(json!({})),
        "logging/setLevel" if !ctx.modern => {
            let levels = [
                "debug",
                "info",
                "notice",
                "warning",
                "error",
                "critical",
                "alert",
                "emergency",
            ];
            if get("level")
                .and_then(Value::as_str)
                .is_some_and(|l| levels.contains(&l))
            {
                Outcome::Result(json!({}))
            } else {
                invalid_params()
            }
        }
        "server/discover" if ctx.modern => Outcome::Result(discover(ctx)),
        "tools/list" | "resources/list" | "resources/templates/list" | "prompts/list" => {
            if !optional_str(params, "cursor") {
                return invalid_params();
            }
            let (key, items) = match method {
                "tools/list" => ("tools", tools::definitions(ctx.mode, ctx.modern)),
                "resources/list" => ("resources", Vec::new()),
                "resources/templates/list" => ("resourceTemplates", Vec::new()),
                _ => ("prompts", Vec::new()),
            };
            Outcome::Result(list_result(ctx, key, items))
        }
        "resources/read" => match get("uri").and_then(Value::as_str) {
            Some(uri) => Outcome::Error {
                code: INVALID_PARAMS,
                message: format!("Resource not found: {}", py_repr_str(uri)),
                data: Some(json!({ "uri": uri })),
            },
            None => invalid_params(),
        },
        "prompts/get" => match get("name").and_then(Value::as_str) {
            Some(name) => Outcome::Error {
                code: INVALID_PARAMS,
                message: format!("Unknown prompt: {}", py_repr_str(name)),
                data: None,
            },
            None => invalid_params(),
        },
        "tools/call" => {
            let Some(name) = get("name").and_then(Value::as_str) else {
                return invalid_params();
            };
            let empty = Map::new();
            let arguments = match get("arguments") {
                None | Some(Value::Null) => &empty,
                Some(Value::Object(m)) => m,
                Some(_) => return invalid_params(),
            };
            let r = tools::call(
                ctx.state,
                ctx.mode,
                name,
                arguments,
                ctx.headers,
                ctx.caller,
            )
            .await;
            let mut v = r.to_value();
            if ctx.modern
                && let Value::Object(m) = &mut v
            {
                let structured = m.shift_remove("structuredContent");
                m.insert("resultType".into(), json!("complete"));
                if let Some(s) = structured {
                    m.insert("structuredContent".into(), s);
                }
                m.insert("_meta".into(), server_meta());
            }
            Outcome::Result(v)
        }
        other => method_not_found(other),
    }
}

fn capabilities(modern: bool) -> Value {
    let changed = !modern;
    let mut caps = json!({
        "logging": {},
        "prompts": { "listChanged": changed },
        "resources": { "subscribe": false, "listChanged": changed },
        "tools": { "listChanged": changed },
    });
    if modern {
        caps["extensions"] = json!({ "io.modelcontextprotocol/ui": {} });
    }
    caps
}

fn initialize(ctx: &Ctx<'_>, params: Option<&Map<String, Value>>) -> Outcome {
    let Some(p) = params else {
        return invalid_params();
    };
    let Some(requested) = p.get("protocolVersion").and_then(Value::as_str) else {
        return invalid_params();
    };
    if !p.get("capabilities").is_some_and(Value::is_object) {
        return invalid_params();
    }
    let info_ok = p
        .get("clientInfo")
        .and_then(Value::as_object)
        .is_some_and(|i| {
            i.get("name").is_some_and(Value::is_string)
                && i.get("version").is_some_and(Value::is_string)
        });
    if !info_ok {
        return invalid_params();
    }
    let version = if HANDSHAKE_VERSIONS.contains(&requested) {
        requested
    } else {
        LATEST_HANDSHAKE_VERSION
    };
    Outcome::Result(json!({
        "protocolVersion": version,
        "capabilities": capabilities(false),
        "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
        "instructions": instructions(ctx.mode),
    }))
}

fn discover(ctx: &Ctx<'_>) -> Value {
    json!({
        "_meta": server_meta(),
        "ttlMs": 0,
        "cacheScope": "private",
        "supportedVersions": MODERN_VERSIONS,
        "capabilities": capabilities(true),
        "instructions": instructions(ctx.mode),
        "resultType": "complete",
    })
}

/// `get_mcp_instructions`.
#[must_use]
pub fn instructions(mode: Mode) -> String {
    let (enabled, generation_tools) = match mode {
        Mode::Both => (
            "Standard, Smart, and template generation",
            "start_standard_presentation or start_smart_presentation",
        ),
        Mode::Standard => (
            "Standard and template generation",
            "start_standard_presentation",
        ),
        Mode::Smart => ("Smart generation", "start_smart_presentation"),
    };
    let mut s = format!(
        "# Presenton MCP

Create and export presentations with Presenton. Enabled workflows: {enabled}.
Follow the workflows below exactly. Tool results from the current run are the only
source of truth for IDs, paths, URLs, job state, and generated assets.

# Hard rules

1. Use only tools returned by tools/list. Never refer to removed or unavailable tools.
2. Never invent, shorten, edit, decode, or reconstruct an ID, path, or URL returned by
   a tool. Copy returned values exactly into the next tool call.
3. A client attachment ID, OpenWebUI UUID, filename, browser blob URL, and local client
   path are not uploaded Presenton files. If binary bytes are unavailable, stop and
   explain that the attachment cannot be uploaded.
4. For every upload, send standard base64 of the raw file bytes only. Do not send a
   data-URI prefix, Markdown, a filename in place of bytes, or base64 of an attachment ID.
5. Start one asynchronous job for one requested result. Do not start a duplicate job
   merely because the first job is still pending.
6. Never ask the user to paste a Presenton API key into chat.

# Choose the workflow

- Source document or image used as presentation content: upload_files, then use an
  enabled presentation generation workflow.

# Reference file upload

Use this flow for PDFs, text files, office documents, spreadsheets, presentations, and
images that provide source content for a generated deck.

1. Call upload_files once. For each file provide filename and content_base64.
2. Require a successful result with a non-empty file_paths array.
3. Pass that exact file_paths array as the files field of
   {generation_tools}. Pass the array itself, not the surrounding result object.
4. If upload_files fails, do not call a generation tool with client-local paths or
   attachment IDs. Report the upload error.

When no source files are needed, omit files or use null according to the tool schema.
Do not invent an empty placeholder path.
"
    );
    if mode != Mode::Smart {
        s.push_str(STANDARD_INSTRUCTIONS);
    }
    if mode != Mode::Standard {
        s.push_str(SMART_INSTRUCTIONS);
    }
    s.push_str(POLLING_INSTRUCTIONS);
    s
}

const STANDARD_INSTRUCTIONS: &str = "
# Standard and template workflow selection

- upload_files and upload_template_assets are different operations. Never substitute
  the output of one for an input expected from the other.
- Custom visual template from a PPTX: upload_template_assets, then
  start_template_generation, then get_job_status.
- Browse built-in or completed custom templates: list_templates.
- Layout-based editable deck: start_standard_presentation, then get_job_status.

# Template listing

- Call list_templates with default=true for built-in templates only.
- Call list_templates with default=false for the authenticated user's completed custom
  templates only.
- Omit default only when both groups are wanted.
- Use the exact returned template id as the template field for Standard generation.
- Use preview_url only for viewing or sharing the template preview; never use it as a
  template id, upload path, or generation input.

# Custom template generation

Use this flow only when the user wants to turn a PPTX into a reusable custom template.

1. Call upload_template_assets with pptx.filename and pptx.content_base64. Include fonts
   only when replacement font bytes are actually available.
2. Require all three upload outputs: non-empty pptx_url, non-empty slide_image_urls, and
   fonts. The fonts mapping may be empty, but pass it unchanged.
3. Call start_template_generation exactly once with pptx_url, slide_image_urls, and fonts
   copied unchanged from upload_template_assets. Add name, description, and icon_type
   only when known.
4. Poll get_job_status with the returned task id until completed or error.
5. After completion, call list_templates with default=false and verify the returned
   template id. Share its preview_url when the user wants to inspect it.

Never pass upload_files.file_paths as pptx_url. Never pass a source PPTX directly to
start_template_generation. Never call start_template_generation with an empty
slide_image_urls array.

# Standard generation

1. Resolve the template before generation. Use an exact id returned by list_templates,
   or use the documented tool default when the user did not choose a template.
2. If source files are requested, complete Reference file upload first and pass the
   returned file_paths array unchanged as files.
3. Call start_standard_presentation exactly once with the requested content and settings.
4. Poll get_job_status with its returned task id until completed or error.
";

const SMART_INSTRUCTIONS: &str = "
# Smart workflow selection

- HTML-based Smart deck: start_smart_presentation, then get_job_status.

# Smart generation

1. If source files are requested, complete Reference file upload first and pass the
   returned file_paths array unchanged as files.
2. Call start_smart_presentation exactly once with the requested content and settings.
3. Poll get_job_status with its returned task id until completed or error.

Smart generation does not accept a Standard template id. Do not call template tools
unless the user separately asked to create or inspect a Standard/custom template.
";

const POLLING_INSTRUCTIONS: &str = "
# Job polling and completion

1. Read the task id from the start tool result and pass it unchanged as id to
   get_job_status.
2. While status is pending, wait 10-15 seconds and poll the same task id again. Progress
   messages and increasing created slide/layout counts mean the job is working.
3. completed is success. For presentation jobs, use data.path as the exported file URL
   and data.edit_path as the editor URL.
4. error is terminal failure. Report the returned error detail. Do not retry the same
   arguments blindly and do not claim success.
5. Do not stop polling solely because generation takes several minutes. First-run model
   downloads and larger decks can legitimately take longer.

# Final response

Claim success only after a tool reports completed or an immediate listing/upload call
returns the required fields. Give the user the relevant exported path, edit path, or
template preview URL. Keep internal task details brief unless troubleshooting is needed.
";
