//! [`Canvas`] on a krilla surface, and PDF document assembly.
//!
//! Pages are 960×540 pt (1280×720 CSS px at 72/96). Text is drawn as glyph runs in subset,
//! embedded fonts, so it stays selectable. Pages produced by the browser for Smart slides are
//! copied in as pages (krilla's PDF embedding), without re-rasterising.
//!
//! krilla writes every object (pages included) as a plain indirect object, never inside an
//! object stream, which the parity harness requires (docs/export-design.md §2).

use std::collections::HashMap;
use std::sync::Arc;

use krilla::color::rgb;
use krilla::geom::{Path as KPath, PathBuilder as KPathBuilder, Size, Transform as KTransform};
use krilla::num::NormalizedF32;
use krilla::paint::{Fill, LinearGradient, RadialGradient, SpreadMethod, Stroke};
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph};

use crate::budget::{Budget, cost};
use crate::paint::{
    Canvas, Color, FillRule, GlyphRun, Image, ImageFormat, LineCap, LineJoin, Paint, Path, Spread,
    StrokeStyle, Transform,
};

/// Fonts and images already converted for krilla (one per document).
#[derive(Default)]
pub struct PdfResources {
    fonts: HashMap<(u64, Vec<([u8; 4], u32)>), Option<Font>>,
    images: HashMap<u64, Option<krilla::image::Image>>,
}

/// A canvas writing into one krilla page surface.
pub struct PdfCanvas<'a, 'b> {
    surface: &'a mut Surface<'b>,
    res: &'a mut PdfResources,
    /// Current transform (tracked for [`Canvas::resolution`]).
    ts: Vec<Transform>,
    /// Device pixels per pt used for rasterised effects.
    pub raster_scale: f32,
    budget: Budget,
}

impl<'a, 'b> PdfCanvas<'a, 'b> {
    pub fn new(
        surface: &'a mut Surface<'b>,
        res: &'a mut PdfResources,
        base: Transform,
        budget: &Budget,
    ) -> Self {
        surface.push_transform(&kt(base));
        Self {
            surface,
            res,
            ts: vec![base],
            raster_scale: 2.0,
            budget: budget.clone(),
        }
    }

    /// Pop the base transform.
    pub fn finish(self) {
        self.surface.pop();
    }
}

fn kt(t: Transform) -> KTransform {
    KTransform::from_row(t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)
}

fn kpath(p: &Path) -> Option<KPath> {
    let mut pb = KPathBuilder::new();
    for seg in p.segments() {
        match seg {
            tiny_skia::PathSegment::MoveTo(a) => pb.move_to(a.x, a.y),
            tiny_skia::PathSegment::LineTo(a) => pb.line_to(a.x, a.y),
            tiny_skia::PathSegment::QuadTo(a, b) => pb.quad_to(a.x, a.y, b.x, b.y),
            tiny_skia::PathSegment::CubicTo(a, b, c) => pb.cubic_to(a.x, a.y, b.x, b.y, c.x, c.y),
            tiny_skia::PathSegment::Close => pb.close(),
        }
    }
    pb.finish()
}

fn norm(v: f32) -> NormalizedF32 {
    NormalizedF32::new(v.clamp(0.0, 1.0)).unwrap_or(NormalizedF32::ONE)
}

fn kcolor(c: Color) -> rgb::Color {
    rgb::Color::new(c.r, c.g, c.b)
}

fn kspread(s: Spread) -> SpreadMethod {
    match s {
        Spread::Pad => SpreadMethod::Pad,
        Spread::Repeat => SpreadMethod::Repeat,
        Spread::Reflect => SpreadMethod::Reflect,
    }
}

/// krilla paint plus the opacity to apply on top.
fn kpaint(p: &Paint) -> (krilla::paint::Paint, f32) {
    let stops = |s: &[crate::paint::Stop]| -> Vec<krilla::paint::Stop> {
        s.iter()
            .map(|s| krilla::paint::Stop {
                offset: norm(s.offset),
                color: kcolor(s.color).into(),
                opacity: norm(s.color.a),
            })
            .collect()
    };
    match p {
        Paint::Solid(c) => (kcolor(*c).into(), c.a),
        Paint::Linear {
            x1,
            y1,
            x2,
            y2,
            stops: s,
            spread,
            transform,
        } => (
            LinearGradient {
                x1: *x1,
                y1: *y1,
                x2: *x2,
                y2: *y2,
                transform: kt(*transform),
                spread_method: kspread(*spread),
                stops: stops(s),
                anti_alias: false,
            }
            .into(),
            1.0,
        ),
        Paint::Radial {
            fx,
            fy,
            cx,
            cy,
            r,
            stops: s,
            spread,
            transform,
        } => (
            RadialGradient {
                fx: *fx,
                fy: *fy,
                fr: 0.0,
                cx: *cx,
                cy: *cy,
                cr: *r,
                transform: kt(*transform),
                spread_method: kspread(*spread),
                stops: stops(s),
                anti_alias: false,
            }
            .into(),
            1.0,
        ),
    }
}

fn kfill(p: &Paint, rule: FillRule) -> Fill {
    let (paint, opacity) = kpaint(p);
    Fill {
        paint,
        opacity: norm(opacity),
        rule: match rule {
            FillRule::Winding => krilla::paint::FillRule::NonZero,
            FillRule::EvenOdd => krilla::paint::FillRule::EvenOdd,
        },
    }
}

fn kstroke(p: &Paint, s: &StrokeStyle) -> Stroke {
    let (paint, opacity) = kpaint(p);
    Stroke {
        paint,
        width: s.width,
        miter_limit: s.miter_limit,
        line_cap: match s.cap {
            LineCap::Butt => krilla::paint::LineCap::Butt,
            LineCap::Round => krilla::paint::LineCap::Round,
            LineCap::Square => krilla::paint::LineCap::Square,
        },
        line_join: match s.join {
            LineJoin::Miter => krilla::paint::LineJoin::Miter,
            LineJoin::Round => krilla::paint::LineJoin::Round,
            LineJoin::Bevel => krilla::paint::LineJoin::Bevel,
        },
        opacity: norm(opacity),
        dash: s.dash.as_ref().map(|(a, o)| krilla::paint::StrokeDash {
            array: a.clone(),
            offset: *o,
        }),
    }
}

fn kimage(image: &Image) -> Option<krilla::image::Image> {
    if let Some((bytes, format)) = image.encoded() {
        let data: krilla::Data = bytes.to_vec().into();
        let img = match format {
            ImageFormat::Png => krilla::image::Image::from_png(data, false),
            ImageFormat::Jpeg => krilla::image::Image::from_jpeg(data, false),
            ImageFormat::Gif => krilla::image::Image::from_gif(data, false),
            ImageFormat::Webp => krilla::image::Image::from_webp(data, false),
        };
        // EXIF-rotated JPEGs are embedded from their decoded pixels so the PDF shows them
        // upright, as Chromium does.
        let rotated = format == ImageFormat::Jpeg
            && crate::image::jpeg_orientation(bytes).is_some_and(|o| o > 1);
        if let Ok(img) = img
            && !rotated
        {
            return Some(img);
        }
    }
    let mut px = image.pixels()?.into_owned();
    crate::image::unpremultiply(&mut px);
    Some(krilla::image::Image::from_rgba8(
        px,
        image.width,
        image.height,
    ))
}

impl Canvas for PdfCanvas<'_, '_> {
    fn push_transform(&mut self, t: Transform) {
        self.surface.push_transform(&kt(t));
        let cur = self.ts.last().copied().unwrap_or_default().pre_concat(t);
        self.ts.push(cur);
    }

    fn push_clip(&mut self, path: &Path, rule: FillRule) {
        let rule = match rule {
            FillRule::Winding => krilla::paint::FillRule::NonZero,
            FillRule::EvenOdd => krilla::paint::FillRule::EvenOdd,
        };
        match kpath(path) {
            Some(p) => self.surface.push_clip_path(&p, &rule),
            // An empty clip hides everything.
            None => {
                let mut pb = KPathBuilder::new();
                pb.move_to(0.0, 0.0);
                pb.line_to(0.0, 0.0);
                pb.close();
                if let Some(p) = pb.finish() {
                    self.surface.push_clip_path(&p, &rule);
                } else {
                    self.surface.push_opacity(NormalizedF32::ZERO);
                }
            }
        }
        let cur = self.ts.last().copied().unwrap_or_default();
        self.ts.push(cur);
    }

    fn push_opacity(&mut self, alpha: f32) {
        self.surface.push_opacity(norm(alpha));
        let cur = self.ts.last().copied().unwrap_or_default();
        self.ts.push(cur);
    }

    fn push_blend(&mut self, mode: &str) {
        use krilla::blend::BlendMode as B;
        self.surface.push_blend_mode(match mode {
            "multiply" => B::Multiply,
            "screen" => B::Screen,
            "overlay" => B::Overlay,
            "darken" => B::Darken,
            "lighten" => B::Lighten,
            "color-dodge" => B::ColorDodge,
            "color-burn" => B::ColorBurn,
            "hard-light" => B::HardLight,
            "soft-light" => B::SoftLight,
            "difference" => B::Difference,
            "exclusion" => B::Exclusion,
            "hue" => B::Hue,
            "saturation" => B::Saturation,
            "color" => B::Color,
            "luminosity" => B::Luminosity,
            _ => B::Normal,
        });
        let cur = self.ts.last().copied().unwrap_or_default();
        self.ts.push(cur);
    }

    fn pop(&mut self) {
        if self.ts.len() > 1 {
            self.ts.pop();
            self.surface.pop();
        }
    }

    fn fill_path(&mut self, path: &Path, paint: &Paint, rule: FillRule) {
        if paint.is_invisible() || !self.budget.spend(path.len() as u64 * cost::ITEM) {
            return;
        }
        let Some(p) = kpath(path) else { return };
        self.surface.set_stroke(None);
        self.surface.set_fill(Some(kfill(paint, rule)));
        self.surface.draw_path(&p);
    }

    fn stroke_path(&mut self, path: &Path, paint: &Paint, stroke: &StrokeStyle) {
        let work = path.len() as u64 * cost::ITEM;
        if paint.is_invisible() || stroke.width <= 0.0 || !self.budget.spend(work) {
            return;
        }
        let Some(p) = kpath(path) else { return };
        self.surface.set_fill(None);
        self.surface.set_stroke(Some(kstroke(paint, stroke)));
        self.surface.draw_path(&p);
        self.surface.set_stroke(None);
    }

    fn draw_image(&mut self, image: &Image, w: f32, h: f32) {
        let Some(size) = Size::from_wh(w, h) else {
            return;
        };
        // Pictures are converted once.
        let known = self.res.images.contains_key(&image.id);
        let pixels = if known { 0 } else { u64::from(image.width) * u64::from(image.height) };
        if !self.budget.spend(cost::ITEM + pixels * cost::DECODE) {
            return;
        }
        let img = self
            .res
            .images
            .entry(image.id)
            .or_insert_with(|| kimage(image))
            .clone();
        if let Some(img) = img {
            self.surface.draw_image(img, size);
        }
    }

    fn draw_glyphs(&mut self, run: &GlyphRun, paint: &Paint) {
        let work = run.glyphs.len() as u64 * cost::ITEM;
        if paint.is_invisible() || run.glyphs.is_empty() || run.size <= 0.0 || !self.budget.spend(work) {
            return;
        }
        let key = (
            run.font.id,
            run.variations
                .iter()
                .map(|(t, v)| (*t, v.to_bits()))
                .collect::<Vec<_>>(),
        );
        let font = self
            .res
            .fonts
            .entry(key)
            .or_insert_with(|| {
                let data: krilla::Data = Arc::clone(&run.font.data).into();
                if run.variations.is_empty() {
                    Font::new(data, run.font.index)
                } else {
                    let vars: Vec<(krilla::text::Tag, f32)> = run
                        .variations
                        .iter()
                        .map(|(t, v)| (krilla::text::Tag::new(t), *v))
                        .collect();
                    Font::new_variable(data, run.font.index, &vars)
                }
            })
            .clone();
        let Some(font) = font else { return };
        let size = run.size;
        let mut pen = 0.0f32;
        let glyphs: Vec<KrillaGlyph> = run
            .glyphs
            .iter()
            .map(|g| {
                let kg = KrillaGlyph {
                    glyph_id: GlyphId::new(u32::from(g.id)),
                    text_range: g.text.clone(),
                    x_advance: g.advance / size,
                    x_offset: (g.x - pen) / size,
                    // Glyph space has its y axis upwards.
                    y_offset: -g.y / size,
                    y_advance: 0.0,
                    location: None,
                };
                pen += g.advance;
                kg
            })
            .collect();
        let pushed = run.skew != 0.0;
        if pushed {
            self.surface
                .push_transform(&KTransform::from_row(1.0, 0.0, -run.skew, 1.0, 0.0, 0.0));
        }
        let (kp, opacity) = kpaint(paint);
        self.surface.set_fill(Some(Fill {
            paint: kp,
            opacity: norm(opacity),
            rule: krilla::paint::FillRule::NonZero,
        }));
        if run.embolden > 0.0 {
            self.surface.set_stroke(Some(Stroke {
                line_join: krilla::paint::LineJoin::Round,
                ..kstroke(paint, &StrokeStyle::new(run.embolden))
            }));
        } else {
            self.surface.set_stroke(None);
        }
        self.surface.draw_glyphs(
            krilla::geom::Point::from_xy(0.0, 0.0),
            &glyphs,
            font,
            &run.text,
            size,
            false,
        );
        self.surface.set_stroke(None);
        if pushed {
            self.surface.pop();
        }
    }

    fn resolution(&self) -> f32 {
        let t = self.ts.last().copied().unwrap_or_default();
        ((t.sx * t.sy - t.kx * t.ky).abs().sqrt() * self.raster_scale).max(0.01)
    }

    fn budget(&self) -> &Budget {
        &self.budget
    }
}

/// Errors from PDF assembly.
#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("PDF serialisation failed: {0}")]
    Serialize(String),
    #[error("cannot read embedded PDF: {0}")]
    Embedded(String),
}

/// Load a PDF to copy pages from.
pub fn load_pdf(bytes: Vec<u8>) -> Result<(krilla::pdf::PdfDocument, usize), PdfError> {
    let pdf = krilla::pdf::Pdf::new(bytes).map_err(|e| PdfError::Embedded(format!("{e:?}")))?;
    let n = pdf.pages().len();
    Ok((krilla::pdf::PdfDocument::new(Arc::new(pdf)), n))
}
