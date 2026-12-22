//! `utils/llm_calls/generate_presentation_structure.py`.

use presenton_llm::{Message, ResponseFormat};
use serde_json::Value;

use super::layout::PresentationLayout;
use super::outline::{outline_to_string, structure_schema};
use super::schema::{get_schema_validation_errors, prepare_schema_for_validation};
use super::{GenResult, llm_failure, resolve_failure};
use crate::llm::utils::{DisconnectChecker, generate_structured_with_schema_retries};
use crate::state::AppState;

const SLIDES_MARKDOWN_SYSTEM_PROMPT: &str = r#"
You will be given available slide layouts and content for each slide.
You need to select a layout for each slide based on the mentioned guidelines.

# Steps
1. Analyze all available slide layouts.
2. Analyze content for each slide.
3. Select a layout for each slide one by one by following the selection rules.

# Analyzing Slide Layouts
- Identify what each layout contains based on provided schema markdown.

# Analyzing Content
- Identify how the content is structured.
- Identify if the content contains tables.

# Selection Rules
- If content contains table, then select either table layout or graph layout.
- Don't select layout with image unless content contains image or the user explicitly requests imagery.
- Don't select table layout if content does not contain table.
- You are allowed to select same layout for multiple slides.

# Table Layout Selection Rules
- Must select table layout if the content contains table with text data.
- Must only select a layout with table if the table only contains text data.

# Graph Layout Selection Rules
- Must only select a layout with chart if the content contains table with numeric data.
- Identify how many columns are present in the table.
- Must select a layout that supports n-1 charts for n columns.
- Must prioritize layouts that support multiple charts.
- Don't select metrics layout for content containing table with numeric data.
- For example, if content contains table with 3 columns, then select a layout that supports 2 charts.

{user_intent}

# User Intent Rules
- Extract visual constraints from User Instructions and Original User Request; User Instructions win conflicts.
- The supplied slide count is authoritative. Slide numbers are one-based; "all" means every slide.
- Prefer exact chart types and image placements, reusing layouts if needed.
- Treat a numeric table on a chart-requested slide as chart data, not a request for a table-only layout.

# Output Rules: 
- One layout index for each slide.
- Example: [0, 1, 2, 3, 4]

{presentation_layout}
"#;

const SYSTEM_PROMPT: &str = r#"
You're a professional presentation designer with creative freedom to design engaging presentations.

# DESIGN PHILOSOPHY
- Create visually compelling and varied presentations
- Match layout to content purpose and audience needs

# Layout Selection Guidelines
1. **Content-driven choices**: Let the slide's purpose guide layout selection
- Opening/closing → Title layouts
- Processes/workflows → Visual process layouts  
- Comparisons/contrasts → Side-by-side layouts
- Data/metrics → Chart/graph layouts
- Concepts/ideas → Image + text layouts
- Key insights → Emphasis layouts

2. **Visual variety**: Aim for diverse slide layouts across the presentation. 
- Don't use same layout for multiple slides unless necessary.
- Mix text-heavy and visual-heavy slides naturally
- Use your judgment on when repetition serves the content
- Balance information density across slides
- Adjacent slide layouts should be different unless instructed/necessary otherwise.

3. **Audience experience**: Consider how slides work together
- Create natural transitions between topics

4. **Table of contents**:
- Must only use table of contents layout if slide content contains table of contents.

{user_instruction_header}

Extract visual constraints from User Instructions and Original User Request; User
Instructions win conflicts. The supplied slide count is authoritative. Slide numbers are
one-based, and "all" or "every" includes the title slide. Prefer exact chart types and
image placements over variety, reusing layouts if needed. A numeric table on a
chart-requested slide is chart data, not a request for a table-only layout.

Select layout index for each of the {n_slides} slides based on what will best serve the presentation's goals.

"#;

fn intent(instructions: Option<&str>, source: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(i) = instructions.filter(|s| !s.is_empty()) {
        parts.push(format!("# User Instructions:\n{i}"));
    }
    if let Some(s) = source.filter(|s| !s.is_empty()) {
        parts.push(format!("# Original User Request:\n{s}"));
    }
    parts.join("\n\n")
}

/// `get_messages` / `get_messages_for_slides_markdown`.
#[must_use]
pub fn messages(layout: &PresentationLayout, outline: &[String], instructions: Option<&str>, source: Option<&str>, slides_markdown: bool) -> Vec<Message> {
    let data = outline_to_string(outline);
    if slides_markdown {
        let system = SLIDES_MARKDOWN_SYSTEM_PROMPT
            .replace("{user_intent}", &intent(instructions, source))
            .replace("{presentation_layout}", &layout.to_string(true));
        return vec![Message::system(system), Message::user(data)];
    }
    let system = SYSTEM_PROMPT
        .replace("{user_instruction_header}", &intent(instructions, source))
        .replace("{n_slides}", &outline.len().to_string());
    vec![Message::system(system), Message::user(format!("{}\n\n--------------------------------------\n\n{data}", layout.to_string(false)))]
}

/// `generate_presentation_structure`: one layout index per outline.
pub async fn generate_presentation_structure(
    state: &AppState,
    outline: &[String],
    layout: &PresentationLayout,
    instructions: Option<&str>,
    slides_markdown: bool,
    source: Option<&str>,
    disconnect: Option<&DisconnectChecker>,
) -> GenResult<Vec<i64>> {
    let llm = crate::llm::resolve_configured_llm(state, false).await.map_err(|e| resolve_failure(e, false))?;
    let codex = llm.provider == crate::llm::provider::LlmProvider::Codex;
    let schema = prepare_schema_for_validation(&structure_schema(outline.len()), false);
    let rf = ResponseFormat::json_schema("response", schema.clone(), false);
    let validate = move |c: &serde_json::Map<String, Value>| get_schema_validation_errors(&schema, &Value::Object(c.clone()), false);
    let msgs = messages(layout, outline, instructions, source, slides_markdown);
    let model = llm.model.clone().unwrap_or_default();
    let content = generate_structured_with_schema_retries(&llm, &model, &msgs, &rf, Some(&validate), 4, disconnect, None)
        .await
        .map_err(|e| llm_failure(e, codex))?;
    let slides = content.get("slides").and_then(Value::as_array).ok_or_else(|| {
        super::GenError::Http(crate::error::ApiError::Internal(anyhow::anyhow!("invalid presentation structure")))
    })?;
    slides
        .iter()
        .map(|v| match v {
            #[allow(clippy::cast_possible_truncation)]
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
            Value::String(s) => s.trim().parse().ok(),
            Value::Bool(b) => Some(i64::from(*b)),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| super::GenError::Http(crate::error::ApiError::Internal(anyhow::anyhow!("invalid presentation structure"))))
}
