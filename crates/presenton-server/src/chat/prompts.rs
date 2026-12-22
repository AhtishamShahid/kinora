//! `services/chat/prompts.py`.

use crate::chat::memory::MAX_NUMBER_OF_SLIDES;

fn trim_block(label: &str, text: &str) -> String {
    let value = crate::chat::py::strip(text);
    if value.is_empty() { String::new() } else { format!("\n{label}\n{value}\n") }
}

/// `build_system_prompt`.
#[must_use]
pub fn build_system_prompt(presentation_memory: &str, chat_memory: &str, presentation_type: &str) -> String {
    let base = if presentation_type == "smart" {
        include_str!("data/prompt_smart.txt")
    } else {
        include_str!("data/prompt_standard.txt")
    };
    let base = base
        .replace("{MAX_NUMBER_OF_SLIDES}", &MAX_NUMBER_OF_SLIDES.to_string())
        .replace("{MAX_OUTLINE_CONTENT_WORDS}", &crate::generation::outline::max_outline_words().to_string());
    format!(
        "{}\n{}{}",
        crate::chat::py::strip(&base),
        trim_block("Deck memory (background only; may be partial or stale):", presentation_memory),
        trim_block("Chat memory (earlier messages in this conversation):", chat_memory)
    )
}
