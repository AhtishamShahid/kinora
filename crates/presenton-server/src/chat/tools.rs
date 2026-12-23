//! `services/chat/tools.py` (`ChatTools`): tool definitions, argument
//! parsing and repair, and execution.

use std::collections::HashMap;
use std::sync::LazyLock;

use presenton_llm::{LlmTool, Tool, ToolCall};
use serde_json::{Map, Value, json};

use crate::chat::memory::ChatMemory;
use crate::chat::repairs::{self, GeneratedAsset};
use crate::chat::ui_edit::{ContentUpdate, Obj, merge_ui_patch};
use crate::chat::{infographic, py, pydantic};
use crate::py::{py_str, py_strip, py_truthy};
use crate::pyjson::dumps_unicode;

const REPEATABLE_READ_TOOLS: [&str; 8] = [
    "getSlideAtIndex",
    "searchSlide",
    "getTemplateSummary",
    "getAvailableLayouts",
    "getAvailableBlocks",
    "getAvailableInfographics",
    "getContentSchemaFromLayoutId",
    "readSourceDocuments",
];
const REPEATED_READ_NOTE_AFTER: i64 = 2;
const CHART_INSERT_TOOLS: [&str; 4] = ["addElement", "addComponent", "createComponent", "updateComponent"];

/// `CHART_INSERT_TOOL_FIELDS` (also the table and image fields).
fn insert_field(tool: &str) -> Option<&'static str> {
    match tool {
        "addElement" => Some("element"),
        "addComponent" | "createComponent" | "updateComponent" => Some("component"),
        _ => None,
    }
}

fn json_object_string_fields(tool: &str) -> &'static [&'static str] {
    match tool {
        "addNewSlideLayout" | "saveSlide" | "updateSlide" => &["content"],
        "addElement" | "updateElement" => &["element"],
        "addComponent" | "createComponent" | "updateComponent" => &["component"],
        _ => &[],
    }
}

fn load_defs(text: &str) -> Vec<Tool> {
    serde_json::from_str::<Vec<Value>>(text)
        .unwrap_or_default()
        .into_iter()
        .map(|t| Tool {
            name: t["name"].as_str().unwrap_or_default().to_owned(),
            description: t["description"].as_str().unwrap_or_default().to_owned(),
            strict: t["strict"].as_bool().unwrap_or(false),
            schema: Some(t["schema"].clone()),
        })
        .collect()
}

static STANDARD_TOOLS: LazyLock<Vec<Tool>> = LazyLock::new(|| load_defs(include_str!("data/tools_standard.json")));
static SMART_TOOLS: LazyLock<Vec<Tool>> = LazyLock::new(|| load_defs(include_str!("data/tools_smart.json")));

/// `_normalize_tool_argument_value`.
fn normalize_arg(v: Value) -> Value {
    match v {
        Value::String(s) if py_strip(&s).to_lowercase() == "null" => Value::Null,
        Value::Array(a) => Value::Array(a.into_iter().map(normalize_arg).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, normalize_arg(v))).collect()),
        other => other,
    }
}

/// `_jsonish_candidates`.
fn jsonish_candidates(value: &str) -> Vec<String> {
    static FENCE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?is)```(?:json|javascript|js)?\s*(.*?)```").expect("regex"));
    let stripped = py_strip(value);
    if stripped.is_empty() {
        return Vec::new();
    }
    let mut candidates = vec![stripped.to_owned()];
    if let Some(c) = FENCE.captures(stripped) {
        candidates.push(py_strip(&c[1]).to_owned());
    }
    for (open, close) in [('{', '}'), ('[', ']')] {
        if let (Some(s), Some(e)) = (stripped.find(open), stripped.rfind(close))
            && e > s
        {
            candidates.push(py_strip(&stripped[s..=e]).to_owned());
        }
    }
    let mut unique: Vec<String> = Vec::new();
    for c in candidates {
        if !c.is_empty() && !unique.contains(&c) {
            unique.push(c);
        }
    }
    unique
}

/// `_loads_jsonish`.
fn loads_jsonish(value: &str) -> Result<Value, String> {
    let mut last = None;
    for c in jsonish_candidates(value) {
        match py::loads_lenient(&c) {
            Ok(v) => return Ok(v),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| "JSON value is empty.".into()))
}

/// `_parse_args`.
fn parse_args(arguments: Option<&str>) -> Result<Map<String, Value>, String> {
    let Some(text) = arguments.filter(|a| !a.is_empty()) else { return Ok(Map::new()) };
    match normalize_arg(loads_jsonish(text)?) {
        Value::Object(m) => Ok(m),
        _ => Err("Tool arguments must be a JSON object.".into()),
    }
}

/// `_repair_json_object_string_fields`.
fn repair_json_fields(tool: &str, args: &Map<String, Value>) -> (Map<String, Value>, Vec<String>) {
    let mut repaired = args.clone();
    let mut notes = Vec::new();
    for field in json_object_string_fields(tool) {
        match repaired.get(*field) {
            Some(v @ Value::Object(_)) => {
                let s = dumps_unicode(v);
                repaired.insert((*field).into(), Value::String(s));
                notes.push(format!("Converted {field} from object to JSON string."));
            }
            Some(Value::String(s)) => {
                if let Ok(parsed @ Value::Object(_)) = loads_jsonish(s) {
                    let canonical = dumps_unicode(&parsed);
                    if &canonical != s {
                        repaired.insert((*field).into(), Value::String(canonical));
                        notes.push(format!("Repaired JSON string field {field}."));
                    }
                }
            }
            _ => {}
        }
    }
    (repaired, notes)
}

/// `_build_tool_recovery`.
#[must_use]
pub fn build_tool_recovery(tool: &str, args: Option<&Map<String, Value>>, error: &str) -> Value {
    let e = error.to_lowercase();
    let mut guidance: Vec<String> = Vec::new();
    let mut expected = Map::new();
    let mut retryable = true;
    let json_fields = json_object_string_fields(tool);
    if !CHART_INSERT_TOOLS.contains(&tool) && json_fields.is_empty() {
        guidance.push("Review the tool schema and retry with corrected arguments.".into());
    }
    if e.contains("reusable block available") {
        guidance.push(
            "Use getAvailableBlocks with includeFullContent=true for the returned block_id, adapt that component JSON, then retry with addComponent/createComponent and sourceBlockId."
                .into(),
        );
        expected.insert(
            "block_workflow".into(),
            json!({
                "discovery": {"tool": "getAvailableBlocks", "arguments": {"blockId": "returned block_id", "includeFullContent": true}},
                "insert": {"tool": "addComponent", "arguments": {"component": "JSON string adapted from returned block.component", "sourceBlockId": "returned block_id"}},
            }),
        );
    }
    if !json_fields.is_empty() {
        guidance.push(format!("Ensure {} is a JSON-serialized object string, not prose.", json_fields.join(", ")));
        expected.insert("json_object_string_fields".into(), json!(json_fields));
    }
    if e.contains("chart elements must include numeric data") {
        guidance.push("For chart elements include categories and series with numeric values before retrying.".into());
        expected.insert(
            "chart".into(),
            json!({"type": "chart", "chart_type": "bar", "categories": ["Label A", "Label B"], "series": [{"name": "Series name", "values": [1, 2]}]}),
        );
    }
    if e.contains("table elements must include") {
        guidance.push("For table elements include columns or headers plus rows before retrying.".into());
        expected.insert(
            "table".into(),
            json!({"type": "table", "columns": ["Name", "Age", "Department"], "rows": [["Ghanshyam", "30", "QA"], ["Sudeep", "33", "AI"]]}),
        );
    }
    if e.contains("image elements must include") {
        guidance.push("For image elements call generateAssets first, then include the returned URL as data before retrying.".into());
        expected.insert("image".into(), json!({"type": "image", "data": "/app_data/images/generated.png", "is_icon": false}));
    }
    if e.contains("validation error") {
        guidance.push(
            "Use the field names and aliases from the tool schema, include required nullable fields as null, and remove unsupported keys."
                .into(),
        );
    }
    if e.contains("json") || e.contains("expecting value") {
        guidance.push("Return valid JSON only for tool arguments; avoid Markdown fences in tool-call arguments.".into());
    }
    if e.contains("no slide found") || e.contains("was not found") {
        guidance.push(
            "Inspect the deck with getSlideAtIndex or searchSlide and retry with the returned slide index, componentId, or elementPath."
                .into(),
        );
    }
    if e.contains("unsupported tool") {
        retryable = false;
        guidance = vec!["Choose one of the available tool names from the current tool definitions.".into()];
    }
    if guidance.is_empty() {
        guidance.push("Fix the arguments based on the error and retry once.".into());
    }
    let mut r = Map::new();
    r.insert("retryable".into(), json!(retryable));
    r.insert(
        "message".into(),
        json!(if retryable { "Repair the tool arguments before retrying." } else { "Do not retry this exact tool call." }),
    );
    r.insert("guidance".into(), json!(guidance));
    if !expected.is_empty() {
        r.insert("expected".into(), Value::Object(expected));
    }
    if let Some(args) = args {
        let mut keys: Vec<&String> = args.keys().collect();
        keys.sort();
        r.insert("received_keys".into(), json!(keys));
    }
    Value::Object(r)
}

fn validate(model: &str, args: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    pydantic::validate(model, &Value::Object(args.clone())).map_err(|e| e.0)
}

fn opt_str<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    m.get(k).and_then(Value::as_str)
}

fn opt_i64(m: &Map<String, Value>, k: &str) -> Option<i64> {
    m.get(k).and_then(Value::as_i64)
}

/// `ChatTools`.
pub struct ChatTools {
    pub memory: ChatMemory,
    turn_user_message: String,
    generated_assets: Vec<GeneratedAsset>,
    read_counts: HashMap<(String, String), i64>,
}

impl ChatTools {
    #[must_use]
    pub fn new(memory: ChatMemory) -> Self {
        Self { memory, turn_user_message: String::new(), generated_assets: Vec::new(), read_counts: HashMap::new() }
    }

    /// `set_turn_context`.
    pub fn set_turn_context(&mut self, user_message: &str) {
        user_message.clone_into(&mut self.turn_user_message);
        self.generated_assets.clear();
        self.read_counts.clear();
    }

    /// `get_tool_definitions` (+ `build_chat_llm_tools`).
    #[must_use]
    pub fn llm_tools(&self) -> Vec<LlmTool> {
        let defs = if self.memory.presentation_type == "smart" { &*SMART_TOOLS } else { &*STANDARD_TOOLS };
        defs.iter().cloned().map(LlmTool::Function).collect()
    }

    fn count_read(&mut self, tool: &str, args: &Map<String, Value>) -> i64 {
        let key = (tool.to_owned(), py::dumps_sorted(&Value::Object(args.clone())));
        let n = self.read_counts.entry(key).or_insert(0);
        *n += 1;
        *n
    }

    fn known(name: &str) -> bool {
        matches!(
            name,
            "addOutline"
                | "updateOutline"
                | "deleteOutline"
                | "addNewSlide"
                | "addNewSlideLayout"
                | "getTemplateSummary"
                | "getSmartPresentationContext"
                | "readSourceDocuments"
                | "searchSlide"
                | "getSlideAtIndex"
                | "getAvailableLayouts"
                | "getAvailableBlocks"
                | "getAvailableInfographics"
                | "getContentSchemaFromLayoutId"
                | "generateAssets"
                | "saveSlide"
                | "updateSlide"
                | "deleteSlide"
                | "addElement"
                | "addInfographic"
                | "updateElement"
                | "deleteElement"
                | "addComponent"
                | "createComponent"
                | "updateComponent"
                | "deleteComponent"
        )
    }

    /// `execute_tool_call`.
    pub async fn execute_tool_call(&mut self, call: &ToolCall) -> Value {
        let name = call.name.as_str();
        if !Self::known(name) {
            return json!({
                "ok": false,
                "tool": name,
                "error": format!("Unsupported tool: {name}"),
                "recovery": {
                    "retryable": false,
                    "message": "Use one of the available chat tools.",
                    "guidance": ["Choose a tool from the tool definitions."],
                },
            });
        }
        let mut parsed: Option<Map<String, Value>> = None;
        let mut notes: Vec<String> = Vec::new();
        let outcome: Result<Value, String> = async {
            let args = parse_args(call.arguments.as_deref())?;
            let (args, repair_notes) = self.repair_tool_args(name, &args);
            notes = repair_notes;
            parsed = Some(args.clone());
            let result = match self.dispatch(name, &args).await {
                Ok(r) => r,
                Err(first) => {
                    // `MAX_TOOL_REPAIR_RETRIES` is 1: one repaired retry.
                    let (retry_args, retry_notes) = self.repair_tool_args(name, &args);
                    if retry_notes.is_empty() || py::dumps_sorted(&Value::Object(args.clone())) == py::dumps_sorted(&Value::Object(retry_args.clone())) {
                        return Err(first);
                    }
                    notes.extend(retry_notes);
                    parsed = Some(retry_args.clone());
                    self.dispatch(name, &retry_args).await?
                }
            };
            if name == "generateAssets" {
                repairs::remember_assets(&result, &mut self.generated_assets);
            }
            Ok(result)
        }
        .await;
        match outcome {
            Ok(result) => {
                let args = parsed.unwrap_or_default();
                let mut response = Map::new();
                response.insert("ok".into(), json!(true));
                response.insert("tool".into(), json!(name));
                response.insert("result".into(), result);
                if REPEATABLE_READ_TOOLS.contains(&name) {
                    let repeats = self.count_read(name, &args);
                    if repeats > REPEATED_READ_NOTE_AFTER {
                        response.insert(
                            "note".into(),
                            json!(format!(
                                "This exact read has run {repeats} times this turn and the deck has not changed since. Use the paths and ids in this result and make the edit now instead of reading again."
                            )),
                        );
                    }
                } else if !(name.starts_with("get") || name.starts_with("search") || name.starts_with("read")) {
                    self.read_counts.clear();
                }
                if !notes.is_empty() {
                    response.insert("repair".into(), json!({"applied": true, "notes": notes}));
                }
                Value::Object(response)
            }
            Err(error) => {
                tracing::warn!("Chat tool failed: {name}");
                json!({
                    "ok": false,
                    "tool": name,
                    "error": error,
                    "repair": {"attempted": !notes.is_empty(), "notes": notes},
                    "recovery": build_tool_recovery(name, parsed.as_ref(), &error),
                })
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn dispatch(&mut self, name: &str, args: &Map<String, Value>) -> Result<Value, String> {
        let mem = &self.memory;
        match name {
            "searchSlide" => {
                let p = validate("SearchSlidesInput", args)?;
                let query = opt_str(&p, "query").unwrap_or_default();
                let results = mem.search(query, opt_i64(&p, "limit").unwrap_or(5)).await?;
                Ok(json!({"query": query, "count": results.len(), "results": results}))
            }
            "getSlideAtIndex" => {
                let mut normalized = args.clone();
                normalized.entry("includeFullContent").or_insert(json!(false));
                let p = validate("GetSlideAtIndexInput", &normalized)?;
                let index = opt_i64(&p, "index").unwrap_or(0);
                let full = p.get("include_full_content").and_then(Value::as_bool).unwrap_or(false);
                let path = opt_str(&p, "element_path");
                let cid = opt_str(&p, "component_id");
                let offset = opt_i64(&p, "element_offset").filter(|o| *o != 0).unwrap_or(0);
                let limit = opt_i64(&p, "element_limit").filter(|l| *l != 0).unwrap_or(30);
                let slide = mem.get_slide_at_index(index, full, path, cid, offset, limit).await?;
                if slide.is_none() && index > 0 {
                    let fallback = index - 1;
                    if let Some(s) = mem.get_slide_at_index(fallback, full, path, cid, offset, limit).await? {
                        return Ok(json!({
                            "found": true,
                            "slide": s,
                            "requested_index": index,
                            "resolved_index": fallback,
                            "note": format!("No slide found at requested index; returned one-based fallback at index {fallback}."),
                        }));
                    }
                }
                Ok(match slide {
                    Some(s) => json!({"found": true, "slide": s}),
                    None => json!({"found": false, "message": format!("No slide found at index {index}.")}),
                })
            }
            "addOutline" => {
                let p = validate("AddOutlineInput", args)?;
                mem.add_outline(opt_str(&p, "content").unwrap_or_default(), opt_i64(&p, "index")).await
            }
            "updateOutline" => {
                let p = validate("UpdateOutlineInput", args)?;
                mem.update_outline(opt_i64(&p, "index").unwrap_or(0), opt_str(&p, "content").unwrap_or_default()).await
            }
            "deleteOutline" => {
                let p = validate("DeleteOutlineInput", args)?;
                mem.delete_outline(opt_i64(&p, "index").unwrap_or(0)).await
            }
            "addNewSlide" => {
                let p = validate("AddNewSlideInput", args)?;
                mem.add_blank_slide(opt_i64(&p, "index")).await
            }
            "getAvailableLayouts" => {
                let layouts = mem.get_available_layouts().await?;
                Ok(json!({"count": layouts.len(), "layouts": layouts}))
            }
            "getAvailableBlocks" => {
                let p = validate("GetAvailableBlocksInput", args)?;
                mem.get_available_blocks(
                    opt_str(&p, "query"),
                    opt_str(&p, "layout_id"),
                    opt_str(&p, "element_type"),
                    opt_str(&p, "block_id"),
                    p.get("include_full_content").and_then(Value::as_bool).unwrap_or(false),
                    opt_i64(&p, "max_results").unwrap_or(20),
                )
                .await
            }
            "getTemplateSummary" => {
                let outline = self.presentation_outline().await?;
                let layouts = mem.get_available_layouts().await?;
                let theme = mem.get_template_theme().await?;
                Ok(json!({
                    "outline": outline,
                    "available_layouts": {"count": layouts.len(), "layouts": layouts},
                    "theme": theme,
                    "message": "Template summary fetched successfully.",
                }))
            }
            "getSmartPresentationContext" => {
                let p = validate("GetSmartPresentationContextInput", args)?;
                mem.get_smart_presentation_context(
                    p.get("include_slide_html").and_then(Value::as_bool).unwrap_or(false),
                    opt_i64(&p, "max_html_chars_per_slide").unwrap_or(0),
                )
                .await
            }
            "readSourceDocuments" => {
                let p = validate("ReadSourceDocumentsInput", args)?;
                mem.read_source_documents(opt_str(&p, "query"), opt_i64(&p, "max_chars")).await
            }
            "getContentSchemaFromLayoutId" => {
                let p = validate("GetContentSchemaFromLayoutIdInput", args)?;
                let layout_id = opt_str(&p, "layout_id").unwrap_or_default();
                Ok(match mem.get_content_schema_from_layout_id(layout_id).await? {
                    Some(schema) => json!({"found": true, "layout_id": layout_id, "content_schema": schema}),
                    None => json!({"found": false, "layout_id": layout_id, "message": "Layout schema not found for the provided layout id."}),
                })
            }
            "deleteSlide" => {
                let p = validate("DeleteSlideInput", args)?;
                mem.delete_slide(opt_i64(&p, "index").unwrap_or(0)).await
            }
            "saveSlide" => Box::pin(self.save_slide(args)).await,
            "addNewSlideLayout" | "updateSlide" => {
                let model = if name == "updateSlide" { "UpdateSlideInput" } else { "AddNewSlideLayoutInput" };
                let p = validate(model, &stringify_content(args))?;
                let mut next = Map::new();
                next.insert("content".into(), p.get("content").cloned().unwrap_or(Value::Null));
                next.insert("layoutId".into(), p.get("layout_id").cloned().unwrap_or(Value::Null));
                next.insert("index".into(), p.get("index").cloned().unwrap_or(Value::Null));
                next.insert("replaceOldSlideAtIndex".into(), json!(name == "updateSlide"));
                Box::pin(self.save_slide(&next)).await
            }
            "generateAssets" => {
                let p = validate("GenerateAssetsInput", args)?;
                let mut out = Vec::new();
                for (index, asset) in p.get("assets").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
                    let kind = asset.get("kind").and_then(Value::as_str).unwrap_or("image");
                    let prompt = asset.get("prompt").and_then(Value::as_str).unwrap_or_default();
                    let url = if kind == "image" { mem.generate_image(prompt).await? } else { mem.generate_icon(prompt).await? };
                    out.push(json!({"index": index, "kind": kind, "prompt": prompt, "url": url}));
                }
                let message = format!("Generated {} asset(s).", out.len());
                Ok(json!({"count": out.len(), "assets": out, "message": message}))
            }
            "getAvailableInfographics" => {
                let p = validate("GetAvailableInfographicsInput", args)?;
                let found = infographic::search(opt_str(&p, "infographic_type"), opt_str(&p, "query"));
                let message = if found.is_empty() { "No supported infographic matched that search." } else { "Supported editable infographics returned successfully." };
                Ok(json!({"count": found.len(), "infographics": found, "message": message}))
            }
            "addElement" => {
                let p = validate("AddElementInput", args)?;
                let element = parse_object_arg(opt_str(&p, "element").unwrap_or_default(), "'element' must be a JSON object.")?;
                self.require_reusable_block_first(&Value::Object(element.clone()), None, "addElement").await?;
                self.memory.add_slide_ui_element(opt_i64(&p, "index").unwrap_or(0), &element, opt_str(&p, "component_id"), opt_i64(&p, "insert_index")).await
            }
            "addInfographic" => self.add_infographic(args).await,
            "updateElement" => self.update_element(args).await,
            "deleteElement" => {
                let p = validate("DeleteSlideElementInput", args)?;
                mem.delete_slide_ui_element(opt_i64(&p, "index").unwrap_or(0), opt_str(&p, "element_path").unwrap_or_default()).await
            }
            "addComponent" | "createComponent" => {
                let p = validate("AddSlideComponentInput", args)?;
                let component = parse_object_arg(opt_str(&p, "component").unwrap_or_default(), "'component' must be a JSON object.")?;
                self.require_reusable_block_first(&Value::Object(component.clone()), opt_str(&p, "source_block_id"), "addComponent").await?;
                self.memory.add_slide_ui_component(opt_i64(&p, "index").unwrap_or(0), &component, opt_i64(&p, "insert_index")).await
            }
            "updateComponent" => {
                let p = validate("UpdateComponentInput", args)?;
                let replacement = match opt_str(&p, "component") {
                    Some(text) => Some(parse_object_arg(text, "'component' must be a JSON object.")?),
                    None => None,
                };
                let ids: Option<Vec<String>> =
                    p.get("component_ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
                mem.update_slide_ui_component(
                    opt_i64(&p, "index").unwrap_or(0),
                    opt_str(&p, "component_id").unwrap_or_default(),
                    Some(opt_str(&p, "action").filter(|a| !a.is_empty()).unwrap_or("update")),
                    ids.as_deref(),
                    p.get("position").and_then(Value::as_object),
                    p.get("size").and_then(Value::as_object),
                    replacement.as_ref(),
                )
                .await
            }
            _ => {
                let p = validate("DeleteSlideComponentInput", args)?;
                mem.delete_slide_ui_component(opt_i64(&p, "index").unwrap_or(0), opt_str(&p, "component_id").unwrap_or_default()).await
            }
        }
    }

    /// `_save_slide`.
    async fn save_slide(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let mem = &self.memory;
        if mem.presentation_type == "smart" {
            let p = validate("SaveSmartSlideInput", args)?;
            return mem
                .save_html_slide(
                    opt_str(&p, "html").unwrap_or_default(),
                    opt_i64(&p, "index").unwrap_or(0),
                    p.get("replace_old_slide_at_index").and_then(Value::as_bool).unwrap_or(false),
                    opt_str(&p, "speaker_note"),
                )
                .await;
        }
        let p = validate("SaveSlideInput", &stringify_content(args))?;
        let content = parse_object_arg(opt_str(&p, "content").unwrap_or_default(), "'content' must be a JSON object.")?;
        mem.save_slide(
            Value::Object(content),
            opt_str(&p, "layout_id").unwrap_or_default(),
            opt_i64(&p, "index").unwrap_or(0),
            p.get("replace_old_slide_at_index").and_then(Value::as_bool).unwrap_or(false),
        )
        .await
    }

    /// `_add_infographic`.
    async fn add_infographic(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let p = validate("AddInfographicInput", args)?;
        let t = opt_str(&p, "infographic_type").unwrap_or_default();
        let data = infographic::normalize_data(t, p.get("data").and_then(Value::as_object).unwrap_or(&Map::new()))?;
        let colors = match p.get("colors") {
            Some(c @ Value::Array(a)) if !a.is_empty() => c.clone(),
            _ if matches!(t, "progress_bar" | "gauge") => json!(["E5E7EB", "2563EB"]),
            _ => json!(["FFFFFF", "536AA2", "647DB8", "7894CF", "8AA8E4", "9DC2ED"]),
        };
        let element = json!({
            "type": "infographic",
            "position": p.get("position").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!({"x": 128, "y": 170})),
            "size": p.get("size").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| infographic::default_size(t)),
            "data": data,
            "colors": colors,
            "text_color": opt_str(&p, "text_color").filter(|c| !c.is_empty()).unwrap_or("111111"),
            "decorative": false,
            "name": t,
        });
        let Value::Object(element) = element else { return Err("Unable to resolve the infographic destination slide.".into()) };
        let mut created = Value::Null;
        let mut destination = opt_i64(&p, "slide_index");
        if opt_str(&p, "target") == Some("new_slide") {
            created = self.memory.add_blank_slide(destination).await?;
            if !created.get("added").is_some_and(py_truthy) {
                let mut out = created.as_object().cloned().unwrap_or_default();
                out.insert("infographic_added".into(), json!(false));
                return Ok(Value::Object(out));
            }
            destination = created.get("index").and_then(Value::as_i64);
        }
        let Some(destination) = destination else { return Err("Unable to resolve the infographic destination slide.".into()) };
        let result = self.memory.add_slide_ui_element(destination, &element, opt_str(&p, "component_id"), opt_i64(&p, "insert_index")).await?;
        let mut out = result.as_object().cloned().unwrap_or_default();
        let added = out.get("added").is_some_and(py_truthy);
        out.insert("infographic_type".into(), json!(t));
        out.insert("created_slide".into(), created);
        out.insert("infographic_added".into(), json!(added));
        Ok(Value::Object(out))
    }

    /// `_update_slide_element`.
    async fn update_element(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let p = validate("UpdateSlideElementInput", args)?;
        let mut patch: Option<Obj> = match opt_str(&p, "element") {
            Some(text) => Some(parse_object_arg(text, "'element' must be a JSON object.")?),
            None => None,
        };
        let mut style = Obj::new();
        for key in ["font", "alignment", "fill", "stroke"] {
            if let Some(Value::Object(m)) = p.get(key) {
                let kept = drop_none(m);
                if !kept.is_empty() {
                    style.insert(key.into(), Value::Object(kept));
                }
            }
        }
        for key in ["color", "opacity"] {
            if let Some(v) = p.get(key).filter(|v| !v.is_null()) {
                style.insert(key.into(), v.clone());
            }
        }
        if !style.is_empty() {
            let mut merged = patch.unwrap_or_default();
            merge_ui_patch(&mut merged, &style);
            patch = Some(merged);
        }
        let obj = |k: &str| p.get(k).and_then(Value::as_object);
        let chart = obj("chart").map(drop_none);
        let mut vector = obj("vector").map(drop_none);
        if let Some(Value::Object(curve)) = vector.as_mut().and_then(|v| v.get_mut("curve")) {
            *curve = drop_none(curve);
        }
        let infographic_update = obj("infographic").map(drop_none);
        let items = p.get("items").and_then(Value::as_array);
        let update = ContentUpdate {
            text: opt_str(&p, "text"),
            items: items.map(Vec::as_slice),
            table_cell: obj("table_cell"),
            table: obj("table"),
            chart: chart.as_ref(),
            vector: vector.as_ref(),
            infographic: infographic_update.as_ref(),
        };
        self.memory
            .update_slide_ui_element(opt_i64(&p, "index").unwrap_or(0), opt_str(&p, "element_path").unwrap_or_default(), &update, patch.as_ref(), obj("position"), obj("size"))
            .await
    }

    /// `_require_reusable_block_first`.
    async fn require_reusable_block_first(&self, tree: &Value, source_block_id: Option<&str>, primitive_tool: &str) -> Result<(), String> {
        let mut requested: Vec<String> = Vec::new();
        block_prioritized_types(tree, &mut requested);
        if requested.is_empty() {
            return Ok(());
        }
        if let Some(block_id) = source_block_id.filter(|b| !b.is_empty()) {
            let result = self.memory.get_available_blocks(None, None, None, Some(block_id), false, 1).await?;
            let block = result.get("blocks").and_then(Value::as_array).and_then(|b| b.first()).and_then(Value::as_object);
            let Some(block) = block else {
                return Err("sourceBlockId was provided but no matching reusable block was found. Call getAvailableBlocks again and use a returned block_id.".into());
            };
            let types: Vec<String> = block
                .get("element_types")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter(|v| !v.is_null()).map(|v| py_str(v).to_lowercase()).collect())
                .unwrap_or_default();
            if !requested.iter().any(|r| types.contains(r)) {
                return Err("sourceBlockId does not match the table/chart type being inserted. Use a block_id whose element_types include the requested type.".into());
            }
            return Ok(());
        }
        requested.sort();
        for element_type in &requested {
            let result = self.memory.get_available_blocks(None, None, Some(element_type), None, false, 1).await?;
            let Some(block) = result.get("blocks").and_then(Value::as_array).and_then(|b| b.first()).and_then(Value::as_object) else { continue };
            let field = |k: &str| block.get(k).filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
            let (block_id, component_id, layout_id) = (field("block_id"), field("component_id"), field("layout_id"));
            return Err(format!(
                "Reusable block available for {element_type} insertion (block_id='{block_id}', component_id='{component_id}', layout_id='{layout_id}'). Do not use {primitive_tool} to create this as a primitive. Call getAvailableBlocks with that blockId and includeFullContent=true, adapt the returned component JSON with the requested content, then call addComponent/createComponent with sourceBlockId='{block_id}'."
            ));
        }
        Ok(())
    }

    /// `_repair_tool_args`.
    fn repair_tool_args(&self, tool: &str, args: &Map<String, Value>) -> (Map<String, Value>, Vec<String>) {
        let (mut repaired, mut notes) = repair_json_fields(tool, args);
        let Some(field) = insert_field(tool) else { return (repaired, notes) };
        if !repaired.contains_key(field) {
            return (repaired, notes);
        }
        let parse = |r: &Map<String, Value>| repairs::parse_object_field(r.get(field), loads_jsonish);
        // Chart data from the user message.
        let rows = repairs::chart_rows(&self.turn_user_message);
        if !rows.is_empty()
            && let Some(payload) = parse(&repaired)
        {
            let title = repairs::chart_title(&self.turn_user_message);
            let mut v = Value::Object(payload);
            if repairs::inject_chart(&mut v, &rows, &title) {
                repaired.insert(field.into(), json!(dumps_unicode(&v)));
                notes.push("Filled missing chart categories and series.values from the latest user message.".into());
            }
        }
        // Table cells from the user message.
        if let Some((columns, rows)) = repairs::table_from_message(&self.turn_user_message)
            && let Some(payload) = parse(&repaired)
        {
            let mut v = Value::Object(payload);
            if repairs::inject_table(&mut v, &columns, &rows) {
                repaired.insert(field.into(), json!(dumps_unicode(&v)));
                notes.push("Filled missing table headers/columns and rows from the latest user message.".into());
            }
        }
        // Image URLs generated earlier in the turn.
        if let Some(payload) = parse(&repaired) {
            let mut v = Value::Object(payload);
            if repairs::inject_image(&mut v, &self.generated_assets, &self.memory.state.config.app_data_dir) {
                repaired.insert(field.into(), json!(dumps_unicode(&v)));
                notes.push("Filled missing image data from the generated asset URL in this turn.".into());
            }
        }
        (repaired, notes)
    }

    /// `_get_presentation_outline`.
    async fn presentation_outline(&self) -> Result<Value, String> {
        let Some(outline) = self.memory.get_outline().await?.filter(Value::is_object) else {
            return Ok(json!({"found": false, "message": "Presentation outline is not available in memory yet.", "sections": []}));
        };
        let Some(slides) = outline.get("slides").and_then(Value::as_array).filter(|s| !s.is_empty()) else {
            return Ok(json!({"found": false, "message": "Presentation outline exists but has no slides.", "sections": []}));
        };
        let sections: Vec<Value> = slides
            .iter()
            .enumerate()
            .map(|(position, slide)| {
                let mut index = i64::try_from(position).unwrap_or(0);
                let mut content = String::new();
                match slide {
                    Value::Object(m) => {
                        if let Some(i) = m.get("index").and_then(Value::as_i64) {
                            index = i;
                        }
                        match m.get("content") {
                            Some(Value::String(s)) => content.clone_from(s),
                            None | Some(Value::Null) => {}
                            Some(other) => content = dumps_unicode(other),
                        }
                    }
                    Value::String(s) => content.clone_from(s),
                    _ => {}
                }
                let title = crate::chat::memory::markdown_title(&content)
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| format!("Slide {}", index + 1));
                json!({"index": index, "slide_number": index + 1, "title": title})
            })
            .collect();
        Ok(json!({
            "found": true,
            "slide_count": sections.len(),
            "sections": sections,
            "source": outline.get("source").cloned().unwrap_or(json!("memory")),
        }))
    }

    /// The user message of the current turn (used by the insert repairs).
    #[must_use]
    pub fn turn_user_message(&self) -> &str {
        &self.turn_user_message
    }
}

fn stringify_content(args: &Map<String, Value>) -> Map<String, Value> {
    let mut out = args.clone();
    if let Some(v @ Value::Object(_)) = out.get("content") {
        let s = dumps_unicode(v);
        out.insert("content".into(), Value::String(s));
    }
    out
}

/// A JSON-object string argument: `dirtyjson.loads` then `json.loads`,
/// round-tripped through JSON.
fn parse_object_arg(text: &str, not_object: &str) -> Result<Obj, String> {
    match py::loads_lenient(text)? {
        Value::Object(m) => Ok(m),
        _ => Err(not_object.into()),
    }
}

/// `model_dump(exclude_none=True)` of a flat model.
fn drop_none(m: &Obj) -> Obj {
    m.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// `_block_prioritized_element_types` (first-seen order).
fn block_prioritized_types(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(t)) = m.get("type") {
                let n = py_strip(t).to_lowercase();
                if (n == "chart" || n == "table") && !out.contains(&n) {
                    out.push(n);
                }
            }
            for x in m.values() {
                block_prioritized_types(x, out);
            }
        }
        Value::Array(a) => {
            for x in a {
                block_prioritized_types(x, out);
            }
        }
        _ => {}
    }
}

