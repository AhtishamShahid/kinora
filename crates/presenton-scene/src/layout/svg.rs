//! Inline `<svg>` markup as `snapshot.js` serialises it: the subtree's `outerHTML` with every
//! element's used paint properties written as attributes.

use std::fmt::Write as _;

use super::css::{parse_declarations, split_ws};
use super::dom::NodeData;
use super::engine::Engine;
use super::style::{fmt_color, fmt_num, parse_color};

const PAINT: [&str; 12] = [
    "fill", "fill-opacity", "fill-rule", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin",
    "stroke-opacity", "stroke-dasharray", "opacity", "visibility", "display",
];
const INHERITED: [bool; 12] = [true, true, true, true, true, true, true, true, true, false, true, false];
const INITIAL: [&str; 12] = ["rgb(0, 0, 0)", "1", "nonzero", "none", "1px", "butt", "miter", "1", "none", "1", "visible", "inline"];

fn compute(prop: &str, v: &str, color: &str, parent: &str) -> String {
    let v = v.trim();
    if v == "inherit" {
        return parent.to_owned();
    }
    match prop {
        "fill" | "stroke" => {
            let l = v.to_ascii_lowercase();
            if l == "none" {
                "none".into()
            } else if l == "currentcolor" {
                color.to_owned()
            } else if let Some(u) = super::css::css_url(v) {
                let rest = v[v.find(')').map_or(v.len(), |p| p + 1)..].trim();
                if rest.is_empty() { format!("url(\"{u}\")") } else { format!("url(\"{u}\") {}", compute(prop, rest, color, parent)) }
            } else {
                parse_color(v).map_or_else(|| parent.to_owned(), fmt_color)
            }
        }
        "fill-opacity" | "stroke-opacity" | "opacity" => {
            let n = v.strip_suffix('%').map_or_else(|| v.parse::<f64>().ok(), |p| p.parse::<f64>().ok().map(|x| x / 100.0));
            n.map_or_else(|| parent.to_owned(), |n| fmt_num(n.clamp(0.0, 1.0)))
        }
        "stroke-width" => {
            if v.ends_with('%') {
                v.to_owned()
            } else {
                v.trim_end_matches("px").parse::<f64>().map_or_else(|_| parent.to_owned(), |n| format!("{}px", fmt_num(n)))
            }
        }
        "stroke-dasharray" => {
            if v == "none" {
                "none".into()
            } else {
                split_ws(&v.replace(',', " ")).iter().map(|t| format!("{}px", fmt_num(t.trim_end_matches("px").parse::<f64>().unwrap_or(0.0)))).collect::<Vec<_>>().join(", ")
            }
        }
        _ => v.to_ascii_lowercase(),
    }
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('\u{a0}', "&nbsp;")
}

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\u{a0}', "&nbsp;")
}

/// Serialised markup of the `<svg>` element `i`.
pub fn markup(e: &Engine<'_>, i: usize) -> String {
    let style = e.style(i);
    let color = style.map_or("rgb(0, 0, 0)", |s| s.get("color")).to_owned();
    let root_display = style.map_or("inline", super::style::Style::display).to_owned();
    let mut out = String::new();
    let parent: Vec<String> = INITIAL.iter().map(|s| (*s).to_owned()).collect();
    write_el(e, i, &parent, &color, Some(&root_display), &mut out);
    out
}

fn write_el(e: &Engine<'_>, i: usize, parent: &[String], color: &str, root_display: Option<&str>, out: &mut String) {
    let Some(el) = e.dom.element(i) else { return };
    let decls = el.attr("style").map(parse_declarations).unwrap_or_default();
    let color = decls.iter().rev().find(|d| d.name == "color").and_then(|d| parse_color(&d.value)).map_or_else(|| color.to_owned(), fmt_color);
    let mut vals: Vec<String> = Vec::with_capacity(12);
    for (k, prop) in PAINT.iter().enumerate() {
        let declared = decls.iter().rev().find(|d| d.name == *prop).map(|d| d.value.clone()).or_else(|| el.attr(prop).map(str::to_owned));
        let v = match declared {
            Some(v) => compute(prop, &v, &color, &parent[k]),
            None => {
                if INHERITED[k] {
                    parent[k].clone()
                } else {
                    INITIAL[k].to_owned()
                }
            }
        };
        vals.push(v);
    }
    if let Some(d) = root_display {
        d.clone_into(&mut vals[11]);
    }
    // Attributes: originals (paint ones replaced in place), then new paint attributes.
    let mut attrs: Vec<(String, String)> = el.attrs.clone();
    for (k, prop) in PAINT.iter().enumerate() {
        let mut v = vals[k].clone();
        if *prop == "stroke-width" || *prop == "stroke-dasharray" {
            v = v.replace("px", "");
        }
        if let Some(slot) = attrs.iter_mut().find(|(n, _)| n == prop) {
            slot.1 = v;
        } else {
            attrs.push(((*prop).to_owned(), v));
        }
    }
    let _ = write!(out, "<{}", el.tag);
    for (k, v) in &attrs {
        let _ = write!(out, " {k}=\"{}\"", escape_attr(v));
    }
    out.push('>');
    for &c in &e.dom.nodes[i].children {
        match &e.dom.nodes[c].data {
            NodeData::Text(t) => out.push_str(&escape_text(t)),
            NodeData::Element(_) => write_el(e, c, &vals, &color, None, out),
            NodeData::Document => {}
        }
    }
    let _ = write!(out, "</{}>", el.tag);
}
