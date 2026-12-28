//! LaTeX in a deck document. The renderer leaves an empty span for each formula, which
//! `deck-runtime.js` fills with KaTeX's MathML in the browser; here the markup comes from
//! `presenton-smart` ([`find`] says for which formulas) and [`fill`] puts it in.

use presenton_smart::Formula;

use super::PREVIEW;
use super::dom::{self, Dom};
use super::smart;

/// Nesting and size of a formula's markup layout takes on: far above what fits on a slide.
const DEPTH: usize = 80;
const NODES: usize = 5_000;

/// The formulas still to be rendered, by their spans.
pub fn find(dom: &Dom) -> Vec<(usize, Formula)> {
    let previews = dom.descendants(0).into_iter().filter(|&i| dom.element(i).is_some_and(|e| e.attr("aria-label") == Some(PREVIEW)));
    let spans = previews.flat_map(|p| dom.descendants(p));
    spans
        .filter_map(|i| {
            let e = dom.element(i).filter(|e| e.tag == "span" && e.attr("data-presenton-math").is_some())?;
            if !dom.nodes[i].children.is_empty() {
                return None;
            }
            let label = e.attr("aria-label").unwrap_or("");
            let latex = label.strip_prefix("Mathematical expression: ").unwrap_or(label).to_owned();
            // What `span.style.display` reads.
            let style = super::css::parse_declarations(e.attr("style").unwrap_or(""));
            let display = style.iter().rfind(|d| d.name == "display").is_some_and(|d| d.value.trim() == "block");
            Some((i, Formula { latex, display }))
        })
        .collect()
}

/// Put the rendered markup into the spans; those without any stay empty.
pub fn fill(dom: &mut Dom, markup: &[Option<String>]) {
    for ((span, _), markup) in find(dom).into_iter().zip(markup) {
        let Some(markup) = markup else { continue };
        let content = dom::parse_fragment(markup);
        if smart::fits(&content, DEPTH, NODES) {
            dom.graft(span, &content);
            let is_preview = |&i: &usize| dom.element(i).is_some_and(|e| e.attr("aria-label") == Some(PREVIEW));
            let slide = std::iter::successors(dom.nodes[span].parent, |&p| dom.nodes[p].parent).find(is_preview);
            dom.exact_sizes.extend(slide.filter(|p| !dom.exact_sizes.contains(p)));
        }
    }
}
