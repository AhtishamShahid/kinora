//! Text owners, runs, lists.

use serde_json::{Map, Value, json};

use super::{SlideMapper, css};
use crate::snapshot::{Child, Node, SlideSnapshot};

fn is_inline(n: &Node) -> bool {
    n.style("display").starts_with("inline")
}

/// JavaScript `\s`: what export-core's whitespace rules treat as space.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn meaningful(t: &str) -> bool {
    t.chars().any(|c| !js_space(c))
}

/// Whether `n` owns text: a non-blank text node, or inline descendants with text.
pub(crate) fn has_inline_text(s: &SlideSnapshot, n: &Node) -> bool {
    n.children.iter().any(|c| match c {
        // Spaces kept by `white-space` count as text (export-core writes " ").
        Child::Text(t) => {
            meaningful(&t.text)
                || (matches!(n.style("white-space"), "pre" | "pre-wrap" | "break-spaces") && t.text.contains(' '))
        }
        Child::Element(e) => {
            let c = &s.nodes[*e];
            is_inline(c) && c.content.is_none() && !matches!(c.tag.as_str(), "ul" | "ol") && has_inline_text(s, c)
        }
    })
}

/// Normalise a text node's data as export-core does: pre/pre-wrap verbatim; a
/// blank node is one space; otherwise whitespace around newlines collapses to
/// a single newline.
fn normalise(text: &str, white_space: &str) -> String {
    let pre = matches!(white_space, "pre" | "pre-wrap" | "break-spaces" | "pre-line");
    if !meaningful(text) {
        return " ".to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if js_space(chars[i]) {
            // A maximal whitespace span: becomes "\n" if it holds a newline.
            let start = i;
            while i < chars.len() && js_space(chars[i]) {
                i += 1;
            }
            let span = &chars[start..i];
            if pre && span.contains(&'\n') {
                // Preserved breaks: every newline; spaces after a newline go.
                let first = span.iter().position(|c| *c == '\n').unwrap_or(0);
                out.extend(&span[..first]);
                out.extend(span[first..].iter().filter(|c| **c == '\n'));
            } else if span.contains(&'\n') {
                out.push('\n');
            } else {
                out.extend(span);
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn transform(text: &str, t: &str) -> String {
    match t {
        "uppercase" => text.to_uppercase(),
        "lowercase" => text.to_lowercase(),
        "capitalize" => {
            let mut out = String::with_capacity(text.len());
            let mut start = true;
            for c in text.chars() {
                if start && c.is_alphanumeric() {
                    out.extend(c.to_uppercase());
                    start = false;
                } else {
                    if c.is_whitespace() {
                        start = true;
                    }
                    out.push(c);
                }
            }
            out
        }
        _ => text.to_owned(),
    }
}

/// The PPTX typeface for a node's used font.
pub(crate) fn font_name(n: &Node) -> String {
    match n.font.as_deref() {
        None => "Times New Roman".to_owned(),
        Some("sans-serif" | "cursive" | "system-ui" | "fantasy" | "ui-sans-serif" | "ui-rounded") => "Noto Sans".to_owned(),
        Some("serif" | "ui-serif" | "math" | "fangsong") => "Noto Serif".to_owned(),
        Some("monospace" | "ui-monospace") => "Noto Sans Mono".to_owned(),
        Some(f) => f.to_owned(),
    }
}

#[derive(Clone, Copy, Default)]
struct Decor {
    underline: bool,
    strike: bool,
}

impl Decor {
    fn with(self, n: &Node) -> Self {
        let l = n.style("text-decoration-line");
        Self { underline: self.underline || l.contains("underline"), strike: self.strike || l.contains("line-through") }
    }
}

/// Run font properties of a node.
fn font(n: &Node, d: Decor) -> Value {
    let mut f = Map::new();
    f.insert("name".into(), json!(font_name(n)));
    f.insert("size".into(), json!(css::px(n.style("font-size"))));
    f.insert("font_weight".into(), json!(n.style("font-weight").parse::<f64>().unwrap_or(400.0)));
    f.insert("italic".into(), json!(matches!(n.style("font-style"), "italic") || n.style("font-style").starts_with("oblique")));
    // export-core reads `color` (not `-webkit-text-fill-color`).
    let color = css::color(n.style("color")).unwrap_or(css::Rgba::BLACK);
    f.insert("color".into(), json!(color.hex()));
    let clip_text = n.style("-webkit-background-clip") == "text";
    if color.a < 1.0 && !clip_text {
        f.insert("opacity".into(), json!(color.a));
    }
    if d.underline {
        f.insert("underline".into(), json!(true));
    }
    if d.strike {
        f.insert("strike".into(), json!(true));
    }
    if n.style("-webkit-background-clip") == "text"
        && let Some(g) = css::gradient(n.style("background-image"))
        && let Some(v) = super::gradient_fill(&g)
    {
        f.insert("gradient".into(), v["gradient"].clone());
    }
    Value::Object(f)
}

struct Run {
    text: String,
    font: Value,
}

/// Space characters used to stand in for inline boxes drawn as separate shapes,
/// widest first, as fractions of an em.
const SPACERS: [(char, f64); 6] = [
    ('\u{2003}', 1.0),
    ('\u{2002}', 0.5),
    ('\u{2004}', 1.0 / 3.0),
    ('\u{2005}', 0.25),
    ('\u{2006}', 1.0 / 6.0),
    ('\u{200a}', 1.0 / 12.0),
];

fn spacer(width: f64, font_px: f64) -> String {
    let mut out = String::new();
    if font_px <= 0.0 {
        return out;
    }
    let mut rest = width;
    for (c, f) in SPACERS {
        let w = f * font_px;
        while rest + 1e-6 >= w {
            out.push(c);
            rest -= w;
        }
    }
    out
}

/// A box that is drawn as its own shape when it appears inline.
fn has_visual_box(n: &Node) -> bool {
    css::color(n.style("background-color")).is_some_and(|c| !c.is_transparent())
        || n.style("background-image") != "none"
        || super::has_border(n)
}

/// Stands in for `<br>` while runs are trimmed (a break survives trimming).
const BR: char = '\u{e000}';
/// A preserved space that survives trimming.
const KEEP_SPACE: char = '\u{e001}';

struct Collect<'m, 'a> {
    m: &'m mut SlideMapper<'a>,
    runs: Vec<Run>,
    only_text: bool,
    /// The owner also has block-level children.
    mixed: bool,
    /// The owner's font: `<br>` runs take it wherever the break sits.
    owner_font: Option<Value>,
    /// The text owner: its own text nodes are trimmed at the paragraph ends.
    owner: usize,
}

impl Collect<'_, '_> {
    fn push(&mut self, text: String, font: Value) {
        if text.is_empty() {
            return;
        }
        // Line breaks are runs in the owner's font, wherever they sit.
        if let Some(owner) = self.owner_font.clone()
            && text.contains(['\n', BR])
            && owner != font
        {
            let mut piece = String::new();
            for ch in text.chars() {
                let br = matches!(ch, '\n' | BR);
                if br != piece.starts_with(['\n', BR]) && !piece.is_empty() {
                    let f = if piece.starts_with(['\n', BR]) { owner.clone() } else { font.clone() };
                    self.push_one(std::mem::take(&mut piece), f);
                }
                piece.push(ch);
            }
            let f = if piece.starts_with(['\n', BR]) { owner } else { font };
            self.push_one(piece, f);
            return;
        }
        self.push_one(text, font);
    }

    fn push_one(&mut self, text: String, font: Value) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.runs.last_mut()
            && last.font == font
        {
            last.text.push_str(&text);
            return;
        }
        self.runs.push(Run { text, font });
    }

    /// Runs of node `k`'s inline content.
    fn walk(&mut self, k: usize, d: Decor) {
        let s = self.m.s;
        let n = &s.nodes[k];
        let d = d.with(n);
        for c in &n.children {
            match c {
                Child::Text(t) => {
                    let text = normalise(&t.text, n.style("white-space")).replace('\u{a0}', " ");
                    let mut text = transform(&text, n.style("text-transform"));
                    if k != self.owner && matches!(n.style("white-space"), "pre" | "pre-wrap" | "break-spaces") {
                        // Preserved spaces inside inline children survive trimming.
                        text = text.replace(' ', &KEEP_SPACE.to_string()).replace('\n', &BR.to_string());
                    }
                    self.push(text, font(n, d));
                }
                Child::Element(e) => {
                    let e = *e;
                    let c = &s.nodes[e];
                    if c.tag == "br" {
                        self.m.consumed[e] = true;
                        self.only_text = false;
                        let f = self.owner_font.clone().unwrap_or_else(|| font(n, d));
                        self.push(BR.to_string(), f);
                        continue;
                    }
                    if !is_inline(c) || matches!(c.tag.as_str(), "ul" | "ol") {
                        self.only_text = false;
                        self.mixed = true;
                        continue;
                    }
                    self.only_text = false;
                    if c.content.is_some() || has_visual_box(c) {
                        // Drawn as its own shape; a spacer keeps the line's layout.
                        let sp = spacer(c.rect.w, css::px(n.style("font-size")));
                        self.push(sp, font(n, d));
                        continue;
                    }
                    self.m.consumed[e] = true;
                    self.walk(e, d);
                }
            }
        }
    }
}

/// Paragraph runs of a text owner: trimmed, empty when nothing is left.
fn collect_runs(m: &mut SlideMapper<'_>, i: usize, d: Decor) -> (Vec<Run>, bool, bool) {
    let owner_font = Some(font(&m.s.nodes[i], d.with(&m.s.nodes[i])));
    let mut c = Collect { m, runs: Vec::new(), only_text: true, mixed: false, owner_font, owner: i };
    c.walk(i, d);
    let (only_text, mixed) = (c.only_text, c.mixed);
    let runs = trim(c.runs);
    (runs, only_text, mixed)
}

fn alignment(n: &Node) -> i64 {
    let rtl = n.style("direction") == "rtl";
    match n.style("text-align") {
        "start" if rtl => return 3,
        "end" if rtl => return 1,
        "center" | "-webkit-center" => return 2,
        "right" | "end" | "-webkit-right" => return 3,
        "justify" => return 4,
        "left" | "-webkit-left" => return 1,
        _ => {}
    }
    let display = n.style("display");
    let column = n.style("flex-direction").starts_with("column");
    if display.ends_with("flex") {
        let main = if column { n.style("align-items") } else { n.style("justify-content") };
        if main == "center" {
            return 2;
        }
    }
    if display.ends_with("grid") && n.style("justify-items") == "center" {
        return 2;
    }
    1
}

fn paragraph(n: &Node, runs: Vec<Run>) -> Map<String, Value> {
    let mut p = Map::new();
    p.insert("alignment".into(), json!(alignment(n)));
    let lh = n.style("line-height");
    if lh != "normal" {
        p.insert("line_height".into(), json!(css::px(lh)));
    }
    let ls = n.style("letter-spacing");
    if ls != "normal" && css::px(ls) != 0.0 {
        p.insert("letter_spacing".into(), json!(css::px(ls)));
    }
    let runs: Vec<Value> = runs.into_iter().map(|r| json!({ "text": r.text, "font": r.font })).collect();
    p.insert("text_runs".into(), Value::Array(runs));
    p
}

fn padding(n: &Node) -> Value {
    json!({
        "top": css::px(n.style("padding-top")),
        "bottom": css::px(n.style("padding-bottom")),
        "left": css::px(n.style("padding-left")),
        "right": css::px(n.style("padding-right")),
    })
}

/// Whether the owner centres its content vertically (flex, grid or table-cell
/// centring; export-core reads the layout properties, not the geometry).
fn centred(_s: &SlideSnapshot, n: &Node) -> bool {
    let display = n.style("display");
    if n.style("vertical-align") == "middle" || matches!(display, "inline-block" | "inline-flex") {
        return true;
    }
    if display.ends_with("flex") {
        let column = n.style("flex-direction").starts_with("column");
        let cross = if column { n.style("justify-content") } else { n.style("align-items") };
        return cross == "center";
    }
    if display.ends_with("grid") {
        return n.style("align-items") == "center";
    }
    display == "table-cell" && n.style("vertical-align") == "middle"
}

fn single_line(s: &SlideSnapshot, n: &Node) -> bool {
    let mut ys: Vec<f64> = Vec::new();
    for c in &n.children {
        if let Child::Text(t) = c {
            for l in &t.lines {
                if !ys.iter().any(|y| (y - l.rect.y).abs() < 1.0) {
                    ys.push(l.rect.y);
                }
            }
        }
    }
    let _ = s;
    ys.len() <= 1
}

/// A text owner: one text box (with the owner's fill, border and shadow).
pub(crate) fn text_box(m: &mut SlideMapper<'_>, i: usize) {
    let s = m.s;
    let n = &s.nodes[i];
    if let Some((v, by_ancestor)) = m.clip_info(i) {
        // A box cut by an overflow ancestor, or rotated text cut by the
        // slide: the visible part of the element (text included) as a picture.
        if (by_ancestor && !m.draws_nothing_box(n)) || m.rotation(i).is_some() {
            m.consume_subtree(i);
            m.raster(i, v, super::RasterMode::Element);
            return;
        }
    }
    let decor = ancestors_decor(s, i);
    let (runs, only_text, mixed) = collect_runs(m, i, decor);
    if runs.is_empty() {
        m.box_shape(i, None);
        return;
    }
    if m.clip_info(i).is_some() {
        // Cut by the slide: the box as a picture; the text keeps its full box.
        m.box_shape(i, None);
        let shape = text_shape(m, i, runs, only_text, false);
        m.shapes.push(shape);
        return;
    }
    let clip_text = n.style("-webkit-background-clip") == "text";
    let radius = super::corner_radii(n).iter().any(|r| *r > 0.0);
    let raster = n.style("filter") != "none"
        || css::shadows(n.style("box-shadow")).iter().any(|l| l.inset)
        || (n.style("background-image") != "none" && !clip_text && {
            let g = css::gradient(n.style("background-image"));
            g.as_ref().and_then(super::gradient_fill).is_none()
                || css::color(n.style("background-color")).is_some_and(|c| !c.is_transparent())
        });
    let separate = radius || raster;
    if separate {
        m.box_shape(i, None);
    }
    let mut shape = text_shape(m, i, runs, only_text || mixed, !separate);
    if mixed {
        // Loose text beside block children: export-core places the box at the
        // last text node's lines and draws it after the children.
        if let Some(r) = last_text_rect(n) {
            shape["position"]["top"] = json!(r.y);
            shape["position"]["height"] = json!(r.h);
        }
        shape["text_wrap"] = json!(true);
        m.defer(i, shape);
        return;
    }
    m.shapes.push(shape);
    if !separate {
        m.side_borders(i);
    }
}

fn last_text_rect(n: &Node) -> Option<crate::snapshot::Rect> {
    let t = n.children.iter().rev().find_map(|c| match c {
        Child::Text(t) if meaningful(&t.text) => Some(t),
        _ => None,
    })?;
    let mut it = t.lines.iter().map(|l| l.rect);
    let first = it.next()?;
    Some(it.fold(first, |a, r| {
        let x = a.x.min(r.x);
        let y = a.y.min(r.y);
        crate::snapshot::Rect { x, y, w: a.right().max(r.right()) - x, h: a.bottom().max(r.bottom()) - y }
    }))
}

fn ancestors_decor(s: &SlideSnapshot, i: usize) -> Decor {
    let mut chain = Vec::new();
    let mut p = s.nodes[i].parent;
    while let Some(k) = p {
        chain.push(k);
        p = s.nodes[k].parent;
    }
    chain.iter().rev().fold(Decor::default(), |d, k| d.with(&s.nodes[*k]))
}

fn text_shape(m: &SlideMapper<'_>, i: usize, runs: Vec<Run>, only_text: bool, with_box: bool) -> Value {
    let s = m.s;
    let n = &s.nodes[i];
    // A rotated box keeps its own size; a scaled/skewed one (any other
    // transform on it or an ancestor) takes its bounding box. Fonts stay unscaled.
    let (bw, bh) = if m.rotation(i).is_none() && n.matrix.is_some() { (n.rect.w, n.rect.h) } else { (n.size.w, n.size.h) };
    let w = bw + 2.0;
    let (mut position, rotation) = m.placed(i, w, bh);
    // export-core pins a text box's left edge inside the slide.
    if position["left"].as_f64().is_some_and(|x| x < 0.0) {
        position["left"] = json!(0.0);
    }
    let mut t = Map::new();
    t.insert("shape_type".into(), json!("textbox"));
    t.insert("position".into(), position);
    if let Some(r) = rotation {
        t.insert("rotation".into(), json!(r));
    }
    t.insert("margin".into(), padding(n));
    if with_box {
        if n.style("-webkit-background-clip") != "text"
            && let Some(f) = m.fill(i)
        {
            t.insert("fill".into(), f);
        }
        if let Some(st) = m.stroke(i) {
            t.insert("stroke".into(), st);
        }
        if let Some(sh) = m.shadow(i) {
            t.insert("shadow".into(), sh);
        }
    }
    let wrap = !(only_text && single_line(s, n));
    t.insert("text_wrap".into(), json!(wrap));
    if centred(s, n) {
        t.insert("vertical_alignment".into(), json!(3));
    }
    t.insert("paragraphs".into(), json!([paragraph(n, runs)]));
    Value::Object(t)
}

// ---- lists ------------------------------------------------------------------------

fn bullet(list: &Node, li: &Node) -> Option<Value> {
    let ty = li.style("list-style-type");
    if ty == "none" {
        return None;
    }
    if list.tag == "ol" {
        let format = match ty {
            "lower-alpha" | "lower-latin" => "alphaLcPeriod",
            "upper-alpha" | "upper-latin" => "alphaUcPeriod",
            "lower-roman" => "romanLcPeriod",
            "upper-roman" => "romanUcPeriod",
            _ => "arabicPeriod",
        };
        return Some(json!({ "type": "number", "format": format }));
    }
    let ch = match ty {
        "circle" => "\u{25cb}",
        "square" => "\u{25aa}",
        _ => "\u{2022}",
    };
    Some(json!({ "type": "default", "char": ch }))
}

fn list_items(m: &mut SlideMapper<'_>, list: usize, level: usize, out: &mut Vec<Value>) {
    let s = m.s;
    for li in s.nodes[list].element_children() {
        let node = &s.nodes[li];
        if matches!(node.tag.as_str(), "ul" | "ol") {
            list_items(m, li, level + 1, out);
            continue;
        }
        let (raw, _) = collect_li(m, li);
        // A typed marker leading a marker-less item becomes the bullet (spaces
        // preserved by `white-space` after it stay).
        let mut typed = None;
        let mut runs = trim_ws(raw);
        if node.style("list-style-type") == "none"
            && let Some(first) = runs.first()
            && let Some(ch) = typed_marker(&first.text)
        {
            typed = Some(ch);
            let rest = first.text.trim_start_matches(ch).to_owned();
            runs[0].text = rest;
            runs.retain(|r| !r.text.is_empty());
        }
        let runs = trim(runs);
        let mut p = paragraph(node, runs);
        p.insert("level".into(), json!(level));
        // Space after = the gap to the next item (margins or flex/grid gap);
        // the last item uses its bottom margin.
        let next = s.nodes[list].element_children().skip_while(|c| *c != li).nth(1);
        let bottom = match next {
            Some(k) if s.nodes[k].tag == "li" => (s.nodes[k].rect.y - node.rect.bottom()).max(0.0),
            _ => css::px(node.style("margin-bottom")),
        };
        p.insert("spacing".into(), json!({ "top": css::px(node.style("margin-top")), "bottom": bottom }));
        if let Some(ch) = typed {
            p.insert("bullet".into(), json!({ "type": "default", "char": ch.to_string() }));
        } else if let Some(b) = bullet(&s.nodes[list], node) {
            p.insert("bullet".into(), b);
        }
        out.push(Value::Object(p));
        for c in node.element_children() {
            if matches!(s.nodes[c].tag.as_str(), "ul" | "ol") {
                list_items(m, c, level + 1, out);
            }
        }
    }
}

/// A bullet glyph typed at the start of an item (`<span>•</span>…`).
fn typed_marker(t: &str) -> Option<char> {
    let ch = t.trim_start().chars().next()?;
    matches!(ch, '•' | '◦' | '▪' | '‣' | '●' | '○' | '■').then_some(ch)
}

/// Runs of a list item, block children included inline.
fn collect_li(m: &mut SlideMapper<'_>, li: usize) -> (Vec<Run>, bool) {
    let s = m.s;
    let d = ancestors_decor(s, li);
    let owner_font = Some(font(&s.nodes[li], d.with(&s.nodes[li])));
    let mut c = Collect { m, runs: Vec::new(), only_text: true, mixed: false, owner_font, owner: li };
    walk_li(&mut c, li, d);
    (c.runs, false)
}

fn walk_li(c: &mut Collect<'_, '_>, k: usize, d: Decor) {
    let s = c.m.s;
    // Inline content (text, inline children); nested lists are skipped.
    c.walk(k, d);
    let d2 = d.with(&s.nodes[k]);
    for e in s.nodes[k].element_children() {
        let node = &s.nodes[e];
        if !is_inline(node) && !matches!(node.tag.as_str(), "ul" | "ol") && node.content.is_none() {
            c.m.consumed[e] = true;
            walk_li(c, e, d2);
        }
    }
}

/// Trim the paragraph's ends and turn break markers into newlines.
fn trim(runs: Vec<Run>) -> Vec<Run> {
    let mut runs = trim_ws(runs);
    for r in &mut runs {
        r.text = r.text.replace(BR, "\n").replace(KEEP_SPACE, " ");
    }
    runs
}

fn trim_ws(mut runs: Vec<Run>) -> Vec<Run> {
    let ascii_ws = |ch: char| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}');
    while let Some(first) = runs.first_mut() {
        let t = first.text.trim_start_matches(ascii_ws).to_owned();
        if t.is_empty() {
            runs.remove(0);
        } else {
            first.text = t;
            break;
        }
    }
    while let Some(last) = runs.last_mut() {
        let t = last.text.trim_end_matches(ascii_ws).to_owned();
        if t.is_empty() {
            runs.pop();
        } else {
            last.text = t;
            break;
        }
    }
    runs
}

/// A top-level `ul`/`ol`: one text box, one paragraph per item.
pub(crate) fn list(m: &mut SlideMapper<'_>, i: usize) {
    let s = m.s;
    let n = &s.nodes[i];
    let mut paragraphs = Vec::new();
    list_items(m, i, 0, &mut paragraphs);
    if paragraphs.is_empty() {
        return;
    }
    let fs = css::px(n.style("font-size"));
    let x = (n.rect.x - fs).max(0.0);
    let mut t = Map::new();
    t.insert("shape_type".into(), json!("textbox"));
    t.insert("position".into(), json!({ "left": x, "top": n.rect.y, "width": n.rect.w + fs, "height": n.rect.h }));
    t.insert("margin".into(), padding(n));
    if let Some(f) = m.fill(i) {
        t.insert("fill".into(), f);
    }
    t.insert("text_wrap".into(), json!(true));
    t.insert("paragraphs".into(), Value::Array(paragraphs));
    m.shapes.push(Value::Object(t));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace() {
        assert_eq!(normalise("\n    Hello world\n    second\n  ", "normal"), "\nHello world\nsecond\n");
        assert_eq!(normalise("\n  ", "normal"), " ");
        assert_eq!(normalise("pre   line\n   next", "pre-line"), "pre   line\nnext");
        assert_eq!(normalise(" a ", "pre"), " a ");
    }

    #[test]
    fn spacers() {
        assert_eq!(spacer(74.515_625, 20.0), "\u{2003}\u{2003}\u{2003}\u{2002}\u{2006}");
        assert_eq!(spacer(82.06, 20.0), "\u{2003}\u{2003}\u{2003}\u{2003}\u{200a}");
        assert_eq!(spacer(136.75, 20.0), "\u{2003}\u{2003}\u{2003}\u{2003}\u{2003}\u{2003}\u{2002}\u{2004}");
        assert_eq!(spacer(20.0, 20.0), "\u{2003}");
    }
}
