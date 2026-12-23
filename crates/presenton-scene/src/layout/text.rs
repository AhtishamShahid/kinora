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
                    let _blen = ch.len_utf8();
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
                        p.segs.push((ps, p.text.len(), c, bi));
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

/// A shaped paragraph, cached per IFC root on the engine until a restyle touches it.
pub struct Built {
    layout: Layout<u32>,
    para: Para,
    /// Text actually shaped (trailing preserved newline removed).
    shaped_len: usize,
    /// Advances of white-space clusters shaped in the unbroken paragraph.
    context_adv: Option<std::collections::HashMap<usize, f32>>,
    /// (min-content, max-content) widths, without text-indent.
    intrinsic: Option<(Lu, Lu)>,
}

/// Cache `built` unless it holds atomic inlines, whose sizes depend on the pass.
fn keep_built(e: &mut Engine<'_>, root: usize, built: Built) {
    if built.para.atomics.is_empty() {
        e.text_cache.insert(root, built);
    }
}

fn take_built(e: &mut Engine<'_>, root: usize) -> Built {
    match e.text_cache.remove(&root) {
        Some(b) => b,
        None => build(e, root),
    }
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
    b.set_line_break_override(Some(parley::CHROMIUM_LINE_BREAK_OVERRIDE));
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
    Built { layout, para, shaped_len, context_adv: None, intrinsic: None }
}

/// Used line height (`ComputedLineHeightAsFixed`): a number multiplies the font size
/// rounded to a LayoutUnit, and the product is truncated to a LayoutUnit.
pub fn line_height_lu(s: &Style) -> Option<Lu> {
    let v = s.get("line-height");
    if v == "normal" {
        return None;
    }
    if let Ok(n) = v.parse::<f32>() {
        return Some(lu(to_px(lu_round(s.font_size)) as f32 * n));
    }
    s.line_height_px().map(lu_round)
}

/// Inline box metrics of a style: (ascent, descent) of the content area and the
/// leading-adjusted (ascent, descent) for the line box, in Lu.
fn box_metrics(e: &mut Engine<'_>, s: &Style) -> (Lu, Lu, Lu, Lu) {
    let (_, primary) = e.fonts.stack(&s.families(), s.font_weight(), s.italic());
    let m = primary.map(|f| e.fonts.faces[f].metrics(s.font_size)).unwrap_or_default();
    let asc = lu(m.ascent);
    let desc = lu(m.descent);
    let lh = line_height_lu(s).unwrap_or_else(|| lu(m.line_spacing()));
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
    let mut built = take_built(e, root);
    let h = layout_built(e, root, &mut built, cw, origin);
    keep_built(e, root, built);
    h
}

#[allow(clippy::too_many_lines)]
fn layout_built(e: &mut Engine<'_>, root: usize, built: &mut Built, cw: Lu, origin: (Lu, Lu)) -> Lu {
    if built.para.text.trim_matches('\u{0}').is_empty() || built.shaped_len == 0 && built.para.atomics.is_empty() {
        for &n in &built.para.nodes {
            e.frags.insert(n, Vec::new());
            e.frag_root.insert(n, root);
        }
        if built.shaped_len == 0 && built.para.text.ends_with('\n') {
            // A lone preserved newline still makes one line.
        } else {
            e.scroll_w.insert(root, (0, 0));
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
    // Advances of white space shaped in full context: Chromium keeps the paragraph's shape
    // result for spaces that hang at a line end (kerning with the next word included).
    if built.context_adv.is_none() {
        let mut context_adv = std::collections::HashMap::new();
        if built.para.text.contains([' ', '\u{3000}']) {
        let mut unbroken = built.layout.clone();
        unbroken.break_all_lines(None);
        for line in unbroken.lines() {
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(gr) = item {
                    for cl in gr.run().visual_clusters() {
                        let r = cl.text_range();
                        if built.para.text[r.clone()].chars().all(|c| c == ' ' || c == '\u{3000}') {
                            context_adv.insert(r.start, cl.advance());
                        }
                    }
                }
            }
        }
        }
        built.context_adv = Some(context_adv);
    }
    built.layout.break_all_lines(Some(width));
    let context_adv = built.context_adv.as_ref().expect("context advances");
    let indent = lu(root_style.px("text-indent").unwrap_or(0.0));
    let strut = box_metrics(e, &root_style);
    // Style metrics cache per style element.
    let mut metrics_of: std::collections::HashMap<usize, (Lu, Lu, Lu, Lu)> = std::collections::HashMap::new();
    let para = &built.para;
    let mut frags: std::collections::HashMap<usize, Vec<Frag>> = para.nodes.iter().map(|&n| (n, Vec::new())).collect();
    let mut inline_rects: std::collections::HashMap<usize, Vec<(f64, f64, f64, f64)>> = std::collections::HashMap::new();
    let mut y: Lu = 0;
    let mut max_w: Lu = 0;
    let mut min_x: Lu = 0;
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
        let avail = cw - if li == 0 { indent } else { 0 };
        // White space that becomes an item of its own: Chromium's line breaker splits
        // preserved spaces at the start of a line, and trailing spaces at a soft wrap or
        // when they overflow; collapsible spaces at a soft wrap have no box on the line.
        let mut order: Vec<usize> = (0..pieces.len()).collect();
        order.sort_by_key(|&k| pieces[k].0);
        let text_of = |k: usize| &para.text[pieces[k].0..pieces[k].1.min(para.text.len())];
        let is_space = |t: &str, nl: bool| !t.is_empty() && t.chars().all(|c| c == ' ' || c == '\t' || c == '\u{3000}' || (nl && c == '\n'));
        let preserved_el = |el: usize| e.styles[el].as_ref().is_some_and(|s| matches!(s.get("white-space"), "pre" | "pre-wrap" | "break-spaces"));
        let explicit = matches!(line.break_reason(), parley::BreakReason::Explicit);
        let soft_wrap = li + 1 < n_lines && !explicit;
        let hang = soft_wrap || lu_round(lm.advance) > avail;
        // 0 = leading, 1 = main, 2 = trailing.
        let mut class = vec![1u8; pieces.len()];
        if hang {
            for &k in order.iter().rev() {
                if is_space(text_of(k), explicit) {
                    class[k] = 2;
                } else {
                    break;
                }
            }
        }
        for &k in &order {
            if class[k] == 1 && preserved_el(pieces[k].4) && is_space(text_of(k), false) {
                class[k] = 0;
            } else {
                break;
            }
        }
        if order.iter().all(|&k| class[k] == 0) {
            class.fill(1);
        }
        // Items: (node, class) groups of clusters, plus atomic inlines.
        struct Item {
            node: Option<usize>,
            atomic: Option<usize>,
            class: u8,
            nb: usize,
            pstart: usize,
            x0: f32,
            x1: f32,
            el: usize,
            rel: Lu,
            w: Lu,
        }
        let mut items: Vec<Item> = Vec::new();
        let mut line_chars: Vec<(usize, usize, f32, f32, usize, bool)> = Vec::new();
        let mut collapsed_wrap: Vec<(usize, usize)> = Vec::new();
        for (k, &(ps, pe, x, adv, el)) in pieces.iter().enumerate() {
            let adv = if class[k] == 2 { context_adv.get(&ps).copied().unwrap_or(adv) } else { adv };
            let hidden = class[k] == 2 && soft_wrap && !preserved_el(el);
            // `segs` is sorted by para offset.
            let lo = para.segs.partition_point(|sg| sg.0 < ps);
            let hi = lo + para.segs[lo..].partition_point(|sg| sg.0 < pe);
            let segs = &para.segs[lo..hi];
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
            if let Some(it) = items.iter_mut().find(|it| it.node == Some(node) && it.class == class[k]) {
                it.nb = it.nb.min(nb);
                it.pstart = it.pstart.min(ps);
                it.x0 = it.x0.min(x);
                it.x1 = it.x1.max(x + adv);
            } else {
                items.push(Item { node: Some(node), atomic: None, class: class[k], nb, pstart: ps, x0: x, x1: x + adv, el, rel: 0, w: 0 });
            }
        }
        for &(id, x, _) in &boxes {
            let (el, idx, w, _) = para.atomics[id];
            items.push(Item { node: None, atomic: Some(id), class: 1, nb: 0, pstart: idx, x0: x, x1: x + to_px(w) as f32, el, rel: 0, w });
        }
        items.sort_by(|p, q| p.x0.total_cmp(&q.x0));
        // Item positions accumulate snapped (ceiled) item widths.
        let mut pos: Lu = 0;
        for it in &mut items {
            it.rel = pos;
            if it.atomic.is_none() {
                it.w = lu_ceil(it.x1 - it.x0);
            }
            pos += it.w;
        }
        let hanging: Lu = items.iter().filter(|it| it.class == 2 && preserved_el(it.el)).map(|it| it.w).sum();
        let line_w = pos - hanging;
        let free = avail - line_w;
        let mut off = match align.as_str() {
            "center" | "-webkit-center" => free / 2,
            "right" | "-webkit-right" => free,
            "end" if !rtl => free,
            "start" | "match-parent" if rtl => free,
            _ => 0,
        };
        if li == 0 {
            off += indent;
        }
        if align == "justify" && li + 1 < n_lines {
            off = if li == 0 { indent } else { 0 };
        }
        min_x = min_x.min(off);
        max_w = max_w.max(off + line_w);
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
        let ox = origin.0 + off;
        let vert = |el: usize| {
            let m = if el == root { strut } else { metrics_of[&el] };
            (origin.1 + baseline - m.0, m.0 + m.1)
        };
        let mut first_x: std::collections::HashMap<usize, (Lu, Lu, Lu)> = std::collections::HashMap::new();
        for it in &items {
            let fx = ox + it.rel;
            if let Some(id) = it.atomic {
                let (el, _, _, h) = para.atomics[id];
                let (m, _) = e.margin(el, cw);
                e.geo[el].x = fx + m.left;
                e.geo[el].y = origin.1 + baseline - h + m.top;
                continue;
            }
            let node = it.node.expect("text item");
            let (fy, fh) = vert(it.el);
            first_x.entry(node).or_insert((fx, fy, fh));
            frags.entry(node).or_default().push(Frag { x: to_px(fx), y: to_px(fy), w: to_px(it.w), h: to_px(fh) });
        }
        for (node, nb) in pending_collapsed.drain(..) {
            let rect = first_x.get(&node).map(|&(fx, fy, fh)| [to_px(fx), to_px(fy), 0.0, to_px(fh)]);
            char_boxes.entry(node).or_default().push((nb, rect));
        }
        for (node, nb, x, w, el, newline) in line_chars {
            let Some(it) = items.iter().find(|it| it.node == Some(node) && x >= it.x0 - 0.001 && x <= it.x1 + 0.001) else { continue };
            let (fy, fh) = vert(el);
            let cx = ox + it.rel + lu_round(x - it.x0);
            let cw = if newline { 0 } else { lu_round(x + w - it.x0) - lu_round(x - it.x0) };
            char_boxes.entry(node).or_default().push((nb, Some([to_px(cx), to_px(fy), to_px(cw), to_px(fh)])));
        }
        pending_collapsed = collapsed_wrap;
        for &il in &line_inlines {
            let (_, s0, e0) = *para.inlines.iter().find(|q| q.0 == il).expect("inline");
            let inside: Vec<&Item> = items.iter().filter(|it| it.pstart >= s0 && it.pstart < e0).collect();
            if inside.is_empty() {
                continue;
            }
            let x0 = inside.iter().map(|it| it.rel).min().unwrap_or(0);
            let x1 = inside.iter().map(|it| it.rel + it.w).max().unwrap_or(0);
            let m = metrics_of[&il];
            inline_rects.entry(il).or_default().push((to_px(ox + x0), to_px(origin.1 + baseline - m.0), to_px(x1 - x0), to_px(m.0 + m.1)));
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
    e.scroll_w.insert(root, (origin.0 + min_x, origin.0 + max_w));
    y
}

/// (min-content, max-content) widths of an IFC (content box).
pub fn ifc_intrinsic(e: &mut Engine<'_>, root: usize) -> (Lu, Lu) {
    let mut built = take_built(e, root);
    let (min, max) = match built.intrinsic {
        Some(v) => v,
        None if built.shaped_len == 0 => (0, 0),
        None => {
            built.layout.break_all_lines(None);
            let cw = built.layout.calculate_content_widths();
            (lu_ceil(cw.min), lu_ceil(cw.max))
        }
    };
    built.intrinsic = Some((min, max));
    keep_built(e, root, built);
    if max == 0 && min == 0 {
        return (0, 0);
    }
    let indent = lu(e.style(root).and_then(|s| s.px("text-indent")).unwrap_or(0.0));
    (min + indent, max + indent)
}
