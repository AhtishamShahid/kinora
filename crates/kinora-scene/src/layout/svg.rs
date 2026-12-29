//! Inline `<svg>` markup as `snapshot.js` serialises it: the subtree's `outerHTML` with every
//! element's used paint properties written as attributes. What the painter would not find out
//! from the markup is written the same way: values from style sheets and with `var()`, colours
//! in newer notations, CSS transforms and the font of texts.

use std::fmt::Write as _;

use super::css::{parse_declarations, split_ws};
use super::dom::{Element, NodeData};
use super::engine::{Engine, Gap};
use super::style::{Style, StyleInput, color_value, fmt_color, fmt_num, parse_color};

const PAINT: [&str; 12] = [
    "fill", "fill-opacity", "fill-rule", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin",
    "stroke-opacity", "stroke-dasharray", "opacity", "visibility", "display",
];
const INHERITED: [bool; 12] = [true, true, true, true, true, true, true, true, true, false, true, false];
const INITIAL: [&str; 12] = ["rgb(0, 0, 0)", "1", "nonzero", "none", "1px", "butt", "miter", "1", "none", "1", "visible", "inline"];

/// Inherited as it is: each element has its own colour.
const CURRENT: &str = "currentcolor";
/// Other properties of SVG elements that are written when CSS sets them.
const OTHER: &[&str] = &[
    "stop-color", "stop-opacity", "flood-color", "flood-opacity", "marker-start", "marker-mid", "marker-end", "clip-path", "clip-rule", "mask", "filter",
    "stroke-dashoffset", "stroke-miterlimit", "paint-order", "mix-blend-mode", "cx", "cy", "r", "rx", "ry", "x", "y", "text-anchor", "dominant-baseline",
    "alignment-baseline",
];
/// Elements that are not drawn, and attributes and properties that have no effect.
const UNKNOWN_TAGS: &[&str] = &[
    "foreignobject", "textpath", "animate", "animatetransform", "animatemotion", "set", "feturbulence", "fedisplacementmap", "feconvolvematrix",
    "fediffuselighting", "fespecularlighting", "feimage",
];
const UNKNOWN: &[&str] = &["textlength", "rotate", "baseline-shift", "text-decoration", "writing-mode", "text-decoration-line", "offset-path", "transform-box"];

/// Whether an SVG picture, as a `data:` URL, holds something that is not drawn.
pub fn unknown_picture(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    url.contains("data:image/svg") && UNKNOWN_TAGS.iter().any(|t| url.contains(&format!("<{t}")) || url.contains(&format!("%3c{t}")))
}

/// What CSS and attributes with `var()` declare for the SVG element `el` in style `s`.
pub fn declared(input: &StyleInput<'_>, el: usize, element: &Element, s: &Style) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let known = |name: &str| PAINT.contains(&name) || OTHER.contains(&name) || UNKNOWN.contains(&name) || matches!(name, "marker" | "transform-origin");
    let mut set = |name: &str, value: &str| {
        if !known(name) {
            return;
        }
        let Some(value) = super::style::with_vars(value, s, &input.cascade.registered).filter(|v| !v.trim().is_empty()) else { return };
        let names: &[&str] = if name == "marker" { &["marker-start", "marker-mid", "marker-end"] } else { &[name] };
        for name in names {
            out.retain(|(n, _)| n != name);
            out.push(((*name).to_owned(), value.clone()));
        }
    };
    for (name, value) in element.attrs.iter().filter(|(_, v)| v.contains("var(")) {
        set(name, value);
    }
    let matched = input.cascade.matched(input.dom, el, None);
    let own = element.attr("style").map(parse_declarations).unwrap_or_default();
    for important in [false, true] {
        for d in matched.iter().map(|m| m.decl).chain(&own).filter(|d| d.important == important) {
            set(&d.name, &d.value);
        }
    }
    out
}

/// A colour in a notation every SVG reader knows.
fn color(v: &str) -> Option<String> {
    let plain = |v: &str| parse_color(v).map(fmt_color);
    plain(v).or_else(|| {
        let computed = color_value(v)?;
        plain(&computed).or_else(|| {
            let c = kinora_export::mapper::css::color(&computed)?;
            Some(fmt_color([c.r as f32, c.g as f32, c.b as f32, c.a as f32]))
        })
    })
}

fn compute(prop: &str, v: &str, parent: &str) -> String {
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
                CURRENT.to_owned()
            } else if let Some(u) = super::css::css_url(v) {
                let rest = v[v.find(')').map_or(v.len(), |p| p + 1)..].trim();
                match rest {
                    "" => format!("url(\"{u}\")"),
                    // Another picture is no fallback.
                    _ if super::css::css_url(rest).is_some() => parent.to_owned(),
                    _ => format!("url(\"{u}\") {}", compute(prop, rest, parent)),
                }
            } else {
                color(v).unwrap_or_else(|| parent.to_owned())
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
pub fn markup(e: &mut Engine<'_>, i: usize) -> String {
    let style = e.style(i);
    let color = style.map_or("rgb(0, 0, 0)", |s| s.get("color")).to_owned();
    let root_display = style.map_or("inline", Style::display).to_owned();
    let mut out = String::new();
    let parent: Vec<String> = INITIAL.iter().map(|s| (*s).to_owned()).collect();
    if unknown(e, i) {
        e.note_gap(i, Gap::Effect);
    }
    let uses = e.dom.descendants(i).into_iter().filter_map(|c| e.dom.element(c)).filter(|el| el.tag == "use");
    let used: std::collections::HashSet<&str> = uses.filter_map(|el| link(el)?.strip_prefix('#')).collect();
    let around = Around { paint: &parent, color: &color, anchor: ["start", "auto"], view: (0.0, 0.0), reused: false, used: &used };
    write_el(e, i, &around, Some(&root_display), &mut out);
    out
}

/// Whether the drawing `i` has something the painter leaves out.
fn unknown(e: &Engine<'_>, i: usize) -> bool {
    std::iter::once(i).chain(e.dom.descendants(i)).filter_map(|c| Some((c, e.dom.element(c)?))).any(|(c, el)| {
        let tag = el.tag.to_ascii_lowercase();
        let odd = |name: &str, v: &str| UNKNOWN.contains(&name.to_ascii_lowercase().as_str()) && !matches!(v.trim(), "none" | "normal" | "view-box" | "horizontal-tb" | "baseline" | "0");
        let marker = tag == "marker" || tag == "text" || tag == "tspan";
        UNKNOWN_TAGS.contains(&tag.as_str())
            || marker && el.attrs.iter().any(|(n, v)| odd(n, v))
            || e.svg_css.get(&c).is_some_and(|css| css.iter().any(|(n, v)| odd(n, v)))
            || matches!(tag.as_str(), "image" | "use") && link(el).is_some_and(|l| tag == "image" && unknown_picture(l) || tag == "use" && !l.starts_with('#'))
    })
}

fn link(el: &Element) -> Option<&str> {
    el.attr("href").or_else(|| el.attr("xlink:href"))
}

/// What an element takes over from the one around it.
struct Around<'a> {
    paint: &'a [String],
    color: &'a str,
    /// `text-anchor` and `dominant-baseline`.
    anchor: [&'a str; 2],
    /// Size of the viewport in user units.
    view: (f64, f64),
    /// Whether it is, or can only be, drawn by `<use>`, and the names of what is.
    reused: bool,
    used: &'a std::collections::HashSet<&'a str>,
}

/// Whether a style attribute or sheet holds values other SVG readers do not know.
fn modern(css: &str) -> bool {
    ["var(", "oklch(", "oklab(", "color-mix(", "transform", "calc(", "color(", "lab(", "lch("].iter().any(|f| css.contains(f))
}

fn write_el(e: &Engine<'_>, i: usize, around: &Around<'_>, root_display: Option<&str>, out: &mut String) {
    let Some(el) = e.dom.element(i) else { return };
    let none = Vec::new();
    let css = e.svg_css.get(&i).unwrap_or(&none);
    let declared = |name: &str| css.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let either = |name: &str| declared(name).or_else(|| el.attr(name));
    let style = e.style(i);
    let color = style.and_then(|s| color(s.get("color"))).unwrap_or_else(|| around.color.to_owned());
    let mut vals: Vec<String> = Vec::with_capacity(12);
    for (k, prop) in PAINT.iter().enumerate() {
        let v = match either(prop) {
            Some(v) => compute(prop, v, &around.paint[k]),
            None if INHERITED[k] => around.paint[k].clone(),
            None => INITIAL[k].to_owned(),
        };
        vals.push(v);
    }
    if let Some(d) = root_display {
        d.clone_into(&mut vals[11]);
    }
    // Attributes: originals (paint ones replaced in place), then new paint attributes.
    let mut attrs: Vec<(String, String)> = el.attrs.clone();
    let mut set = |name: &str, v: String| match attrs.iter_mut().find(|(n, _)| n == name) {
        Some(slot) => slot.1 = v,
        None => attrs.push((name.to_owned(), v)),
    };
    // What `<use>` draws inherits from there.
    let reused = around.reused || matches!(el.tag.as_str(), "defs" | "symbol") || el.attr("id").is_some_and(|id| around.used.contains(id));
    for (prop, v) in PAINT.iter().zip(&vals).filter(|(prop, _)| !reused || either(prop).is_some()) {
        let v = match *prop {
            "stroke-width" | "stroke-dasharray" => v.replace("px", ""),
            _ => v.replace(CURRENT, &color),
        };
        set(prop, v);
    }
    // Those of the drawing as a whole are its box's.
    let of_box = |name: &str| root_display.is_some() && matches!(name, "clip-path" | "mask" | "filter" | "mix-blend-mode");
    for (name, v) in css.iter().filter(|(n, _)| OTHER.contains(&n.as_str()) && !of_box(n)) {
        let v = if !name.ends_with("-color") {
            v.clone()
        } else if v.eq_ignore_ascii_case("currentcolor") {
            color.clone()
        } else {
            self::color(v).unwrap_or_else(|| v.clone())
        };
        set(name, v);
    }
    let view = if el.tag.eq_ignore_ascii_case("svg") { viewport(e, i, el) } else { around.view };
    if root_display.is_none()
        && let Some(m) = style.and_then(|s| transform(s, el, either("transform-origin").is_some(), view))
    {
        set("transform", m);
    }
    let anchor = [either("text-anchor").unwrap_or(around.anchor[0]), either("dominant-baseline").unwrap_or(around.anchor[1])];
    if let Some(s) = style.filter(|_| matches!(el.tag.as_str(), "text" | "tspan")) {
        for name in ["font-family", "font-size", "font-weight", "font-style"] {
            set(name, s.resolved(name));
        }
        for name in ["letter-spacing", "word-spacing", "font-variation-settings", "text-transform", "direction", "font-variant-numeric", "white-space"] {
            if !matches!(s.get(name), "" | "normal" | "none" | "0px" | "ltr") {
                set(name, s.resolved(name));
            }
        }
        for (name, v) in ["text-anchor", "dominant-baseline"].iter().zip(anchor) {
            if !matches!(v, "start" | "auto") {
                set(name, v.to_owned());
            }
        }
    }
    if el.tag == "image"
        && let Some(slot) = attrs.iter_mut().find(|(n, _)| n == "href" || n == "xlink:href")
        && !slot.1.starts_with("data:")
    {
        slot.1 = super::engine::abs_url(e.base.as_ref(), &slot.1);
    }
    attrs.retain(|(n, v)| n != "style" || !modern(v));
    let _ = write!(out, "<{}", el.tag);
    for (k, v) in &attrs {
        let _ = write!(out, " {k}=\"{}\"", escape_attr(v));
    }
    out.push('>');
    let inner = Around { paint: &vals, color: &color, anchor, view, reused, used: around.used };
    for &c in &e.dom.nodes[i].children {
        match &e.dom.nodes[c].data {
            // Its rules are in the attributes already.
            NodeData::Text(t) if el.tag == "style" && modern(t) => {}
            NodeData::Text(t) => out.push_str(&escape_text(t)),
            NodeData::Element(_) => write_el(e, c, &inner, None, out),
            NodeData::Document => {}
        }
    }
    let _ = write!(out, "</{}>", el.tag);
}

/// Size of the viewport of `<svg>` `i` in its own user units.
fn viewport(e: &Engine<'_>, i: usize, el: &Element) -> (f64, f64) {
    let view: Option<Vec<f64>> = el.attr("viewBox").map(|v| v.split([',', ' ', '\t', '\n']).filter_map(|t| t.parse().ok()).collect());
    match view.as_deref() {
        Some([_, _, w, h]) => (*w, *h),
        _ => (super::engine::to_px(e.geo[i].w), super::engine::to_px(e.geo[i].h)),
    }
}

/// The matrix of a CSS transform, or of the attribute about a `transform-origin`. Without one
/// (`placed`) SVG elements turn about the origin of the viewport.
fn transform(s: &Style, el: &Element, placed: bool, view: (f64, f64)) -> Option<String> {
    let of_css = ["transform", "rotate", "scale", "translate"].iter().any(|n| s.get(n) != "none");
    let turned = of_css || placed && el.attr("transform").is_some();
    if !turned {
        return None;
    }
    let mut s = s.clone();
    if !placed {
        s.set("transform-origin", "0px 0px".to_owned());
    } else if let Some(origin) = el.attr("transform-origin").filter(|_| s.get("transform-origin") == "50% 50%") {
        s.set("transform-origin", origin.to_owned());
    }
    if of_css {
        let m = super::snapshot::own_transform(&s, view.0, view.1)?;
        return Some(format!("matrix({})", m.map(fmt_num).join(" ")));
    }
    let (x, y) = super::snapshot::origin(&s, view.0, view.1);
    Some(format!("translate({x} {y}) {} translate({} {})", el.attr("transform")?, -x, -y))
}
