//! Presentational attributes (HTML §15.2) as declarations below every author style.

use super::css::{Decl, parse_declarations};
use super::dom::{Dom, Element, NodeData};

/// A dimension attribute as a CSS value.
fn dimension(v: &str) -> Option<String> {
    let v = v.trim();
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    let n: f32 = v[..end].parse().ok()?;
    Some(if v[end..].starts_with('%') { format!("{n}%") } else { format!("{n}px") })
}

/// The ancestor table of a cell.
fn table_of(dom: &Dom, el: usize) -> Option<&Element> {
    let mut cur = dom.nodes[el].parent;
    while let Some(p) = cur {
        let e = dom.element(p)?;
        if e.tag == "table" {
            return Some(e);
        }
        cur = dom.nodes[p].parent;
    }
    None
}

/// Direction of the first strong character, for `dir="auto"`.
fn first_strong_rtl(dom: &Dom, el: usize) -> bool {
    dom.descendants(el)
        .into_iter()
        .filter_map(|d| if let NodeData::Text(t) = &dom.nodes[d].data { Some(t) } else { None })
        .flat_map(|t| t.chars())
        .find_map(|c| match u32::from(c) {
            0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff => Some(true),
            _ if c.is_alphabetic() => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

/// Declarations `el`'s attributes stand for.
pub fn declarations(dom: &Dom, el: usize) -> Vec<Decl> {
    let Some(e) = dom.element(el) else { return Vec::new() };
    if e.ns == super::dom::Namespace::MathMl {
        return parse_declarations(&super::math::declarations(dom, el));
    }
    if e.attrs.is_empty() && !matches!(e.tag.as_str(), "td" | "th") {
        return Vec::new();
    }
    let mut css = String::new();
    let mut add = |name: &str, value: &str| {
        // Attribute text never ends a declaration.
        if !value.contains([';', '{', '}']) {
            css.push_str(name);
            css.push(':');
            css.push_str(value);
            css.push(';');
        }
    };
    if e.ns == super::dom::Namespace::Svg {
        // The presentation attributes texts are set with.
        for name in ["font-family", "font-size", "font-weight", "font-style", "letter-spacing", "word-spacing", "direction", "color"] {
            if let Some(v) = e.attr(name) {
                let number = matches!(name, "font-size" | "letter-spacing" | "word-spacing") && v.trim().parse::<f32>().is_ok();
                add(name, &format!("{v}{}", if number { "px" } else { "" }));
            }
        }
    }
    let tag = e.tag.as_str();
    let sized = matches!(tag, "img" | "svg" | "video" | "iframe" | "object" | "embed" | "table" | "td" | "th" | "col" | "colgroup" | "hr" | "pre");
    for dim in ["width", "height"] {
        if (sized || dim == "height" && matches!(tag, "tr" | "tbody" | "thead" | "tfoot"))
            && let Some(v) = e.attr(dim).and_then(dimension)
        {
            add(dim, &v);
        }
    }
    if matches!(tag, "img" | "video")
        && let (Some(w), Some(h)) = (e.attr("width"), e.attr("height"))
        && let (Ok(w), Ok(h)) = (w.trim().parse::<f32>(), h.trim().parse::<f32>())
        && w > 0.0
        && h > 0.0
    {
        add("aspect-ratio", &format!("auto {w} / {h}"));
    }
    match e.attr("dir").map(str::to_ascii_lowercase).as_deref() {
        Some("rtl") => add("direction", "rtl"),
        Some("ltr") => add("direction", "ltr"),
        Some("auto") => add("direction", if first_strong_rtl(dom, el) { "rtl" } else { "ltr" }),
        _ => {}
    }
    if e.attr("dir").is_some() && tag != "bdo" {
        add("unicode-bidi", "isolate");
    }
    if let Some(a) = e.attr("align") {
        let a = a.to_ascii_lowercase();
        match (tag, a.as_str()) {
            ("table" | "img", "left" | "right") => add("float", &a),
            ("table", "center") => add("margin-inline", "auto"),
            ("img", "middle") => add("vertical-align", "middle"),
            ("img", _) => {}
            (_, "center" | "middle") => add("text-align", "-webkit-center"),
            (_, "left" | "right") => add("text-align", &format!("-webkit-{a}")),
            (_, "justify") => add("text-align", "justify"),
            _ => {}
        }
    }
    if matches!(tag, "td" | "th" | "tr" | "tbody" | "thead" | "tfoot")
        && let Some(v) = e.attr("valign")
    {
        add("vertical-align", v);
    }
    if let Some(v) = e.attr("bgcolor") {
        add("background-color", v);
    }
    match tag {
        "font" => {
            if let Some(v) = e.attr("color") {
                add("color", v);
            }
            if let Some(v) = e.attr("face") {
                add("font-family", v);
            }
            if let Some(n) = e.attr("size").and_then(|v| {
                let v = v.trim();
                let n = v.trim_start_matches('+').parse::<i32>().ok()?;
                Some(if v.starts_with(['+', '-']) { 3 + n.clamp(-3, 7) } else { n })
            }) {
                let sizes = ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];
                add("font-size", sizes[usize::try_from(n.clamp(1, 7) - 1).unwrap_or(2)]);
            }
        }
        "table" => {
            if let Some(v) = e.attr("cellspacing").and_then(dimension) {
                add("border-spacing", &v);
            }
            if let Some(v) = e.attr("border") {
                let n = v.trim().parse::<u32>().unwrap_or(1);
                if n > 0 {
                    add("border", &format!("{}px outset gray", n.min(100)));
                }
            }
        }
        "td" | "th" => {
            if let Some(t) = table_of(dom, el) {
                if let Some(v) = t.attr("cellpadding").and_then(dimension) {
                    add("padding", &v);
                }
                if t.attr("border").is_some_and(|b| b.trim() != "0") {
                    add("border", "1px inset gray");
                }
            }
            if e.attr("nowrap").is_some() {
                add("white-space", "nowrap");
            }
        }
        "ol" | "li" => {
            let kind = match e.attr("type") {
                Some("a") => "lower-alpha",
                Some("A") => "upper-alpha",
                Some("i") => "lower-roman",
                Some("I") => "upper-roman",
                Some("1") => "decimal",
                _ => "",
            };
            if !kind.is_empty() {
                add("list-style-type", kind);
            }
        }
        _ => {}
    }
    if css.is_empty() { Vec::new() } else { parse_declarations(&css) }
}
