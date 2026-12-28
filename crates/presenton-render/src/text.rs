//! Shaping of one line of text (a snapshot line fragment) into glyph runs, with parley
//! (harfrust shaping, ICU4X segmentation, bidi) and per-cluster font fallback.

use parley::{
    BaseDirection, FontFamily, FontFamilyName, FontStyle, FontWeight, PositionedLayoutItem,
    StyleProperty,
};

use crate::fonts::FontLibrary;
use crate::paint::{GlyphRun, PositionedGlyph};
use crate::resources::Resources;

/// Text style of a fragment (computed values).
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle<'a> {
    /// Computed `font-family`.
    pub family: &'a str,
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub rtl: bool,
    /// `font-variant-numeric: tabular-nums`.
    pub tabular: bool,
    pub extra: Extra<'a>,
}

/// Rarer font properties, empty where nothing is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Extra<'a> {
    /// Computed `font-variation-settings`.
    pub settings: &'a str,
    /// `font-optical-sizing: none`.
    pub no_optical: bool,
    /// Computed `font-feature-settings`.
    pub features: &'a str,
    /// Computed `font-variant-caps`.
    pub caps: &'a str,
}

/// OpenType features of a style, as CSS writes them.
fn features(style: &TextStyle<'_>) -> String {
    let mut out: Vec<&str> = Vec::new();
    if style.tabular {
        out.push("\"tnum\"");
    }
    match style.extra.caps {
        "small-caps" => out.push("\"smcp\""),
        "all-small-caps" => out.push("\"smcp\", \"c2sc\""),
        _ => {}
    }
    if !matches!(style.extra.features, "" | "normal") {
        out.push(style.extra.features);
    }
    out.join(", ")
}

/// A shaped single line. Glyph positions are relative to the line's left edge and
/// baseline.
#[derive(Debug, Clone, Default)]
pub struct ShapedLine {
    pub runs: Vec<GlyphRun>,
    pub advance: f32,
    /// Primary (first available) font metrics, px, positive down for descent.
    pub ascent: f32,
    pub descent: f32,
    pub underline_offset: f32,
    pub underline_size: f32,
    pub strikethrough_offset: f32,
    pub strikethrough_size: f32,
    pub x_height: f32,
}

/// Shape `text` as one line (no wrapping).
pub fn shape_line(
    lib: &mut FontLibrary,
    res: &dyn Resources,
    text: &str,
    style: &TextStyle<'_>,
) -> ShapedLine {
    let stack = lib.stack(style.family, text, style.weight, style.italic, res);
    let emoji_runs = presenton_export::emoji::emoji_runs(text);
    let emoji = if emoji_runs.is_empty() {
        None
    } else {
        lib.emoji_face(res)
    };
    let names: Vec<FontFamilyName<'_>> = stack
        .iter()
        .map(|s| FontFamilyName::named(s.as_str()))
        .collect();
    let FontLibrary { fcx, lcx, .. } = lib;
    let mut b = lcx.ranged_builder(fcx, text, 1.0, false);
    b.set_base_direction(if style.rtl {
        BaseDirection::Rtl
    } else {
        BaseDirection::Ltr
    });
    b.push_default(StyleProperty::FontFamily(FontFamily::List(
        names.as_slice().into(),
    )));
    b.push_default(StyleProperty::FontSize(style.size));
    // `font-optical-sizing: auto`: optical size follows the font size.
    let axes = presenton_export::variations::axes(
        style.extra.settings,
        (!style.extra.no_optical).then_some(style.size),
    );
    let variations: Vec<parley::FontVariation> = axes
        .iter()
        .map(|(tag, value)| parley::FontVariation {
            tag: parley::setting::Tag::new(tag),
            value: *value,
        })
        .collect();
    b.push_default(StyleProperty::FontVariations(
        parley::FontVariations::List(variations.into()),
    ));
    b.push_default(StyleProperty::FontWeight(FontWeight::new(style.weight)));
    if style.italic {
        b.push_default(StyleProperty::FontStyle(FontStyle::Italic));
    }
    let features = features(style);
    if !features.is_empty() {
        b.push_default(StyleProperty::FontFeatures(parley::FontFeatures::Source(
            features.as_str().into(),
        )));
    }
    if style.letter_spacing != 0.0 {
        b.push_default(StyleProperty::LetterSpacing(style.letter_spacing));
    }
    if style.word_spacing != 0.0 {
        b.push_default(StyleProperty::WordSpacing(style.word_spacing));
    }
    if let Some(name) = &emoji {
        for run in emoji_runs {
            let list = vec![FontFamilyName::named(name.as_str())];
            b.push(
                StyleProperty::FontFamily(FontFamily::List(list.into())),
                run.clone(),
            );
            b.push(
                StyleProperty::LetterSpacing(
                    style.letter_spacing + crate::fonts::EMOJI_EXTRA_ADVANCE * style.size,
                ),
                run,
            );
        }
    }
    let mut layout = b.build(text);
    layout.break_all_lines(None);

    let mut out = ShapedLine::default();
    let mut raw: Vec<(
        parley::FontData,
        Vec<([u8; 4], f32)>,
        f32,
        Vec<PositionedGlyph>,
        f32,
        Option<f32>,
    )> = Vec::new();
    let mut first = true;
    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    if let Some(line) = layout.lines().next() {
        let baseline = line.metrics().baseline;
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(gr) = item else {
                continue;
            };
            let run = gr.run();
            if first {
                let m = gr.span_metrics();
                out.ascent = m.ascent;
                out.descent = m.descent;
                let fm = run.font_metrics();
                out.underline_offset = fm.underline_offset;
                out.underline_size = fm.underline_size;
                out.strikethrough_offset = fm.strikethrough_offset;
                out.strikethrough_size = fm.strikethrough_size;
                out.x_height = fm.x_height.unwrap_or(style.size / 2.0);
                first = false;
            }
            // Map glyphs to clusters (visual order) for the text ranges.
            let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
            for c in run.visual_clusters() {
                let r = c.text_range();
                for _ in c.glyphs() {
                    ranges.push(r.clone());
                }
            }
            let glyphs: Vec<PositionedGlyph> = gr
                .positioned_glyphs()
                .enumerate()
                .map(|(i, g)| PositionedGlyph {
                    id: u16::try_from(g.id).unwrap_or(0),
                    x: g.x,
                    y: g.y - baseline,
                    advance: g.advance,
                    text: ranges.get(i).cloned().unwrap_or_else(|| run.text_range()),
                })
                .collect();
            if glyphs.is_empty() {
                continue;
            }
            min_x = min_x.min(gr.offset());
            max_x = max_x.max(gr.offset() + gr.advance());
            let synth = run.synthesis();
            let vars: Vec<([u8; 4], f32)> = synth
                .variation_settings()
                .map(|(t, v)| (t.to_bytes(), v))
                .collect();
            raw.push((
                run.font().clone(),
                vars,
                run.font_size(),
                glyphs,
                if synth.embolden() { 1.0 } else { 0.0 },
                synth.skew(),
            ));
        }
    }
    if raw.is_empty() {
        out.advance = layout.width();
        return out;
    }
    out.advance = if max_x > min_x {
        max_x - min_x
    } else {
        layout.width()
    };
    let origin = if min_x.is_finite() && min_x < f32::MAX {
        min_x
    } else {
        0.0
    };
    for (font, vars, size, mut glyphs, embolden, skew) in raw {
        for g in &mut glyphs {
            g.x -= origin;
        }
        let face = lib.face(&font);
        let meta = lib.meta(face.id);
        let mut vars = vars;
        for (tag, value) in &axes {
            if let Some((lo, hi)) = axis_range(&face, *tag) {
                vars.retain(|(t, _)| t != tag);
                vars.push((*tag, value.clamp(lo, hi)));
            }
        }
        let has_wght = vars.iter().any(|(t, _)| t == b"wght");
        if let Some(m) = meta {
            // Blink clamps the requested weight to the face's declared range.
            for (t, v) in &mut vars {
                if t == b"wght" {
                    *v = v.clamp(m.lo, m.hi);
                }
            }
        }
        let embolden = match meta {
            Some(m) if !has_wght && !face_has_wght(&face) => {
                if m.fallback {
                    style.weight >= 600.0
                } else if m.web {
                    style.weight >= 600.0 && m.hi < 600.0
                } else {
                    style.weight > m.hi + 200.0
                }
            }
            Some(_) => false,
            None => embolden > 0.0,
        };
        out.runs.push(GlyphRun {
            font: face,
            variations: vars,
            size,
            glyphs,
            text: text.to_owned(),
            // Skia's fake bold: outline grows by size/24 at 9 px to size/32 at 36 px.
            embolden: if embolden {
                size * fake_bold_ratio(size)
            } else {
                0.0
            },
            // Skia's fake italic skew (Chromium: SkFont::setSkewX(-1/4)).
            skew: if skew.is_some() { 0.25 } else { 0.0 },
        });
    }
    out
}

fn face_has_wght(face: &crate::paint::FontFace) -> bool {
    axis_range(face, *b"wght").is_some()
}

fn axis_range(face: &crate::paint::FontFace, tag: [u8; 4]) -> Option<(f32, f32)> {
    use skrifa::MetadataProvider;
    let f = skrifa::FontRef::from_index(&face.data, face.index).ok()?;
    f.axes()
        .iter()
        .find(|a| a.tag() == skrifa::Tag::new(&tag))
        .map(|a| (a.min_value(), a.max_value()))
}

fn fake_bold_ratio(size: f32) -> f32 {
    let t = ((size - 9.0) / 27.0).clamp(0.0, 1.0);
    (1.0 / 24.0) + t * ((1.0 / 32.0) - (1.0 / 24.0))
}

/// CSS `text-transform` (`uppercase`, `lowercase`, `capitalize`, `math-auto`).
#[must_use]
pub fn transform_text(text: &str, transform: &str) -> String {
    match transform {
        "uppercase" => text.to_uppercase(),
        "lowercase" => text.to_lowercase(),
        "math-auto" => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => presenton_export::math::italic(c).to_string(),
                _ => text.to_owned(),
            }
        }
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
                    } else if c.is_alphanumeric() {
                        start = false;
                    }
                    out.push(c);
                }
            }
            out
        }
        _ => text.to_owned(),
    }
}

/// Apply `white-space` collapsing to a line fragment: for `normal`/`nowrap`/`pre-line`,
/// runs of spaces, tabs and newlines become one space; leading spaces are dropped when the
/// fragment starts a line (`at_line_start`). Trailing spaces are kept (they hang).
#[must_use]
pub fn collapse_white_space(text: &str, white_space: &str, at_line_start: bool) -> String {
    let preserve = matches!(white_space, "pre" | "pre-wrap" | "break-spaces");
    if preserve {
        return text.replace(['\n', '\r'], "").replace('\t', "        ");
    }
    let mut out = String::with_capacity(text.len());
    let mut prev_space = at_line_start;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out
}

/// Where `line-clamp` puts an ellipsis into a text (see [`presenton_export::snapshot::LINE_CLAMP`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineClamp {
    /// Lines up to the one it ends.
    pub lines: usize,
    /// Width of that one in front of it.
    pub room: f64,
}

impl LineClamp {
    /// Of text child `t` of `n`.
    #[must_use]
    pub fn of(n: &presenton_export::snapshot::Node, t: &presenton_export::snapshot::TextNode) -> Option<Self> {
        use presenton_export::snapshot::{Child, LINE_CLAMP};
        let texts = n.children.iter().filter_map(|c| match c {
            Child::Text(t) => Some(t),
            Child::Element(_) => None,
        });
        let (_, part) = texts.zip(n.style(LINE_CLAMP).split(' ')).find(|(o, _)| std::ptr::eq(*o, t))?;
        let (lines, room) = part.split_once('/')?;
        Some(Self { lines: lines.parse().ok()?, room: room.parse().ok()? })
    }
}

/// Characters `text-align: justify` also opens gaps around.
pub(crate) fn spreads(c: char) -> bool {
    matches!(u32::from(c), 0x2e80..=0x312f | 0x3190..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x20000..=0x3ffff)
}

/// `text-align: justify`: spread `extra` over the gaps of a line that has a space in front
/// (`lead`) and behind (`trail`) or not. Returns how much of it goes to the space in front.
pub fn justify(shaped: &mut ShapedLine, text: &str, extra: f32, lead: bool, trail: bool) -> f32 {
    // Offsets in front of which a gap opens.
    let mut gaps: Vec<usize> = Vec::new();
    let mut open = true;
    for (at, c) in text.char_indices() {
        let cjk = spreads(c);
        if cjk && !open {
            gaps.push(at);
        }
        open = cjk || matches!(c, ' ' | '\u{a0}');
        if open {
            gaps.push(at + c.len_utf8());
        }
    }
    if !trail && gaps.last() == Some(&text.len()) {
        gaps.pop();
    }
    let n = gaps.len() + usize::from(lead) + usize::from(trail);
    if n == 0 {
        return 0.0;
    }
    let per = extra / n as f32;
    for g in shaped.runs.iter_mut().flat_map(|r| &mut r.glyphs) {
        g.x += per * gaps.partition_point(|&at| at <= g.text.start) as f32;
    }
    shaped.advance += per * gaps.len() as f32;
    if lead { per } else { 0.0 }
}
