//! Patterns, masks and filters of SVG drawings.

use tiny_skia::{FilterQuality, Pixmap, SpreadMode};

use crate::budget::{Budget, cost};
use crate::paint::{
    Canvas, Color, FillRule, Image, Path, Rect, StrokeStyle, Transform, rect_path,
};
use crate::raster::{GlyphCache, MAX_SIDE, RasterCanvas};
use crate::svg::draw_children;

/// Pixels of one picture.
const MOST_PIXELS: f32 = 4_000_000.0;

/// What is drawn off the canvas, to be put on it as an image.
struct Picture {
    pixels: Pixmap,
    /// Pixels per unit.
    scale: f32,
    area: Rect,
}

impl Picture {
    /// `draw`'s output in `area`, as fine as `canvas` needs it.
    fn new(
        canvas: &dyn Canvas,
        area: Rect,
        draw: &mut dyn FnMut(&mut dyn Canvas),
    ) -> Option<Self> {
        let (w, h) = (area.width(), area.height());
        let scale = canvas
            .resolution()
            .clamp(0.05, 8.0)
            .min((MOST_PIXELS / (w * h)).sqrt())
            .min((MAX_SIDE - 1) as f32 / w.max(h));
        let (pw, ph) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
        let base = Transform::from_scale(scale, scale).pre_translate(-area.x(), -area.y());
        let mut glyphs = GlyphCache::default();
        let mut raster = RasterCanvas::new(pw.max(1), ph.max(1), base, &mut glyphs, canvas.budget())?;
        draw(&mut raster);
        Some(Self {
            pixels: raster.finish(),
            scale,
            area,
        })
    }

    /// Take work on all pixels out of `budget`.
    fn spend(&self, budget: &Budget, per_pixel: u64) -> bool {
        budget.spend(u64::from(self.pixels.width()) * u64::from(self.pixels.height()) * per_pixel)
    }

    fn place(self, canvas: &mut dyn Canvas) {
        let (w, h) = (self.pixels.width(), self.pixels.height());
        let image = Image::from_premultiplied(w, h, self.pixels.take());
        canvas.push_transform(Transform::from_translate(self.area.x(), self.area.y()));
        canvas.draw_image(&image, w as f32 / self.scale, h as f32 / self.scale);
        canvas.pop();
    }
}

/// Fill `path` with the tiles of `pattern`.
pub(crate) fn fill_pattern(
    canvas: &mut dyn Canvas,
    path: &Path,
    rule: FillRule,
    pattern: &usvg::Pattern,
    opacity: f32,
) {
    /// More tiles than this are drawn as one picture.
    const MOST_TILES: f32 = 64.0;
    let ts = pattern.transform();
    let tile = pattern.rect();
    let (w, h) = (tile.width(), tile.height());
    // What the path covers in the space of the tiles.
    let Some(area) = ts
        .invert()
        .and_then(|back| path.bounds().transform(back))
        .filter(|b| b.width() > 0.0 && b.height() > 0.0)
    else {
        return;
    };
    let first = |from: f32, origin: f32, len: f32| ((from - origin) / len).floor();
    let (left, top) = (first(area.left(), tile.x(), w), first(area.top(), tile.y(), h));
    let (right, bottom) = (first(area.right(), tile.x(), w), first(area.bottom(), tile.y(), h));
    let one = |canvas: &mut dyn Canvas| draw_children(canvas, pattern.root(), None);
    let Some(edge) = rect_path(0.0, 0.0, w, h) else {
        return;
    };
    canvas.push_clip(path, rule);
    canvas.push_opacity(opacity);
    canvas.push_transform(ts);
    if (right - left + 1.0) * (bottom - top + 1.0) <= MOST_TILES {
        let (mut x, mut y) = (left, top);
        while y <= bottom && canvas.budget().spend(cost::ITEM) {
            canvas.push_transform(Transform::from_translate(tile.x() + x * w, tile.y() + y * h));
            canvas.push_clip(&edge, FillRule::Winding);
            one(canvas);
            canvas.pop();
            canvas.pop();
            x += 1.0;
            if x > right {
                (x, y) = (left, y + 1.0);
            }
        }
    } else if let Some(size) = Rect::from_xywh(0.0, 0.0, w, h)
        && let Some(cell) = Picture::new(canvas, size, &mut |c| one(c))
        && let Some(mut all) = Picture::new(canvas, area, &mut |_| {})
        && all.spend(canvas.budget(), cost::SHADE)
    {
        let fit = Transform::from_translate(tile.x(), tile.y()).pre_scale(
            w / cell.pixels.width() as f32,
            h / cell.pixels.height() as f32,
        );
        let paint = tiny_skia::Paint {
            shader: tiny_skia::Pattern::new(
                cell.pixels.as_ref(),
                SpreadMode::Repeat,
                FilterQuality::Bilinear,
                1.0,
                fit,
            ),
            ..tiny_skia::Paint::default()
        };
        let base = Transform::from_scale(all.scale, all.scale).pre_translate(-area.x(), -area.y());
        all.pixels.fill_rect(area, &paint, base, None);
        all.place(canvas);
    }
    canvas.pop();
    canvas.pop();
    canvas.pop();
}

/// Draw the contents of `g` through its filters and its mask.
pub(crate) fn draw_filtered(canvas: &mut dyn Canvas, g: &usvg::Group, recolor: Option<Color>) {
    let Some(mut area) = g.layer_bounding_box().map(|b| b.to_rect()) else {
        return;
    };
    for filter in g.filters() {
        // The region is where the result shows, not what the picture is made of.
        let region = filter.rect().to_rect();
        area = joined(area, region).unwrap_or(area);
    }
    let Some(mut picture) = Picture::new(canvas, area, &mut |c| draw_children(c, g, recolor))
    else {
        return;
    };
    for filter in g.filters() {
        apply(&mut picture, filter, canvas.budget());
    }
    if let Some(mask) = g.mask() {
        apply_mask(&mut picture, mask, canvas.budget(), 0);
    }
    picture.place(canvas);
}

fn joined(a: Rect, b: Rect) -> Option<Rect> {
    Rect::from_ltrb(
        a.left().min(b.left()),
        a.top().min(b.top()),
        a.right().max(b.right()),
        a.bottom().max(b.bottom()),
    )
}

fn apply(picture: &mut Picture, filter: &usvg::filter::Filter, budget: &Budget) {
    /// Steps of one filter; drop shadows have five.
    const MOST_STEPS: usize = 32;
    let steps = filter.nodes().len();
    if steps > MOST_STEPS || !picture.spend(budget, cost::BLUR * steps as u64) {
        return;
    }
    let (scale, area) = (picture.scale, picture.area);
    let (w, h) = (picture.pixels.width(), picture.pixels.height());
    let ts = filtra::Transform::new(scale, scale, -area.x() * scale, -area.y() * scale);
    let target = filtra::cpu::PixmapMut::from_data(picture.pixels.data_mut(), w, h);
    let mut pool = filtra::cpu::BufferPool::new(0);
    // Pictures as inputs are not drawn.
    filtra::apply(filter, target, &mut pool, ts, |_, _, _, _| {});
}

fn apply_mask(picture: &mut Picture, mask: &usvg::Mask, budget: &Budget, depth: usize) {
    let region = mask.rect();
    let Some(edge) = rect_path(region.x(), region.y(), region.width(), region.height()) else {
        return;
    };
    let base = Transform::from_scale(picture.scale, picture.scale)
        .pre_translate(-picture.area.x(), -picture.area.y());
    let mut glyphs = GlyphCache::default();
    let (w, h) = (picture.pixels.width(), picture.pixels.height());
    let Some(mut raster) = RasterCanvas::new(w, h, base, &mut glyphs, budget) else {
        return;
    };
    raster.push_clip(&edge, FillRule::Winding);
    draw_children(&mut raster, mask.root(), None);
    raster.pop();
    let mut drawn = Picture {
        pixels: raster.finish(),
        scale: picture.scale,
        area: picture.area,
    };
    if let Some(outer) = mask.mask().filter(|_| depth < 4) {
        apply_mask(&mut drawn, outer, budget, depth + 1);
    }
    let luminance = mask.kind() == usvg::MaskType::Luminance;
    let pixels = picture.pixels.data_mut().chunks_exact_mut(4);
    for (px, m) in pixels.zip(drawn.pixels.data().chunks_exact(4)) {
        let cover = if luminance {
            // The colours are premultiplied.
            (54 * u32::from(m[0]) + 183 * u32::from(m[1]) + 19 * u32::from(m[2])) >> 8
        } else {
            u32::from(m[3])
        };
        for c in px {
            *c = u8::try_from(u32::from(*c) * cover / 255).unwrap_or(u8::MAX);
        }
    }
}

/// The outline of a stroke.
pub(crate) fn outline(path: &Path, stroke: &StrokeStyle) -> Option<Path> {
    let s = crate::raster::sk_stroke(stroke);
    match &s.dash {
        Some(dash) => path.dash(dash, 1.0)?.stroke(&s, 1.0),
        None => path.stroke(&s, 1.0),
    }
}
