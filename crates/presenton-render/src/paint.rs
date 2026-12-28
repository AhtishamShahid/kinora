//! The drawing interface shared by the PDF and raster backends.
//!
//! The slide painter ([`crate::scene`]), the SVG converter ([`crate::svg`]) and the chart
//! painter ([`crate::chart`]) all draw through [`Canvas`]; [`crate::pdf`] implements it on a
//! krilla surface and [`crate::raster`] on a tiny-skia pixmap. Coordinates are CSS px; every
//! `push_*` is matched by one [`Canvas::pop`].

use crate::budget::Budget;
use std::sync::Arc;

pub use tiny_skia::{FillRule, Path, PathBuilder, Rect, Transform};

/// An sRGB colour with straight alpha (`a` in 0..=1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Color {
    pub const BLACK: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 1.0,
    };
    pub const WHITE: Color = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 1.0,
    };
    pub const TRANSPARENT: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0.0,
    };

    #[must_use]
    pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self { r, g, b, a }
    }

    #[must_use]
    pub fn with_alpha(self, a: f32) -> Self {
        Self {
            a: self.a * a,
            ..self
        }
    }

    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.a <= 0.0
    }
}

/// A gradient stop: `offset` in 0..=1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub offset: f32,
    pub color: Color,
}

/// How a gradient continues outside its 0..1 range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Spread {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

/// A fill or stroke paint. Gradient geometry is in the coordinates of the path it paints,
/// mapped through `transform` (gradient space to path space).
#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    Solid(Color),
    Linear {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stops: Vec<Stop>,
        spread: Spread,
        transform: Transform,
    },
    /// Two-point conical gradient (focal circle `f`, end circle `c`).
    Radial {
        fx: f32,
        fy: f32,
        cx: f32,
        cy: f32,
        r: f32,
        stops: Vec<Stop>,
        spread: Spread,
        transform: Transform,
    },
}

impl Paint {
    /// `true` when painting with it has no visible effect.
    #[must_use]
    pub fn is_invisible(&self) -> bool {
        match self {
            Paint::Solid(c) => c.is_transparent(),
            Paint::Linear { stops, .. } | Paint::Radial { stops, .. } => {
                stops.iter().all(|s| s.color.is_transparent())
            }
        }
    }

    /// The paint with every colour's alpha multiplied by `a`.
    #[must_use]
    pub fn with_alpha(&self, a: f32) -> Paint {
        let mut p = self.clone();
        match &mut p {
            Paint::Solid(c) => *c = c.with_alpha(a),
            Paint::Linear { stops, .. } | Paint::Radial { stops, .. } => {
                for s in stops {
                    s.color = s.color.with_alpha(a);
                }
            }
        }
        p
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Stroke geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeStyle {
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
    /// Dash lengths and offset.
    pub dash: Option<(Vec<f32>, f32)>,
}

impl StrokeStyle {
    #[must_use]
    pub fn new(width: f32) -> Self {
        Self {
            width,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 10.0,
            dash: None,
        }
    }
}

/// Encoded image formats that a PDF can embed without re-encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

/// A bitmap: either encoded bytes (decoded on first use, so the PDF path can embed them
/// without ever decoding) or premultiplied RGBA8 pixels.
#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Stable identity for caching in backends.
    pub id: u64,
    inner: Arc<ImageInner>,
}

struct ImageInner {
    encoded: Option<(Vec<u8>, ImageFormat)>,
    pixels: Option<Vec<u8>>,
}

impl Image {
    /// An image from premultiplied RGBA8 pixels (`width * height * 4` bytes).
    #[must_use]
    pub fn from_premultiplied(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            id: next_id(),
            inner: Arc::new(ImageInner {
                encoded: None,
                pixels: Some(rgba),
            }),
        }
    }

    /// An image from encoded bytes whose size is already known.
    #[must_use]
    pub fn from_encoded(width: u32, height: u32, bytes: Vec<u8>, format: ImageFormat) -> Self {
        Self {
            width,
            height,
            id: next_id(),
            inner: Arc::new(ImageInner {
                encoded: Some((bytes, format)),
                pixels: None,
            }),
        }
    }

    /// The encoded bytes, when the image came from a file.
    #[must_use]
    pub fn encoded(&self) -> Option<(&[u8], ImageFormat)> {
        self.inner.encoded.as_ref().map(|(b, f)| (b.as_slice(), *f))
    }

    /// Premultiplied RGBA8 pixels. Encoded images are decoded on every call and not kept
    /// (backends cache what they need, usually a downscaled copy), so large photos do not
    /// stay resident.
    #[must_use]
    pub fn pixels(&self) -> Option<std::borrow::Cow<'_, [u8]>> {
        if let Some(p) = &self.inner.pixels {
            return Some(std::borrow::Cow::Borrowed(p));
        }
        let (bytes, format) = self.inner.encoded.as_ref()?;
        let px = crate::image::decode_pixels(bytes, *format)?;
        (px.len() == self.width as usize * self.height as usize * 4)
            .then_some(std::borrow::Cow::Owned(px))
    }
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// A font file face as the backends see it.
#[derive(Clone)]
pub struct FontFace {
    pub data: Arc<Vec<u8>>,
    pub index: u32,
    /// Stable identity (same bytes + index = same id).
    pub id: u64,
}

impl std::fmt::Debug for FontFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontFace")
            .field("id", &self.id)
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

/// One positioned glyph. `x`/`y` are relative to the run origin (baseline start), in px.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionedGlyph {
    pub id: u16,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
    /// Byte range of the cluster in [`GlyphRun::text`].
    pub text: std::ops::Range<usize>,
}

/// Shaped glyphs in one font at one size.
#[derive(Debug, Clone)]
pub struct GlyphRun {
    pub font: FontFace,
    /// Variation axis values (user space), e.g. `wght` 600.
    pub variations: Vec<([u8; 4], f32)>,
    pub size: f32,
    pub glyphs: Vec<PositionedGlyph>,
    /// The source text the glyph clusters index into (for PDF text extraction).
    pub text: String,
    /// Synthetic bold: extra outline width in px (0 for none).
    pub embolden: f32,
    /// Synthetic oblique: horizontal skew factor (0 for none, Chromium uses 0.25).
    pub skew: f32,
}

/// A drawing target.
pub trait Canvas {
    /// Concatenate `t` to the current transform.
    fn push_transform(&mut self, t: Transform);
    /// Intersect the clip with `path` (in current coordinates).
    fn push_clip(&mut self, path: &Path, rule: FillRule);
    /// Draw everything until the matching [`Canvas::pop`] into a group composited with
    /// opacity `alpha`.
    fn push_opacity(&mut self, alpha: f32);
    /// Like [`Canvas::push_opacity`] for a CSS `mix-blend-mode`.
    fn push_blend(&mut self, mode: &str);
    /// Undo the last `push_*`.
    fn pop(&mut self);
    fn fill_path(&mut self, path: &Path, paint: &Paint, rule: FillRule);
    fn stroke_path(&mut self, path: &Path, paint: &Paint, stroke: &StrokeStyle);
    /// Draw `image` stretched over `(0, 0, w, h)`.
    fn draw_image(&mut self, image: &Image, w: f32, h: f32);
    /// Draw a glyph run with its origin at `(0, 0)` (the baseline start).
    fn draw_glyphs(&mut self, run: &GlyphRun, paint: &Paint);
    /// Approximate device pixels per unit at the current transform (used to pick the
    /// resolution of rasterised effects such as blurred shadows).
    fn resolution(&self) -> f32;
    /// The work left for the picture this canvas is part of.
    fn budget(&self) -> &Budget;
}

/// Rectangle path; `None` for empty or non-finite rects.
#[must_use]
pub fn rect_path(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    let r = Rect::from_xywh(x, y, w, h)?;
    Some(PathBuilder::from_rect(r))
}

/// Per-corner radii (`[x, y]` for top-left, top-right, bottom-right, bottom-left).
pub type Radii = [[f32; 2]; 4];

/// Rounded-rectangle path following CSS corner-radius scaling (`radii` are clamped so
/// adjacent radii never overlap).
#[must_use]
pub fn rrect_path(x: f32, y: f32, w: f32, h: f32, radii: &Radii) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
        return None;
    }
    let mut r = *radii;
    for c in &mut r {
        c[0] = c[0].max(0.0);
        c[1] = c[1].max(0.0);
    }
    if r.iter().all(|c| c[0] <= 0.0 || c[1] <= 0.0) {
        return rect_path(x, y, w, h);
    }
    // CSS Backgrounds 3 §5.5: scale all radii by the smallest ratio.
    let sums = [
        (r[0][0] + r[1][0], w),
        (r[3][0] + r[2][0], w),
        (r[0][1] + r[3][1], h),
        (r[1][1] + r[2][1], h),
    ];
    let mut f = 1.0f32;
    for (s, l) in sums {
        if s > l {
            f = f.min(l / s);
        }
    }
    if f < 1.0 {
        for c in &mut r {
            c[0] *= f;
            c[1] *= f;
        }
    }
    // Cubic approximation of a quarter ellipse.
    let k_arc: f32 = 0.552_284_8;
    let mut pb = PathBuilder::new();
    let (l, t, rr, b) = (x, y, x + w, y + h);
    pb.move_to(l + r[0][0], t);
    pb.line_to(rr - r[1][0], t);
    if r[1][0] > 0.0 && r[1][1] > 0.0 {
        pb.cubic_to(
            rr - r[1][0] * (1.0 - k_arc),
            t,
            rr,
            t + r[1][1] * (1.0 - k_arc),
            rr,
            t + r[1][1],
        );
    }
    pb.line_to(rr, b - r[2][1]);
    if r[2][0] > 0.0 && r[2][1] > 0.0 {
        pb.cubic_to(
            rr,
            b - r[2][1] * (1.0 - k_arc),
            rr - r[2][0] * (1.0 - k_arc),
            b,
            rr - r[2][0],
            b,
        );
    }
    pb.line_to(l + r[3][0], b);
    if r[3][0] > 0.0 && r[3][1] > 0.0 {
        pb.cubic_to(
            l + r[3][0] * (1.0 - k_arc),
            b,
            l,
            b - r[3][1] * (1.0 - k_arc),
            l,
            b - r[3][1],
        );
    }
    pb.line_to(l, t + r[0][1]);
    if r[0][0] > 0.0 && r[0][1] > 0.0 {
        pb.cubic_to(
            l,
            t + r[0][1] * (1.0 - k_arc),
            l + r[0][0] * (1.0 - k_arc),
            t,
            l + r[0][0],
            t,
        );
    }
    pb.close();
    pb.finish()
}

/// Ellipse path inscribed in the rect.
#[must_use]
pub fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<Path> {
    let r = Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0)?;
    PathBuilder::from_oval(r)
}

/// Append `b`'s contours to `a` (both in the same coordinates).
#[must_use]
pub fn concat_paths(a: &Path, b: &Path) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.push_path(a);
    pb.push_path(b);
    pb.finish()
}
