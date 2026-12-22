//! `utils/get_dynamic_models.py`: response schemas whose slide count is
//! fixed per request (pydantic `model_json_schema()` output).

use serde_json::{Value, json};

/// `constants/presentation.py::MAX_OUTLINE_CONTENT_WORDS`.
pub const MAX_OUTLINE_CONTENT_WORDS: usize = 100;

/// `get_presentation_outline_model_with_n_slides(n).model_json_schema()`.
#[must_use]
pub fn presentation_outline_schema(n_slides: usize) -> Value {
    json!({
        "$defs": {
            "SlideOutlineModelWithNSlides": {
                "properties": {
                    "content": {
                        "description": format!(
                            "Audience-facing Markdown content and data for the finished slide. Maximum {MAX_OUTLINE_CONTENT_WORDS} words."
                        ),
                        "maxLength": 1200,
                        "minLength": 100,
                        "title": "Content",
                        "type": "string"
                    }
                },
                "required": ["content"],
                "title": "SlideOutlineModelWithNSlides",
                "type": "object"
            }
        },
        "properties": {
            "slides": {
                "description": "List of slide outlines",
                "items": {"$ref": "#/$defs/SlideOutlineModelWithNSlides"},
                "maxItems": n_slides,
                "minItems": n_slides,
                "title": "Slides",
                "type": "array"
            }
        },
        "required": ["slides"],
        "title": "PresentationOutlineModelWithNSlides",
        "type": "object"
    })
}

/// `get_presentation_structure_model_with_n_slides(n).model_json_schema()`.
#[must_use]
pub fn presentation_structure_schema(n_slides: usize) -> Value {
    json!({
        "properties": {
            "slides": {
                "description": "List of slide layouts",
                "items": {"type": "integer"},
                "maxItems": n_slides,
                "minItems": n_slides,
                "title": "Slides",
                "type": "array"
            }
        },
        "required": ["slides"],
        "title": "PresentationStructureModelWithNSlides",
        "type": "object"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_match_pydantic() {
        // Captured from the upstream models with n_slides=3.
        let outline: Value = serde_json::from_str(r##"{"$defs": {"SlideOutlineModelWithNSlides": {"properties": {"content": {"description": "Audience-facing Markdown content and data for the finished slide. Maximum 100 words.", "maxLength": 1200, "minLength": 100, "title": "Content", "type": "string"}}, "required": ["content"], "title": "SlideOutlineModelWithNSlides", "type": "object"}}, "properties": {"slides": {"description": "List of slide outlines", "items": {"$ref": "#/$defs/SlideOutlineModelWithNSlides"}, "maxItems": 3, "minItems": 3, "title": "Slides", "type": "array"}}, "required": ["slides"], "title": "PresentationOutlineModelWithNSlides", "type": "object"}"##).expect("json");
        assert_eq!(presenton_llm::pyjson::dumps(&presentation_outline_schema(3)), presenton_llm::pyjson::dumps(&outline));
        let structure: Value = serde_json::from_str(r#"{"properties": {"slides": {"description": "List of slide layouts", "items": {"type": "integer"}, "maxItems": 3, "minItems": 3, "title": "Slides", "type": "array"}}, "required": ["slides"], "title": "PresentationStructureModelWithNSlides", "type": "object"}"#).expect("json");
        assert_eq!(presenton_llm::pyjson::dumps(&presentation_structure_schema(3)), presenton_llm::pyjson::dumps(&structure));
    }
}
