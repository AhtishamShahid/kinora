//! Painting a [`SlideSnapshot`] onto a [`Canvas`]: CSS paint order (stacking contexts),
//! box decorations (shadows, backgrounds, borders, radii, outlines), replaced content
//! (images with `object-fit`, inline SVG, Chart.js canvases), `mask-image` icons,
//! `clip-path`, `overflow` clipping, opacity and text fragments.

use std::collections::HashMap;
use std::sync::Arc;

use presenton_export::mapper::css;
use presenton_export::snapshot::{Child, Content, Node, SlideSnapshot, TextNode};

use crate::fonts::FontLibrary;
use crate::image::{Decoded, decode};
use crate::paint::{
    Canvas, Color, FillRule, Image, LineCap, Paint, Path, PathBuilder, Radii, Rect, Spread, Stop,
    StrokeStyle, Transform, concat_paths, ellipse_path, rect_path, rrect_path,
};
use crate::raster::{GlyphCache, RasterCanvas, blur};
use crate::resources::{Resources, decode_data_url};
use crate::text::{ShapedLine, TextStyle, collapse_white_space, shape_line, transform_text};

/// A decoded resource.
#[derive(Clone)]
pub(crate) enum Asset {
    Raster(Image),
    Svg(Arc<String>),
}

/// Fonts, resources and caches for one render.
pub struct Ctx<'r> {
    pub fonts: FontLibrary,
    pub res: &'r dyn Resources,
    /// Whether chart text may use `@font-face` fonts. Chart.js draws during hydration,
    /// before web fonts have loaded, so Chromium paints chart text in the installed
    /// fallback fonts; `false` (the default) reproduces that.
    pub chart_web_fonts: bool,
    assets: HashMap<String, Option<Asset>>,
    svgs: HashMap<(u64, u32, u32), Option<Arc<usvg::Tree>>>,
}

impl<'r> Ctx<'r> {
    pub fn new(fonts: FontLibrary, res: &'r dyn Resources) -> Self {
        Self {
            fonts,
            res,
            chart_web_fonts: false,
            assets: HashMap::new(),
            svgs: HashMap::new(),
        }
    }

    pub(crate) fn asset(&mut self, url: &str) -> Option<Asset> {
        if let Some(a) = self.assets.get(url) {
            return a.clone();
        }
        let bytes = if url.starts_with("data:") {
            decode_data_url(url)
        } else {
            self.res.fetch(url)
        };
        let a = bytes.and_then(decode).map(|d| match d {
            Decoded::Raster(i) => Asset::Raster(i),
            Decoded::Svg(s) => Asset::Svg(Arc::new(s)),
        });
        self.assets.insert(url.to_owned(), a.clone());
        a
    }

    fn svg_tree(&mut self, markup: &str, size: Option<(f32, f32)>) -> Option<Arc<usvg::Tree>> {
        let mut h = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(markup, &mut h);
        let key = (
            std::hash::Hasher::finish(&h),
            size.map_or(0, |s| s.0.to_bits()),
            size.map_or(0, |s| s.1.to_bits()),
        );
        self.svgs
            .entry(key)
            .or_insert_with(|| crate::svg::parse(markup, size).map(Arc::new))
            .clone()
    }

    /// Shape one line of text.
    pub fn shape(&mut self, text: &str, style: &TextStyle<'_>) -> ShapedLine {
        shape_line(&mut self.fonts, self.res, text, style)
    }
}

/// What to paint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PaintMode {
    /// The whole slide.
    Slide,
    /// One element and its descendants (ancestor clips and opacity are not applied).
    Subtree(usize),
    /// Like [`PaintMode::Subtree`] with the element's own opacity reset to 1 and its
    /// transform removed: the element's box is painted untransformed with its top-left at
    /// `origin` (slide px). Descendants keep their positions relative to it.
    Unfaded { node: usize, origin: (f32, f32) },
    /// One element's own box: shadow, background, border and replaced content; no text, no
    /// descendants.
    Background(usize),
}

/// Paint a slide (or part of it, see [`PaintMode`]) in slide px.
pub fn paint_slide(
    ctx: &mut Ctx<'_>,
    canvas: &mut dyn Canvas,
    slide: &SlideSnapshot,
    mode: PaintMode,
) {
    if slide.nodes.is_empty() {
        return;
    }
    let mut p = Painter {
        ctx,
        slide,
        unfaded: None,
    };
    match mode {
        PaintMode::Slide => p.paint_context(canvas, 0),
        PaintMode::Subtree(i) if i < slide.nodes.len() => p.paint_context(canvas, i),
        PaintMode::Unfaded { node, origin } if node < slide.nodes.len() => {
            let undo = node_transform(&slide.nodes[node])
                .invert()
                .unwrap_or_default();
            canvas.push_transform(Transform::from_translate(origin.0, origin.1).pre_concat(undo));
            p.unfaded = Some(node);
            p.paint_context(canvas, node);
            canvas.pop();
        }
        PaintMode::Background(i) if i < slide.nodes.len() => p.paint_box(canvas, i, false),
        _ => {}
    }
}

struct Painter<'a, 'r> {
    ctx: &'a mut Ctx<'r>,
    slide: &'a SlideSnapshot,
    /// The element painted with its own opacity reset ([`PaintMode::Unfaded`]).
    unfaded: Option<usize>,
}

fn f(v: f64) -> f32 {
    v as f32
}

fn px(v: &str) -> f32 {
    f(css::px(v))
}

fn color(v: &str) -> Option<Color> {
    let c = css::color(v)?;
    let b = |x: f64| x.round().clamp(0.0, 255.0) as u8;
    Some(Color {
        r: b(c.r),
        g: b(c.g),
        b: b(c.b),
        a: f(c.a.clamp(0.0, 1.0)),
    })
}

/// Border-box geometry of a node in its local coordinates.
#[derive(Debug, Clone, Copy)]
struct Geom {
    w: f32,
    h: f32,
    /// top, right, bottom, left
    border: [f32; 4],
    padding: [f32; 4],
    radii: Radii,
}

impl Geom {
    fn of(n: &Node) -> Self {
        let (w, h) = (f(n.size.w), f(n.size.h));
        let side = |s: &str| {
            if matches!(n.style(&format!("border-{s}-style")), "none" | "hidden") {
                0.0
            } else {
                px(n.style(&format!("border-{s}-width")))
            }
        };
        let border = [side("top"), side("right"), side("bottom"), side("left")];
        let padding =
            ["top", "right", "bottom", "left"].map(|s| px(n.style(&format!("padding-{s}"))));
        let radius = |name: &str| -> [f32; 2] {
            let v = n.style(name);
            let parts: Vec<&str> = v.split_whitespace().collect();
            let x = parts.first().map_or(0.0, |p| f(css::length(p, n.size.w)));
            let y = parts.get(1).map_or_else(
                || {
                    if parts.first().is_some_and(|p| p.ends_with('%')) {
                        parts.first().map_or(0.0, |p| f(css::length(p, n.size.h)))
                    } else {
                        x
                    }
                },
                |p| f(css::length(p, n.size.h)),
            );
            [x, y]
        };
        let radii = [
            radius("border-top-left-radius"),
            radius("border-top-right-radius"),
            radius("border-bottom-right-radius"),
            radius("border-bottom-left-radius"),
        ];
        Self {
            w,
            h,
            border,
            padding,
            radii,
        }
    }

    fn border_path(&self) -> Option<Path> {
        rrect_path(0.0, 0.0, self.w, self.h, &self.radii)
    }

    /// Inner radii after removing `inset` (top, right, bottom, left).
    fn inner_radii(&self, inset: [f32; 4]) -> Radii {
        let [t, r, b, l] = inset;
        let rr = &self.radii;
        [
            [(rr[0][0] - l).max(0.0), (rr[0][1] - t).max(0.0)],
            [(rr[1][0] - r).max(0.0), (rr[1][1] - t).max(0.0)],
            [(rr[2][0] - r).max(0.0), (rr[2][1] - b).max(0.0)],
            [(rr[3][0] - l).max(0.0), (rr[3][1] - b).max(0.0)],
        ]
    }

    fn inset_rect(&self, inset: [f32; 4]) -> (f32, f32, f32, f32) {
        let [t, r, b, l] = inset;
        (l, t, (self.w - l - r).max(0.0), (self.h - t - b).max(0.0))
    }

    fn padding_path(&self) -> Option<Path> {
        let (x, y, w, h) = self.inset_rect(self.border);
        rrect_path(x, y, w, h, &self.inner_radii(self.border))
    }

    fn content_inset(&self) -> [f32; 4] {
        [0, 1, 2, 3].map(|i| self.border[i] + self.padding[i])
    }
}

/// Blink's pixel snapping of an untransformed border box: the offset to the snapped
/// origin and the geometry at the snapped size.
fn snapped(n: &Node, g: &Geom) -> (Transform, Geom) {
    if n.matrix.is_some() {
        return (Transform::identity(), *g);
    }
    let snap = |v: f32| (v + 0.5).floor();
    let (x, y) = (f(n.rect.x), f(n.rect.y));
    let (sx, sy) = (snap(x), snap(y));
    let mut gs = *g;
    gs.w = snap(x + g.w) - sx;
    gs.h = snap(y + g.h) - sy;
    (Transform::from_translate(sx - x, sy - y), gs)
}

/// The node's local transform: border box `(0, 0, w, h)` → slide px.
fn node_transform(n: &Node) -> Transform {
    match n.matrix {
        Some([a, b, c, d]) => {
            let (cx, cy) = n.rect.center();
            let (w, h) = (n.size.w / 2.0, n.size.h / 2.0);
            Transform::from_row(
                f(a),
                f(b),
                f(c),
                f(d),
                f(cx - (a * w + c * h)),
                f(cy - (b * w + d * h)),
            )
        }
        None => Transform::from_translate(f(n.rect.x), f(n.rect.y)),
    }
}

fn positioned(n: &Node) -> bool {
    n.style("position") != "static"
}

fn z_index(n: &Node) -> Option<i64> {
    n.style("z-index").parse().ok()
}

/// Stacking level when the element starts a stacking context (or is a positioned element
/// painted atomically).
fn context_z(s: &SlideSnapshot, i: usize) -> Option<i64> {
    let n = &s.nodes[i];
    let flex_item = n.parent.is_some_and(|p| {
        let d = s.nodes[p].style("display");
        d.contains("flex") || d.contains("grid")
    });
    if let Some(z) = z_index(n)
        && (positioned(n) || flex_item)
    {
        return Some(z);
    }
    let other = positioned(n)
        || n.style("opacity").parse::<f64>().is_ok_and(|o| o < 1.0)
        || n.style("transform") != "none"
        || n.style("rotate") != "none"
        || n.style("scale") != "none"
        || n.style("translate") != "none"
        || n.style("filter") != "none"
        || n.style("clip-path") != "none"
        || n.style("mask-image") != "none"
        || n.style("mix-blend-mode") != "normal";
    other.then_some(0)
}

fn clips_overflow(n: &Node) -> bool {
    let c = |v: &str| matches!(v, "hidden" | "clip" | "auto" | "scroll");
    c(n.style("overflow-x")) || c(n.style("overflow-y"))
}

impl<'a> Painter<'a, '_> {
    fn node(&self, i: usize) -> &'a Node {
        &self.slide.nodes[i]
    }

    fn collect(&self, n: usize, items: &mut Vec<(u8, i64, usize, bool)>) {
        for c in self.node(n).element_children() {
            if let Some(z) = context_z(self.slide, c) {
                let bucket = match z.cmp(&0) {
                    std::cmp::Ordering::Less => 0,
                    std::cmp::Ordering::Equal => 2,
                    std::cmp::Ordering::Greater => 3,
                };
                items.push((bucket, z, c, true));
            } else {
                items.push((1, 0, c, false));
                self.collect(c, items);
            }
        }
    }

    /// Push the overflow clips of the ancestors of `item` below `root`; returns the count.
    fn push_ancestor_clips(&self, canvas: &mut dyn Canvas, root: usize, item: usize) -> usize {
        let mut chain = Vec::new();
        let mut cur = self.node(item).parent;
        while let Some(p) = cur {
            if p == root {
                break;
            }
            if clips_overflow(self.node(p)) {
                chain.push(p);
            }
            cur = self.node(p).parent;
        }
        let mut pushed = 0;
        for &a in chain.iter().rev() {
            if self.push_overflow_clip(canvas, a) {
                pushed += 1;
            }
        }
        pushed
    }

    fn push_overflow_clip(&self, canvas: &mut dyn Canvas, i: usize) -> bool {
        let n = self.node(i);
        let g = Geom::of(n);
        let (snap_ts, gs) = snapped(n, &g);
        let path = gs
            .padding_path()
            .and_then(|p| p.transform(node_transform(n).pre_concat(snap_ts)));
        match path {
            Some(p) => canvas.push_clip(&p, FillRule::Winding),
            None => canvas.push_opacity(0.0),
        }
        true
    }

    fn paint_context(&mut self, canvas: &mut dyn Canvas, i: usize) {
        let n = self.node(i);
        if n.style("display") == "none" {
            return;
        }
        let mut pushes = 0;
        let opacity = if self.unfaded == Some(i) {
            1.0
        } else {
            n.style("opacity").parse::<f32>().unwrap_or(1.0)
        };
        if opacity <= 0.0 {
            return;
        }
        if opacity < 1.0 {
            canvas.push_opacity(opacity);
            pushes += 1;
        }
        if let Some(p) = clip_path(n).and_then(|p| p.transform(node_transform(n))) {
            canvas.push_clip(&p, FillRule::Winding);
            pushes += 1;
        }
        self.paint_box(canvas, i, true);
        if clips_overflow(n) && self.push_overflow_clip(canvas, i) {
            pushes += 1;
        }
        let mut items = Vec::new();
        self.collect(i, &mut items);
        items.sort_by_key(|&(bucket, z, _, _)| (bucket, z));
        for (_, _, c, is_ctx) in items {
            let clips = self.push_ancestor_clips(canvas, i, c);
            if is_ctx {
                self.paint_context(canvas, c);
            } else {
                self.paint_box(canvas, c, true);
            }
            for _ in 0..clips {
                canvas.pop();
            }
        }
        for _ in 0..pushes {
            canvas.pop();
        }
    }

    /// Paint the element's own box, replaced content and (when `text`) its text.
    fn paint_box(&mut self, canvas: &mut dyn Canvas, i: usize, text: bool) {
        let n = self.node(i);
        if n.style("visibility") != "visible" || n.style("display") == "none" {
            return;
        }
        let g = Geom::of(n);
        canvas.push_transform(node_transform(n));
        // Blink paints box decorations into the pixel-snapped border box.
        let (snap_ts, gs) = snapped(n, &g);
        canvas.push_transform(snap_ts);
        let clip_text = matches!(n.style("-webkit-background-clip"), "text")
            || n.style("background-clip") == "text";
        self.box_shadows(canvas, n, &gs, false);
        if n.style("mask-image") == "none" {
            if !clip_text {
                self.backgrounds(canvas, n, &gs);
            }
        } else {
            self.masked_background(canvas, n, &gs);
        }
        self.box_shadows(canvas, n, &gs, true);
        borders(canvas, n, &gs);
        outline(canvas, n, &gs);
        canvas.pop();
        self.content(canvas, n, &g);
        if text {
            let fill = if clip_text {
                self.background_paint(n, &g)
            } else {
                None
            };
            for c in &n.children {
                if let Child::Text(t) = c {
                    self.text(canvas, n, t, fill.as_ref());
                }
            }
        }
        canvas.pop();
    }

    // ---------------------------------------------------------------- box decorations

    #[allow(clippy::unused_self)]
    fn box_shadows(&self, canvas: &mut dyn Canvas, n: &Node, g: &Geom, inset: bool) {
        let v = n.style("box-shadow");
        if v == "none" {
            return;
        }
        let layers = css::shadows(v);
        for s in layers.iter().rev().filter(|s| s.inset == inset) {
            let c = color_of(s.color);
            if c.is_transparent() {
                continue;
            }
            let (x, y, spread, sigma) = (f(s.x), f(s.y), f(s.spread), f(s.blur) / 2.0);
            if inset {
                let (px0, py0, pw, ph) = g.inset_rect(g.border);
                let Some(clip) = g.padding_path() else {
                    continue;
                };
                let hole = rrect_path(
                    px0 + x + spread,
                    py0 + y + spread,
                    pw - 2.0 * spread,
                    ph - 2.0 * spread,
                    &grow_radii(&g.inner_radii(g.border), -spread),
                );
                let m = sigma * 3.0 + x.abs() + y.abs() + spread.abs() + 2.0;
                let Some(outer) = rect_path(px0 - m, py0 - m, pw + 2.0 * m, ph + 2.0 * m) else {
                    continue;
                };
                let shape = match hole {
                    Some(h) => concat_paths(&outer, &h),
                    None => Some(outer),
                };
                let Some(shape) = shape else { continue };
                canvas.push_clip(&clip, FillRule::Winding);
                if sigma > 0.0 {
                    let bounds = Rect::from_xywh(px0, py0, pw, ph);
                    if let Some(b) = bounds {
                        draw_blurred(canvas, b, sigma, None, &mut |cv| {
                            cv.fill_path(&shape, &Paint::Solid(c), FillRule::EvenOdd);
                        });
                    }
                } else {
                    canvas.fill_path(&shape, &Paint::Solid(c), FillRule::EvenOdd);
                }
                canvas.pop();
            } else {
                let Some(shape) = rrect_path(
                    x - spread,
                    y - spread,
                    g.w + 2.0 * spread,
                    g.h + 2.0 * spread,
                    &grow_radii(&g.radii, spread),
                ) else {
                    continue;
                };
                let knock = g.border_path();
                let b = shape.bounds();
                let Some(bounds) = Rect::from_xywh(b.x(), b.y(), b.width(), b.height()) else {
                    continue;
                };
                draw_blurred(canvas, bounds, sigma, knock.as_ref(), &mut |cv| {
                    cv.fill_path(&shape, &Paint::Solid(c), FillRule::Winding);
                });
            }
        }
    }

    fn backgrounds(&mut self, canvas: &mut dyn Canvas, n: &Node, g: &Geom) {
        let clip_box = match n.style("background-clip") {
            "padding-box" => g.border,
            "content-box" => g.content_inset(),
            _ => [0.0; 4],
        };
        let (cx, cy, cw, ch) = g.inset_rect(clip_box);
        let clip = rrect_path(cx, cy, cw, ch, &g.inner_radii(clip_box));
        if let Some(c) = color(n.style("background-color"))
            && !c.is_transparent()
            && let Some(p) = &clip
        {
            canvas.fill_path(p, &Paint::Solid(c), FillRule::Winding);
        }
        let images = n.style("background-image");
        if images == "none" {
            return;
        }
        let Some(clip) = clip else { return };
        let layers = css::split_top(images, ',');
        let sizes = css::split_top(n.style("background-size"), ',');
        let positions = css::split_top(n.style("background-position"), ',');
        let repeats = css::split_top(n.style("background-repeat"), ',');
        // Positioning area: the padding box.
        let area = g.inset_rect(g.border);
        canvas.push_clip(&clip, FillRule::Winding);
        for (k, layer) in layers.iter().enumerate().rev() {
            let pick = |v: &[&str]| -> String {
                v.get(k % v.len().max(1)).copied().unwrap_or("").to_owned()
            };
            let (size, pos, rep) = (pick(&sizes), pick(&positions), pick(&repeats));
            self.background_layer(canvas, layer, area, &size, &pos, &rep, &clip);
        }
        canvas.pop();
    }

    #[allow(clippy::too_many_arguments)]
    fn background_layer(
        &mut self,
        canvas: &mut dyn Canvas,
        layer: &str,
        area: (f32, f32, f32, f32),
        size: &str,
        pos: &str,
        rep: &str,
        clip: &Path,
    ) {
        let (ax, ay, aw, ah) = area;
        if let Some(gr) = css::painted_gradient(layer) {
            let (tw, th) = bg_size(size, aw, ah, None);
            let (ox, oy) = bg_position(pos, aw, ah, tw, th);
            if let Some(p) = gradient_paint(&gr, ax + ox, ay + oy, tw, th) {
                canvas.fill_path(clip, &p, FillRule::Winding);
            }
            return;
        }
        let Some(url) = css::url(layer) else { return };
        let Some(asset) = self.ctx.asset(&url) else {
            return;
        };
        let natural = match &asset {
            Asset::Raster(i) => Some((i.width as f32, i.height as f32)),
            Asset::Svg(s) => self
                .ctx
                .svg_tree(s, None)
                .map(|t| (t.size().width(), t.size().height())),
        };
        let (tw, th) = bg_size(size, aw, ah, natural);
        if tw <= 0.0 || th <= 0.0 {
            return;
        }
        let (ox, oy) = bg_position(pos, aw, ah, tw, th);
        let (rx, ry) = match rep.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["repeat-x"] => (true, false),
            ["repeat-y"] => (false, true),
            ["no-repeat"] => (false, false),
            [a, b] => (*a != "no-repeat", *b != "no-repeat"),
            _ => (true, true),
        };
        let bb = clip.bounds();
        let span = |o: f32, t: f32, lo: f32, hi: f32, on: bool| -> Vec<f32> {
            if !on {
                return vec![o];
            }
            let mut start = o - ((o - lo) / t).ceil() * t;
            let mut v = Vec::new();
            while start < hi && v.len() < 200 {
                v.push(start);
                start += t;
            }
            v
        };
        let xs = span(ax + ox, tw, bb.left(), bb.right(), rx);
        let ys = span(ay + oy, th, bb.top(), bb.bottom(), ry);
        for &y in &ys {
            for &x in &xs {
                canvas.push_transform(Transform::from_translate(x, y));
                self.draw_asset(canvas, &asset, tw, th, None);
                canvas.pop();
            }
        }
    }

    fn draw_asset(
        &mut self,
        canvas: &mut dyn Canvas,
        asset: &Asset,
        w: f32,
        h: f32,
        recolor: Option<Color>,
    ) {
        match asset {
            Asset::Raster(img) => canvas.draw_image(img, w, h),
            Asset::Svg(s) => {
                if let Some(t) = self.ctx.svg_tree(s, None) {
                    crate::svg::draw(canvas, &t, w, h, recolor);
                }
            }
        }
    }

    /// The paint of the first background layer (for `background-clip: text`).
    #[allow(clippy::unused_self)]
    fn background_paint(&self, n: &Node, g: &Geom) -> Option<Paint> {
        let images = n.style("background-image");
        for layer in css::split_top(images, ',') {
            if let Some(gr) = css::painted_gradient(layer) {
                return gradient_paint(&gr, 0.0, 0.0, g.w, g.h);
            }
        }
        color(n.style("background-color")).map(Paint::Solid)
    }

    /// `mask-image: url(icon.svg)` with a solid background: the icon's shape, stretched to
    /// the box (`center / 100% 100% no-repeat`, as the renderer emits), filled with the
    /// background colour.
    fn masked_background(&mut self, canvas: &mut dyn Canvas, n: &Node, g: &Geom) {
        let Some(c) = color(n.style("background-color")) else {
            return;
        };
        if c.is_transparent() {
            return;
        }
        let Some(url) = css::url(n.style("mask-image")) else {
            self.backgrounds(canvas, n, g);
            return;
        };
        let Some(asset) = self.ctx.asset(&url) else {
            return;
        };
        match asset {
            Asset::Svg(_) => self.draw_asset(canvas, &asset, g.w, g.h, Some(c)),
            Asset::Raster(img) => {
                // Alpha mask from a bitmap: tint its pixels.
                if let Some(px) = img.pixels() {
                    let mut out = px.to_vec();
                    for p in out.chunks_exact_mut(4) {
                        let a = f32::from(p[3]) / 255.0 * c.a;
                        p[0] = (f32::from(c.r) * a).round() as u8;
                        p[1] = (f32::from(c.g) * a).round() as u8;
                        p[2] = (f32::from(c.b) * a).round() as u8;
                        p[3] = (a * 255.0).round() as u8;
                    }
                    canvas.draw_image(
                        &Image::from_premultiplied(img.width, img.height, out),
                        g.w,
                        g.h,
                    );
                }
            }
        }
    }

    // ---------------------------------------------------------------- replaced content

    fn content(&mut self, canvas: &mut dyn Canvas, n: &Node, g: &Geom) {
        let Some(content) = &n.content else { return };
        let inset = g.content_inset();
        let (x, y, w, h) = g.inset_rect(inset);
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let clip = rrect_path(x, y, w, h, &g.inner_radii(inset));
        let Some(clip) = clip else { return };
        if matches!(content, Content::Svg { .. }) && !clips_overflow(n) {
            // Inline SVG with `overflow: visible` paints outside its box.
            canvas.push_transform(Transform::identity());
        } else {
            canvas.push_clip(&clip, FillRule::Winding);
        }
        match content {
            Content::Image {
                src,
                natural_width,
                natural_height,
            } => {
                if let Some(asset) = self.ctx.asset(src) {
                    let (nw, nh) = match &asset {
                        Asset::Raster(i) => (i.width as f32, i.height as f32),
                        Asset::Svg(_) => (f(*natural_width).max(1.0), f(*natural_height).max(1.0)),
                    };
                    let (mut dx, mut dy, mut dw, mut dh) = object_fit(
                        n.style("object-fit"),
                        n.style("object-position"),
                        w,
                        h,
                        nw,
                        nh,
                    );
                    if n.matrix.is_none() {
                        // Blink paints images into the pixel-snapped destination rect.
                        let (ax, ay) = (f(n.rect.x) + x + dx, f(n.rect.y) + y + dy);
                        let snap = |v: f32| (v + 0.5).floor();
                        let (sx, sy) = (snap(ax), snap(ay));
                        dw = snap(ax + dw) - sx;
                        dh = snap(ay + dh) - sy;
                        dx += sx - ax;
                        dy += sy - ay;
                    }
                    canvas.push_transform(Transform::from_translate(x + dx, y + dy));
                    self.draw_asset(canvas, &asset, dw, dh, None);
                    canvas.pop();
                }
            }
            Content::Svg { markup } => {
                if let Some(t) = self.ctx.svg_tree(markup, Some((w, h))) {
                    canvas.push_transform(Transform::from_translate(x, y));
                    crate::svg::draw(canvas, &t, w, h, None);
                    canvas.pop();
                }
            }
            Content::Canvas { chart, data_url } => {
                canvas.push_transform(Transform::from_translate(x, y));
                if let Some(drawing) = chart.as_ref().and_then(|c| c.drawing.as_ref()) {
                    crate::chart::replay(self.ctx, canvas, drawing, w, h);
                } else if let Some(chart) = chart {
                    let cfg = crate::chart::ChartConfig::from_snapshot(chart);
                    crate::chart::paint(self.ctx, canvas, &cfg, w, h);
                } else if let Some(url) = data_url
                    && let Some(asset) = self.ctx.asset(url)
                {
                    self.draw_asset(canvas, &asset, w, h, None);
                }
                canvas.pop();
            }
            Content::Embed { .. } => {}
        }
        canvas.pop();
    }

    // ---------------------------------------------------------------- text

    fn text(&mut self, canvas: &mut dyn Canvas, n: &Node, t: &TextNode, fill: Option<&Paint>) {
        if t.lines.is_empty() {
            return;
        }
        let family = n.style("font-family").to_owned();
        let size = px(n.style("font-size"));
        if size <= 0.0 {
            return;
        }
        let weight = match n.style("font-weight") {
            "bold" => 700.0,
            "normal" => 400.0,
            w => w.parse().unwrap_or(400.0),
        };
        let ls = match n.style("letter-spacing") {
            "normal" => 0.0,
            v => px(v),
        };
        let style = TextStyle {
            family: &family,
            size,
            weight,
            italic: n.style("font-style") != "normal",
            letter_spacing: ls,
            word_spacing: px(n.style("word-spacing")),
            rtl: n.style("direction") == "rtl",
        };
        let paint = match fill {
            Some(p) => p.clone(),
            None => {
                let c = color(n.style("-webkit-text-fill-color"))
                    .or_else(|| color(n.style("color")))
                    .unwrap_or(Color::BLACK);
                Paint::Solid(c)
            }
        };
        let ws = n.style("white-space").to_owned();
        let transform = n.style("text-transform").to_owned();
        let justify = n.style("text-align") == "justify";
        let shadows = css::shadows(n.style("text-shadow"));
        let decoration = n.style("text-decoration-line").to_owned();
        let deco_color = color(n.style("text-decoration-color"));
        let inv = node_transform(n).invert().unwrap_or_default();
        let has_matrix = n.matrix.is_some();
        for line in &t.lines {
            let collapsed = collapse_white_space(&line.text, &ws, false);
            let text = transform_text(&collapsed, &transform);
            let preserve = matches!(ws.as_str(), "pre" | "pre-wrap" | "break-spaces");
            let (core, lead, trail) = if preserve {
                (text.clone(), false, false)
            } else {
                (
                    text.trim_matches(' ').to_owned(),
                    text.starts_with(' '),
                    text.ends_with(' ') && text.trim() != "",
                )
            };
            if core.trim().is_empty() {
                continue;
            }
            let mut shaped = self.ctx.shape(&core, &style);
            let rect = &line.rect;
            // The fragment's untransformed size: line rects are slide-space bounding boxes.
            let (rect_w, rect_h) = match n.matrix {
                Some(m) => local_size(m, f(rect.w), f(rect.h)),
                None => (f(rect.w), f(rect.h)),
            };
            let sp = if lead || trail {
                self.ctx.shape(" ", &style).advance + ls
            } else {
                0.0
            };
            // Which collapsible spaces Chromium counted in the fragment's width.
            let mut best = (f32::MAX, 0.0f32, 0.0f32);
            for l in [false, true] {
                for tr in [false, true] {
                    if (l && !lead) || (tr && !trail) {
                        continue;
                    }
                    let wdt = shaped.advance + if l { sp } else { 0.0 } + if tr { sp } else { 0.0 };
                    let err = (wdt - rect_w).abs();
                    if err < best.0 {
                        best = (err, if l { sp } else { 0.0 }, wdt);
                    }
                }
            }
            let (_, lead_off, width) = best;
            if justify && !style.rtl && rect_w - width > 0.5 {
                justify_line(&mut shaped, &core, rect_w - width);
            }
            let (asc, desc) = (shaped.ascent, shaped.descent);
            let h = rect_h;
            let (ar, dr) = (asc.round(), desc.round());
            let top_to_baseline = if (h - (ar + dr)).abs() < 1.0 {
                ar
            } else {
                (h - (asc + desc)) / 2.0 + asc
            };
            let (ox, oy) = if has_matrix {
                let (cx, cy) = rect.center();
                let mut p = tiny_skia::Point::from_xy(f(cx), f(cy));
                inv.map_point(&mut p);
                let x0 = p.x - rect_w / 2.0;
                let x = if style.rtl {
                    x0 + rect_w - shaped.advance - (width - shaped.advance - lead_off)
                } else {
                    x0 + lead_off
                };
                (x, p.y - h / 2.0 + top_to_baseline)
            } else {
                let x0 = f(rect.x - n.rect.x);
                let x = if style.rtl {
                    x0 + f(rect.w) - shaped.advance - (width - shaped.advance - lead_off)
                } else {
                    x0 + lead_off
                };
                (x, f(rect.y - n.rect.y) + top_to_baseline)
            };
            for s in shadows.iter().rev() {
                let c = color_of(s.color);
                let sigma = f(s.blur) / 2.0;
                let (sx, sy) = (ox + f(s.x), oy + f(s.y));
                if sigma <= 0.0 {
                    canvas.push_transform(Transform::from_translate(sx, sy));
                    for r in &shaped.runs {
                        canvas.draw_glyphs(r, &Paint::Solid(c));
                    }
                    canvas.pop();
                } else if let Some(b) = Rect::from_xywh(sx, sy - asc, shaped.advance, asc + desc) {
                    let runs = shaped.runs.clone();
                    draw_blurred(canvas, b, sigma, None, &mut |cv| {
                        cv.push_transform(Transform::from_translate(sx, sy));
                        for r in &runs {
                            cv.draw_glyphs(r, &Paint::Solid(c));
                        }
                        cv.pop();
                    });
                }
            }
            canvas.push_transform(Transform::from_translate(ox, oy));
            let p = shift_paint(&paint, -ox, -oy);
            for r in &shaped.runs {
                canvas.draw_glyphs(r, &p);
            }
            if decoration != "none" {
                let dc = deco_color.map_or_else(|| p.clone(), Paint::Solid);
                let thick = shaped.underline_size.max(1.0);
                let mut lines = Vec::new();
                if decoration.contains("underline") {
                    lines.push(-shaped.underline_offset.min(-thick / 2.0).max(-size));
                }
                if decoration.contains("line-through") {
                    lines.push(-shaped.strikethrough_offset.abs().max(size * 0.25));
                }
                if decoration.contains("overline") {
                    lines.push(-asc);
                }
                for y in lines {
                    if let Some(r) = rect_path(0.0, y - thick / 2.0, shaped.advance, thick) {
                        canvas.fill_path(&r, &dc, FillRule::Winding);
                    }
                }
            }
            canvas.pop();
        }
    }
}

fn justify_line(shaped: &mut ShapedLine, text: &str, extra: f32) {
    let spaces: Vec<usize> = text
        .char_indices()
        .filter(|(_, c)| *c == ' ')
        .map(|(i, _)| i)
        .collect();
    if spaces.is_empty() {
        return;
    }
    let per = extra / spaces.len() as f32;
    for run in &mut shaped.runs {
        for g in &mut run.glyphs {
            let k = spaces.iter().filter(|&&s| s < g.text.start).count();
            g.x += per * k as f32;
        }
    }
    shaped.advance += extra;
}

fn color_of(c: css::Rgba) -> Color {
    let b = |x: f64| x.round().clamp(0.0, 255.0) as u8;
    Color {
        r: b(c.r),
        g: b(c.g),
        b: b(c.b),
        a: f(c.a.clamp(0.0, 1.0)),
    }
}

fn grow_radii(r: &Radii, by: f32) -> Radii {
    r.map(|c| {
        if c[0] > 0.0 || c[1] > 0.0 {
            [(c[0] + by).max(0.0), (c[1] + by).max(0.0)]
        } else {
            c
        }
    })
}

fn shift_paint(p: &Paint, dx: f32, dy: f32) -> Paint {
    let shift = |t: &Transform| Transform::from_translate(dx, dy).pre_concat(*t);
    match p {
        Paint::Solid(_) => p.clone(),
        Paint::Linear {
            x1,
            y1,
            x2,
            y2,
            stops,
            spread,
            transform,
        } => Paint::Linear {
            x1: *x1,
            y1: *y1,
            x2: *x2,
            y2: *y2,
            stops: stops.clone(),
            spread: *spread,
            transform: shift(transform),
        },
        Paint::Radial {
            fx,
            fy,
            cx,
            cy,
            r,
            stops,
            spread,
            transform,
        } => Paint::Radial {
            fx: *fx,
            fy: *fy,
            cx: *cx,
            cy: *cy,
            r: *r,
            stops: stops.clone(),
            spread: *spread,
            transform: shift(transform),
        },
    }
}

/// Draw `draw`'s output blurred with a Gaussian of `sigma` (local units), as an image over
/// `bounds` (grown by 3σ). `knockout` (local) is cleared from the result (outer box shadows
/// are not painted under their box).
pub(crate) fn draw_blurred(
    canvas: &mut dyn Canvas,
    bounds: Rect,
    sigma: f32,
    knockout: Option<&Path>,
    draw: &mut dyn FnMut(&mut dyn Canvas),
) {
    let pad = (sigma * 3.0).ceil() + 1.0;
    let (bx, by, bw, bh) = (
        bounds.x() - pad,
        bounds.y() - pad,
        bounds.width() + 2.0 * pad,
        bounds.height() + 2.0 * pad,
    );
    let mut res = canvas.resolution().clamp(0.25, 4.0);
    let max_px = 4_000_000.0;
    if bw * bh * res * res > max_px {
        res = (max_px / (bw * bh)).sqrt();
    }
    let (pw, ph) = ((bw * res).ceil() as u32, (bh * res).ceil() as u32);
    if pw == 0 || ph == 0 {
        return;
    }
    let base = Transform::from_scale(res, res).pre_translate(-bx, -by);
    let mut gc = GlyphCache::default();
    let Some(mut rc) = RasterCanvas::new(pw, ph, base, &mut gc) else {
        return;
    };
    draw(&mut rc);
    let mut pm = rc.finish();
    blur(&mut pm, sigma * res);
    if let Some(k) = knockout {
        let paint = tiny_skia::Paint {
            blend_mode: tiny_skia::BlendMode::Clear,
            anti_alias: true,
            ..tiny_skia::Paint::default()
        };
        pm.fill_path(k, &paint, FillRule::Winding, base, None);
    }
    let (w, h) = (pm.width(), pm.height());
    let img = Image::from_premultiplied(w, h, pm.take());
    canvas.push_transform(Transform::from_translate(bx, by));
    canvas.draw_image(&img, w as f32 / res, h as f32 / res);
    canvas.pop();
}

fn borders(canvas: &mut dyn Canvas, n: &Node, g: &Geom) {
    let [t, r, b, l] = g.border;
    if t + r + b + l <= 0.0 {
        return;
    }
    let sides = ["top", "right", "bottom", "left"];
    let colors: Vec<Option<Color>> = sides
        .iter()
        .map(|s| color(n.style(&format!("border-{s}-color"))))
        .collect();
    let styles: Vec<&str> = sides
        .iter()
        .map(|s| n.style(&format!("border-{s}-style")))
        .collect();
    let Some(outer) = g.border_path() else { return };
    let (ix, iy, iw, ih) = g.inset_rect(g.border);
    let inner = rrect_path(ix, iy, iw, ih, &g.inner_radii(g.border));
    let ring = match &inner {
        Some(i) => concat_paths(&outer, i),
        None => Some(outer.clone()),
    };
    let Some(ring) = ring else { return };
    let visible: Vec<usize> = (0..4)
        .filter(|&k| g.border[k] > 0.0 && colors[k].is_some_and(|c| !c.is_transparent()))
        .collect();
    if visible.is_empty() {
        return;
    }
    let same_color = visible.iter().all(|&k| colors[k] == colors[visible[0]]);
    let all_sides = visible.len() == 4;
    let dash_style = styles[visible[0]];
    let uniform_width = visible
        .iter()
        .all(|&k| (g.border[k] - g.border[visible[0]]).abs() < 0.01);
    if same_color && all_sides && uniform_width && matches!(dash_style, "dashed" | "dotted") {
        let wdt = g.border[0];
        let c = colors[visible[0]].unwrap_or(Color::BLACK);
        if let Some(p) = rrect_path(
            wdt / 2.0,
            wdt / 2.0,
            g.w - wdt,
            g.h - wdt,
            &grow_radii(&g.radii, -wdt / 2.0),
        ) {
            let mut s = StrokeStyle::new(wdt);
            if dash_style == "dotted" {
                s.cap = LineCap::Round;
                s.dash = Some((vec![0.0, 2.0 * wdt], 0.0));
            } else {
                s.dash = Some((vec![3.0 * wdt, 3.0 * wdt], 0.0));
            }
            canvas.stroke_path(&p, &Paint::Solid(c), &s);
        }
        return;
    }
    if same_color {
        canvas.fill_path(
            &ring,
            &Paint::Solid(colors[visible[0]].unwrap_or(Color::BLACK)),
            FillRule::EvenOdd,
        );
        return;
    }
    // Per-side colours: clip the ring to each side's trapezoid.
    let (w, h) = (g.w, g.h);
    let quads = [
        [(0.0, 0.0), (w, 0.0), (w - r, t), (l, t)],
        [(w, 0.0), (w, h), (w - r, h - b), (w - r, t)],
        [(w, h), (0.0, h), (l, h - b), (w - r, h - b)],
        [(0.0, h), (0.0, 0.0), (l, t), (l, h - b)],
    ];
    for &k in &visible {
        let q = quads[k];
        let mut pb = PathBuilder::new();
        // Extend the trapezoid outwards so anti-aliased edges are covered.
        let (mx, my) = (w / 2.0, h / 2.0);
        let ext = |(x, y): (f32, f32)| {
            let (dx, dy) = (x - mx, y - my);
            let len = (dx * dx + dy * dy).sqrt().max(1e-3);
            (x + dx / len * 2.0, y + dy / len * 2.0)
        };
        let (a, b2) = (ext(q[0]), ext(q[1]));
        pb.move_to(a.0, a.1);
        pb.line_to(b2.0, b2.1);
        pb.line_to(q[2].0, q[2].1);
        pb.line_to(q[3].0, q[3].1);
        pb.close();
        let Some(clip) = pb.finish() else { continue };
        canvas.push_clip(&clip, FillRule::Winding);
        canvas.fill_path(
            &ring,
            &Paint::Solid(colors[k].unwrap_or(Color::BLACK)),
            FillRule::EvenOdd,
        );
        canvas.pop();
    }
}

fn outline(canvas: &mut dyn Canvas, n: &Node, g: &Geom) {
    if matches!(n.style("outline-style"), "none" | "hidden") {
        return;
    }
    let w = px(n.style("outline-width"));
    let Some(c) = color(n.style("outline-color")) else {
        return;
    };
    if w <= 0.0 || c.is_transparent() {
        return;
    }
    let outer = rrect_path(
        -w,
        -w,
        g.w + 2.0 * w,
        g.h + 2.0 * w,
        &grow_radii(&g.radii, w),
    );
    if let (Some(o), Some(i)) = (outer, g.border_path())
        && let Some(ring) = concat_paths(&o, &i)
    {
        canvas.fill_path(&ring, &Paint::Solid(c), FillRule::EvenOdd);
    }
}

/// `object-fit` / `object-position`: the image rect inside a `(w, h)` content box.
fn object_fit(fit: &str, pos: &str, w: f32, h: f32, nw: f32, nh: f32) -> (f32, f32, f32, f32) {
    let (dw, dh) = match fit {
        "contain" | "cover" | "scale-down" => {
            let s = if fit == "cover" {
                (w / nw).max(h / nh)
            } else {
                (w / nw).min(h / nh)
            };
            let s = if fit == "scale-down" { s.min(1.0) } else { s };
            (nw * s, nh * s)
        }
        "none" => (nw, nh),
        _ => (w, h),
    };
    let (dx, dy) = bg_position(pos, w, h, dw, dh);
    (dx, dy, dw, dh)
}

/// `background-size` (one layer) → tile size.
fn bg_size(v: &str, aw: f32, ah: f32, natural: Option<(f32, f32)>) -> (f32, f32) {
    let (nw, nh) = natural.unwrap_or((aw, ah));
    let ratio = if nh > 0.0 { nw / nh } else { 1.0 };
    match v.trim() {
        "cover" | "contain" => {
            if natural.is_none() {
                return (aw, ah);
            }
            let s = if v.trim() == "cover" {
                (aw / nw).max(ah / nh)
            } else {
                (aw / nw).min(ah / nh)
            };
            (nw * s, nh * s)
        }
        "" | "auto" | "auto auto" => (nw, nh),
        other => {
            let parts: Vec<&str> = other.split_whitespace().collect();
            let len = |p: &str, basis: f32| -> Option<f32> {
                (p != "auto").then(|| f(css::length(p, f64::from(basis))))
            };
            let w = parts.first().and_then(|p| len(p, aw));
            let h = parts.get(1).and_then(|p| len(p, ah));
            match (w, h) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, if natural.is_some() { w / ratio } else { ah }),
                (None, Some(h)) => (if natural.is_some() { h * ratio } else { aw }, h),
                (None, None) => (nw, nh),
            }
        }
    }
}

/// `background-position` / `object-position` → offset of a `(tw, th)` tile in `(aw, ah)`.
fn bg_position(v: &str, aw: f32, ah: f32, tw: f32, th: f32) -> (f32, f32) {
    let parts: Vec<&str> = v.split_whitespace().collect();
    let comp = |p: Option<&&str>, free: f32| -> f32 {
        match p.copied() {
            None | Some("center") => free / 2.0,
            Some("left" | "top") => 0.0,
            Some("right" | "bottom") => free,
            Some(p) if p.ends_with('%') => p
                .trim_end_matches('%')
                .parse::<f32>()
                .map_or(free / 2.0, |pc| free * pc / 100.0),
            Some(p) if p.starts_with("calc(") => free / 2.0,
            Some(p) => px(p),
        }
    };
    (
        comp(parts.first(), aw - tw),
        comp(
            parts
                .get(1)
                .or(parts.first().filter(|_| parts.len() == 1).and(None)),
            ah - th,
        ),
    )
}

/// A CSS gradient as a paint over the box `(x, y, w, h)`.
fn gradient_paint(g: &css::Gradient, x: f32, y: f32, w: f32, h: f32) -> Option<Paint> {
    let raw = g.stops();
    if raw.is_empty() {
        return None;
    }
    let pos = css::resolved_positions(raw);
    let stops: Vec<Stop> = raw
        .iter()
        .zip(pos)
        .map(|(s, p)| Stop {
            offset: f(p / 100.0),
            color: color_of(s.color),
        })
        .collect();
    match g {
        css::Gradient::Linear { angle, .. } => {
            let a = f(*angle).to_radians();
            let (dx, dy) = (a.sin(), -a.cos());
            let len = (w * a.sin()).abs() + (h * a.cos()).abs();
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            Some(Paint::Linear {
                x1: cx - dx * len / 2.0,
                y1: cy - dy * len / 2.0,
                x2: cx + dx * len / 2.0,
                y2: cy + dy * len / 2.0,
                stops,
                spread: Spread::Pad,
                transform: Transform::identity(),
            })
        }
        css::Gradient::Radial { prelude, .. } => {
            let toks: Vec<&str> = prelude.split_whitespace().collect();
            let at = toks.iter().position(|t| *t == "at");
            let (shape_toks, pos_toks) = match at {
                Some(i) => (&toks[..i], &toks[i + 1..]),
                None => (&toks[..], &[][..]),
            };
            let circle = shape_toks.contains(&"circle")
                || (shape_toks.iter().filter(|t| t.ends_with("px")).count() == 1
                    && !shape_toks.contains(&"ellipse"));
            let comp = |p: Option<&&str>, len: f32| -> f32 {
                match p.copied() {
                    None | Some("center") => len / 2.0,
                    Some("left" | "top") => 0.0,
                    Some("right" | "bottom") => len,
                    Some(p) => f(css::length(p, f64::from(len))),
                }
            };
            let (pcx, pcy) = (comp(pos_toks.first(), w), comp(pos_toks.get(1), h));
            let (dxn, dxf) = (pcx.min(w - pcx).abs(), pcx.max(w - pcx).abs());
            let (dyn_, dyf) = (pcy.min(h - pcy).abs(), pcy.max(h - pcy).abs());
            let lens: Vec<f32> = shape_toks
                .iter()
                .filter(|t| t.ends_with("px") || t.ends_with('%'))
                .map(|t| f(css::length(t, f64::from(w))))
                .collect();
            let kw = shape_toks
                .iter()
                .find(|t| t.contains("side") || t.contains("corner"))
                .copied()
                .unwrap_or("farthest-corner");
            let (rx, ry) = if let [r] = lens.as_slice() {
                (*r, *r)
            } else if let [rx, ry] = lens.as_slice() {
                (*rx, *ry)
            } else if circle {
                let r = match kw {
                    "closest-side" => dxn.min(dyn_),
                    "farthest-side" => dxf.max(dyf),
                    "closest-corner" => dxn.hypot(dyn_),
                    _ => dxf.hypot(dyf),
                };
                (r, r)
            } else {
                match kw {
                    "closest-side" => (dxn, dyn_),
                    "farthest-side" => (dxf, dyf),
                    "closest-corner" => (
                        dxn * std::f32::consts::SQRT_2,
                        dyn_ * std::f32::consts::SQRT_2,
                    ),
                    _ => (
                        dxf * std::f32::consts::SQRT_2,
                        dyf * std::f32::consts::SQRT_2,
                    ),
                }
            };
            if rx <= 0.0 || ry <= 0.0 {
                return stops.last().map(|s| Paint::Solid(s.color));
            }
            let (cx, cy) = (x + pcx, y + pcy);
            Some(Paint::Radial {
                fx: 0.0,
                fy: 0.0,
                cx: 0.0,
                cy: 0.0,
                r: rx,
                stops,
                spread: Spread::Pad,
                transform: Transform::from_row(1.0, 0.0, 0.0, ry / rx, cx, cy),
            })
        }
    }
}

/// `clip-path` of a node in its local coordinates (reference box: border box).
fn clip_path(n: &Node) -> Option<Path> {
    let v = n.style("clip-path").trim();
    if v == "none" {
        return None;
    }
    let (w, h) = (f(n.size.w), f(n.size.h));
    let inner = |name: &str| {
        v.strip_prefix(name)
            .and_then(|r| r.strip_prefix('('))
            .and_then(|r| r.rsplit_once(')'))
            .map(|(a, _)| a.trim())
    };
    if let Some(d) = inner("path") {
        let d = d
            .trim_start_matches("nonzero,")
            .trim_start_matches("evenodd,")
            .trim();
        let d = d.trim_matches(|c| c == '"' || c == '\'');
        return svg_path(d);
    }
    if let Some(args) = inner("inset") {
        let (box_part, round) = args
            .split_once("round")
            .map_or((args, None), |(a, b)| (a, Some(b)));
        let vals: Vec<f32> = box_part
            .split_whitespace()
            .map(|p| f(css::length(p, f64::from(w))))
            .collect();
        let [t, r, b, l] = match vals.as_slice() {
            [a] => [*a; 4],
            [a, b] => [*a, *b, *a, *b],
            [a, b, c] => [*a, *b, *c, *b],
            [a, b, c, d, ..] => [*a, *b, *c, *d],
            [] => [0.0; 4],
        };
        let rad = round
            .and_then(|r| r.split_whitespace().next())
            .map_or(0.0, |r| f(css::length(r, f64::from(w))));
        return rrect_path(l, t, w - l - r, h - t - b, &[[rad, rad]; 4]);
    }
    if let Some(args) = inner("circle") {
        let (r, at) = args
            .split_once("at")
            .map_or((args, None), |(a, b)| (a, Some(b)));
        let rad = match r.trim() {
            "" | "closest-side" => w.min(h) / 2.0,
            "farthest-side" => w.max(h) / 2.0,
            rv => f(css::length(
                rv,
                f64::from((w * w + h * h).sqrt() / std::f32::consts::SQRT_2),
            )),
        };
        let (cx, cy) = center_at(at, w, h);
        return ellipse_path(cx, cy, rad, rad);
    }
    if let Some(args) = inner("ellipse") {
        let (r, at) = args
            .split_once("at")
            .map_or((args, None), |(a, b)| (a, Some(b)));
        let rs: Vec<f32> = r
            .split_whitespace()
            .enumerate()
            .map(|(i, p)| f(css::length(p, f64::from(if i == 0 { w } else { h }))))
            .collect();
        let (rx, ry) = match rs.as_slice() {
            [a, b] => (*a, *b),
            _ => (w / 2.0, h / 2.0),
        };
        let (cx, cy) = center_at(at, w, h);
        return ellipse_path(cx, cy, rx, ry);
    }
    if let Some(args) = inner("polygon") {
        let mut pb = PathBuilder::new();
        for (i, pt) in css::split_top(args, ',').iter().enumerate() {
            let c: Vec<&str> = pt.split_whitespace().collect();
            if c.len() < 2 {
                continue;
            }
            let (x, y) = (
                f(css::length(c[0], f64::from(w))),
                f(css::length(c[1], f64::from(h))),
            );
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        pb.close();
        return pb.finish();
    }
    None
}

fn center_at(at: Option<&str>, w: f32, h: f32) -> (f32, f32) {
    let Some(at) = at else {
        return (w / 2.0, h / 2.0);
    };
    let p: Vec<&str> = at.split_whitespace().collect();
    let comp = |v: Option<&&str>, len: f32| match v.copied() {
        None | Some("center") => len / 2.0,
        Some("left" | "top") => 0.0,
        Some("right" | "bottom") => len,
        Some(v) => f(css::length(v, f64::from(len))),
    };
    (comp(p.first(), w), comp(p.get(1), h))
}

/// Parse SVG path data.
fn svg_path(d: &str) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let (mut cx, mut cy, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut last_ctrl: Option<(f32, f32)> = None;
    for seg in svgtypes::SimplifyingPathParser::from(d) {
        let Ok(seg) = seg else { break };
        match seg {
            svgtypes::SimplePathSegment::MoveTo { x, y } => {
                pb.move_to(x as f32, y as f32);
                (cx, cy, sx, sy) = (x as f32, y as f32, x as f32, y as f32);
            }
            svgtypes::SimplePathSegment::LineTo { x, y } => {
                pb.line_to(x as f32, y as f32);
                (cx, cy) = (x as f32, y as f32);
            }
            svgtypes::SimplePathSegment::Quadratic { x1, y1, x, y } => {
                pb.quad_to(x1 as f32, y1 as f32, x as f32, y as f32);
                (cx, cy) = (x as f32, y as f32);
            }
            svgtypes::SimplePathSegment::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                pb.cubic_to(
                    x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32,
                );
                last_ctrl = Some((x2 as f32, y2 as f32));
                (cx, cy) = (x as f32, y as f32);
            }
            svgtypes::SimplePathSegment::ClosePath => {
                pb.close();
                (cx, cy) = (sx, sy);
            }
        }
    }
    let _ = (cx, cy, last_ctrl);
    pb.finish()
}

/// The untransformed size of a box whose transformed bounding box is `w`×`h` under the
/// linear map `m` = [a, b, c, d]: solves `w = |a|·x + |c|·y`, `h = |b|·x + |d|·y`.
fn local_size(m: [f64; 4], w: f32, h: f32) -> (f32, f32) {
    let [a, b, c, d] = m.map(|v| v.abs() as f32);
    let det = a * d - c * b;
    if det.abs() < 1e-4 {
        let s = (a * a + b * b).sqrt().max(1e-4);
        return (w / s, h / s);
    }
    (
        ((d * w - c * h) / det).max(0.0),
        ((a * h - b * w) / det).max(0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_cover_and_contain() {
        assert_eq!(
            object_fit("cover", "50% 50%", 100.0, 50.0, 200.0, 200.0),
            (0.0, -25.0, 100.0, 100.0)
        );
        assert_eq!(
            object_fit("contain", "50% 50%", 100.0, 50.0, 200.0, 200.0),
            (25.0, 0.0, 50.0, 50.0)
        );
        assert_eq!(
            object_fit("fill", "50% 50%", 100.0, 50.0, 200.0, 200.0),
            (0.0, 0.0, 100.0, 50.0)
        );
    }

    #[test]
    fn clip_path_svg() {
        let n = Node {
            size: presenton_export::snapshot::Size { w: 100.0, h: 100.0 },
            style: [(
                "clip-path".to_owned(),
                "path(\"M 0 0 L 10 0 C 10 5 5 10 0 10 Z\")".to_owned(),
            )]
            .into(),
            ..Node::default()
        };
        let p = clip_path(&n).expect("path");
        assert!((p.bounds().width() - 10.0).abs() < 1e-3);
    }
}
