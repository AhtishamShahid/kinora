//! What the painter makes of effects that do not change the layout.

use super::css::split_top;
use super::style::Style;

/// Shapes of `clip-path` it knows.
const SHAPES: &[&str] = &["inset", "circle", "ellipse", "polygon", "path", "rect", "xywh"];

/// Whether the painter draws the clips, masks, filters and picture borders of a box in style `s`.
pub fn paintable(s: &Style) -> bool {
    let clip = s.get("clip-path");
    let known = |v: &str| {
        let v = v.trim_start_matches("border-box").trim_end_matches("border-box").trim();
        v.split_once('(').is_some_and(|(name, _)| SHAPES.contains(&name)) && v.ends_with(')')
    };
    let source = s.get("border-image-source");
    (matches!(clip, "" | "none") || known(clip))
        // References to filters of the document.
        && !s.get("filter").contains("url(")
        && (matches!(source, "" | "none") || source.contains("gradient("))
        && !super::svg::unknown_picture(s.get("background-image"))
        && split_top(s.get("mask-image"), b',').len() <= 1
}
