# `template_v2` — API for other modules

Rust port of upstream `templates/v2/*` (+ `templates/default_templates.py`
helpers used by generation). Owned by the "template v2" stream. Everything
below is `pub` under `crate::template_v2`. JSON values are
`serde_json::Value` with `preserve_order` (key order == Python dict order).

Status markers: **[done]** implemented and tested, **[wip]** in progress.

## Used by presentation generation (`presentation.py`, chat `memory_layer.py`)

| Python | Rust | Notes |
| --- | --- | --- |
| `templates.v2.schema.get_template_schema(layout_payload)` | `schema::get_template_schema(&Value) -> Result<Value, String>` | `source_file` is always `"template.json"` (no caller passes it). `Err(msg)` == Python `ValueError(msg)`; presentation.py turns it into `400 "Invalid template layout JSON: {msg}"`. Returns `{"source_file","layout_count","layouts":[{"slide","layout_id","schema"}]}`. |
| `templates.v2.schema.get_component_schema(component)` | `schema::get_component_schema(&Value) -> Result<Option<Value>, String>` | |
| `templates.v2.schema.extract_slide_schema_from_layout(layout)` | `schema::extract_slide_schema_from_layout(&Value) -> Result<Value, String>` | takes the `RawSlideLayout` dumped as JSON (`model_dump(mode="json")`). |
| `templates.v2.schema.get_repeated_top_level_group_schema_name(elements)` | `schema::get_repeated_top_level_group_schema_name(&[Value]) -> Option<String>` | |
| `templates.v2.content.infographic_markdown_to_plain_text(v)` | `content::infographic_markdown_to_plain_text(&Value) -> Value` | |
| `templates.v2.content.repeated_child_source_index(i, template_count=, content_count=, center_when_reduced=)` | `content::repeated_child_source_index(index, template_count, content_count, center_when_reduced) -> i64` | Python semantics (incl. `min(index, template_count-1)` going negative when `template_count == 0`). |
| `templates.v2.content.hydrate_repeated_top_level_groups(elements, content, apply_item=f)` | `content::hydrate_repeated_top_level_groups(&[Value], &Value, impl FnMut(Value, &Value) -> Option<Value>) -> Option<Vec<Value>>` | `apply_item` receives a deep copy of the source group; returning `None` aborts (Python can't, but lets callers bail). |
| `templates.v2.theme.template_theme_for_presentation(template_id=, template_name=, template_description=, theme=)` | `theme::template_theme_for_presentation(id: &str, name: &str, description: Option<&str>, theme: Option<&Value>) -> Option<Value>` | `None` unless `theme` is a JSON object. |
| `templates.default_templates.resolve_default_template_id(name)` | `resolve_default_template_id(name: &str, templates_root: &Path) -> Option<String>` | pass `&state.config.templates_dir`. |

## Template creation (used by `routes/template_v2.rs`)

| Python | Rust |
| --- | --- |
| `certified_generation.generate_slide_layout(raw, index, image_url, fonts, max_tokens=, generation_options=)` | `certified::generate_slide_layout(&state, &raw, index, url, &fonts, Option<i64>, LayoutGenerationOptions) -> Result<Value, String>` (async) |
| `generation.generate_template(...)` | `certified::generate_template(&state, &[raw], &[urls], &fonts, options)` (≤10 slides in parallel) |
| `generation.merge_similar_components(layouts)` | `certified::merge_similar_components(&state, &layouts) -> Result<Value, StructuredError>` |
| `generation.generate_prompted_slide_layout(prompt, layouts, merged, name, description, fonts)` | `prompted::generate_prompted_slide_layout(&TemplateLlm, prompt, &[layouts], Option<&[components]>, name, description, &fonts)` |
| `theme.generate_template_theme(layouts, fonts)` | `theme::generate_template_theme(&state, &layouts, &fonts) -> Value` |
| `_derive_template_theme(template)` | `crate::routes::template_v2::derive_template_theme(&Template) -> Option<Value>` |
| `EXPORT_TASK_SERVICE.convert_pptx_to_json / render_jsons_to_images` | `export_task::convert_pptx_to_json(&state, owner, &path)`, `export_task::render_jsons_to_images(&state, owner, &jsons, w, h, fonts)` (spawn `node <EXPORT_PACKAGE_ROOT>/runner.mjs task.json`) |
| `upload_fonts_and_preview_handler(...)` | `preview::upload_fonts_and_preview(&state, owner, &PreviewRequest) -> Result<PreviewResult, ApiError>` |
| `replace_fonts_in_pptx` / trim to N slides | `pptx_edit::replace_fonts_in_pptx`, `pptx_edit::trim_pptx_to_max_slides` |

`TemplateLlm { client, model }`: build with `TemplateLlm::resolve(&state).await`.

Runtime requirements for previews/template creation: `node` (or `LITEPARSE_NODE_BINARY`),
`EXPORT_PACKAGE_ROOT` (upstream `presentation-export`, with `node_modules`) and a Chromium
for puppeteer (`PUPPETEER_EXECUTABLE_PATH`). `/vendor/fonts/` resolves in
`PRESENTON_NEXTJS_PUBLIC_DIR` (default `<static_dir>/../../nextjs/public`).
