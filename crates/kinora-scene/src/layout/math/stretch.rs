//! Glyphs at a size asked for: larger variants and assemblies of parts from the MATH table, and
//! the ink of single glyphs.

use read_fonts::TableProvider;
use read_fonts::tables::math::{GlyphAssembly, MathGlyphConstruction, StretchAxis};
use skrifa::MetadataProvider;
use skrifa::outline::{DrawSettings, OutlinePen};

use super::super::engine::{Engine, Lu, lu};
use super::super::font::Face;
use super::metrics::{Metrics, table};

/// Glyphs an assembly may have, as in Chromium.
const MAX_GLYPHS: usize = 65_535;
/// Glyphs we draw; an operator is never this many parts high on a slide.
const MOST_PARTS: usize = 2_000;

/// Ink of a glyph in whole pixels, y upwards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

/// Extremes of all points of an outline, off-curve ones too.
#[derive(Default)]
struct Extremes(Option<[f32; 4]>);

impl Extremes {
    fn add(&mut self, x: f32, y: f32) {
        let [l, r, b, t] = self.0.unwrap_or([x, x, y, y]);
        self.0 = Some([l.min(x), r.max(x), b.min(y), t.max(y)]);
    }
}

impl OutlinePen for Extremes {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.add(cx, cy);
        self.add(x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.add(ax, ay);
        self.add(bx, by);
        self.add(x, y);
    }
    fn close(&mut self) {}
}

/// Ink of `glyph`; `None` if it shows nothing. `FreeType` scales points to 1/64 px, and Skia
/// rounds their box outwards.
pub fn bounds(font: &[u8], glyph: u32, size: f32) -> Option<Bounds> {
    let font = skrifa::FontRef::from_index(font, 0).ok()?;
    let outline = font.outline_glyphs().get(skrifa::GlyphId::new(glyph))?;
    let mut pen = Extremes::default();
    let settings = DrawSettings::unhinted(skrifa::instance::Size::unscaled(), skrifa::instance::LocationRef::default());
    outline.draw(settings, &mut pen).ok()?;
    let units = f32::from(font.metrics(skrifa::instance::Size::unscaled(), skrifa::instance::LocationRef::default()).units_per_em).max(1.0);
    let scale = super::super::text::shaping_size(size) / units;
    let [left, right, bottom, top] = pen.0?.map(|v| (v * scale * 64.0).round() / 64.0);
    (left < right && bottom < top).then(|| Bounds { left: left.floor(), right: right.ceil(), top: top.ceil(), bottom: bottom.floor() })
}

pub fn advance(face: &Face, glyph: u32, size: f32) -> f32 {
    let units = face.font().and_then(|f| f.hmtx().ok()?.advance(read_fonts::types::GlyphId::new(glyph)));
    f32::from(units.unwrap_or(0)) * super::super::text::shaping_size(size) / face.upem()
}

/// A glyph of some size, or several stacked.
#[derive(Debug, Clone, Default)]
pub struct Shape {
    pub advance: f32,
    pub ascent: f32,
    pub descent: f32,
    pub italic: f32,
    /// Glyphs and their places from the start of the baseline, y downwards.
    glyphs: Vec<(u32, f32, f32)>,
}

impl Shape {
    /// The glyphs with the start of the baseline at `(x, y)`.
    pub fn at(&self, x: Lu, y: Lu) -> Vec<(u32, Lu, Lu)> {
        self.glyphs.iter().map(|&(g, dx, dy)| (g, x + lu(dx), y + lu(dy))).collect()
    }
}

fn construction(face: &Face, glyph: u32, axis: StretchAxis) -> Option<MathGlyphConstruction<'_>> {
    table(face)?.math_variants().ok()?.glyph_construction(read_fonts::types::GlyphId::new(glyph), axis)
}

fn variants(face: &Face, glyph: u32, axis: StretchAxis) -> Vec<u32> {
    let own = construction(face, glyph, axis);
    let records = own.as_ref().map(MathGlyphConstruction::math_glyph_variant_records).unwrap_or_default();
    records.iter().map(|r| u32::from(r.variant_glyph().to_u16())).collect()
}

fn assembly(face: &Face, glyph: u32, axis: StretchAxis) -> Option<GlyphAssembly<'_>> {
    construction(face, glyph, axis)?.glyph_assembly()?.ok()
}

/// All glyphs `glyph` may be replaced by.
pub fn forms(face: &Face, glyph: u32, axis: StretchAxis) -> Vec<u32> {
    let mut out = variants(face, glyph, axis);
    if let Some(a) = assembly(face, glyph, axis) {
        out.extend(a.part_records().iter().map(|p| u32::from(p.glyph_id().to_u16())));
    }
    out
}

fn italic_correction(face: &Face, glyph: u32) -> f32 {
    let get = || table(face)?.math_glyph_info().ok()?.math_italics_correction_info()?.ok()?.correction(read_fonts::types::GlyphId::new(glyph));
    get().unwrap_or(0) as f32
}

/// `c` in the first font at least `target` high or wide: the first variant that is, else an
/// assembly, else the last variant.
pub fn shape(e: &Engine<'_>, m: &Metrics, c: char, axis: StretchAxis, target: f32) -> Option<Shape> {
    let face = m.font(e)?;
    let base = face.glyph(c)?;
    let mut last = Shape::default();
    for glyph in std::iter::once(base).chain(variants(face, base, axis)) {
        let b = bounds(face.data(), glyph, m.size).unwrap_or(Bounds { left: 0.0, right: 0.0, top: 0.0, bottom: 0.0 });
        let italic = italic_correction(face, glyph) * m.size / face.upem();
        last = Shape { advance: advance(face, glyph, m.size), ascent: b.top, descent: -b.bottom, italic, glyphs: vec![(glyph, 0.0, 0.0)] };
        let size = if axis == StretchAxis::Horizontal { b.right - b.left } else { b.top - b.bottom };
        if size >= target {
            return Some(last);
        }
    }
    Some(assemble(face, base, axis, target, m.size).unwrap_or(last))
}

/// A part of an assembly in px.
struct Part {
    glyph: u32,
    advance: f32,
    start: f32,
    end: f32,
    extender: bool,
}

/// Overlap of the parts and how often the extenders repeat to reach `target`.
fn fit(parts: &[Part], min_overlap: f32, target: f32) -> Option<(f32, usize)> {
    let mut max_overlap = f32::MAX;
    let (mut fixed, mut extending) = ((0_usize, 0.0_f32), (0_usize, 0.0_f32));
    for (k, p) in parts.iter().enumerate() {
        let sum = if p.extender { &mut extending } else { &mut fixed };
        sum.0 += 1;
        sum.1 += p.advance;
        if p.extender || k > 0 {
            max_overlap = max_overlap.min(p.start);
        }
        if p.extender || k + 1 < parts.len() {
            max_overlap = max_overlap.min(p.end);
        }
    }
    let growth = extending.1 - min_overlap * extending.0 as f32;
    if extending.0 == 0 || max_overlap < min_overlap || growth <= 0.0 {
        return None;
    }
    let wanted = ((target - fixed.1 + min_overlap * (fixed.0 as f32 - 1.0)) / growth).ceil().max(0.0);
    let repeat = (wanted as usize).min(MAX_GLYPHS.saturating_sub(fixed.0) / extending.0);
    let count = fixed.0 + repeat * extending.0;
    let mut overlap = max_overlap;
    if count > 1 {
        let exact = (fixed.1 + repeat as f32 * extending.1 - target) / (count - 1) as f32;
        overlap = min_overlap.max(overlap.min(exact));
    }
    Some((overlap, repeat))
}

fn assemble(face: &Face, base: u32, axis: StretchAxis, target: f32, size: f32) -> Option<Shape> {
    let scale = size / face.upem();
    let found = assembly(face, base, axis)?;
    let px = |v: u16| f32::from(v) * scale;
    let parts: Vec<Part> = found
        .part_records()
        .iter()
        .map(|p| Part {
            glyph: u32::from(p.glyph_id().to_u16()),
            advance: px(p.full_advance().to_u16()),
            start: px(p.start_connector_length().to_u16()),
            end: px(p.end_connector_length().to_u16()),
            extender: p.part_flags().bits() & 1 != 0,
        })
        .collect();
    let min_overlap = px(table(face)?.math_variants().ok()?.min_connector_overlap().to_u16());
    let (overlap, repeat) = fit(&parts, min_overlap, target)?;
    // Stacked from the bottom, or from the left.
    let mut along = 0.0;
    let mut across: f32 = 0.0;
    // The ink of each part is rounded to whole pixels, so it may reach past its advance.
    let mut length: f32 = 0.0;
    let mut glyphs = Vec::new();
    let mut ink: Option<(f32, f32)> = None;
    for p in parts.iter().flat_map(|p| std::iter::repeat_n(p, if p.extender { repeat } else { 1 })) {
        if glyphs.len() >= MOST_PARTS {
            return None;
        }
        let b = bounds(face.data(), p.glyph, size);
        let reach = b.map_or(0.0, |b| if axis == StretchAxis::Horizontal { b.right } else { b.top - b.bottom });
        length = length.max(along + reach);
        if axis == StretchAxis::Horizontal {
            glyphs.push((p.glyph, along, 0.0));
            if let Some(b) = b {
                ink = Some(ink.map_or((b.top, b.bottom), |(t, d)| (t.max(b.top), d.min(b.bottom))));
            }
        } else {
            glyphs.push((p.glyph, 0.0, -along + b.map_or(0.0, |b| b.bottom)));
            across = across.max(b.map_or(0.0, |b| b.right));
        }
        along += p.advance - overlap;
    }
    let italic = f32::from(found.italics_correction().value().to_i16()) * scale;
    let (ascent, descent) = ink.map_or((0.0, 0.0), |(t, b)| (t, -b));
    Some(if axis == StretchAxis::Horizontal {
        Shape { advance: length, ascent, descent, italic, glyphs }
    } else {
        Shape { advance: across, ascent: length, descent: 0.0, italic, glyphs }
    })
}
