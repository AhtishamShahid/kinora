//! ComfyUI workflows (`generate_image_comfyui` and helpers): inject the
//! prompt, target size and fresh seeds, submit, poll history, download.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::errors::{self, Failure};
use super::{ImageError, ImageGenerator, generic, target_pixels};
use crate::outbound;
use crate::py::py_truthy;

const SEED_SOURCE_VALUE_KEYS: &[&str] = &["value", "int", "integer", "number"];
const PREFERRED_KEYS: &[&str] = &["text", "value", "prompt", "string", "content", "instruction", "input", "query"];
const IGNORE_KEYS: &[&str] =
    &["filename_prefix", "ckpt_name", "clip_name", "vae_name", "unet_name", "sampler_name", "scheduler", "type", "device", "model", "lora_name"];
const POLL_INTERVAL: Duration = Duration::from_secs(4);
const TIMEOUT: Duration = Duration::from_mins(50);

/// Python `str()` of a JSON scalar used as a node id.
fn id_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

fn escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn has_inputs(v: &Value) -> bool {
    v.get("inputs").is_some_and(Value::is_object)
}

/// `_build_comfyui_node_index`: node id → JSON pointer, in Python's order
/// (a re-assigned id keeps its first position).
#[must_use]
pub fn node_index(workflow: &Value) -> Map<String, Value> {
    fn walk(v: &Value, ptr: &str, index: &mut Map<String, Value>) {
        match v {
            Value::Object(o) => {
                if has_inputs(v)
                    && let Some(id) = o.get("id").filter(|i| !i.is_null())
                {
                    index.insert(id_str(id), json!(ptr));
                }
                for (k, child) in o {
                    let child_ptr = format!("{ptr}/{}", escape(k));
                    if child.is_object() && has_inputs(child) {
                        index.insert(k.clone(), json!(child_ptr));
                    }
                    walk(child, &child_ptr, index);
                }
            }
            Value::Array(a) => {
                for (i, child) in a.iter().enumerate() {
                    walk(child, &format!("{ptr}/{i}"), index);
                }
            }
            _ => {}
        }
    }
    let mut index = Map::new();
    walk(workflow, "", &mut index);
    index
}

fn is_int(v: &Value) -> bool {
    matches!(v, Value::Bool(_)) || v.as_i64().is_some() || v.as_u64().is_some()
}

/// `_is_comfyui_link`: `[node id, output index]`.
fn is_link(v: &Value) -> bool {
    v.as_array().is_some_and(|a| a.len() >= 2 && (a[0].is_string() || is_int(&a[0])) && is_int(&a[1]))
}

fn normalize_key(k: &str) -> String {
    k.trim().replace(['-', ' '], "_").to_lowercase()
}

fn is_seed_key(k: &str) -> bool {
    let n = normalize_key(k).replace('_', "");
    n.ends_with("seed")
}

fn is_seed_value(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.is_i64() || n.is_u64(),
        Value::String(s) => {
            let raw = s.trim();
            let digits = raw.strip_prefix('-').unwrap_or(raw);
            // `str.isdigit` also accepts other Unicode digits; ASCII is what workflows hold.
            !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
        }
        _ => false,
    }
}

fn node_inputs<'a>(workflow: &'a mut Value, index: &Map<String, Value>, id: &str) -> Option<&'a mut Map<String, Value>> {
    let ptr = index.get(id)?.as_str()?;
    workflow.pointer_mut(ptr)?.get_mut("inputs")?.as_object_mut()
}

/// `_inject_prompt_into_workflow`.
pub fn inject_prompt(workflow: &mut Value, prompt: &str) -> Result<(), String> {
    let index = node_index(workflow);
    let titled: Vec<String> = index
        .iter()
        .filter(|(_, ptr)| {
            let node = ptr.as_str().and_then(|p| workflow.pointer(p));
            let title = node.and_then(|n| n.get("_meta")).and_then(|m| m.get("title"));
            let title = match title {
                None | Some(Value::Null) => String::new(),
                Some(t) => id_str(t),
            };
            title.trim().to_lowercase() == "input prompt"
        })
        .map(|(id, _)| id.clone())
        .collect();
    if titled.is_empty() {
        return Err("Could not find node with title 'Input Prompt'. Rename your prompt node to 'Input Prompt'.".into());
    }
    let mut visited = HashSet::new();
    for id in titled {
        if try_set(workflow, &index, &id, prompt, &mut visited) {
            return Ok(());
        }
    }
    Err("Found 'Input Prompt', but no writable prompt string field was found directly or through linked nodes.".into())
}

fn try_set(workflow: &mut Value, index: &Map<String, Value>, id: &str, prompt: &str, visited: &mut HashSet<String>) -> bool {
    if !visited.insert(id.to_owned()) {
        return false;
    }
    let Some(inputs) = node_inputs(workflow, index, id) else { return false };
    if let Some(k) = PREFERRED_KEYS.iter().find(|k| inputs.get(**k).is_some_and(Value::is_string)) {
        inputs.insert((*k).to_owned(), json!(prompt));
        return true;
    }
    let candidates: Vec<String> = inputs.iter().filter(|(k, v)| v.is_string() && !IGNORE_KEYS.contains(&k.as_str())).map(|(k, _)| k.clone()).collect();
    if let [only] = candidates.as_slice() {
        inputs.insert(only.clone(), json!(prompt));
        return true;
    }
    let mut targets: Vec<Vec<String>> = Vec::new();
    for v in inputs.values() {
        if is_link(v) {
            targets.push(vec![id_str(&v[0])]);
        } else if let Some(items) = v.as_array() {
            targets.push(items.iter().filter(|i| is_link(i)).map(|i| id_str(&i[0])).collect());
        }
    }
    targets.into_iter().flatten().any(|t| try_set(workflow, index, &t, prompt, visited))
}

/// `_inject_target_size_into_workflow`: the number of latent nodes resized.
pub fn inject_target_size(workflow: &mut Value, size: Option<(f64, f64)>) -> usize {
    let Some((w, h)) = target_pixels(size) else { return 0 };
    let index = node_index(workflow);
    let mut updated = 0;
    for ptr in index.values().filter_map(Value::as_str) {
        let Some(node) = workflow.pointer_mut(ptr) else { continue };
        let class_type = match node.get("class_type") {
            None => String::new(),
            Some(v) => id_str(v),
        };
        let meta_title = node.get("_meta").filter(|m| m.is_object()).and_then(|m| m.get("title")).filter(|t| py_truthy(t));
        let title = meta_title.or_else(|| node.get("title"));
        let is_size_node = title.and_then(Value::as_str).is_some_and(|t| t.trim().to_lowercase() == "image size");
        if !(is_size_node
            || class_type == "EmptySD3LatentImage"
            || class_type.contains("EmptyLatentImage")
            || (class_type.starts_with("Empty") && class_type.contains("LatentImage")))
        {
            continue;
        }
        let Some(inputs) = node.get_mut("inputs").and_then(Value::as_object_mut) else { continue };
        let positive = |v: Option<&Value>| v.and_then(Value::as_i64).is_some_and(|n| n > 0) || v.and_then(Value::as_u64).is_some_and(|n| n > 0);
        if !(positive(inputs.get("width")) && positive(inputs.get("height"))) {
            continue;
        }
        inputs.insert("width".into(), json!(w));
        inputs.insert("height".into(), json!(h));
        updated += 1;
    }
    updated
}

/// Every node-like object (one with an `inputs` object), in walk order.
fn collect(v: &Value, ptr: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            if has_inputs(v) {
                out.push(ptr.to_owned());
            }
            for (k, child) in o {
                collect(child, &format!("{ptr}/{}", escape(k)), out);
            }
        }
        Value::Array(a) => {
            for (i, child) in a.iter().enumerate() {
                collect(child, &format!("{ptr}/{i}"), out);
            }
        }
        _ => {}
    }
}

/// `_inject_random_seeds_into_workflow`: the number of seeds changed.
pub fn inject_random_seeds(workflow: &mut Value, mut seed: impl FnMut() -> u64) -> usize {
    let index = node_index(workflow);
    let mut nodes = Vec::new();
    collect(workflow, "", &mut nodes);
    let mut done: HashSet<(String, String)> = HashSet::new();
    let mut count = 0;
    let mut randomize = |workflow: &mut Value, inputs_ptr: &str, key: &str, done: &mut HashSet<(String, String)>| -> bool {
        let marker = (inputs_ptr.to_owned(), key.to_owned());
        if done.contains(&marker) {
            return false;
        }
        let Some(inputs) = workflow.pointer_mut(inputs_ptr).and_then(Value::as_object_mut) else { return false };
        let Some(value) = inputs.get(key) else { return false };
        if !is_seed_value(value) {
            return false;
        }
        let new = seed();
        let replacement = if value.is_string() { json!(new.to_string()) } else { json!(new) };
        inputs.insert(key.to_owned(), replacement);
        done.insert(marker);
        count += 1;
        true
    };
    for node_ptr in nodes {
        let inputs_ptr = format!("{node_ptr}/inputs");
        let entries: Vec<(String, Value)> = match workflow.pointer(&inputs_ptr).and_then(Value::as_object) {
            Some(i) => i.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            None => continue,
        };
        for (key, value) in entries {
            if !is_seed_key(&key) {
                continue;
            }
            if !is_link(&value) {
                randomize(workflow, &inputs_ptr, &key, &mut done);
                continue;
            }
            let Some(source_ptr) = index.get(&id_str(&value[0])).and_then(Value::as_str) else { continue };
            let source_inputs = format!("{source_ptr}/inputs");
            let Some(source) = workflow.pointer(&source_inputs).and_then(Value::as_object) else { continue };
            let seed_keys: Vec<String> = source.keys().filter(|k| is_seed_key(k)).cloned().collect();
            let candidates: Vec<String> = source
                .iter()
                .filter(|(k, v)| SEED_SOURCE_VALUE_KEYS.contains(&normalize_key(k).as_str()) && is_seed_value(v))
                .map(|(k, _)| k.clone())
                .collect();
            let mut updated = false;
            for k in &seed_keys {
                updated = randomize(workflow, &source_inputs, k, &mut done) || updated;
            }
            if !updated && let [only] = candidates.as_slice() {
                randomize(workflow, &source_inputs, only, &mut done);
            }
        }
    }
    count
}

fn comfy_error(status: u16, body: &str, operation: &str) -> ImageError {
    errors::normalize(&Failure::response(status, body), "ComfyUI", operation)
}

fn invalid_response() -> ImageError {
    comfy_error(502, "invalid_response", "request")
}

/// `generate_image_comfyui`.
pub(super) async fn generate(g: &ImageGenerator, prompt: &str, size: Option<(f64, f64)>) -> Result<Option<String>, ImageError> {
    let url = g.settings().get("COMFYUI_URL").filter(|u| !u.is_empty()).ok_or_else(|| generic("COMFYUI_URL environment variable is not set"))?;
    let workflow_json = g
        .settings()
        .get("COMFYUI_WORKFLOW")
        .filter(|w| !w.is_empty())
        .ok_or_else(|| generic("COMFYUI_WORKFLOW environment variable is not set. Please provide a ComfyUI workflow JSON."))?;
    let url = url.trim_end_matches('/');
    let mut workflow: Value = serde_json::from_str(&workflow_json).map_err(|e| generic(format!("Invalid workflow JSON: {e}")))?;
    if !workflow.is_object() {
        return Err(generic("'list' object has no attribute 'items'"));
    }
    inject_prompt(&mut workflow, prompt).map_err(generic)?;
    let resized = inject_target_size(&mut workflow, size);
    if size.is_some() {
        if resized > 0 {
            tracing::info!("ComfyUI workflow size set to {} in {resized} latent node(s)", super::desired_size(size));
        } else {
            tracing::info!("ComfyUI workflow has no editable latent width/height inputs; using workflow defaults");
        }
    }
    let seeds = inject_random_seeds(&mut workflow, rand::random::<u64>);
    if seeds > 0 {
        tracing::info!("Randomized {seeds} ComfyUI seed input(s) before submission");
    }

    let prompt_id = submit(g.http(), url, workflow).await?;
    let history = wait_for_completion(g.http(), url, &prompt_id).await?;
    download(g, url, &history, &prompt_id).await
}

fn send_err(e: &reqwest::Error) -> ImageError {
    errors::normalize(&Failure::transport(e), "image provider", "image generation")
}

/// `_submit_comfyui_workflow`: the prompt id.
async fn submit(http: &reqwest::Client, url: &str, workflow: Value) -> Result<String, ImageError> {
    let payload = json!({ "prompt": workflow, "client_id": uuid::Uuid::new_v4().hyphenated().to_string() });
    let resp = http
        .post(outbound::url(&format!("{url}/prompt")).as_ref())
        .json(&payload)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| send_err(&e))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|e| send_err(&e))?;
    if status != 200 {
        return Err(comfy_error(status, &text, "image generation"));
    }
    let data: Value = serde_json::from_str(&text).map_err(|e| super::invalid_json(&e))?;
    let prompt_id = match data.get("prompt_id") {
        Some(v) if py_truthy(v) && data.is_object() => id_str(v),
        _ => return Err(invalid_response()),
    };
    tracing::info!("ComfyUI workflow submitted. Prompt ID: {prompt_id}");
    Ok(prompt_id)
}

/// `_wait_for_comfyui_completion`: the history document once done.
async fn wait_for_completion(http: &reqwest::Client, url: &str, prompt_id: &str) -> Result<Value, ImageError> {
    let start = Instant::now();
    loop {
        if start.elapsed() > TIMEOUT {
            return Err(generic("ComfyUI workflow timed out"));
        }
        tokio::time::sleep(POLL_INTERVAL).await;
        let resp = http
            .get(outbound::url(&format!("{url}/history/{prompt_id}")).as_ref())
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| send_err(&e))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| send_err(&e))?;
        if status != 200 {
            return Err(comfy_error(status, &text, "image generation"));
        }
        let data: Value = serde_json::from_str(&text).map_err(|e| super::invalid_json(&e))?;
        if !data.is_object() {
            return Err(invalid_response());
        }
        if let Some(execution) = data.get(prompt_id) {
            if let Some(status) = execution.get("status") {
                if status.get("error").is_some() || status.get("status_str").and_then(Value::as_str) == Some("error") {
                    return Err(errors::provider_exception(
                        422,
                        "ComfyUI could not execute the workflow. Check the configured workflow and required models.",
                        "provider_request_rejected",
                        false,
                    ));
                }
                if status.get("completed").is_some_and(py_truthy) {
                    tracing::info!("ComfyUI workflow completed successfully");
                    return Ok(data);
                }
            }
            if execution.get("outputs").is_some_and(py_truthy) {
                tracing::info!("ComfyUI workflow completed (outputs found)");
                return Ok(data);
            }
        }
        tracing::info!("Waiting for ComfyUI workflow... ({}s)", start.elapsed().as_secs());
    }
}

/// `_download_comfyui_image`: the first output image, saved.
async fn download(g: &ImageGenerator, url: &str, history: &Value, prompt_id: &str) -> Result<Option<String>, ImageError> {
    let http = g.http();
    let outputs = history[prompt_id].get("outputs").cloned().unwrap_or_else(|| json!({}));
    let Some(outputs) = outputs.as_object().filter(|o| !o.is_empty()) else {
        return Err(generic("No outputs found in ComfyUI response"));
    };
    for node_output in outputs.values() {
        let Some(images) = node_output.get("images").and_then(Value::as_array) else { continue };
        let Some(info) = images.first() else { continue };
        let filename = info.get("filename").map(id_str).ok_or_else(|| generic("'filename'"))?;
        let subfolder = info.get("subfolder").filter(|s| py_truthy(s)).map(id_str);
        let mut params = vec![("filename", filename.clone()), ("type", "output".to_owned())];
        if let Some(s) = subfolder {
            params.push(("subfolder", s));
        }
        let resp = http
            .get(outbound::url(&format!("{url}/view")).as_ref())
            .query(&params)
            .timeout(Duration::from_mins(1))
            .send()
            .await
            .map_err(|e| send_err(&e))?;
        let status = resp.status().as_u16();
        if status != 200 {
            let text = resp.text().await.unwrap_or_default();
            return Err(comfy_error(status, &text, "image download"));
        }
        let bytes = resp.bytes().await.map_err(|e| send_err(&e))?;
        let ext = if filename.contains('.') { filename.rsplit('.').next().unwrap_or("png") } else { "png" };
        let path = super::new_file(g.output_dir(), ext);
        super::write_file(&path, &bytes).await?;
        tracing::info!("Downloaded image from ComfyUI: {}", path.display());
        return Ok(Some(path.to_string_lossy().into_owned()));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_python_fixture() {
        // tools/ported/make_fixtures.py: the Python injection helpers on the same
        // workflows, with seeds drawn from a counter starting at 1000.
        let f: Value = serde_json::from_str(include_str!("../../tests/fixtures/comfyui.json")).expect("fixture");
        for case in f.as_array().expect("cases") {
            let mut wf = case["workflow"].clone();
            let prompt = inject_prompt(&mut wf, "PROMPT");
            assert_eq!(prompt.err().as_deref(), case["prompt_error"].as_str(), "{case}");
            let size = case["size"].as_array().map(|s| (s[0].as_f64().unwrap_or_default(), s[1].as_f64().unwrap_or_default()));
            assert_eq!(inject_target_size(&mut wf, size) as u64, case["resized"].as_u64().unwrap_or_default(), "{case}");
            let mut next = 999u64;
            let seeds = inject_random_seeds(&mut wf, || {
                next += 1;
                next
            });
            assert_eq!(seeds as u64, case["seeds"].as_u64().unwrap_or_default(), "{case}");
            assert_eq!(wf, case["expected"], "{case}");
        }
    }
}
