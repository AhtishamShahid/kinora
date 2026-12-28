//! Inline formatting contexts: shaping and line breaking with parley, then Chromium's line box
//! model: a line holds items (one per text node, direction, script and run of white space, plus
//! atomic inlines and the edges of inline boxes) whose widths are rounded up to a LayoutUnit;
//! ascents and descents come from rounded font metrics with half-leading in whole pixels.
//! White-space processing is in [`super::para`].

use std::borrow::Cow;
use std::collections::HashMap;

use parley::layout::YieldData;
use parley::setting::Tag;
use parley::{
    BreakReason, FloatedBox, FontFamily, FontFamilyName, FontFeature, FontFeatures, FontStyle, FontVariation, FontWeight, InlineBox,
    Layout, LineHeight, OverflowWrap, PositionedLayoutItem, StyleProperty, TextWrapMode, WordBreak,
};

use super::engine::{Engine, Frag, Gap, InlineRects, Lu, LU_MAX, StaticPos, lu, lu_ceil, lu_round, to_px};
use presenton_export::emoji::emoji_runs;
use super::para::{Object, Para};
use super::sizing::{Avail, Cb, Contents, Inner};
use super::style::Style;

/// A shaped paragraph, cached per IFC root on the engine until a restyle touches it.
pub struct Built {
    layout: Layout<u32>,
    para: Para,
    /// Characters in fallback fonts that count for the height of their line.
    tall: Vec<Tall>,
    /// Advances of the hyphens of soft hyphens, by offset.
    hyphens: HashMap<usize, f32>,
    /// Advances of white space in the unbroken paragraph, by offset.
    context_adv: Option<HashMap<usize, f32>>,
    /// (min-content, max-content) widths, without `text-indent`.
    intrinsic: Option<(Lu, Lu)>,
}

/// Characters `start..end` of a range with `line-height: normal`, in a fallback font reaching
/// `a` above and `d` below the baseline: such a font counts besides the first one.
#[derive(Debug, Clone, Copy)]
struct Tall {
    range: usize,
    start: usize,
    end: usize,
    a: Lu,
    d: Lu,
}

impl Built {
    /// Whether the paragraph makes any line.
    fn has_lines(&self) -> bool {
        !self.para.text.is_empty() || self.para.forced_line
    }
}

fn with_built<T>(e: &mut Engine<'_>, root: usize, f: impl FnOnce(&mut Engine<'_>, &mut Built) -> T) -> T {
    let mut built = match e.text_cache.remove(&root) {
        Some(b) => b,
        None => build(e, root),
    };
    let out = f(e, &mut built);
    e.text_cache.insert(root, built);
    out
}

/// The size glyphs are scaled at: Skia hands FreeType the text size in 26.6 fixed point
/// (`FT_Set_Char_Size`), truncating it to 1/64 px, and unhinted advances scale with it.
pub(super) fn shaping_size(size: f32) -> f32 {
    (size * 64.0).floor() / 64.0
}

/// OpenType features the style asks for.
fn features(s: &Style) -> Vec<FontFeature> {
    let mut out = Vec::new();
    let mut on = |tag: &[u8; 4], value: u16| out.push(FontFeature { tag: Tag::new(tag), value });
    for (keyword, tag) in [
        ("tabular-nums", b"tnum"),
        ("proportional-nums", b"pnum"),
        ("lining-nums", b"lnum"),
        ("oldstyle-nums", b"onum"),
        ("diagonal-fractions", b"frac"),
        ("stacked-fractions", b"afrc"),
        ("ordinal", b"ordn"),
        ("slashed-zero", b"zero"),
    ] {
        if s.get("font-variant-numeric").split_whitespace().any(|k| k == keyword) {
            on(tag, 1);
        }
    }
    match s.get("font-variant-caps") {
        "small-caps" => on(b"smcp", 1),
        "all-small-caps" => {
            on(b"smcp", 1);
            on(b"c2sc", 1);
        }
        _ => {}
    }
    if s.get("font-kerning") == "none" {
        on(b"kern", 0);
    }
    for f in super::css::split_top(s.get("font-feature-settings"), b',') {
        let mut parts = f.split_whitespace();
        if let Some(tag) = parts.next().map(super::css::unquote)
            && let Ok(tag) = <&[u8; 4]>::try_from(tag.as_bytes())
        {
            on(tag, match parts.next() {
                Some("off") => 0,
                Some(n) => n.parse().unwrap_or(1),
                None => 1,
            });
        }
    }
    out
}

/// What [`font_units`] and [`advance`] need to know of a style.
pub fn font_key(s: &Style) -> super::style::FontKey {
    super::style::font_key(s.get("font-family").to_owned(), s.font_weight(), s.italic(), s.get("font-variation-settings"), (s.get("font-optical-sizing") == "auto").then_some(s.font_size))
}

/// Axes of variable fonts for parley.
fn variations(settings: &str, auto_size: Option<f32>) -> StyleProperty<'static, u32> {
    let list: Vec<FontVariation> = presenton_export::variations::axes(settings, auto_size).iter().map(|(tag, value)| FontVariation { tag: Tag::new(tag), value: *value }).collect();
    StyleProperty::FontVariations(parley::FontVariations::List(Cow::Owned(list)))
}

/// The font-relative units of a font.
pub fn font_units(fonts: &mut super::font::FontDb<'_>, lcx: &mut parley::LayoutContext<u32>, key: &super::style::FontKey) -> super::style::Units {
    let face = first_face(fonts, key);
    super::style::Units {
        ch: advance(fonts, lcx, key, "0"),
        ex: face.map_or(0.5, |f| fonts.faces[f].metrics(UNITS_SIZE).x_height / UNITS_SIZE),
        scripts: face.and_then(|f| super::math::script_sizes(&fonts.faces[f])),
    }
}

/// The fonts `text` takes in the style of `el`: those asked for, then the fallback chain.
fn font_stack(e: &mut Engine<'_>, s: &Style, text: &str) -> Vec<usize> {
    let mut stack = e.fonts.stack(&s.families(), s.font_weight(), s.italic());
    stack.extend(e.fonts.fallback(&stack, text, s.font_weight(), s.italic()));
    stack
}

/// Shape a short text by itself and give each glyph to `f`: font file, glyph, size, and how far
/// it is raised.
pub fn each_glyph(e: &mut Engine<'_>, el: usize, text: &str, mut f: impl FnMut(&[u8], u32, f32, f32)) {
    let Some(s) = e.styles[el].clone() else { return };
    let stack = font_stack(e, &s, text);
    let names: Vec<FontFamilyName<'_>> = stack.iter().map(|&f| FontFamilyName::Named(Cow::Owned(e.fonts.faces[f].alias.clone()))).collect();
    let mut b = e.lcx.ranged_builder(&mut e.fonts.fcx, text, 1.0, false);
    b.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(names))));
    b.push_default(StyleProperty::FontSize(shaping_size(s.used_size())));
    b.push_default(StyleProperty::FontWeight(FontWeight::new(s.font_weight())));
    if s.italic() {
        b.push_default(StyleProperty::FontStyle(FontStyle::Italic));
    }
    let mut layout: Layout<u32> = b.build(text);
    layout.break_all_lines(None);
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else { continue };
            let baseline = run.baseline();
            let font = run.run().font().clone();
            for g in run.positioned_glyphs() {
                f(font.data.as_ref(), g.id, s.used_size(), baseline - g.y);
            }
        }
    }
}

/// Font size to measure font-relative units at.
const UNITS_SIZE: f32 = 100.0;

fn first_face(fonts: &mut super::font::FontDb<'_>, key: &super::style::FontKey) -> Option<usize> {
    let families: Vec<String> = super::css::split_top(&key.0, b',').iter().map(|f| super::css::unquote(f.trim()).to_owned()).collect();
    fonts.stack(&families, key.1 as f32, key.2).first().copied()
}

/// Advance of a short text in the first available font, in em.
pub fn advance(fonts: &mut super::font::FontDb<'_>, lcx: &mut parley::LayoutContext<u32>, key: &super::style::FontKey, text: &str) -> f32 {
    const SIZE: f32 = UNITS_SIZE;
    let Some(face) = first_face(fonts, key) else { return 0.5 };
    let names: Vec<FontFamilyName<'_>> = vec![FontFamilyName::Named(Cow::Owned(fonts.faces[face].alias.clone()))];
    let mut b = lcx.ranged_builder(&mut fonts.fcx, text, 1.0, false);
    b.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(names))));
    b.push_default(StyleProperty::FontSize(SIZE));
    b.push_default(StyleProperty::FontWeight(FontWeight::new(key.1 as f32)));
    if key.2 {
        b.push_default(StyleProperty::FontStyle(FontStyle::Italic));
    }
    if key.3 != "normal" {
        b.push_default(variations(&key.3, None));
    }
    let mut layout: Layout<u32> = b.build(text);
    layout.break_all_lines(None);
    layout.lines().next().map_or(0.5 * SIZE, |l| l.metrics().advance) / SIZE
}

/// `word-break: break-all`: Chromium's table keeps letters together, so ask before it.
static BREAK_ALL: &parley::LineBreakOverrideFn = &(break_all as fn(parley::LineBreakContext) -> Option<bool>);

fn break_all(cx: parley::LineBreakContext) -> Option<bool> {
    if cx.before.is_alphanumeric() && cx.after.is_alphanumeric() { Some(true) } else { parley::CHROMIUM_LINE_BREAK_OVERRIDE(cx) }
}

/// Room for a line `width` wide: Chromium lets a line be 1/64 px longer.
fn room(width: Lu) -> f32 {
    to_px(width.saturating_add(1)) as f32
}

struct RangeStyle {
    start: usize,
    end: usize,
    aliases: Vec<String>,
    opsz: bool,
    style: Style,
}

fn build(e: &mut Engine<'_>, root: usize) -> Built {
    let para = Para::collect(e, root);
    let text = para.text.clone();
    let mut ranges = Vec::with_capacity(para.ranges.len());
    let emoji_runs = emoji_runs(&text);
    let mut tall: Vec<Tall> = Vec::new();
    let emoji_face = if emoji_runs.is_empty() { None } else { e.fonts.emoji_face() };
    let families = |e: &mut Engine<'_>, s: &Style, text: &str| -> (Vec<usize>, bool) {
        let stack = font_stack(e, s, text);
        let opsz = stack.first().is_some_and(|&f| e.fonts.faces[f].has_opsz) && s.get("font-optical-sizing") == "auto";
        (stack, opsz)
    };
    let names = |e: &Engine<'_>, stack: &[usize]| -> Vec<String> { stack.iter().map(|&f| e.fonts.faces[f].alias.clone()).collect() };
    for (k, r) in para.ranges.iter().enumerate() {
        let Some(style) = e.styles[r.el].clone() else { continue };
        let (stack, opsz) = families(e, &style, &text[r.start..r.end]);
        if style.get("line-height") == "normal" && (stack.len() > 1 || emoji_face.is_some()) {
            for (at, c) in text[r.start..r.end].char_indices().filter(|&(_, c)| !c.is_whitespace() && !c.is_control() && !super::font::is_invisible(c)) {
                let at = r.start + at;
                let run = emoji_runs.partition_point(|run| run.end <= at);
                let face = emoji_face.filter(|_| emoji_runs.get(run).is_some_and(|run| run.contains(&at))).or_else(|| stack.iter().copied().find(|&f| e.fonts.faces[f].covers(c)));
                let Some(face) = face.filter(|&f| Some(&f) != stack.first()) else { continue };
                let (_, _, a, d) = leaded(&e.fonts.faces[face].metrics(style.used_size()), None);
                match tall.last_mut() {
                    Some(t) if t.range == k && t.end == at && (t.a, t.d) == (a, d) => t.end = at + c.len_utf8(),
                    _ => tall.push(Tall { range: k, start: at, end: at + c.len_utf8(), a, d }),
                }
            }
        }
        // Fonts without small capitals get smaller capitals, which is not done here.
        let needs: &[[u8; 4]] = match style.get("font-variant-caps") {
            "" | "normal" => &[],
            "small-caps" => &[*b"smcp"],
            "all-small-caps" => &[*b"smcp", *b"c2sc"],
            _ => &[[0; 4]],
        };
        if text[r.start..r.end].contains(char::is_alphabetic) && stack.iter().any(|&f| needs.iter().any(|t| !e.fonts.faces[f].substitutes(*t))) {
            e.note_gap(r.el, Gap::TextFeature);
        }
        let aliases = names(e, &stack);
        ranges.push(RangeStyle { start: r.start, end: r.end, aliases, opsz, style });
    }
    let root_style = e.styles[root].clone().unwrap_or_else(Style::initial);
    let root_stack = families(e, &root_style, "").0;
    let root_aliases = names(e, &root_stack);
    let emoji = emoji_face.map(|f| e.fonts.faces[f].alias.clone());
    let mut b = e.lcx.ranged_builder(&mut e.fonts.fcx, &text, 1.0, false);
    let anywhere = ranges.iter().any(|r| r.style.get("word-break") == "break-all");
    b.set_line_break_override(Some(if anywhere { BREAK_ALL } else { parley::CHROMIUM_LINE_BREAK_OVERRIDE }));
    b.set_base_direction(match (root_style.get("unicode-bidi"), root_style.get("direction")) {
        ("plaintext", _) => parley::BaseDirection::Auto,
        (_, "rtl") => parley::BaseDirection::Rtl,
        _ => parley::BaseDirection::Ltr,
    });
    let fam = |a: &[String]| FontFamily::List(Cow::Owned(a.iter().map(|x| FontFamilyName::Named(Cow::Owned(x.clone()))).collect()));
    b.push_default(StyleProperty::FontFamily(fam(&root_aliases)));
    b.push_default(StyleProperty::FontSize(shaping_size(root_style.used_size())));
    b.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(1.0)));
    if e.bs[root].nowrap {
        b.push_default(StyleProperty::TextWrapMode(TextWrapMode::NoWrap));
    }
    for r in ranges.iter().filter(|r| r.start < r.end) {
        let s = &r.style;
        let range = r.start..r.end;
        b.push(StyleProperty::FontFamily(fam(&r.aliases)), range.clone());
        b.push(StyleProperty::FontSize(shaping_size(s.used_size())), range.clone());
        b.push(StyleProperty::FontWeight(FontWeight::new(s.font_weight())), range.clone());
        if s.italic() {
            b.push(StyleProperty::FontStyle(FontStyle::Italic), range.clone());
        }
        let (letter, word) = (s.letter_spacing(), s.px("word-spacing").unwrap_or(0.0));
        if letter != 0.0 {
            b.push(StyleProperty::LetterSpacing(letter), range.clone());
        }
        if word != 0.0 {
            b.push(StyleProperty::WordSpacing(word), range.clone());
        }
        if r.opsz || s.get("font-variation-settings") != "normal" {
            b.push(variations(s.get("font-variation-settings"), r.opsz.then_some(s.font_size)), range.clone());
        }
        let features = features(s);
        if !features.is_empty() {
            b.push(StyleProperty::FontFeatures(FontFeatures::List(Cow::Owned(features))), range.clone());
        }
        let ws = s.get("white-space");
        b.push(StyleProperty::TextWrapMode(if matches!(ws, "nowrap" | "pre") { TextWrapMode::NoWrap } else { TextWrapMode::Wrap }), range.clone());
        let wb = s.get("word-break");
        if matches!(s.get("overflow-wrap"), "anywhere" | "break-word") || wb == "break-word" {
            b.push(StyleProperty::OverflowWrap(OverflowWrap::Anywhere), range.clone());
        }
        match wb {
            "break-all" => b.push(StyleProperty::WordBreak(WordBreak::BreakAll), range.clone()),
            "keep-all" => b.push(StyleProperty::WordBreak(WordBreak::KeepAll), range.clone()),
            _ => {}
        }
    }
    if let Some(alias) = emoji {
        for run in &emoji_runs {
            for r in ranges.iter().filter(|r| r.start < run.end && r.end > run.start) {
                let range = r.start.max(run.start)..r.end.min(run.end);
                let mut stack = vec![alias.clone()];
                stack.extend(r.aliases.iter().cloned());
                b.push(StyleProperty::FontFamily(fam(&stack)), range.clone());
                b.push(StyleProperty::LetterSpacing(r.style.letter_spacing() + super::font::EMOJI_EXTRA_ADVANCE * r.style.font_size), range);
            }
        }
    }
    for (k, o) in para.objects.iter().enumerate() {
        b.push_inline_box(InlineBox {
            id: k as u64,
            index: o.at,
            width: 0.0,
            height: 0.0,
            baseline: None,
            vertical_align: parley::VerticalAlign::BASELINE,
        });
    }
    for (k, f) in para.floats.iter().enumerate() {
        b.push_floated_box(FloatedBox { id: k as u64, index: f.at });
    }
    let layout = b.build(&text);
    let hyphens = text.match_indices(super::hyphen::SOFT_HYPHEN).filter_map(|(at, _)| {
        let r = ranges.iter().find(|r| (r.start..r.end).contains(&at))?;
        Some((at, super::hyphen::advance(e, &r.style)))
    });
    let hyphens = hyphens.collect();
    Built { layout, para, tall, hyphens, context_adv: None, intrinsic: None }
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

/// Vertical metrics of an inline box.
#[derive(Debug, Clone, Copy, Default)]
struct Metrics {
    /// Content area above and below the baseline.
    asc: Lu,
    desc: Lu,
    /// The same with half-leading: what counts for the line.
    a: Lu,
    d: Lu,
    x_height: f32,
}

fn metrics(e: &mut Engine<'_>, el: usize) -> Metrics {
    let Some(s) = e.styles[el].clone() else { return Metrics::default() };
    let m = e.fonts.stack(&s.families(), s.font_weight(), s.italic()).first().copied().map(|f| e.fonts.faces[f].metrics(s.used_size())).unwrap_or_default();
    let (asc, desc, a, d) = leaded(&m, line_height_lu(&s));
    Metrics { asc, desc, a, d, x_height: m.x_height }
}

/// Ascent and descent of a font, without and with half-leading to `height` (or its own).
fn leaded(m: &super::font::Metrics, height: Option<Lu>) -> (Lu, Lu, Lu, Lu) {
    let (asc, desc) = (lu(m.ascent), lu(m.descent));
    let lh = height.unwrap_or_else(|| lu(m.line_spacing()));
    let half = (lh - (asc + desc)) / 2;
    // NGLineHeightMetrics::AddLeading: ascent += half_leading.Floor() (whole pixels).
    let a = asc + half.div_euclid(64) * 64;
    (asc, desc, a, lh - a)
}

/// A cluster on a line.
#[derive(Debug, Clone, Copy)]
pub struct Piece {
    pub start: usize,
    pub end: usize,
    pub x: f32,
    pub adv: f32,
    pub rtl: bool,
    /// Index into `para.ranges`, if any.
    pub range: Option<usize>,
    /// 0: preserved spaces that start a line, 1: text, 2: spaces that hang at its end.
    pub class: u8,
}

/// A piece of a line that Chromium positions as one fragment.
#[derive(Debug, Clone, Copy)]
pub struct Item {
    /// Text node, or none for objects.
    pub node: Option<usize>,
    pub object: Option<usize>,
    pub class: u8,
    pub rtl: bool,
    pub start: usize,
    pub x0: f32,
    pub x1: f32,
    /// Position from the line's start edge, and width.
    pub rel: Lu,
    pub w: Lu,
}

#[derive(Default)]
pub struct LineItems {
    pub pieces: Vec<Piece>,
    pub items: Vec<Item>,
    /// Offsets of spaces a soft wrap swallowed.
    collapsed: Vec<usize>,
    /// Width without hanging spaces, and how much hangs at the left.
    width: Lu,
    hang_left: Lu,
    /// Hanging spaces that are part of the last text.
    hang_right: Lu,
    start: usize,
    end: usize,
}

/// Group the clusters of parley's line `li` into items. `avail` is the line's room.
fn line_items(e: &Engine<'_>, built: &Built, li: usize, avail: Lu, justify: bool) -> Option<LineItems> {
    let para = &built.para;
    let line = built.layout.get(li)?;
    let n_lines = built.layout.len();
    let range = line.text_range();
    let mut out = LineItems { start: range.start, end: range.end, ..LineItems::default() };
    let mut boxes: Vec<(usize, f32, usize)> = Vec::new();
    let mut last_run = None;
    for item in line.items() {
        match item {
            PositionedLayoutItem::GlyphRun(gr) => {
                // A run comes once for each style in it, with all its clusters.
                let run = gr.run();
                if last_run.replace(run.index()) == Some(run.index()) {
                    continue;
                }
                let rtl = run.is_rtl();
                let mut x = gr.offset();
                for cl in run.visual_clusters() {
                    let r = cl.text_range();
                    let adv = cl.advance();
                    let k = para.ranges.partition_point(|q| q.end <= r.start);
                    let range = para.ranges.get(k).filter(|q| q.start <= r.start).map(|_| k);
                    if !para.is_control(r.start) {
                        out.pieces.push(Piece { start: r.start, end: r.end, x, adv, rtl, range, class: 1 });
                    }
                    x += adv;
                }
            }
            PositionedLayoutItem::InlineBox(ib) => boxes.push((ib.id as usize, ib.x, out.pieces.len())),
        }
    }
    let pieces = &mut out.pieces;
    // White space that becomes an item of its own: Chromium's line breaker splits preserved
    // spaces at the start of a line, and trailing spaces at a soft wrap or when they overflow;
    // collapsible spaces at a soft wrap have no box on the line.
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by_key(|&k| pieces[k].start);
    let is_space = |p: &Piece, nl: bool| {
        let t = &para.text[p.start..p.end];
        !t.is_empty() && t.chars().all(|c| matches!(c, ' ' | '\t' | '\u{3000}') || nl && c == '\n')
    };
    let preserved = |p: &Piece| p.range.is_some_and(|r| !e.bs[para.ranges[r].el].collapse_spaces);
    let explicit = matches!(line.break_reason(), BreakReason::Explicit);
    let soft_wrap = li + 1 < n_lines && !explicit;
    if soft_wrap || lu_round(line.metrics().advance) > avail {
        let last_box = boxes.iter().map(|b| para.objects[b.0]).filter(|o| matches!(o.kind, Object::Atomic)).map(|o| o.at).max();
        for &k in order.iter().rev() {
            if !is_space(&pieces[k], explicit) || last_box.is_some_and(|b| b > pieces[k].start) {
                break;
            }
            pieces[k].class = 2;
        }
    }
    let first_box = boxes.iter().map(|b| para.objects[b.0]).filter(|o| matches!(o.kind, Object::Atomic)).map(|o| o.at).min();
    for &k in &order {
        if first_box.is_some_and(|b| b < pieces[k].start) {
            break;
        }
        let wraps = pieces[k].range.is_some_and(|r| !e.bs[para.ranges[r].el].nowrap);
        if pieces[k].class != 1 || !wraps || !preserved(&pieces[k]) || !is_space(&pieces[k], false) {
            break;
        }
        pieces[k].class = 0;
    }
    if order.iter().all(|&k| pieces[k].class == 0) {
        for p in pieces.iter_mut() {
            p.class = 1;
        }
    }
    if justify && soft_wrap {
        justify_line(para, pieces, &mut boxes, avail, built.layout.get(li).map_or(0.0, |l| l.metrics().advance - l.metrics().hanging_advance));
    }
    let context = built.context_adv.as_ref();
    let box_next = soft_wrap && para.objects.iter().any(|o| o.kind == Object::Atomic && o.at == out.end);
    let mut boxes = boxes.into_iter().peekable();
    let add_box = |items: &mut Vec<Item>, id: usize, x: f32| {
        let o = &para.objects[id];
        items.push(Item { node: None, object: Some(id), class: 1, rtl: false, start: o.at, x0: x, x1: x, rel: 0, w: o.width });
    };
    for (k, p) in pieces.iter_mut().enumerate() {
        while let Some((id, x, _)) = boxes.next_if(|b| b.2 <= k) {
            add_box(&mut out.items, id, x);
        }
        if p.class == 2 {
            p.adv = context.and_then(|c| c.get(&p.start)).copied().unwrap_or(p.adv);
            if soft_wrap && p.range.is_none_or(|r| e.bs[para.ranges[r].el].collapse_spaces) {
                out.collapsed.push(p.start);
                p.range = None;
                continue;
            }
        }
        let Some(r) = p.range else { continue };
        let r = &para.ranges[r];
        match out.items.last_mut() {
            // Before an inline block on the next line, the text and its last space stay one fragment.
            Some(it) if it.node == Some(r.node) && (it.class, p.class) == (1, 2) && !it.rtl && !p.rtl && box_next => {
                out.hang_right += lu_ceil(p.x + p.adv - it.x0) - lu_ceil(it.x1 - it.x0);
                it.x1 = p.x + p.adv;
            }
            Some(it) if it.node == Some(r.node) && it.class == p.class && it.rtl == p.rtl => {
                it.start = it.start.min(p.start);
                it.x0 = it.x0.min(p.x);
                it.x1 = it.x1.max(p.x + p.adv);
            }
            _ => out.items.push(Item {
                node: Some(r.node),
                object: None,
                class: p.class,
                rtl: p.rtl,
                start: p.start,
                x0: p.x,
                x1: p.x + p.adv,
                rel: 0,
                w: 0,
            }),
        }
    }
    for (id, x, _) in boxes {
        add_box(&mut out.items, id, x);
    }
    // The hyphen a soft hyphen shows at the end of its line is a fragment of its own.
    let hyphen = built.hyphens.iter().find(|(at, _)| soft_wrap && **at + super::hyphen::SOFT_HYPHEN.len_utf8() == range.end);
    if let (Some((&at, &adv)), Some(last)) = (hyphen, out.items.iter().rfind(|it| it.node.is_some()).copied()) {
        out.items.push(Item { start: at, x0: last.x1, x1: last.x1 + adv, ..last });
    }
    let mut pos: Lu = 0;
    let mut hanging = 0;
    for it in &mut out.items {
        it.rel = pos;
        if it.object.is_none() {
            it.w = lu_ceil(it.x1 - it.x0);
        }
        pos += it.w;
        if it.class == 2 {
            hanging += it.w;
            if it.rel == out.hang_left {
                out.hang_left += it.w;
            }
        }
    }
    if hanging == out.hang_left && pos > hanging && !out.items.first().is_some_and(|it| it.rtl) {
        out.hang_left = 0;
    }
    if !out.items.first().is_some_and(|it| it.class == 2 && it.rtl) {
        out.hang_left = 0;
    }
    out.width = pos - hanging - out.hang_right;
    Some(out)
}

/// Whether `text-align: justify` may also open gaps around a character.
fn spreads(c: char) -> bool {
    matches!(u32::from(c), 0x2e80..=0x312f | 0x3190..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x20000..=0x3ffff)
}

/// `text-align: justify`: spread what is left over the spaces of the line, and around its
/// Chinese and Japanese characters.
fn justify_line(para: &Para, pieces: &mut [Piece], boxes: &mut [(usize, f32, usize)], avail: Lu, used: f32) {
    let free = to_px(avail) as f32 - used;
    // Gaps before and after each piece; those after the last one do not count.
    let mut gaps: Vec<(bool, bool)> = Vec::with_capacity(pieces.len());
    let mut open = true;
    for p in pieces.iter() {
        let text = &para.text[p.start..p.end];
        let gap = match text.chars().next() {
            _ if p.class != 1 => (false, false),
            Some(' ' | '\u{a0}') => (false, true),
            Some(c) if spreads(c) => (!open, true),
            _ => (false, false),
        };
        open = gap.1 || p.class != 1 && open;
        gaps.push(gap);
    }
    if let Some(k) = pieces.iter().rposition(|p| p.class == 1) {
        gaps[k].1 = false;
    }
    let n = gaps.iter().map(|g| usize::from(g.0) + usize::from(g.1)).sum::<usize>();
    if n == 0 || free <= 0.0 {
        return;
    }
    let share = free / n as f32;
    let mut moved = 0.0;
    let mut boxes = boxes.iter_mut().peekable();
    for (k, p) in pieces.iter_mut().enumerate() {
        while let Some(b) = boxes.next_if(|b| b.2 <= k) {
            b.1 += moved;
        }
        moved += if gaps[k].0 { share } else { 0.0 };
        p.x += moved;
        if gaps[k].1 {
            p.adv += share;
            moved += share;
        }
    }
    for b in boxes {
        b.1 += moved;
    }
}

/// The room of a line: left edge and width in the content box, and how far floats pushed it down.
#[derive(Debug, Clone, Copy)]
struct Band {
    x: Lu,
    w: Lu,
    skip: Lu,
}

/// Break the paragraph at `width`, around the floats of the formatting context.
fn break_lines(e: &mut Engine<'_>, root: usize, built: &mut Built, inner: &Inner, width: Lu, indent: Lu, strut: Lu) -> Vec<Band> {
    let cb = Cb { w: inner.w, h: inner.h };
    let floating = e.bfc.is_some() && (!built.para.floats.is_empty() || e.bfc.as_ref().is_some_and(|b| !b.is_empty()));
    if !floating && !built.hyphens.is_empty() {
        if !super::hyphen::break_lines(&mut built.layout, &built.para.text, self::room(width), to_px(indent) as f32, &built.hyphens) {
            e.note_gap(root, Gap::TextFeature);
        }
        return vec![Band { x: 0, w: width, skip: 0 }; built.layout.len()];
    }
    if !floating && indent == 0 {
        built.layout.break_all_lines(Some(self::room(width)));
        return vec![Band { x: 0, w: width, skip: 0 }; built.layout.len()];
    }
    let mut bands = Vec::new();
    let mut y: Lu = 0;
    let band_at = |e: &Engine<'_>, y: Lu| -> (Lu, Lu) {
        let Some(b) = &e.bfc else { return (0, width) };
        let left = b.origin.0 + inner.origin.0;
        let (l, r) = b.band(b.origin.1 + inner.origin.1 + y, strut, left, left + width);
        (l - left, (r - l).max(0))
    };
    let mut below: Vec<usize> = Vec::new();
    // Floats seen so far: a line that is tried again further down meets its own once more.
    let mut seen = 0;
    let mut lines = built.layout.break_lines();
    loop {
        // Floats that did not fit beside the last line.
        for c in below.drain(..) {
            e.layout_float(c, inner.origin.0, inner.origin.1 + y, cb);
        }
        let mut skip = 0;
        let first = bands.is_empty();
        let start = lines.state().clone();
        let (reason, band) = loop {
            let (x, w) = band_at(e, y);
            let room = w - if first { indent } else { 0 };
            lines.state_mut().set_layout_max_advance(f32::INFINITY);
            lines.state_mut().set_line_max_advance(self::room(room));
            match lines.break_next() {
                Some(YieldData::FloatedBox(f)) => {
                    let Some(float) = built.para.floats.get(f.id as usize).filter(|_| f.index >= seen) else { continue };
                    seen = f.index + 1;
                    let outer = e.measure(float.el, Avail { cb_w: cb.w, cb_h: cb.h, shrink: true, ..Avail::default() }).w + e.bs[float.el].margin_px(cb.w).h();
                    if f.advance == 0.0 || lu_ceil(f.advance) + outer <= room {
                        e.layout_float(float.el, inner.origin.0, inner.origin.1 + y, cb);
                    } else {
                        below.push(float.el);
                    }
                }
                Some(YieldData::LineBreak(l)) => {
                    // Too narrow beside the floats for a single word: try further down.
                    let used = l.metrics.advance - l.metrics.hanging_advance;
                    let next = e.bfc.as_ref().and_then(|b| b.next_edge(b.origin.1 + inner.origin.1 + y).map(|v| v - b.origin.1 - inner.origin.1));
                    if w < width
                        && lu_round(used) > room
                        && let Some(next) = next
                    {
                        skip += next - y;
                        y = next;
                        lines.revert_to(start.clone());
                        continue;
                    }
                    break (Some(l.reason), Band { x, w, skip });
                }
                Some(YieldData::MaxHeightExceeded(_)) | None => break (None, Band { x, w, skip }),
            }
        };
        let Some(_) = reason else { break };
        bands.push(band);
        y += strut;
        if e.budget == 0 {
            break;
        }
    }
    lines.finish();
    let over = super::hyphen::broken_at(&built.layout, &built.para.text).into_iter().any(|(k, at)| {
        let used = built.layout.get(k).map_or(0.0, |l| l.metrics().advance) + built.hyphens.get(&at).copied().unwrap_or(0.0);
        bands.get(k).is_some_and(|b: &Band| used > self::room(b.w - if k == 0 { indent } else { 0 }))
    });
    if over {
        e.note_gap(root, Gap::TextFeature);
    }
    for c in below {
        e.layout_float(c, inner.origin.0, inner.origin.1 + y, cb);
    }
    let _ = root;
    bands
}

/// `text-wrap: balance`: the narrowest width that needs no more lines.
fn balanced(built: &mut Built, width: Lu) -> Lu {
    /// Chromium leaves longer paragraphs alone.
    const MOST_LINES: usize = 10;
    built.layout.break_all_lines(Some(room(width)));
    let n = built.layout.len();
    if !(2..=MOST_LINES).contains(&n) {
        return width;
    }
    let (mut low, mut high) = (0, width);
    while high - low > 16 {
        let mid = low + (high - low) / 2;
        built.layout.break_all_lines(Some(room(mid)));
        let fits = built.layout.len() <= n && built.layout.lines().all(|l| l.metrics().advance - l.metrics().hanging_advance <= to_px(mid) as f32 + 0.01);
        if fits { high = mid } else { low = mid }
    }
    high
}

/// Where an inline box or atomic sits: distance of its baseline below the root's, or below the
/// baseline of the `top` / `bottom` aligned box it belongs to.
#[derive(Debug, Clone, Copy, Default)]
struct Shift {
    down: Lu,
    /// Object or inline box aligned with the line box itself.
    anchor: Option<Anchor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Anchor {
    Inline(usize),
    Object(usize),
}

/// The baseline shift of `vertical-align` in a parent with metrics `parent` for a box reaching
/// `a` above and `d` below its baseline. `None` for `top` and `bottom`.
fn vertical_shift(s: &Style, parent: &Style, m: &Metrics, a: Lu, d: Lu) -> Option<Lu> {
    let size = parent.font_size;
    Some(match s.get("vertical-align") {
        "sub" => lu(size / 5.0 + 1.0),
        "super" => -lu(size / 3.0 + 1.0),
        "middle" => (a - d) / 2 - lu_round(m.x_height / 2.0),
        "text-top" => a - m.asc,
        "text-bottom" => m.desc - d,
        "top" | "bottom" => return None,
        v => match super::style::len_pct(v) {
            Some((px, pct)) => {
                let lh = line_height_lu(s).map_or(0.0, |l| to_px(l) as f32);
                -lu(px + pct / 100.0 * lh)
            }
            None => 0,
        },
    })
}

/// The language of a paragraph whose words `hyphens: auto` may divide.
fn auto_hyphens(e: &Engine<'_>, root: usize, para: &Para) -> Option<String> {
    let asked = |el: usize| e.styles[el].as_ref().is_some_and(|s| s.get("hyphens") == "auto" && !e.bs[el].nowrap);
    if !asked(root) && !para.ranges.iter().any(|r| asked(r.el)) {
        return None;
    }
    let mut at = Some(root);
    while let Some(i) = at {
        if let Some(lang) = e.dom.element(i).and_then(|el| el.attr("lang").or_else(|| el.attr("xml:lang"))) {
            return Some(lang.to_owned()).filter(|l| !l.is_empty());
        }
        at = e.dom.nodes[i].parent;
    }
    None
}

/// Lay out the IFC rooted at `root` in a content box.
pub fn layout_ifc(e: &mut Engine<'_>, root: usize, inner: &Inner) -> Contents {
    with_built(e, root, |e, b| layout_built(e, root, b, inner))
}

/// Lay out atomic inlines and give parley their widths and those of inline box edges.
fn size_objects(e: &mut Engine<'_>, built: &mut Built, inner: &Inner) {
    for k in 0..built.para.objects.len() {
        let o = built.para.objects[k];
        let margin = e.bs[o.el].margin_px(inner.w);
        let (w, height, baseline) = match o.kind {
            Object::Atomic => {
                let laid = e.layout(o.el, Avail { cb_w: inner.w, cb_h: inner.h, shrink: true, ..Avail::default() });
                let b = &e.bs[o.el];
                // An inline block's last line; other atomics' first baseline.
                let own = if e.is_replaced_box(o.el) {
                    None
                } else if b.display == super::boxstyle::Display::InlineBlock {
                    laid.last.filter(|_| !b.scrolls)
                } else {
                    laid.first
                };
                let h = laid.h + margin.v();
                (laid.w + margin.h(), h, own.map_or(h, |v| v + margin.top))
            }
            Object::Open | Object::Close => {
                let f = e.bs[o.el].frame(inner.w);
                let left = (o.kind == Object::Open) != e.bs[o.el].rtl;
                (if left { margin.left + f.left } else { margin.right + f.right }, 0, 0)
            }
        };
        let object = &mut built.para.objects[k];
        (object.height, object.baseline) = (height, baseline);
        if object.width != w {
            object.width = w;
            built.layout.edit_inline_box(k, |b| b.width = to_px(w) as f32);
        }
    }
}

fn layout_built(e: &mut Engine<'_>, root: usize, built: &mut Built, inner: &Inner) -> Contents {
    let origin = inner.origin;
    let cw = inner.w;
    size_objects(e, built, inner);
    if let Some(lines) = &mut e.line_extents {
        lines.remove(&root);
    }
    for &n in &built.para.nodes {
        e.frags.insert(n, Vec::new());
        e.frag_root.insert(n, root);
        e.char_boxes.remove(&n);
    }
    for il in &built.para.inlines {
        e.inline_rects.insert(il.el, InlineRects { ifc_root: root, rects: Vec::new() });
    }
    let rtl = e.bs[root].rtl;
    if !built.has_lines() {
        e.scroll_w.insert(root, (0, 0));
        for f in built.para.floats.clone() {
            e.layout_float(f.el, origin.0, origin.1, Cb { w: cw, h: inner.h });
        }
        for m in &built.para.marks {
            e.static_pos.insert(m.el, StaticPos { of: root, x: origin.0 + if rtl { cw } else { 0 }, y: origin.1, right: rtl });
        }
        for il in &built.para.inlines {
            e.inline_rects.insert(il.el, InlineRects { ifc_root: root, rects: vec![(to_px(origin.0), to_px(origin.1), 0.0, 0.0)] });
        }
        return Contents { through: inner.open.0, ..Contents::default() };
    }
    let Some(root_style) = e.styles[root].clone() else { return Contents::default() };
    let align = root_style.get("text-align").to_owned();
    let align_last = root_style.get("text-align-last").to_owned();
    if built.context_adv.is_none() {
        built.context_adv = Some(space_advances(built));
    }
    let indent = root_style.len_pct("text-indent").map_or(0, |(px, pct)| super::boxstyle::LenPct { px, pct }.of(cw));
    let strut = metrics(e, root);
    let auto_hyphens = auto_hyphens(e, root, &built.para);
    if root_style.get("text-wrap-style") == "pretty" { e.note_gap(root, Gap::TextFeature) }
    let ellipsis = if e.bs[root].scrolls && root_style.get("text-overflow").contains("ellipsis") {
        Some(advance(&mut e.fonts, &mut e.lcx, &font_key(&root_style), "\u{2026}") * root_style.font_size)
    } else {
        None
    };
    let width = if root_style.get("text-wrap-style") == "balance" && indent == 0 && !e.bs[root].nowrap && built.para.floats.is_empty() {
        balanced(built, cw)
    } else {
        cw
    };
    let bands = break_lines(e, root, built, inner, width, indent, strut.a + strut.d);
    let para = &built.para;
    let inline_metrics: Vec<Metrics> = para.inlines.iter().map(|il| metrics(e, il.el)).collect();
    let mut range_metrics: HashMap<usize, Metrics> = HashMap::from([(root, strut)]);
    for (il, m) in para.inlines.iter().zip(&inline_metrics) {
        range_metrics.insert(il.el, *m);
    }
    let mut offsets: Vec<(Lu, Lu)> = Vec::with_capacity(para.inlines.len());
    for il in &para.inlines {
        let (dx, dy) = e.relative_offset(il.el, Cb { w: cw, h: inner.h });
        let (px, py) = il.parent.map_or((0, 0), |p| offsets[p]);
        offsets.push((px + dx, py + dy));
    }
    let mut char_boxes: HashMap<usize, Vec<(usize, Option<[f64; 4]>)>> = HashMap::new();
    let mut inline_rects: Vec<Vec<(f64, f64, f64, f64)>> = vec![Vec::new(); para.inlines.len()];
    let mut out = Contents::default();
    let mut y: Lu = 0;
    let (mut min_x, mut max_x) = (0, 0);
    let mut swallowed: Vec<usize> = Vec::new();
    let clamp = e.bs[root].line_clamp;
    let n_lines = bands.len().min(built.layout.len());
    let clamp_ellipsis = if clamp.is_some() { advance(&mut e.fonts, &mut e.lcx, &font_key(&root_style), "\u{2026}") * root_style.font_size } else { 0.0 };
    super::clamp::start(e, root, para, clamp.is_some_and(|n| n_lines > n as usize), rtl);
    for (li, band) in bands.iter().enumerate().take(n_lines) {
        let band = Band { w: if width < cw { cw } else { band.w }, ..*band };
        let first_indent = if li == 0 { indent } else { 0 };
        let avail = band.w - first_indent;
        let Some(line) = line_items(e, built, li, avail, align == "justify") else { break };
        y += band.skip;
        let free = avail - line.width;
        let ends = li + 1 == n_lines || built.layout.get(li).is_some_and(|l| matches!(l.break_reason(), BreakReason::Explicit));
        let off = match if ends && align_last != "auto" { align_last.as_str() } else { align.as_str() } {
            // A line wider than its box starts at the start edge.
            "center" | "-webkit-center" if free > 0 => free / 2,
            "right" | "-webkit-right" if rtl || free > 0 => free,
            "left" | "-webkit-left" if rtl => free.min(0),
            "end" if !rtl && free > 0 => free,
            "end" if rtl => free.min(0),
            _ if rtl => free,
            _ => 0,
        };
        let off = band.x + off - line.hang_left + if rtl { 0 } else { first_indent };
        min_x = min_x.min(off + line.hang_left);
        max_x = max_x.max(off + line.hang_left + line.width);
        // Which inline boxes are on the line: with something on it, or empty but here. One with
        // nothing but a preserved newline counts for the line's height only.
        let newline = (line.start..line.end).find(|&at| para.text.as_bytes()[at] == b'\n' && !para.is_control(at));
        let last = li + 1 == n_lines;
        let on_line = |s: usize, t: usize| if s == t { (line.start..line.end).contains(&s) || last && s >= line.end || li == 0 && s < line.start } else { s < line.end && t > line.start };
        let present: Vec<bool> = para.inlines.iter().map(|il| {
            on_line(il.start, il.end) && (il.start == il.end || line.items.iter().any(|it| (il.start..il.end).contains(&it.start)) )
        }).collect();
        // Vertical extents: of the line, and of each `top` / `bottom` aligned subtree.
        let (mut a, mut d) = (strut.a, strut.d);
        let mut aligned: Vec<(Anchor, bool, Lu, Lu)> = Vec::new();
        let mut shifts: Vec<Shift> = vec![Shift::default(); para.inlines.len()];
        let mut object_shifts: HashMap<usize, Shift> = HashMap::new();
        let mut enter = |shift: Shift, above: Lu, below: Lu, bottom: bool| {
            let Some(anchor) = shift.anchor else {
                a = a.max(above - shift.down);
                d = d.max(below + shift.down);
                return;
            };
            if let Some(g) = aligned.iter_mut().find(|g| g.0 == anchor) {
                g.2 = g.2.max(above - shift.down);
                g.3 = g.3.max(below + shift.down);
            } else {
                aligned.push((anchor, bottom, above, below));
            }
        };
        let context = |shifts: &[Shift], parent: Option<usize>| -> (usize, Metrics, Shift) {
            parent.map_or((root, strut, Shift::default()), |p| (para.inlines[p].el, inline_metrics[p], shifts[p]))
        };
        let place = |e: &Engine<'_>, shifts: &[Shift], el: usize, parent: Option<usize>, above: Lu, below: Lu, anchor: Anchor| -> (Shift, bool) {
            let (pel, pm, ps) = context(shifts, parent);
            let (Some(s), Some(parent_style)) = (&e.styles[el], &e.styles[pel]) else { return (ps, false) };
            match vertical_shift(s, parent_style, &pm, above, below) {
                Some(v) => (Shift { down: ps.down + v, anchor: ps.anchor }, false),
                None => (Shift { down: 0, anchor: Some(anchor) }, s.get("vertical-align") == "bottom"),
            }
        };
        for (k, il) in para.inlines.iter().enumerate() {
            let m = inline_metrics[k];
            let (shift, bottom) = place(e, &shifts, il.el, il.parent, m.a, m.d, Anchor::Inline(k));
            shifts[k] = shift;
            if present[k] || newline.is_some_and(|at| (il.start..il.end).contains(&at)) {
                enter(shift, m.a, m.d, bottom);
            }
        }
        for t in built.tall.iter().filter(|t| t.start < line.end && t.end > line.start) {
            enter(para.ranges[t.range].inline.map_or(Shift::default(), |k| shifts[k]), t.a, t.d, false);
        }
        for it in &line.items {
            let Some(id) = it.object else { continue };
            let o = &para.objects[id];
            if o.kind == Object::Atomic {
                let (above, below) = (o.baseline, o.height - o.baseline);
                let (shift, bottom) = place(e, &shifts, o.el, o.parent, above, below, Anchor::Object(id));
                object_shifts.insert(id, shift);
                enter(shift, above, below, bottom);
            }
        }
        for &(_, bottom, above, below) in &aligned {
            let more = above + below - (a + d);
            if more > 0 {
                if bottom { a += more } else { d += more }
            }
        }
        let baseline = y + a;
        let base_of = |s: Shift| -> Lu {
            let anchor = s.anchor.map_or(baseline, |k| {
                aligned.iter().find(|g| g.0 == k).map_or(baseline, |g| if g.1 { baseline + d - g.3 } else { y + g.2 })
            });
            origin.1 + anchor + s.down
        };
        let shift_of = |parent: Option<usize>| parent.map_or(Shift::default(), |p| shifts[p]);
        let vert = |range: usize| -> (Lu, Lu) {
            let r = &para.ranges[range];
            let m = r.inline.map_or(strut, |k| inline_metrics[k]);
            (base_of(shift_of(r.inline)) - m.asc, m.asc + m.desc)
        };
        if let Some(lang) = &auto_hyphens
            && (li + 1 < n_lines && line.end > 0 || free < 0)
        {
            let next = if free < 0 { &para.text[line.start..] } else { &para.text[line.end..] };
            let room = if free < 0 { avail } else { free };
            if super::hyphen::could_divide(next, room, root_style.font_size, lang) {
                e.note_gap(root, Gap::TextFeature);
            }
        }
        let ox = origin.0 + off;
        // What `position: relative` adds, by inline box.
        let moved = |parent: Option<usize>| parent.map_or((0, 0), |p| offsets[p]);
        let visible = clamp.is_none_or(|n| li < n as usize);
        // The first fragment of each text node in reading order, for spaces the last wrap took.
        let mut first_x: HashMap<usize, (usize, Lu, Lu, Lu)> = HashMap::new();
        for it in &line.items {
            let fx = ox + it.rel;
            if let Some(id) = it.object {
                let o = &para.objects[id];
                if o.kind == Object::Atomic {
                    let m = e.bs[o.el].margin_px(cw);
                    let top = base_of(object_shifts.get(&id).copied().unwrap_or_default()) - o.baseline;
                    let (dx, dy) = moved(o.parent);
                    e.place(o.el, fx + m.left + dx, top + m.top + dy, Cb { w: cw, h: inner.h });
                    e.geo[o.el].origin = super::engine::Origin::Border(root);
                }
                continue;
            }
            let Some(node) = it.node else { continue };
            let r = para.ranges.partition_point(|q| q.end <= it.start);
            let (fy, fh) = vert(r);
            let (dx, dy) = moved(para.ranges[r].inline);
            let (fx, fy) = (fx + dx, fy + dy);
            let edge = if it.rtl { fx + it.w } else { fx };
            let start = first_x.entry(node).or_insert((it.start, edge, fy, fh));
            if it.start < start.0 {
                *start = (it.start, edge, fy, fh);
            }
            {
                e.frags.entry(node).or_default().push(Frag { x: to_px(fx), y: to_px(fy), w: to_px(it.w), h: to_px(fh) });
            }
        }
        if clamp.is_some_and(|n| n_lines > n as usize && li < n as usize) {
            let at_end = clamp == u32::try_from(li + 1).ok();
            super::clamp::record(e, &line, at_end.then_some((avail, clamp_ellipsis)));
        }
        // What an ellipsis leaves of the text is a fragment of its own beside the whole one.
        if let Some(room) = ellipsis.filter(|_| free < 0 && !rtl).map(|w| to_px(avail) as f32 - w) {
            let fits = line.pieces.iter().take_while(|p| p.x + p.adv <= room).last().map(|p| p.x + p.adv);
            let cut = line.items.iter().find(|it| it.node.is_some() && it.x1 > room);
            if let (Some(end), Some(it)) = (fits, cut)
                && let Some(node) = it.node
                && end > it.x0
            {
                let (y, h) = vert(para.ranges.partition_point(|q| q.end <= it.start));
                e.frags.entry(node).or_default().push(Frag { x: to_px(ox + it.rel), y: to_px(y), w: to_px(lu_ceil(end - it.x0)), h: to_px(h) });
            }
        }
        for at in swallowed.drain(..) {
            let Some(s) = para.source(at) else { continue };
            let rect = first_x.get(&s.node).map(|&(_, fx, fy, fh)| [to_px(fx), to_px(fy), 0.0, to_px(fh)]);
            char_boxes.entry(s.node).or_default().push((s.byte, rect));
        }
        for p in &line.pieces {
            let Some(range) = p.range else { continue };
            let node = para.ranges[range].node;
            let hyphen = line.items.last().filter(|it| it.start == p.start && built.hyphens.contains_key(&p.start));
            let p = &hyphen.map_or(*p, |it| Piece { x: it.x0, adv: it.x1 - it.x0, ..*p });
            let Some(it) = hyphen.or_else(|| line.items.iter().find(|it| it.node == Some(node) && p.x >= it.x0 - 0.001 && p.x <= it.x1 + 0.001)) else { continue };
            let (fy, fh) = vert(range);
            let (dx, dy) = moved(para.ranges[range].inline);
            let fy = fy + dy;
            let chars = para.sources(p.start, p.end);
            let share = p.adv / chars.len().max(1) as f32;
            for (j, s) in chars.iter().enumerate() {
                let j = if p.rtl { chars.len() - 1 - j } else { j };
                let x = p.x + share * j as f32 - it.x0;
                let cx = ox + it.rel + lu_round(x) + dx;
                let w = if para.text[s.start..].starts_with('\n') { 0 } else { lu_round(x + share) - lu_round(x) };
                char_boxes.entry(s.node).or_default().push((s.byte, Some([to_px(cx), to_px(fy), to_px(w), to_px(fh)])));
            }
        }
        swallowed.clone_from(&line.collapsed);
        // Inline boxes: around their items, with their own edges.
        for (k, il) in para.inlines.iter().enumerate().filter(|(k, _)| present[*k]) {
            let m = inline_metrics[k];
            let b = &e.bs[il.el];
            let (frame, margin) = (b.frame(cw), b.margin_px(cw));
            let inside = line.items.iter().filter(|it| (il.start..il.end).contains(&it.start));
            let (mut x0, mut x1) = inside.fold((LU_MAX, -LU_MAX), |(l, r), it| (l.min(it.rel), r.max(it.rel + it.w)));
            if x0 > x1 {
                // Nothing in it: between the items around.
                let at = line.items.iter().filter(|it| it.start < il.start).map(|it| it.rel + it.w).max().unwrap_or(line.hang_left);
                (x0, x1) = (at, at);
            }
            for it in &line.items {
                // An edge says where the box ends; margins may be negative.
                if let Some(o) = it.object.map(|id| &para.objects[id]).filter(|o| o.el == il.el && o.kind != Object::Atomic) {
                    if (o.kind == Object::Open) == b.rtl { x1 = it.rel + it.w - margin.right } else { x0 = it.rel + margin.left }
                }
            }
            let top = base_of(shifts[k]) - m.asc - frame.top;
            {
                inline_rects[k].push((to_px(ox + x0 + offsets[k].0), to_px(top + offsets[k].1), to_px(x1 - x0), to_px(m.asc + m.desc + frame.v())));
            }
        }
        for br in para.breaks.iter().filter(|br| (line.start..line.end).contains(&br.at) || last && br.at >= line.end) {
            let at = if rtl { line.hang_left } else { line.items.last().map_or(0, |it| it.rel + it.w) };
            let m = metrics(e, br.el);
            let (dx, dy) = moved(br.parent);
            let (at, top) = (at + dx, base_of(shift_of(br.parent)) - m.asc + dy);
            e.inline_rects.insert(br.el, InlineRects { ifc_root: root, rects: vec![(to_px(ox + at), to_px(top), 0.0, to_px(m.asc + m.desc))] });
        }
        for m in para.marks.iter().filter(|m| (line.start..line.end).contains(&m.at) || last && m.at >= line.end || li == 0 && m.at < line.start) {
            let before = line.items.iter().filter(|it| it.start < m.at).map(|it| it.rel + it.w).max();
            let (x, top) = if m.inline {
                (ox + before.unwrap_or(line.hang_left), y)
            } else {
                (origin.0 + if rtl { cw } else { 0 }, if before.is_some() { y + a + d } else { y })
            };
            e.static_pos.insert(m.el, StaticPos { of: root, x, y: origin.1 + top, right: rtl && !m.inline });
        }
        if visible {
            out.first = out.first.or(Some(origin.1 + baseline));
            out.last = Some(origin.1 + baseline);
        }
        if let Some(lines) = &mut e.line_extents {
            lines.entry(root).or_default().push((origin.1 + y, origin.1 + y + a + d));
        }
        y += a + d;
        if visible {
            out.h = y;
        }
    }
    for at in swallowed {
        if let Some(s) = para.source(at) {
            char_boxes.entry(s.node).or_default().push((s.byte, None));
        }
    }
    for (node, mut v) in char_boxes {
        v.sort_by_key(|c| c.0);
        e.char_boxes.insert(node, v);
    }
    for (il, rects) in para.inlines.iter().zip(inline_rects) {
        e.inline_rects.insert(il.el, InlineRects { ifc_root: root, rects });
    }
    e.scroll_w.insert(root, (origin.0 + min_x, origin.0 + max_x));
    out
}

/// Advances of white space shaped in full context: Chromium keeps the paragraph's shape result
/// for spaces that hang at a line end (kerning with the next word included).
fn space_advances(built: &mut Built) -> HashMap<usize, f32> {
    let mut out = HashMap::new();
    let text = &built.para.text;
    if !text.contains([' ', '\u{3000}']) {
        return out;
    }
    built.layout.break_all_lines(None);
    for line in built.layout.lines() {
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(gr) = item {
                for cl in gr.run().visual_clusters() {
                    let r = cl.text_range();
                    if text[r.clone()].chars().all(|c| c == ' ' || c == '\u{3000}') {
                        out.insert(r.start, cl.advance());
                    }
                }
            }
        }
    }
    out
}

/// (min-content, max-content) widths of an IFC (content box).
pub fn ifc_intrinsic(e: &mut Engine<'_>, root: usize) -> (Lu, Lu) {
    let (min, max) = with_built(e, root, |e, b| {
        if let Some(v) = b.intrinsic {
            return v;
        }
        let v = measure_intrinsic(e, b);
        b.intrinsic = Some(v);
        v
    });
    if (min, max) == (0, 0) {
        return (0, 0);
    }
    let indent = lu(e.styles[root].as_ref().and_then(|s| s.px("text-indent")).unwrap_or(0.0));
    (min + indent, max + indent)
}

fn measure_intrinsic(e: &mut Engine<'_>, built: &mut Built) -> (Lu, Lu) {
    let (mut float_min, mut float_max) = (0, 0);
    for f in built.para.floats.clone() {
        let (mn, mx) = e.outer_widths(f.el);
        float_min = float_min.max(mn);
        float_max += mx;
    }
    if built.para.text.is_empty() {
        return (float_min, float_max);
    }
    let set = |e: &mut Engine<'_>, built: &mut Built, min: bool| {
        for k in 0..built.para.objects.len() {
            let o = built.para.objects[k];
            let w = match o.kind {
                Object::Atomic => {
                    let (mn, mx) = e.outer_widths(o.el);
                    if min { mn } else { mx }
                }
                Object::Open | Object::Close => {
                    let b = &e.bs[o.el];
                    let (f, m) = (b.frame(0), b.margin_px(0));
                    if (o.kind == Object::Open) == b.rtl { f.right + m.right } else { f.left + m.left }
                }
            };
            built.para.objects[k].width = w;
            built.layout.edit_inline_box(k, |b| b.width = to_px(w) as f32);
        }
    };
    set(e, built, false);
    built.layout.break_all_lines(None);
    let mut max = 0;
    for li in 0..built.layout.len() {
        max = max.max(line_items(e, built, li, LU_MAX, false).map_or(0, |l| l.width));
    }
    set(e, built, true);
    built.layout.break_all_lines(None);
    let mut min = lu_ceil(built.layout.calculate_content_widths().min);
    let anywhere = |r: &super::para::Range| e.styles[r.el].as_ref().is_some_and(|s| s.get("overflow-wrap") == "anywhere" || s.get("word-break") != "normal");
    if !built.hyphens.is_empty() && !built.para.ranges.iter().any(anywhere) {
        min = min.max(super::hyphen::min_content(&mut built.layout, &built.para.text, &built.hyphens));
    }
    (min.min(max).max(float_min), max + float_max)
}
