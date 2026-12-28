//! [`Canvas`] on a tiny-skia pixmap, glyph outlines through skrifa, and the Gaussian blur
//! used for shadows.
//!
//! tiny-skia (a Skia port) is chosen over `vello_cpu`: it is already required by the PDF
//! side (`tiny-skia-path`), its anti-aliasing matches Chromium's Skia closely, and it adds
//! less code to the binary.

use std::collections::HashMap;

use skrifa::MetadataProvider;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use tiny_skia::{FilterQuality, Mask, Pixmap, PixmapPaint, Shader, SpreadMode};

use crate::budget::{Budget, cost};
use crate::paint::{
    Canvas, Color, FillRule, GlyphRun, Image, LineCap, LineJoin, Paint, Path, PathBuilder, Spread,
    StrokeStyle, Transform,
};

enum Push {
    Transform(Transform),
    Clip(Option<Mask>),
    Layer(f32, tiny_skia::BlendMode),
}

/// Glyph outline cache shared between canvases of one render (font id, variations, glyph).
#[derive(Default)]
pub struct GlyphCache {
    paths: HashMap<(u64, Vec<([u8; 4], u32)>, u16), Option<(Path, f32)>>,
}

impl GlyphCache {
    /// The outline of `glyph` in font units (y up), and the font's units per em.
    pub fn outline(&mut self, run: &GlyphRun, glyph: u16) -> Option<(Path, f32)> {
        let key = (
            run.font.id,
            run.variations
                .iter()
                .map(|(t, v)| (*t, v.to_bits()))
                .collect(),
            glyph,
        );
        self.paths
            .entry(key)
            .or_insert_with(|| glyph_outline(run, glyph))
            .clone()
    }
}

fn glyph_outline(run: &GlyphRun, glyph: u16) -> Option<(Path, f32)> {
    let font = skrifa::FontRef::from_index(&run.font.data, run.font.index).ok()?;
    let upem = f32::from(font.head().ok()?.units_per_em());
    let vars: Vec<skrifa::setting::VariationSetting> = run
        .variations
        .iter()
        .map(|(t, v)| skrifa::setting::VariationSetting::new(skrifa::Tag::new(t), *v))
        .collect();
    let location = font.axes().location(vars.iter().copied());
    let outline = font
        .outline_glyphs()
        .get(skrifa::GlyphId::new(u32::from(glyph)))?;
    let mut pen = PathPen(PathBuilder::new());
    outline
        .draw(
            DrawSettings::unhinted(Size::unscaled(), LocationRef::from(&location)),
            &mut pen,
        )
        .ok()?;
    Some((pen.0.finish()?, upem))
}

struct PathPen(PathBuilder);

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to(cx0, cy0, x, y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.cubic_to(cx0, cy0, cx1, cy1, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

/// The glyphs of a run as one path in run coordinates (y down, origin on the baseline).
pub fn run_path(cache: &mut GlyphCache, run: &GlyphRun) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for g in &run.glyphs {
        let Some((p, upem)) = cache.outline(run, g.id) else {
            continue;
        };
        let s = run.size / upem;
        let t = Transform::from_row(s, 0.0, run.skew * s, -s, g.x, g.y);
        if let Some(p) = p.transform(t) {
            pb.push_path(&p);
        }
    }
    pb.finish()
}

/// A canvas drawing into a premultiplied RGBA pixmap.
pub struct RasterCanvas<'g> {
    layers: Vec<Pixmap>,
    ts: Transform,
    mask: Option<Mask>,
    stack: Vec<Push>,
    glyphs: &'g mut GlyphCache,
    images: HashMap<(u64, u32), Option<Pixmap>>,
    budget: Budget,
}

/// Longest side of a canvas, in device px.
pub const MAX_SIDE: u32 = 16_384;

/// Coordinates the rasteriser is not trusted with, in device px.
const FAR: f32 = 30_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Outside,
    Near,
    /// On the canvas, but reaching further than [`FAR`].
    Far,
}

/// `path` with its points moved to within [`FAR`].
fn pulled_in(path: &Path) -> Option<Path> {
    use tiny_skia::PathSegment as S;
    let near = |p: tiny_skia::Point| (p.x.clamp(-FAR, FAR), p.y.clamp(-FAR, FAR));
    let mut pb = tiny_skia::PathBuilder::new();
    for seg in path.segments() {
        match seg {
            S::MoveTo(p) => {
                let p = near(p);
                pb.move_to(p.0, p.1);
            }
            S::LineTo(p) => {
                let p = near(p);
                pb.line_to(p.0, p.1);
            }
            S::QuadTo(a, p) => {
                let (a, p) = (near(a), near(p));
                pb.quad_to(a.0, a.1, p.0, p.1);
            }
            S::CubicTo(a, b, p) => {
                let (a, b, p) = (near(a), near(b), near(p));
                pb.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
            }
            S::Close => pb.close(),
        }
    }
    pb.finish()
}

impl<'g> RasterCanvas<'g> {
    /// A transparent canvas of `width`×`height` device pixels; `base` maps CSS px to device
    /// pixels (e.g. a scale). `None` if it would be too large, or `budget` is used up.
    #[must_use]
    pub fn new(
        width: u32,
        height: u32,
        base: Transform,
        glyphs: &'g mut GlyphCache,
        budget: &Budget,
    ) -> Option<Self> {
        if width.max(height) > MAX_SIDE {
            return None;
        }
        let pixels = u64::from(width.max(1)) * u64::from(height.max(1));
        if !budget.spend(pixels * cost::LAYER) || !budget.open(pixels) {
            return None;
        }
        Some(Self {
            layers: vec![Pixmap::new(width.max(1), height.max(1))?],
            ts: base,
            mask: None,
            stack: Vec::new(),
            glyphs,
            images: HashMap::new(),
            budget: budget.clone(),
        })
    }

    /// Fill the whole canvas with a colour (no clip).
    pub fn clear(&mut self, c: Color) {
        if let Some(p) = self.layers.last_mut() {
            p.fill(sk_color(c));
        }
    }

    /// The finished pixmap.
    #[must_use]
    pub fn finish(mut self) -> Pixmap {
        while !self.stack.is_empty() {
            self.pop();
        }
        self.budget.close(self.pixels());
        self.layers.swap_remove(0)
    }

    /// Pixels of the whole canvas.
    fn pixels(&self) -> u64 {
        u64::from(self.layers[0].width()) * u64::from(self.layers[0].height())
    }

    /// Take the work of covering `path` out of the budget, at `cost` per pixel.
    fn spend(&self, path: &Path, more: f32, cost: u64) -> bool {
        let bounds = path.bounds().outset(more, more).and_then(|b| b.transform(self.ts));
        let (w, h) = (self.layers[0].width() as f32, self.layers[0].height() as f32);
        let covered = bounds.map_or(0.0, |b| {
            let (x, y) = (b.right().min(w) - b.left().max(0.0), b.bottom().min(h) - b.top().max(0.0));
            x.max(0.0) * y.max(0.0)
        });
        self.budget.spend(covered as u64 * cost + path.len() as u64 * cost::ITEM)
    }

    /// Fill `path`, wherever it reaches.
    fn fill(
        &mut self,
        path: &Path,
        mut p: tiny_skia::Paint<'_>,
        rule: FillRule,
        mask: Option<&Mask>,
    ) {
        let cost = if matches!(p.shader, Shader::SolidColor(_)) { cost::FILL } else { cost::SHADE };
        if !self.spend(path, 0.0, cost) {
            return;
        }
        let ts = self.ts;
        match self.reach(path, 0.0) {
            Reach::Near => self.target().fill_path(path, &p, rule, ts, mask),
            Reach::Far => {
                if let Some(path) = path.clone().transform(ts).as_ref().and_then(pulled_in) {
                    p.shader.transform(ts);
                    self.target()
                        .fill_path(&path, &p, rule, Transform::identity(), mask);
                }
            }
            Reach::Outside => {}
        }
    }

    /// Where `path`, widened by `more`, is on the canvas.
    fn reach(&self, path: &Path, more: f32) -> Reach {
        let Some(b) = path
            .bounds()
            .outset(more, more)
            .and_then(|b| b.transform(self.ts))
        else {
            return Reach::Outside;
        };
        let (w, h) = (
            self.layers[0].width() as f32,
            self.layers[0].height() as f32,
        );
        if b.right() < 0.0 || b.bottom() < 0.0 || b.left() > w || b.top() > h {
            Reach::Outside
        } else if b.left() < -FAR || b.top() < -FAR || b.right() > FAR || b.bottom() > FAR {
            Reach::Far
        } else {
            Reach::Near
        }
    }

    fn target(&mut self) -> &mut Pixmap {
        let i = self.layers.len() - 1;
        &mut self.layers[i]
    }

    fn push_layer(&mut self, alpha: f32, blend: tiny_skia::BlendMode) {
        let (w, h) = (self.layers[0].width(), self.layers[0].height());
        let cost = if blend == tiny_skia::BlendMode::SourceOver { cost::LAYER } else { cost::BLEND };
        let affordable = self.budget.spend(self.pixels() * cost) && self.budget.open(self.pixels());
        if affordable && let Some(p) = Pixmap::new(w, h) {
            self.layers.push(p);
            self.stack.push(Push::Layer(alpha, blend));
        } else {
            self.stack.push(Push::Transform(self.ts));
        }
    }

    /// The image prepared for drawing at `tw`×`th` device px: halved with a box filter
    /// while the remaining downscale exceeds 2× (mipmapping), then sampled bicubically.
    fn image_pixmap(&mut self, image: &Image, tw: u32, th: u32) -> Option<Pixmap> {
        let mut level = 0u32;
        while level < 12
            && (image.width >> (level + 1)) >= tw.max(1)
            && (image.height >> (level + 1)) >= th.max(1)
        {
            level += 1;
        }
        let key = (image.id, level);
        if let Some(p) = self.images.get(&key) {
            let size = p.as_ref().map_or(0, |p| p.data().len() as u64);
            return if self.budget.spend(size) { p.clone() } else { None };
        }
        if !self.budget.spend(u64::from(image.width) * u64::from(image.height) * cost::DECODE) {
            return None;
        }
        let pm = (|| {
            let px = image.pixels()?;
            let mut pm = Pixmap::from_vec(
                px.into_owned(),
                tiny_skia::IntSize::from_wh(image.width, image.height)?,
            )?;
            for _ in 0..level {
                pm = halve(&pm)?;
            }
            Some(pm)
        })();
        self.images.insert(key, pm.clone());
        pm
    }
}

/// 2×2 box downscale.
fn halve(src: &Pixmap) -> Option<Pixmap> {
    let (w, h) = ((src.width() / 2).max(1), (src.height() / 2).max(1));
    let mut dst = Pixmap::new(w, h)?;
    let (sw, sh) = (src.width() as usize, src.height() as usize);
    let s = src.data();
    let d = dst.data_mut();
    for y in 0..h as usize {
        for x in 0..w as usize {
            let mut acc = [0u32; 4];
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let (sx, sy) = ((2 * x + dx).min(sw - 1), (2 * y + dy).min(sh - 1));
                let o = (sy * sw + sx) * 4;
                for c in 0..4 {
                    acc[c] += u32::from(s[o + c]);
                }
            }
            let o = (y * w as usize + x) * 4;
            for c in 0..4 {
                d[o + c] = u8::try_from((acc[c] + 2) / 4).unwrap_or(255);
            }
        }
    }
    Some(dst)
}

fn sk_color(c: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(c.r, c.g, c.b, (c.a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn sk_spread(s: Spread) -> SpreadMode {
    match s {
        Spread::Pad => SpreadMode::Pad,
        Spread::Repeat => SpreadMode::Repeat,
        Spread::Reflect => SpreadMode::Reflect,
    }
}

fn shader(p: &Paint) -> Option<Shader<'static>> {
    let stops = |s: &[crate::paint::Stop]| -> Vec<tiny_skia::GradientStop> {
        s.iter()
            .map(|s| tiny_skia::GradientStop::new(s.offset.clamp(0.0, 1.0), sk_color(s.color)))
            .collect()
    };
    match p {
        Paint::Solid(c) => Some(Shader::SolidColor(sk_color(*c))),
        Paint::Linear {
            x1,
            y1,
            x2,
            y2,
            stops: s,
            spread,
            transform,
        } => {
            if (x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6 {
                return s.last().map(|l| Shader::SolidColor(sk_color(l.color)));
            }
            tiny_skia::LinearGradient::new(
                tiny_skia::Point::from_xy(*x1, *y1),
                tiny_skia::Point::from_xy(*x2, *y2),
                stops(s),
                sk_spread(*spread),
                *transform,
            )
        }
        Paint::Radial {
            fx,
            fy,
            cx,
            cy,
            r,
            stops: s,
            spread,
            transform,
        } => {
            if *r <= 0.0 {
                return s.last().map(|l| Shader::SolidColor(sk_color(l.color)));
            }
            tiny_skia::RadialGradient::new(
                tiny_skia::Point::from_xy(*fx, *fy),
                0.0,
                tiny_skia::Point::from_xy(*cx, *cy),
                *r,
                stops(s),
                sk_spread(*spread),
                *transform,
            )
        }
    }
}

fn sk_paint(p: &Paint) -> Option<tiny_skia::Paint<'static>> {
    Some(tiny_skia::Paint {
        shader: shader(p)?,
        anti_alias: true,
        ..tiny_skia::Paint::default()
    })
}

pub(crate) fn sk_stroke(s: &StrokeStyle) -> tiny_skia::Stroke {
    tiny_skia::Stroke {
        width: s.width,
        miter_limit: s.miter_limit,
        line_cap: match s.cap {
            LineCap::Butt => tiny_skia::LineCap::Butt,
            LineCap::Round => tiny_skia::LineCap::Round,
            LineCap::Square => tiny_skia::LineCap::Square,
        },
        line_join: match s.join {
            LineJoin::Miter => tiny_skia::LineJoin::Miter,
            LineJoin::Round => tiny_skia::LineJoin::Round,
            LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
        },
        dash: s.dash.as_ref().and_then(|(a, o)| {
            let mut a = a.clone();
            if a.len() % 2 == 1 {
                a.extend_from_within(..);
            }
            tiny_skia::StrokeDash::new(a, *o)
        }),
    }
}

impl Canvas for RasterCanvas<'_> {
    fn push_transform(&mut self, t: Transform) {
        self.stack.push(Push::Transform(self.ts));
        self.ts = self.ts.pre_concat(t);
    }

    fn push_clip(&mut self, path: &Path, rule: FillRule) {
        let (w, h) = (self.layers[0].width(), self.layers[0].height());
        if !self.budget.spend(2 * self.pixels() * cost::FILL + path.len() as u64 * cost::ITEM) {
            self.stack.push(Push::Transform(self.ts));
            return;
        }
        let prev = self.mask.clone();
        // Nothing of a clip off the canvas is on it.
        let mut clip = Mask::new(w, h).unwrap_or_else(|| Mask::new(1, 1).expect("1x1 mask"));
        let far = match self.reach(path, 0.0) {
            Reach::Near => None,
            Reach::Far => path.clone().transform(self.ts).as_ref().and_then(pulled_in),
            Reach::Outside => {
                self.mask = Some(clip);
                self.stack.push(Push::Clip(prev));
                return;
            }
        };
        let (path, ts) = far
            .as_ref()
            .map_or((path, self.ts), |p| (p, Transform::identity()));
        let mask = match self.mask.take() {
            Some(mut m) => {
                m.intersect_path(path, rule, true, ts);
                m
            }
            None => {
                clip.fill_path(path, rule, true, ts);
                clip
            }
        };
        self.mask = Some(mask);
        self.stack.push(Push::Clip(prev));
    }

    fn push_opacity(&mut self, alpha: f32) {
        self.push_layer(alpha, tiny_skia::BlendMode::SourceOver);
    }

    fn push_blend(&mut self, mode: &str) {
        use tiny_skia::BlendMode as B;
        let mode = match mode {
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
            "plus-lighter" => B::Plus,
            _ => B::SourceOver,
        };
        self.push_layer(1.0, mode);
    }

    fn pop(&mut self) {
        match self.stack.pop() {
            Some(Push::Transform(t)) => self.ts = t,
            Some(Push::Clip(m)) => self.mask = m,
            Some(Push::Layer(a, blend_mode)) => {
                self.budget.close(self.pixels());
                if let Some(layer) = self.layers.pop() {
                    let paint = PixmapPaint {
                        opacity: a.clamp(0.0, 1.0),
                        blend_mode,
                        ..PixmapPaint::default()
                    };
                    self.target().draw_pixmap(
                        0,
                        0,
                        layer.as_ref(),
                        &paint,
                        Transform::identity(),
                        None,
                    );
                }
            }
            None => {}
        }
    }

    fn fill_path(&mut self, path: &Path, paint: &Paint, rule: FillRule) {
        if let Some(p) = sk_paint(paint) {
            let mask = self.mask.take();
            self.fill(path, p, rule, mask.as_ref());
            self.mask = mask;
        }
    }

    fn stroke_path(&mut self, path: &Path, paint: &Paint, stroke: &StrokeStyle) {
        let Some(p) = sk_paint(paint) else { return };
        // A dash each is a piece of path.
        let dashes = stroke.dash.as_ref().map_or(0.0, |(a, _)| {
            let b = path.bounds();
            (b.width() + b.height()) * 2.0 / a.iter().sum::<f32>().max(1e-3) * a.len() as f32
        });
        if !self.budget.spend(dashes as u64 * cost::ITEM) || !self.spend(path, stroke.width, cost::FILL) {
            return;
        }
        let s = sk_stroke(stroke);
        if self.reach(path, stroke.width) != Reach::Near {
            // Its inside and outside are the same colour as far as the slide shows it.
            if let Some(outline) = path.stroke(&tiny_skia::Stroke { dash: None, ..s }, 1.0) {
                self.fill_path(&outline, paint, FillRule::Winding);
            }
            return;
        }
        let (ts, mask) = (self.ts, self.mask.take());
        self.target().stroke_path(path, &p, &s, ts, mask.as_ref());
        self.mask = mask;
    }

    fn draw_image(&mut self, image: &Image, w: f32, h: f32) {
        let ts = self.ts;
        // Device size of the drawn image (axis scales of the current transform).
        let sx = (ts.sx * ts.sx + ts.ky * ts.ky).sqrt();
        let sy = (ts.kx * ts.kx + ts.sy * ts.sy).sqrt();
        let (tw, th) = (
            (w * sx).round().max(1.0) as u32,
            (h * sy).round().max(1.0) as u32,
        );
        let mask = self.mask.take();
        if let Some(pm) = self.image_pixmap(image, tw, th) {
            let (iw, ih) = (pm.width() as f32, pm.height() as f32);
            let local = Transform::from_scale(w / iw, h / ih);
            let shader = tiny_skia::Pattern::new(
                pm.as_ref(),
                SpreadMode::Pad,
                FilterQuality::Bicubic,
                1.0,
                local,
            );
            let paint = tiny_skia::Paint {
                shader,
                anti_alias: true,
                ..tiny_skia::Paint::default()
            };
            if let Some(r) = tiny_skia::Rect::from_xywh(0.0, 0.0, w, h) {
                self.fill(
                    &tiny_skia::PathBuilder::from_rect(r),
                    paint,
                    FillRule::Winding,
                    mask.as_ref(),
                );
            }
        }
        self.mask = mask;
    }

    fn draw_glyphs(&mut self, run: &GlyphRun, paint: &Paint) {
        let Some(path) = run_path(self.glyphs, run) else {
            return;
        };
        self.fill_path(&path, paint, FillRule::Winding);
        if run.embolden > 0.0 {
            self.stroke_path(
                &path,
                paint,
                &StrokeStyle {
                    join: LineJoin::Round,
                    ..StrokeStyle::new(run.embolden)
                },
            );
        }
    }

    fn resolution(&self) -> f32 {
        (self.ts.sx * self.ts.sy - self.ts.kx * self.ts.ky)
            .abs()
            .sqrt()
            .max(0.01)
    }

    fn budget(&self) -> &Budget {
        &self.budget
    }
}

/// Gaussian blur (three box passes) of a premultiplied RGBA pixmap, in place.
pub fn blur(pixmap: &mut Pixmap, sigma: f32) {
    // Further out there is nothing left to see.
    let sigma = sigma.min(2000.0);
    if sigma <= 0.0 {
        return;
    }
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    let boxes = box_sizes(sigma);
    let data = pixmap.data_mut();
    let mut tmp = vec![0u8; data.len()];
    for r in boxes {
        box_pass(data, &mut tmp, w, h, r, true);
        box_pass(&tmp, data, w, h, r, false);
    }
}

fn box_sizes(sigma: f32) -> [usize; 3] {
    // W3C filter-effects: d = floor(s * 3 * sqrt(2 * pi) / 4 + 0.5).
    let d = (sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0 + 0.5)
        .floor()
        .max(1.0) as usize;
    let r = d / 2;
    [r, r, r]
}

fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    let (n, lines) = if horizontal { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| {
        if horizontal {
            (line * w + i) * 4
        } else {
            (i * w + line) * 4
        }
    };
    let win = (2 * r + 1) as u32;
    for line in 0..lines {
        let mut sum = [0u32; 4];
        for i in 0..=r.min(n.saturating_sub(1)) {
            let p = idx(line, i);
            for c in 0..4 {
                sum[c] += u32::from(src[p + c]);
            }
        }
        for i in 0..n {
            let p = idx(line, i);
            for c in 0..4 {
                dst[p + c] = u8::try_from((sum[c] + win / 2) / win).unwrap_or(255);
            }
            let add = i + r + 1;
            if add < n {
                let q = idx(line, add);
                for c in 0..4 {
                    sum[c] += u32::from(src[q + c]);
                }
            }
            if i >= r {
                let q = idx(line, i - r);
                for c in 0..4 {
                    sum[c] -= u32::from(src[q + c]);
                }
            }
        }
    }
}

/// Encode a premultiplied pixmap as PNG.
#[must_use]
pub fn encode_png(pixmap: &Pixmap) -> Option<Vec<u8>> {
    pixmap.encode_png().ok()
}
