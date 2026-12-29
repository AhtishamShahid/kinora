//! Shorthand → longhand expansion for the shorthands the deck CSS and the renderer's inline
//! styles use. A shorthand whose value contains `var()` expands to longhands holding the
//! marker `\u{1}<shorthand>\u{1}<value>`; [`super::style`] re-expands it after substitution.

use super::css::{Decl, split_ws};

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];

fn push(out: &mut Vec<Decl>, name: &str, value: &str, important: bool) {
    out.push(Decl {
        name: name.to_owned(),
        value: value.to_owned(),
        important,
    });
}

/// The four values of a 1–4 value box shorthand (top, right, bottom, left).
fn four<'a>(v: &[&'a str]) -> Option<[&'a str; 4]> {
    Some(match v.len() {
        1 => [v[0], v[0], v[0], v[0]],
        2 => [v[0], v[1], v[0], v[1]],
        3 => [v[0], v[1], v[2], v[1]],
        4 => [v[0], v[1], v[2], v[3]],
        _ => return None,
    })
}

/// Longhands a shorthand sets (used for `var()` deferral and `inherit`/`initial`).
fn longhands(name: &str) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    match name {
        "margin" | "padding" => SIDES.iter().map(|x| format!("{name}-{x}")).collect(),
        "inset" => s(&["top", "right", "bottom", "left"]),
        // Logical longhands become physical once `direction` and `writing-mode` are known.
        "margin-inline" | "padding-inline" | "margin-block" | "padding-block" => {
            let (prop, axis) = name.split_once('-').unwrap_or((name, ""));
            vec![format!("{prop}-{axis}-start"), format!("{prop}-{axis}-end")]
        }
        "inset-inline" | "inset-block" => vec![format!("{name}-start"), format!("{name}-end")],
        "border-inline-width" | "border-inline-style" | "border-inline-color" | "border-block-width"
        | "border-block-style" | "border-block-color" => {
            let mut parts = name.splitn(3, '-').skip(1);
            let (axis, prop) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            vec![format!("border-{axis}-start-{prop}"), format!("border-{axis}-end-{prop}")]
        }
        "border-inline" | "border-block" => {
            ["start", "end"].iter().flat_map(|e| ["width", "style", "color"].map(|p| format!("{name}-{e}-{p}"))).collect()
        }
        "border-inline-start" | "border-inline-end" | "border-block-start" | "border-block-end" => {
            ["width", "style", "color"].iter().map(|p| format!("{name}-{p}")).collect()
        }
        "columns" => s(&["column-width", "column-count"]),
        "column-rule" => s(&["column-rule-width", "column-rule-style", "column-rule-color"]),
        "grid-area" => s(&["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"]),
        "grid-template" => s(&["grid-template-rows", "grid-template-columns", "grid-template-areas"]),
        "grid" => s(&["grid-template-rows", "grid-template-columns", "grid-template-areas", "grid-auto-flow", "grid-auto-rows", "grid-auto-columns"]),
        "text-wrap" => s(&["text-wrap-mode", "text-wrap-style"]),
        "font-variant" => s(&["font-variant-numeric", "font-variant-caps"]),
        "border-width" | "border-style" | "border-color" => {
            let prop = &name["border-".len()..];
            SIDES.iter().map(|x| format!("border-{x}-{prop}")).collect()
        }
        "border" => SIDES
            .iter()
            .flat_map(|x| ["width", "style", "color"].map(|p| format!("border-{x}-{p}")))
            .collect(),
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            ["width", "style", "color"].iter().map(|p| format!("{name}-{p}")).collect()
        }
        "border-radius" => CORNERS.iter().map(|c| format!("border-{c}-radius")).collect(),
        "background" => s(&[
            "background-color",
            "background-image",
            "background-size",
            "background-position",
            "background-repeat",
            "background-clip",
            "-webkit-background-clip",
            "background-origin",
            "background-attachment",
        ]),
        "overflow" => s(&["overflow-x", "overflow-y"]),
        "border-image" => s(&["border-image-source", "border-image-width"]),
        "gap" | "grid-gap" => s(&["row-gap", "column-gap"]),
        "flex" => s(&["flex-grow", "flex-shrink", "flex-basis"]),
        "flex-flow" => s(&["flex-direction", "flex-wrap"]),
        "place-items" => s(&["align-items", "justify-items"]),
        "place-content" => s(&["align-content", "justify-content"]),
        "place-self" => s(&["align-self", "justify-self"]),
        "text-decoration" => s(&["text-decoration-line", "text-decoration-style", "text-decoration-color", "text-decoration-thickness"]),
        "outline" => s(&["outline-color", "outline-style", "outline-width"]),
        "list-style" => s(&["list-style-type", "list-style-position", "list-style-image"]),
        "mask" | "-webkit-mask" => s(&["mask-image"]),
        "white-space" => s(&["white-space", "text-wrap-mode"]),
        "background-clip" | "-webkit-background-clip" => s(&["background-clip", "-webkit-background-clip"]),
        "font" => s(&["font-style", "font-weight", "font-size", "line-height", "font-family"]),
        "grid-column" => s(&["grid-column-start", "grid-column-end"]),
        "grid-row" => s(&["grid-row-start", "grid-row-end"]),
        "-webkit-text-stroke" => s(&["-webkit-text-stroke-width", "-webkit-text-stroke-color"]),
        _ => Vec::new(),
    }
}

fn alias(name: &str) -> &str {
    match name {
        "-webkit-mask-composite" => "mask-composite",
        "-webkit-clip-path" => "clip-path",
        "-webkit-mask-image" => "mask-image",
        "-webkit-text-decoration" => "text-decoration",
        "-webkit-box-shadow" => "box-shadow",
        "-webkit-transform" => "transform",
        "-webkit-transform-origin" => "transform-origin",
        "word-wrap" => "overflow-wrap",
        "-webkit-backdrop-filter" => "backdrop-filter",
        "-webkit-filter" => "filter",
        "-webkit-column-count" => "column-count",
        "-webkit-column-width" => "column-width",
        "-webkit-column-gap" => "column-gap",
        "-webkit-columns" => "columns",
        "-webkit-column-break-inside" | "page-break-inside" => "break-inside",
        "-webkit-column-rule" => "column-rule",
        "-webkit-hyphens" => "hyphens",
        "-webkit-writing-mode" => "writing-mode",
        "-webkit-box-sizing" => "box-sizing",
        "-webkit-background-size" => "background-size",
        "-webkit-border-radius" => "border-radius",
        "-webkit-border-image" => "border-image",
        "-webkit-background-origin" => "background-origin",
        "-webkit-user-select" => "user-select",
        "grid-row-gap" => "row-gap",
        "grid-column-gap" => "column-gap",
        "-webkit-font-smoothing" => "-webkit-font-smoothing",
        n => n,
    }
}

/// The physical longhand of a logical one, in a box of this `direction` and `writing-mode`;
/// `None` when `name` is not logical.
pub fn physical(name: &str, rtl: bool, writing_mode: &str) -> Option<String> {
    let right_to_left = matches!(writing_mode, "vertical-rl" | "tb-rl" | "tb" | "sideways-rl");
    let vertical = right_to_left || matches!(writing_mode, "vertical-lr" | "sideways-lr");
    let side = |axis: &str, end: bool| match (axis, vertical) {
        ("inline", false) => if end == rtl { "left" } else { "right" },
        ("inline", true) => if end == rtl { "top" } else { "bottom" },
        (_, false) => if end { "bottom" } else { "top" },
        (_, true) => if end == right_to_left { "left" } else { "right" },
    };
    match name {
        "inline-size" => return Some(if vertical { "height" } else { "width" }.into()),
        "block-size" => return Some(if vertical { "width" } else { "height" }.into()),
        "min-inline-size" => return Some(if vertical { "min-height" } else { "min-width" }.into()),
        "min-block-size" => return Some(if vertical { "min-width" } else { "min-height" }.into()),
        "max-inline-size" => return Some(if vertical { "max-height" } else { "max-width" }.into()),
        "max-block-size" => return Some(if vertical { "max-width" } else { "max-height" }.into()),
        _ => {}
    }
    if let Some(corner) = name.strip_prefix("border-").and_then(|n| n.strip_suffix("-radius")) {
        let (block, inline) = corner.split_once('-')?;
        let end = |v: &str| match v {
            "start" => Some(false),
            "end" => Some(true),
            _ => None,
        };
        let (a, b) = (side("block", end(block)?), side("inline", end(inline)?));
        let (v, h) = if vertical { (b, a) } else { (a, b) };
        return Some(format!("border-{v}-{h}-radius"));
    }
    let (head, axis, rest) = [("-inline-", "inline"), ("-block-", "block")].iter().find_map(|(sep, axis)| {
        let (head, rest) = name.split_once(sep)?;
        Some((head, *axis, rest))
    })?;
    let (end, tail) = match rest.strip_prefix("start") {
        Some(t) => (false, t),
        None => (true, rest.strip_prefix("end")?),
    };
    let side = side(axis, end);
    Some(if head == "inset" { side.to_owned() } else { format!("{head}-{side}{tail}") })
}

fn is_color_token(t: &str) -> bool {
    super::style::parse_color(t).is_some() || t.eq_ignore_ascii_case("currentcolor")
}

fn is_border_style(t: &str) -> bool {
    matches!(
        t,
        "none" | "hidden" | "dotted" | "dashed" | "solid" | "double" | "groove" | "ridge" | "inset" | "outset"
    )
}

fn border_side(prefix: &str, v: &str, imp: bool, out: &mut Vec<Decl>) {
    let (mut w, mut st, mut c) = ("medium", "none", "currentcolor");
    for t in split_ws(v) {
        if is_border_style(t) {
            st = t;
        } else if is_color_token(t) {
            c = t;
        } else {
            w = t;
        }
    }
    push(out, &format!("{prefix}-width"), w, imp);
    push(out, &format!("{prefix}-style"), st, imp);
    push(out, &format!("{prefix}-color"), c, imp);
}

/// Expand one declaration into `out`.
pub fn expand(d: &Decl, out: &mut Vec<Decl>) {
    let name = alias(&d.name);
    let v = d.value.trim();
    let imp = d.important;
    let lh = longhands(name);
    if name.starts_with("--") || lh.is_empty() {
        push(out, name, v, imp);
        return;
    }
    if v.contains("var(") {
        for l in &lh {
            push(out, l, &format!("\u{1}{name}\u{1}{v}"), imp);
        }
        return;
    }
    if matches!(v, "inherit" | "initial" | "unset" | "revert") {
        for l in &lh {
            push(out, l, v, imp);
        }
        return;
    }
    expand_value(name, v, imp, out);
}

/// Expand a shorthand with a `var()`-free value.
pub fn expand_value(name: &str, v: &str, imp: bool, out: &mut Vec<Decl>) {
    let toks = split_ws(v);
    match name {
        "margin" | "padding" | "inset" | "border-width" | "border-style" | "border-color" => {
            if let Some(vals) = four(&toks) {
                for (l, val) in longhands(name).iter().zip(vals) {
                    push(out, l, val, imp);
                }
            }
        }
        "margin-inline" | "padding-inline" | "margin-block" | "padding-block" | "inset-inline" | "inset-block"
        | "border-inline-width" | "border-inline-style" | "border-inline-color" | "border-block-width"
        | "border-block-style" | "border-block-color" => {
            if let Some(a) = toks.first() {
                let l = longhands(name);
                push(out, &l[0], a, imp);
                push(out, &l[1], toks.get(1).unwrap_or(a), imp);
            }
        }
        "background-clip" | "-webkit-background-clip" => {
            push(out, "background-clip", v, imp);
            push(out, "-webkit-background-clip", v, imp);
        }
        "border" => {
            for side in SIDES {
                border_side(&format!("border-{side}"), v, imp, out);
            }
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" | "border-inline-start" | "border-inline-end"
        | "border-block-start" | "border-block-end" => border_side(name, v, imp, out),
        "border-image" => {
            let source = toks.iter().find(|t| t.contains('('));
            push(out, "border-image-source", source.copied().unwrap_or("none"), imp);
            // Width and outset, which come after slashes.
            push(out, "border-image-width", if toks.iter().any(|t| !t.contains('(') && t.contains('/')) { "auto" } else { "1" }, imp);
        }
        "border-inline" | "border-block" => {
            for end in ["start", "end"] {
                border_side(&format!("{name}-{end}"), v, imp, out);
            }
        }
        "border-radius" => {
            // Horizontal radii, then vertical ones after a slash.
            let mut parts = v.split('/');
            let first = four(&split_ws(parts.next().unwrap_or("")));
            let second = parts.next().and_then(|p| four(&split_ws(p)));
            if let Some(vals) = first {
                for (k, (c, val)) in CORNERS.iter().zip(vals).enumerate() {
                    let value = second.map_or_else(|| val.to_owned(), |s| format!("{val} {}", s[k]));
                    push(out, &format!("border-{c}-radius"), &value, imp);
                }
            }
        }
        "columns" => {
            let (mut width, mut count) = ("auto", "auto");
            for t in toks {
                if t.parse::<u32>().is_ok() {
                    count = t;
                } else if t != "auto" {
                    width = t;
                }
            }
            push(out, "column-width", width, imp);
            push(out, "column-count", count, imp);
        }
        "column-rule" => border_side(name, v, imp, out),
        "grid-area" => {
            let parts: Vec<&str> = v.split('/').map(str::trim).collect();
            // A lone name stands for all four edges of that area.
            let named = |s: &str| !s.is_empty() && !s.contains(' ') && s != "auto" && s.parse::<i32>().is_err();
            let get = |k: usize| -> &str {
                let from = |k: usize| parts.get(k).copied().map_or("auto", |p| if named(p) { p } else { "auto" });
                parts.get(k).copied().unwrap_or_else(|| match k {
                    1 => from(0),
                    2 => from(0),
                    _ => if parts.len() > 1 { from(1) } else { from(0) },
                })
            };
            for (k, l) in longhands(name).iter().enumerate() {
                push(out, l, get(k), imp);
            }
        }
        "grid-template" | "grid" => grid_template(name, v, imp, out),
        "text-wrap" => {
            let (mut mode, mut style) = ("wrap", "auto");
            for t in toks {
                if matches!(t, "wrap" | "nowrap") { mode = t } else { style = t }
            }
            push(out, "text-wrap-mode", mode, imp);
            push(out, "text-wrap-style", style, imp);
        }
        "font-variant" => {
            let caps = |t: &&&str| t.ends_with("-caps") || **t == "unicase";
            let numeric: Vec<&str> = toks.iter().filter(|t| !caps(t) && **t != "none" && !t.contains("ligatures")).copied().collect();
            push(out, "font-variant-numeric", &if numeric.is_empty() { "normal".to_owned() } else { numeric.join(" ") }, imp);
            push(out, "font-variant-caps", toks.iter().find(caps).copied().unwrap_or("normal"), imp);
        }
        "background" => {
            // Single layer (the last layer carries the colour).
            let layers = super::css::split_top(v, b',');
            let mut color = "transparent".to_owned();
            let mut images = Vec::new();
            let mut positions = Vec::new();
            let mut sizes = Vec::new();
            let mut repeats = Vec::new();
            let (mut clips, mut origins) = (Vec::new(), Vec::new());
            for layer in &layers {
                let mut boxes: Vec<&str> = Vec::new();
                let mut img = "none".to_owned();
                let mut pos: Vec<&str> = Vec::new();
                let mut size: Vec<&str> = Vec::new();
                let mut rep: Vec<&str> = Vec::new();
                let mut after_slash = false;
                for t in split_ws(layer) {
                    if t == "/" {
                        after_slash = true;
                        continue;
                    }
                    let (t, slash_next) = t.split_once('/').map_or((t, None), |(a, b)| (a, Some(b)));
                    if t.starts_with("url(") || t.contains("gradient(") || t == "none" {
                        t.clone_into(&mut img);
                    } else if matches!(t, "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "space" | "round") {
                        rep.push(t);
                    } else if matches!(t, "border-box" | "padding-box" | "content-box" | "text") {
                        boxes.push(t);
                    } else if matches!(t, "fixed" | "scroll" | "local") {
                    } else if is_color_token(t) && !t.is_empty() {
                        t.clone_into(&mut color);
                    } else if !t.is_empty() {
                        if after_slash {
                            size.push(t);
                        } else {
                            pos.push(t);
                        }
                    }
                    if let Some(s) = slash_next {
                        after_slash = true;
                        if !s.is_empty() {
                            size.push(s);
                        }
                    }
                }
                images.push(img);
                // One box is for both, of two the first is the origin.
                clips.push(boxes.last().copied().unwrap_or("border-box"));
                origins.push(boxes.iter().find(|b| **b != "text").copied().unwrap_or("padding-box"));
                positions.push(if pos.is_empty() { "0% 0%".to_owned() } else { pos.join(" ") });
                sizes.push(if size.is_empty() { "auto".to_owned() } else { size.join(" ") });
                repeats.push(if rep.is_empty() { "repeat".to_owned() } else { rep.join(" ") });
            }
            push(out, "background-color", &color, imp);
            push(out, "background-image", &images.join(", "), imp);
            push(out, "background-position", &positions.join(", "), imp);
            push(out, "background-size", &sizes.join(", "), imp);
            push(out, "background-repeat", &repeats.join(", "), imp);
            if clips.iter().all(|b| *b == "text") {
                clips.truncate(1);
            }
            for name in ["background-clip", "-webkit-background-clip"] {
                push(out, name, &clips.join(", "), imp);
            }
            if origins.iter().all(|b| *b == "padding-box") {
                origins.truncate(1);
            }
            push(out, "background-origin", &origins.join(", "), imp);
        }
        "overflow" => {
            let x = toks.first().copied().unwrap_or("visible");
            let y = toks.get(1).copied().unwrap_or(x);
            push(out, "overflow-x", x, imp);
            push(out, "overflow-y", y, imp);
        }
        "gap" | "grid-gap" => {
            let r = toks.first().copied().unwrap_or("normal");
            let c = toks.get(1).copied().unwrap_or(r);
            push(out, "row-gap", r, imp);
            push(out, "column-gap", c, imp);
        }
        "flex" => {
            let (g, s, b) = match toks.as_slice() {
                ["none"] => ("0", "0", "auto"),
                ["auto"] => ("1", "1", "auto"),
                [one] if one.parse::<f32>().is_ok() => (*one, "1", "0%"),
                [one] => ("1", "1", *one),
                [a, b] if b.parse::<f32>().is_ok() => (*a, *b, "0%"),
                [a, b] => (*a, "1", *b),
                [a, b, c, ..] => (*a, *b, *c),
                [] => ("0", "1", "auto"),
            };
            push(out, "flex-grow", g, imp);
            push(out, "flex-shrink", s, imp);
            push(out, "flex-basis", b, imp);
        }
        "flex-flow" => {
            let mut dir = "row";
            let mut wrap = "nowrap";
            for t in toks {
                if t.contains("wrap") {
                    wrap = t;
                } else {
                    dir = t;
                }
            }
            push(out, "flex-direction", dir, imp);
            push(out, "flex-wrap", wrap, imp);
        }
        "place-items" | "place-content" | "place-self" => {
            let l = longhands(name);
            let a = toks.first().copied().unwrap_or("normal");
            let b = toks.get(1).copied().unwrap_or(a);
            push(out, &l[0], a, imp);
            push(out, &l[1], b, imp);
        }
        "text-decoration" => {
            let mut line = Vec::new();
            let mut style = "solid";
            let mut color = "currentcolor";
            let mut thickness = "auto";
            for t in toks {
                if matches!(t, "none" | "underline" | "overline" | "line-through" | "blink") {
                    line.push(t);
                } else if matches!(t, "solid" | "double" | "dotted" | "dashed" | "wavy") {
                    style = t;
                } else if is_color_token(t) {
                    color = t;
                } else {
                    thickness = t;
                }
            }
            let line = if line.is_empty() { "none".to_owned() } else { line.join(" ") };
            push(out, "text-decoration-line", &line, imp);
            push(out, "text-decoration-style", style, imp);
            push(out, "text-decoration-color", color, imp);
            push(out, "text-decoration-thickness", thickness, imp);
        }
        "outline" => {
            let (mut w, mut st, mut c) = ("medium", "none", "currentcolor");
            for t in toks {
                if is_border_style(t) || t == "auto" {
                    st = t;
                } else if is_color_token(t) {
                    c = t;
                } else {
                    w = t;
                }
            }
            push(out, "outline-width", w, imp);
            push(out, "outline-style", st, imp);
            push(out, "outline-color", c, imp);
        }
        "list-style" => {
            let mut ty = "disc";
            let mut pos = "outside";
            for t in toks {
                if t == "inside" || t == "outside" {
                    pos = t;
                } else if t != "none" || ty == "disc" {
                    ty = t;
                }
            }
            push(out, "list-style-type", ty, imp);
            push(out, "list-style-position", pos, imp);
        }
        "mask" | "-webkit-mask" => {
            let image = |t: &&str| t.starts_with("url(") || t.contains("gradient(");
            let images: Vec<&str> = super::css::split_top(v, b',').into_iter().map(|layer| split_ws(layer).into_iter().find(image).unwrap_or("none")).collect();
            push(out, "mask-image", &images.join(", "), imp);
        }
        "font" => {
            // `font: inherit` etc. handled above; a full font shorthand.
            let mut style = "normal";
            let mut weight = "normal";
            let mut i = 0;
            while i < toks.len() {
                let t = toks[i];
                if matches!(t, "italic" | "oblique") {
                    style = t;
                } else if matches!(t, "bold" | "bolder" | "lighter") || t.parse::<f32>().is_ok() {
                    weight = t;
                } else if t != "normal" && !matches!(t, "small-caps") {
                    break;
                }
                i += 1;
            }
            let (size, lh) = toks.get(i).map_or(("medium", "normal"), |t| t.split_once('/').map_or((*t, "normal"), |(a, b)| (a, b)));
            let family = toks.get(i + 1..).map(|r| r.join(" ")).unwrap_or_default();
            push(out, "font-style", style, imp);
            push(out, "font-weight", weight, imp);
            push(out, "font-size", size, imp);
            push(out, "line-height", lh, imp);
            push(out, "font-family", &family, imp);
        }
        "grid-column" | "grid-row" => {
            let l = longhands(name);
            let mut parts = v.split('/');
            let a = parts.next().unwrap_or("auto").trim();
            let b = parts.next().map_or("auto", str::trim);
            push(out, &l[0], a, imp);
            push(out, &l[1], b, imp);
        }
        "-webkit-text-stroke" => {
            let (mut w, mut c) = ("0", "currentcolor");
            for t in toks {
                *if is_color_token(t) { &mut c } else { &mut w } = t;
            }
            push(out, "-webkit-text-stroke-width", w, imp);
            push(out, "-webkit-text-stroke-color", c, imp);
        }
        "white-space" => {
            push(out, "white-space", v, imp);
            push(out, "text-wrap-mode", if matches!(v, "nowrap" | "pre") { "nowrap" } else { "wrap" }, imp);
        }
        _ => push(out, name, v, imp),
    }
}

/// `grid-template` and `grid`: `rows / columns`, optionally with area strings.
fn grid_template(name: &str, v: &str, imp: bool, out: &mut Vec<Decl>) {
    let mut parts = v.splitn(2, '/').map(str::trim);
    let (first, second) = (parts.next().unwrap_or("none"), parts.next().unwrap_or("none"));
    let mut rows = Vec::new();
    let mut areas = Vec::new();
    let mut flow = None;
    let mut columns = second.to_owned();
    for t in split_ws(first) {
        if t.starts_with(['"', '\'']) {
            if areas.len() > rows.len() {
                rows.push("auto");
            }
            areas.push(t);
        } else if t == "auto-flow" {
            flow = Some("row");
        } else {
            rows.push(t);
        }
    }
    if !areas.is_empty() && rows.len() < areas.len() {
        rows.push("auto");
    }
    let rows = if rows.is_empty() { "none".to_owned() } else { rows.join(" ") };
    if second.contains("auto-flow") {
        flow = Some("column");
        second.replace("auto-flow", "").trim().clone_into(&mut columns);
    }
    let row_flow = flow == Some("row");
    push(out, "grid-template-rows", if row_flow { "none" } else { &rows }, imp);
    push(out, "grid-template-columns", if flow == Some("column") { "none" } else { &columns }, imp);
    push(out, "grid-template-areas", &if areas.is_empty() { "none".to_owned() } else { areas.join(" ") }, imp);
    if name == "grid" {
        push(out, "grid-auto-flow", flow.unwrap_or("row"), imp);
        push(out, "grid-auto-rows", if row_flow && rows != "none" { &rows } else { "auto" }, imp);
        push(out, "grid-auto-columns", if flow == Some("column") && !columns.is_empty() { &columns } else { "auto" }, imp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exp(name: &str, value: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        expand(
            &Decl {
                name: name.into(),
                value: value.into(),
                important: false,
            },
            &mut out,
        );
        out.into_iter().map(|d| (d.name, d.value)).collect()
    }

    #[test]
    fn boxes() {
        let m = exp("padding", "1px 2px");
        assert_eq!(m[3], ("padding-left".into(), "2px".into()));
        let b = exp("border", "0 solid #e5e7eb");
        assert!(b.contains(&("border-left-color".into(), "#e5e7eb".into())));
        assert!(b.contains(&("border-top-width".into(), "0".into())));
        let w = exp("border-width", "1px 2px");
        assert_eq!(w[1], ("border-right-width".into(), "2px".into()));
        assert_eq!(exp("border-style", "solid")[0], ("border-top-style".into(), "solid".into()));
        assert_eq!(exp("border-color", "red")[3], ("border-left-color".into(), "red".into()));
        let f = exp("flex", "1");
        assert_eq!(f[2].1, "0%");
        let bg = exp("background", "#FFFFFF");
        assert_eq!(bg[0].1, "#FFFFFF");
        assert_eq!(bg[1].1, "none");
        assert_eq!(exp("padding-inline", "12px")[1], ("padding-inline-end".into(), "12px".into()));
        assert_eq!(exp("margin-block-start", "4px")[0].0, "margin-block-start");
        assert_eq!(exp("border-block-width", "1px 2px")[1], ("border-block-end-width".into(), "2px".into()));
        assert_eq!(physical("padding-inline-end", false, "horizontal-tb").as_deref(), Some("padding-right"));
        assert_eq!(physical("inset-inline-start", true, "horizontal-tb").as_deref(), Some("right"));
        assert_eq!(physical("border-block-start-width", false, "vertical-rl").as_deref(), Some("border-right-width"));
        assert_eq!(physical("border-start-end-radius", true, "horizontal-tb").as_deref(), Some("border-top-left-radius"));
        assert_eq!(physical("margin-top", true, "horizontal-tb"), None);
        assert!(exp("grid-area", "main").iter().all(|d| d.1 == "main"));
        assert_eq!(exp("grid-template", "'a b' 40px 'c c' / 1fr 2fr")[0].1, "40px auto");
        let v = exp("margin", "var(--x)");
        assert!(v[0].1.starts_with('\u{1}'));
    }
}
