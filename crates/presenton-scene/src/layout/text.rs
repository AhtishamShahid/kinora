//! Inline formatting contexts: white-space processing, shaping and line breaking with parley,
//! Chromium's line box model (rounded font metrics, half-leading floored to whole pixels,
//! LayoutUnit accumulation) and per-text-node line fragments.

use std::borrow::Cow;

use parley::{
    FontFamily, FontFamilyName, FontStyle, FontVariation, FontWeight, InlineBox, Layout, LineHeight, OverflowWrap,
    PositionedLayoutItem, StyleProperty, TextWrapMode, WordBreak,
};

use super::dom::NodeData;
use super::engine::{Avail, Engine, Frag, Gap, InlineRects, Lu, lu, lu_ceil, lu_round, to_px};
use super::style::Style;

/// A collected paragraph.
#[derive(Default)]
struct Para {
    text: String,
    /// (para start, para end, text node, node byte start, node byte end) for emitted text.
    segs: Vec<(usize, usize, usize, usize)>,
    /// (para start, para end, style element).
    ranges: Vec<(usize, usize, usize)>,
    /// Inline elements: (element, para start, para end).
    inlines: Vec<(usize, usize, usize)>,
    /// Atomic inlines: (element, para index, width, height).
    atomics: Vec<(usize, usize, Lu, Lu)>,
    /// Text nodes that took part (all of them, even fully collapsed).
    nodes: Vec<usize>,
    last_space: bool,
}

fn collapses(ws: &str) -> (bool, bool) {
    // (collapse spaces, preserve newlines)
    match ws {
        "pre" | "pre-wrap" | "break-spaces" => (false, true),
        "pre-line" => (true, true),
        _ => (true, false),
    }
}

fn transform(s: &str, tt: &str) -> String {
    match tt {
        "uppercase" => s.to_uppercase(),
        "lowercase" => s.to_lowercase(),
        "capitalize" => {
            let mut out = String::new();
            let mut start = true;
            for c in s.chars() {
                if start && c.is_alphabetic() {
                    out.extend(c.to_uppercase());
                    start = false;
                } else {
                    out.push(c);
                    if c.is_whitespace() {
                        start = true;
                    }
                }
            }
            out
        }
        _ => s.to_owned(),
    }
}

fn collect(e: &mut Engine<'_>, el: usize, p: &mut Para) {
    let kids = e.box_children(el);
    for c in kids {
        match &e.dom.nodes[c].data {
            NodeData::Text(t) => {
                let t = t.clone();
                p.nodes.push(c);
                let style = e.style(el).expect("style");
                let (collapse, keep_nl) = collapses(style.get("white-space"));
                let tt = style.get("text-transform").to_owned();
                let start = p.text.len();
                for (bi, ch) in t.char_indices() {
                    let blen = ch.len_utf8();
                    let is_ws = matches!(ch, ' ' | '\t' | '\n' | '\r');
                    let out: Option<String> = if collapse && is_ws {
                        if ch == '\n' && keep_nl {
                            p.last_space = false;
                            Some("\n".into())
                        } else if p.last_space || p.text.is_empty() || p.text.ends_with('\n') {
                            None
                        } else {
                            p.last_space = true;
                            Some(" ".into())
                        }
                    } else if ch == '\r' {
                        None
                    } else {
                        p.last_space = false;
                        Some(if ch == '\t' && !collapse { "\t".into() } else { transform(&ch.to_string(), &tt) })
                    };
                    if let Some(o) = out {
                        let ps = p.text.len();
                        p.text.push_str(&o);
                        p.segs.push((ps, p.text.len(), c, bi + blen.min(0)));
                    }
                }
                let end = p.text.len();
                if end > start {
                    p.ranges.push((start, end, el));
                }
            }
            NodeData::Element(_) => {
                let Some(cs) = e.style(c) else { continue };
                if matches!(cs.get("position"), "absolute" | "fixed") {
                    continue;
                }
                let display = cs.display().to_owned();
                let tag = e.dom.element(c).map(|x| x.tag.clone()).unwrap_or_default();
                if tag == "br" {
                    let ps = p.text.len();
                    p.text.push('\n');
                    p.ranges.push((ps, ps + 1, el));
                    p.last_space = false;
                    continue;
                }
                if display == "inline" && !super::engine::is_replaced(&tag) {
                    let start = p.text.len();
                    collect(e, c, p);
                    p.inlines.push((c, start, p.text.len()));
                } else {
                    // Atomic inline.
                    let cb_w = e.geo[el].w.max(0);
                    let (w, h) = e.layout(c, Avail { cb_w, cb_h: None, w: None, h: None, shrink: true });
                    let (m, _) = e.margin(c, cb_w);
                    let ps = p.text.len();
                    p.text.push('\u{FFFC}');
                    p.ranges.push((ps, p.text.len(), el));
                    p.atomics.push((c, ps, w + m.left + m.right, h + m.top + m.bottom));
                    p.last_space = false;
                }
            }
            NodeData::Document => {}
        }
    }
}

/// Map from para byte offset to (node, node byte offset).
fn para_to_node(p: &Para, pos: usize) -> Option<(usize, usize)> {
    let k = p.segs.partition_point(|s| s.1 <= pos);
    p.segs.get(k).map(|s| (s.2, s.3))
}

struct Built {
    layout: Layout<u32>,
    para: Para,
    /// Text actually shaped (trailing preserved newline removed).
    shaped_len: usize,
}

/// The size glyphs are scaled at: Skia hands FreeType the text size in 26.6 fixed point
/// (`FT_Set_Char_Size`), truncating it to 1/64 px, and unhinted advances scale with it.
fn shaping_size(size: f32) -> f32 {
    (size * 64.0).floor() / 64.0
}

fn face_aliases(e: &mut Engine<'_>, s: &Style) -> (Vec<String>, Option<usize>) {
    let families = s.families();
    let (stack, primary) = e.fonts.stack(&families, s.font_weight(), s.italic());
    (stack.iter().map(|&f| e.fonts.faces[f].alias.clone()).collect(), primary)
}

fn build(e: &mut Engine<'_>, root: usize) -> Built {
    let mut para = Para::default();
    collect(e, root, &mut para);
    // Trailing collapsible space at the end of the paragraph.
    let root_ws = e.style(root).map_or("normal", |s| s.get("white-space")).to_owned();
    if para.text.ends_with(' ') && collapses(&root_ws).0 && para.last_space {
        para.text.pop();
        let l = para.text.len();
        para.segs.retain(|s| s.0 < l);
        for r in &mut para.ranges {
            r.1 = r.1.min(l);
        }
    }
    let mut shaped_len = para.text.len();
    if para.text.ends_with('\n') {
        shaped_len -= 1;
    }
    let text = para.text[..shaped_len].to_owned();
    // Styles per range.
    struct RangeStyle {
        start: usize,
        end: usize,
        aliases: Vec<String>,
        size: f32,
        weight: f32,
        italic: bool,
        ls: f32,
        ws: f32,
        opsz: Option<f32>,
        nowrap: bool,
        anywhere: bool,
        break_all: bool,
    }
    let mut rs = Vec::new();
    for &(start, end, el) in &para.ranges {
        let s = e.style(el).expect("style").clone();
        let (aliases, primary) = face_aliases(e, &s);
        let opsz = primary.filter(|&f| e.fonts.faces[f].has_opsz && s.get("font-optical-sizing") == "auto").map(|_| s.font_size);
        let ws = s.get("white-space");
        let ow = s.get("overflow-wrap");
        let wb = s.get("word-break");
        rs.push(RangeStyle {
            start: start.min(shaped_len),
            end: end.min(shaped_len),
            aliases,
            size: s.font_size,
            weight: s.font_weight(),
            italic: s.italic(),
            ls: s.letter_spacing(),
            ws: s.px("word-spacing").unwrap_or(0.0),
            opsz,
            nowrap: matches!(ws, "nowrap" | "pre"),
            anywhere: matches!(ow, "anywhere" | "break-word") || wb == "break-word",
            break_all: wb == "break-all",
        });
    }
    let root_style = e.style(root).expect("style").clone();
    let (root_aliases, _) = face_aliases(e, &root_style);
    let mut b = e.lcx.ranged_builder(&mut e.fonts.fcx, &text, 1.0, false);
    b.set_base_direction(if root_style.get("direction") == "rtl" { parley::BaseDirection::Rtl } else { parley::BaseDirection::Ltr });
    let fam = |a: &[String]| FontFamily::List(Cow::Owned(a.iter().map(|x| FontFamilyName::Named(Cow::Owned(x.clone()))).collect()));
    b.push_default(StyleProperty::FontFamily(fam(&root_aliases)));
    b.push_default(StyleProperty::FontSize(shaping_size(root_style.font_size)));
    b.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(1.0)));
    for r in &rs {
        if r.start >= r.end {
            continue;
        }
        let range = r.start..r.end;
        b.push(StyleProperty::FontFamily(fam(&r.aliases)), range.clone());
        b.push(StyleProperty::FontSize(shaping_size(r.size)), range.clone());
        b.push(StyleProperty::FontWeight(FontWeight::new(r.weight)), range.clone());
        if r.italic {
            b.push(StyleProperty::FontStyle(FontStyle::Italic), range.clone());
        }
        if r.ls != 0.0 {
            b.push(StyleProperty::LetterSpacing(r.ls), range.clone());
        }
        if r.ws != 0.0 {
            b.push(StyleProperty::WordSpacing(r.ws), range.clone());
        }
        if let Some(o) = r.opsz {
            let v = [FontVariation { tag: parley::setting::Tag::new(b"opsz"), value: o }];
            b.push(StyleProperty::FontVariations(parley::FontVariations::List(Cow::Owned(v.to_vec()))), range.clone());
        }
        if r.nowrap {
            b.push(StyleProperty::TextWrapMode(TextWrapMode::NoWrap), range.clone());
        }
        if r.anywhere {
            b.push(StyleProperty::OverflowWrap(OverflowWrap::Anywhere), range.clone());
        }
        if r.break_all {
            b.push(StyleProperty::WordBreak(WordBreak::BreakAll), range.clone());
        }
    }
    for (k, &(_, idx, w, h)) in para.atomics.iter().enumerate() {
        if idx < shaped_len {
            b.push_inline_box(InlineBox {
                id: k as u64,
                index: idx,
                width: to_px(w) as f32,
                height: to_px(h) as f32,
                baseline: None,
                vertical_align: parley::VerticalAlign::BASELINE,
            });
        }
    }
    let layout = b.build(&text);
    Built { layout, para, shaped_len }
}

/// Inline box metrics of a style: (ascent, descent) of the content area and the
/// leading-adjusted (ascent, descent) for the line box, in Lu.
fn box_metrics(e: &mut Engine<'_>, s: &Style) -> (Lu, Lu, Lu, Lu) {
    let (_, primary) = e.fonts.stack(&s.families(), s.font_weight(), s.italic());
    let m = primary.map(|f| e.fonts.faces[f].metrics(s.font_size)).unwrap_or_default();
    let asc = lu(m.ascent);
    let desc = lu(m.descent);
    let lh = match s.line_height_px() {
        Some(px) => lu_round(px),
        None => lu(m.line_spacing()),
    };
    let half = (lh - (asc + desc)) / 2;
    // NGLineHeightMetrics::AddLeading: ascent += half_leading.Floor() (whole pixels).
    let half_floor = half.div_euclid(64) * 64;
    let a = asc + half_floor;
    let d = lh - a;
    (asc, desc, a, d)
}

/// Lay out the IFC rooted at `root` with content width `cw`; `origin` is the content box
/// origin in the root's border box. Returns the content height.
pub fn layout_ifc(e: &mut Engine<'_>, root: usize, cw: Lu, origin: (Lu, Lu)) -> Lu {
    let mut built = build(e, root);
    if built.para.text.trim_matches('\u{0}').is_empty() || built.shaped_len == 0 && built.para.atomics.is_empty() {
        for &n in &built.para.nodes {
            e.frags.insert(n, Vec::new());
            e.frag_root.insert(n, root);
        }
        if built.shaped_len == 0 && built.para.text.ends_with('\n') {
            // A lone preserved newline still makes one line.
        } else {
            e.scroll_w.insert(root, 0);
            return 0;
        }
    }
    let width = to_px(cw) as f32;
    let root_style = e.style(root).expect("style").clone();
    let align = root_style.get("text-align").to_owned();
    let rtl = root_style.get("direction") == "rtl";
    if align == "justify" {
        e.note_gap(root, Gap::Justify);
        built.layout.set_alignment(parley::Alignment::Justify, parley::AlignmentOptions::default());
    }
    built.layout.break_all_lines(Some(width));
    let indent = lu(root_style.px("text-indent").unwrap_or(0.0));
    let strut = box_metrics(e, &root_style);
    // Style metrics cache per style element.
    let mut metrics_of: std::collections::HashMap<usize, (Lu, Lu, Lu, Lu)> = std::collections::HashMap::new();
    let para = &built.para;
    let mut frags: std::collections::HashMap<usize, Vec<Frag>> = para.nodes.iter().map(|&n| (n, Vec::new())).collect();
    let mut inline_rects: std::collections::HashMap<usize, Vec<(f64, f64, f64, f64)>> = std::collections::HashMap::new();
    let mut y: Lu = 0;
    let mut max_w: Lu = 0;
    let lines: Vec<_> = built.layout.lines().collect();
    let mut char_boxes: std::collections::HashMap<usize, Vec<(usize, Option<[f64; 4]>)>> = std::collections::HashMap::new();
    let mut pending_collapsed: Vec<(usize, usize)> = Vec::new();
    let n_lines = lines.len();
    for (li, line) in lines.iter().enumerate() {
        let lm = line.metrics();
        // Pieces: (para start, para end, x float, advance float, style element)
        let mut pieces: Vec<(usize, usize, f32, f32, usize)> = Vec::new();
        let mut boxes: Vec<(usize, f32, f32)> = Vec::new();
        for item in line.items() {
            match item {
                PositionedLayoutItem::GlyphRun(gr) => {
                    let run = gr.run();
                    let mut x = gr.offset();
                    for cl in run.visual_clusters() {
                        let r = cl.text_range();
                        let adv = cl.advance();
                        let el = para.ranges.iter().find(|q| q.0 <= r.start && r.start < q.1).map_or(root, |q| q.2);
                        pieces.push((r.start, r.end, x, adv, el));
                        x += adv;
                    }
                }
                PositionedLayoutItem::InlineBox(ib) => boxes.push((ib.id as usize, ib.x, ib.width)),
            }
        }
        // Line content extent (without hanging trailing white space).
        let visible = lm.advance - lm.hanging_advance;
        let line_w = lu_round(visible);
        max_w = max_w.max(line_w + if li == 0 { indent } else { 0 });
        let avail = cw - if li == 0 { indent } else { 0 };
        let free = avail - line_w;
        let mut off = match align.as_str() {
            "center" | "-webkit-center" => free / 2,
            "right" | "-webkit-right" => free,
            "end" => if rtl { 0 } else { free },
            "start" | "match-parent" => if rtl { free } else { 0 },
            "justify" => 0,
            _ => 0,
        };
        if li == 0 {
            off += indent;
        }
        if align == "justify" && li + 1 < n_lines {
            off = if li == 0 { indent } else { 0 };
        }
        // Vertical metrics.
        let (mut a, mut d) = (strut.2, strut.3);
        let mut els: Vec<usize> = pieces.iter().map(|p| p.4).collect();
        els.sort_unstable();
        els.dedup();
        let mut line_inlines: Vec<usize> = Vec::new();
        for &(il, s0, e0) in &para.inlines {
            if pieces.iter().any(|p| p.0 >= s0 && p.0 < e0) {
                line_inlines.push(il);
            }
        }
        for &el in els.iter().chain(line_inlines.iter()) {
            if el == root {
                continue;
            }
            let m = *metrics_of.entry(el).or_insert_with(|| {
                let s = e.styles[el].clone().expect("style");
                box_metrics(e, &s)
            });
            a = a.max(m.2);
            d = d.max(m.3);
        }
        for &(id, _, _) in &boxes {
            let (_, _, _, h) = para.atomics[id];
            a = a.max(h);
        }
        let baseline = y + a;
        // Text fragments.
        let ox = origin.0 + off;
        // White space that gets a fragment of its own (Chromium's line breaker splits
        // preserved spaces at the start of a line and hanging spaces before a break into
        // separate items); collapsible spaces at a soft wrap have no box on this line.
        let mut order: Vec<usize> = (0..pieces.len()).collect();
        order.sort_by_key(|&k| pieces[k].0);
        let is_space = |t: &str, nl: bool| !t.is_empty() && t.chars().all(|c| c == ' ' || c == '\t' || c == '\u{3000}' || (nl && c == '\n'));
        let preserved_el = |el: usize| e.styles[el].as_ref().is_some_and(|s| matches!(s.get("white-space"), "pre" | "pre-wrap" | "break-spaces"));
        // 0 = leading, 1 = main, 2 = trailing.
        let mut class = vec![1u8; pieces.len()];
        let explicit = matches!(line.break_reason(), parley::BreakReason::Explicit);
        // Spaces before a forced break only hang (as their own item) when they overflow.
        let wraps = li + 1 < n_lines && (!explicit || lu_round(lm.advance) > avail);
        if wraps {
            for &k in order.iter().rev() {
                let (ps, pe, ..) = pieces[k];
                if is_space(&para.text[ps..pe.min(para.text.len())], explicit) {
                    class[k] = 2;
                } else {
                    break;
                }
            }
        }
        for &k in &order {
            let (ps, pe, _, _, el) = pieces[k];
            if class[k] == 1 && preserved_el(el) && is_space(&para.text[ps..pe.min(para.text.len())], false) {
                class[k] = 0;
            } else {
                break;
            }
        }
        if order.iter().all(|&k| class[k] == 0) {
            for c in &mut class {
                *c = 1;
            }
        }
        // (node, class) -> (min node byte, x0, x1, style element); BTreeMap keeps line order.
        let mut per_node: std::collections::BTreeMap<(usize, u8), (usize, f32, f32, usize)> = std::collections::BTreeMap::new();
        let mut inline_x: std::collections::HashMap<usize, (f32, f32)> = std::collections::HashMap::new();
        let mut line_chars: Vec<(usize, usize, f32, f32, usize, bool)> = Vec::new();
        let mut collapsed_wrap: Vec<(usize, usize)> = Vec::new();
        for (k, &(ps, pe, x, adv, el)) in pieces.iter().enumerate() {
            let hidden = class[k] == 2 && !preserved_el(el) && !explicit;
            // Characters of the cluster.
            let segs: Vec<&(usize, usize, usize, usize)> = para.segs.iter().filter(|sg| sg.0 >= ps && sg.0 < pe).collect();
            let n = segs.len().max(1) as f32;
            for (j, sg) in segs.iter().enumerate() {
                if hidden {
                    collapsed_wrap.push((sg.2, sg.3));
                } else {
                    line_chars.push((sg.2, sg.3, x + adv * j as f32 / n, adv / n, el, para.text[sg.0..sg.1].starts_with('\n')));
                }
            }
            if hidden {
                continue;
            }
            let Some((node, nb)) = para_to_node(para, ps) else { continue };
            for &(il, s0, e0) in &para.inlines {
                if ps >= s0 && ps < e0 {
                    let ent = inline_x.entry(il).or_insert((f32::MAX, f32::MIN));
                    ent.0 = ent.0.min(x);
                    ent.1 = ent.1.max(x + adv);
                }
            }
            let ent = per_node.entry((node, class[k])).or_insert((nb, f32::MAX, f32::MIN, el));
            ent.0 = ent.0.min(nb);
            ent.1 = ent.1.min(x);
            ent.2 = ent.2.max(x + adv);
        }
        let vert = |el: usize| {
            let m = if el == root { strut } else { metrics_of[&el] };
            (origin.1 + baseline - m.0, m.0 + m.1)
        };
        let mut first_x: std::collections::HashMap<usize, (Lu, Lu, Lu)> = std::collections::HashMap::new();
        for ((node, _), (nb, x0, x1, el)) in per_node {
            let (fy, fh) = vert(el);
            let fx = ox + lu_round(x0);
            let fw = lu_round(x1) - lu_round(x0);
            first_x.entry(node).or_insert((fx, fy, fh));
            frags.entry(node).or_default().push(Frag { start: nb, x: to_px(fx), y: to_px(fy), w: to_px(fw), h: to_px(fh) });
        }
        for (node, nb) in pending_collapsed.drain(..) {
            let rect = first_x.get(&node).map(|&(fx, fy, fh)| [to_px(fx), to_px(fy), 0.0, to_px(fh)]);
            char_boxes.entry(node).or_default().push((nb, rect));
        }
        for (node, nb, x, w, el, newline) in line_chars {
            let (fy, fh) = vert(el);
            let cx = ox + lu_round(x);
            let cw = if newline { 0 } else { lu_round(x + w) - lu_round(x) };
            char_boxes.entry(node).or_default().push((nb, Some([to_px(cx), to_px(fy), to_px(cw), to_px(fh)])));
        }
        pending_collapsed = collapsed_wrap;
        for &il in &line_inlines {
            let (_, s0, e0) = *para.inlines.iter().find(|q| q.0 == il).expect("inline");
            let _ = (s0, e0);
            let Some(&(x0, x1)) = inline_x.get(&il) else { continue };
            let m = metrics_of[&il];
            let fx = ox + lu_round(x0);
            let fw = lu_round(x1) - lu_round(x0);
            inline_rects.entry(il).or_default().push((to_px(fx), to_px(origin.1 + baseline - m.0), to_px(fw), to_px(m.0 + m.1)));
        }
        for &(id, x, _w) in &boxes {
            let (el, _, _, h) = para.atomics[id];
            let (m, _) = e.margin(el, cw);
            e.geo[el].x = ox + lu_round(x) + m.left;
            e.geo[el].y = origin.1 + baseline - h + m.top;
        }
        y += a + d;
    }
    for (node, nb) in pending_collapsed {
        char_boxes.entry(node).or_default().push((nb, None));
    }
    for (node, v) in frags {
        e.frags.insert(node, v);
        e.frag_root.insert(node, root);
    }
    for (node, mut v) in char_boxes {
        v.sort_by_key(|c| c.0);
        e.char_boxes.insert(node, v);
    }
    for (il, rects) in inline_rects {
        e.inline_rects.insert(il, InlineRects { ifc_root: root, rects });
    }
    e.scroll_w.insert(root, max_w);
    y
}

/// (min-content, max-content) widths of an IFC (content box).
pub fn ifc_intrinsic(e: &mut Engine<'_>, root: usize) -> (Lu, Lu) {
    let mut built = build(e, root);
    if built.shaped_len == 0 {
        return (0, 0);
    }
    built.layout.break_all_lines(None);
    let cw = built.layout.calculate_content_widths();
    let indent = lu(e.style(root).and_then(|s| s.px("text-indent")).unwrap_or(0.0));
    (lu_ceil(cw.min) + indent, lu_ceil(cw.max) + indent)
}
