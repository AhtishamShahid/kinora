//! Painting a [`SlideSnapshot`] onto a [`Canvas`]: CSS paint order (stacking contexts),
//! box decorations (shadows, backgrounds, borders, radii, outlines), replaced content
//! (images with `object-fit`, inline SVG, Chart.js canvases), `mask-image` icons,
//! `clip-path`, `overflow` clipping, opacity and text fragments.

use std::collections::HashMap;
use std::sync::Arc;

use presenton_export::mapper::css;
use presenton_export::vertical::{Stance, stance};
use crate::vertical::Piece;
use presenton_export::snapshot::{
    Child, Content, MathMarks, Node, Pseudo, Size, SlideSnapshot, TextLine, TextNode,
};

use crate::budget::{self, Budget, cost};
use crate::effects::{self, Op};
use crate::fonts::FontLibrary;
use crate::gradient::{Fill, Gradient};
use crate::image::{Decoded, decode};
use crate::paint::{
    Canvas, Color, FillRule, Image, LineCap, Paint, Path, PathBuilder, PositionedGlyph, Radii, Rect, StrokeStyle,
    Transform, concat_paths, ellipse_path, rect_path, rrect_path,
};
use crate::raster::{GlyphCache, MAX_SIDE, RasterCanvas, blur};
use crate::resources::{Resources, decode_data_url};
use crate::strokes::Decoration;
use crate::text::{LineClamp, ShapedLine, TextStyle, collapse_white_space, shape_line, transform_text};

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
    /// The work left for the current picture.
    pub budget: Budget,
}

impl<'r> Ctx<'r> {
    pub fn new(fonts: FontLibrary, res: &'r dyn Resources) -> Self {
        Self {
            fonts,
            res,
            chart_web_fonts: false,
            assets: HashMap::new(),
            svgs: HashMap::new(),
            budget: Budget::new(budget::PICTURE),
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
        if let Some(tree) = self.svgs.get(&key) {
            return tree.clone();
        }
        let markup = crate::svgtext::well_formed(markup);
        let mut images = self.linked_images(&markup);
        let shape = &mut |text: &str, style: &TextStyle<'_>| self.shape(text, style);
        let shapes = crate::svgtext::outlined(&markup, size, &mut images, shape);
        let tree = crate::svg::parse(shapes.as_ref().unwrap_or(&markup), size, &images).map(Arc::new);
        self.svgs.insert(key, tree.clone());
        tree
    }

    /// The pictures an SVG drawing links to.
    fn linked_images(&mut self, markup: &str) -> HashMap<String, Vec<u8>> {
        /// Pictures of one drawing.
        const MOST: usize = 64;
        let tags = markup.split("<image").skip(1).filter_map(|t| t.split('>').next());
        let links = tags.filter_map(|tag| {
            let v = tag.split_once("href=\"")?.1.split('"').next()?;
            (!v.is_empty() && !v.starts_with("data:")).then(|| v.to_owned())
        });
        let links: Vec<String> = links.take(MOST).collect();
        links
            .into_iter()
            .filter_map(|link| {
                let bytes = self.res.fetch(&link.replace("&amp;", "&"))?;
                Some((link, bytes))
            })
            .collect()
    }

    /// Whether the first font of `style` has the hyphen character.
    fn has_hyphen(&mut self, style: &TextStyle<'_>) -> bool {
        // The fonts behind it are only asked for what it lacks.
        let one = self.fonts.stack(style.family, "", style.weight, style.italic, self.res);
        self.fonts.stack(style.family, "\u{2010}", style.weight, style.italic, self.res) == one
    }

    /// Shape one line of text.
    pub fn shape(&mut self, text: &str, style: &TextStyle<'_>) -> ShapedLine {
        if !self.budget.spend((10 + text.len() as u64) * cost::ITEM) {
            return ShapedLine::default();
        }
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
    let expanded;
    let slide = if slide
        .nodes
        .iter()
        .flat_map(|n| &n.pseudo)
        .any(|p| p.rect.is_some())
    {
        expanded = with_generated(slide);
        &expanded
    } else {
        slide
    };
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

/// The slide with the generated content whose place is known as nodes of its own, after the
/// others so that indices stay valid.
fn with_generated(slide: &SlideSnapshot) -> SlideSnapshot {
    let mut out = slide.clone();
    for i in 0..slide.nodes.len() {
        for p in &slide.nodes[i].pseudo {
            let Some(rect) = p.rect else { continue };
            let text: String = p.lines.iter().map(|l| l.text.as_str()).collect();
            let id = out.nodes.len();
            out.nodes.push(Node {
                tag: format!("::{}", p.which),
                parent: Some(i),
                rect,
                size: p.size.unwrap_or(Size {
                    w: rect.w,
                    h: rect.h,
                }),
                matrix: p.matrix,
                style: p.style.clone(),
                children: (!p.lines.is_empty())
                    .then(|| {
                        Child::Text(TextNode {
                            text,
                            lines: p.lines.clone(),
                        })
                    })
                    .into_iter()
                    .collect(),
                ..Node::default()
            });
            let children = &mut out.nodes[i].children;
            let at = if p.which == "before" {
                0
            } else {
                children.len()
            };
            children.insert(at, Child::Element(id));
        }
    }
    out
}

/// Style of the texts of one element.
#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // independent of each other
struct Look<'a> {
    style: &'a TextStyle<'a>,
    paint: &'a Paint,
    ws: &'a str,
    transform: &'a str,
    justify: bool,
    shadows: &'a [css::ShadowLayer],
    /// `text-decoration` lines of the element and of those around it.
    decoration: &'a [Decoration<'a>],
    inv: Transform,
    /// A background seen through the text, not the text itself.
    clipped: bool,
    /// The fragment is the first thing on its line, so that a space in front takes no room.
    starts_line: bool,
    /// Ideographs stand upright in it.
    mixed: bool,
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

pub(crate) fn px(v: &str) -> f32 {
    f(css::px(v))
}

pub(crate) fn color(v: &str) -> Option<Color> {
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
pub(crate) struct Geom {
    pub w: f32,
    pub h: f32,
    /// top, right, bottom, left
    pub border: [f32; 4],
    pub padding: [f32; 4],
    pub radii: Radii,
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

    /// The radii after neighbours that overlap have shrunk (css-backgrounds-3 §5.5).
    pub fn constrained_radii(&self) -> Radii {
        let r = &self.radii;
        let least = [
            (r[0][0] + r[1][0], self.w),
            (r[3][0] + r[2][0], self.w),
            (r[0][1] + r[3][1], self.h),
            (r[1][1] + r[2][1], self.h),
        ]
        .iter()
        .filter(|(sum, len)| sum > len)
        .fold(1.0f32, |f, (sum, len)| f.min(len / sum));
        r.map(|c| c.map(|v| v * least))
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

fn font_weight(n: &Node) -> f32 {
    match n.style("font-weight") {
        "bold" => 700.0,
        "normal" => 400.0,
        w => w.parse().unwrap_or(400.0),
    }
}

fn positioned(n: &Node) -> bool {
    n.style("position") != "static"
}

fn z_index(n: &Node) -> Option<i64> {
    n.style("z-index").parse().ok()
}

/// Stacking level when the element starts a stacking context.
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
    let other = matches!(n.style("position"), "fixed" | "sticky")
        || n.style("isolation") == "isolate"
        || ["layout", "paint", "strict", "content"].iter().any(|c| n.style("contain").contains(c))
        || ["transform", "opacity", "filter", "clip-path", "mask", "perspective"]
            .iter()
            .any(|p| n.style("will-change").contains(p))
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

/// Whether `position: fixed` boxes inside are placed in this one.
fn holds_fixed(n: &Node) -> bool {
    n.matrix.is_some() || ["transform", "filter"].iter().any(|p| !matches!(n.style(p), "" | "none"))
}

fn clips_overflow(n: &Node) -> bool {
    let c = |v: &str| matches!(v, "hidden" | "clip" | "auto" | "scroll");
    c(n.style("overflow-x")) || c(n.style("overflow-y"))
}

/// How a box takes part in the painting order of a stacking context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Context,
    /// Painted in one go, except for the layers inside.
    Positioned,
    Box,
}

/// Painting phase, `z-index`, node and kind.
type Item = (u8, i64, usize, Kind);

impl<'a> Painter<'a, '_> {
    fn node(&self, i: usize) -> &'a Node {
        &self.slide.nodes[i]
    }

    /// What is painted in the stacking context of `n`, in document order. In a positioned box
    /// that is none (`flat`), only what it does not leave to the context around it.
    fn collect(&self, n: usize, flat: bool, items: &mut Vec<Item>) {
        for c in self.node(n).element_children() {
            let context = context_z(self.slide, c);
            let positioned = positioned(self.node(c));
            if context.is_none() && !positioned {
                items.push((1, 0, c, Kind::Box));
                self.collect(c, flat, items);
            } else if !flat {
                self.collect_layers(c, items);
            }
        }
    }

    /// The stacking contexts and positioned boxes from `n` on, itself included.
    fn collect_layers(&self, n: usize, items: &mut Vec<Item>) {
        if let Some(z) = context_z(self.slide, n) {
            let bucket = match z.cmp(&0) {
                std::cmp::Ordering::Less => 0,
                std::cmp::Ordering::Equal => 2,
                std::cmp::Ordering::Greater => 3,
            };
            items.push((bucket, z, n, Kind::Context));
            return;
        }
        if positioned(self.node(n)) {
            items.push((2, 0, n, Kind::Positioned));
        }
        for c in self.node(n).element_children() {
            self.collect_layers(c, items);
        }
    }

    /// Push the overflow clips of the ancestors of `item` below `root`; returns the count.
    fn push_ancestor_clips(&self, canvas: &mut dyn Canvas, root: usize, item: usize) -> usize {
        let mut chain = Vec::new();
        let mut inner = self.node(item);
        let mut cur = inner.parent;
        while let Some(p) = cur.filter(|p| *p != root) {
            let n = self.node(p);
            cur = n.parent;
            // What is positioned leaves the boxes that do not position it.
            let holds = match inner.style("position") {
                "absolute" => positioned(n) || holds_fixed(n),
                "fixed" => holds_fixed(n),
                _ => true,
            };
            if holds {
                if clips_overflow(n) {
                    chain.push(p);
                }
                inner = n;
            }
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
        if self.ctx.budget.enter() {
            self.paint_open_context(canvas, i, n);
        }
        self.ctx.budget.leave();
    }

    fn paint_open_context(&mut self, canvas: &mut dyn Canvas, i: usize, n: &Node) {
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
        match crate::shapes::clip_path(n.style("clip-path"), f(n.size.w), f(n.size.h)) {
            Some(crate::shapes::Clip::Path(p, rule)) => {
                if let Some(p) = p.transform(node_transform(n)) {
                    canvas.push_clip(&p, rule);
                    pushes += 1;
                }
            }
            Some(crate::shapes::Clip::Nothing) => {
                for _ in 0..pushes {
                    canvas.pop();
                }
                return;
            }
            None => {}
        }
        let blend = n.style("mix-blend-mode");
        if !matches!(blend, "" | "normal") {
            canvas.push_blend(blend);
            pushes += 1;
        }
        let ops = effects::parse(n.style("filter"));
        let mask = Gradient::parse(n.style("mask-image"));
        if ops.is_empty() && mask.is_none() {
            self.paint_contents(canvas, i, false);
        } else {
            self.paint_filtered(canvas, i, &ops, mask.as_ref());
        }
        for _ in 0..pushes {
            canvas.pop();
        }
    }

    /// Paint box `i` and its contents through `filter` functions and a gradient `mask-image`.
    fn paint_filtered(
        &mut self,
        canvas: &mut dyn Canvas,
        i: usize,
        ops: &[Op],
        mask: Option<&Gradient>,
    ) {
        /// Pixels one standard deviation of a blur needs at most.
        const SMOOTH: f32 = 8.0;
        let Some((x, y, w, h)) = self.painted_area(i, effects::reach(ops)) else {
            return;
        };
        let mut res = canvas.resolution().clamp(0.25, 4.0);
        let soft = effects::softness(ops);
        if soft * res > SMOOTH {
            res = SMOOTH / soft;
        }
        let (pw, ph) = ((w * res).ceil() as u32, (h * res).ceil() as u32);
        let base = Transform::from_scale(res, res).pre_translate(-x, -y);
        let mut glyphs = GlyphCache::default();
        let Some(mut rc) = RasterCanvas::new(pw, ph, base, &mut glyphs, &self.ctx.budget) else {
            return;
        };
        self.paint_contents(&mut rc, i, false);
        let mut pm = rc.finish();
        let blur = if soft > 0.0 { cost::BLUR } else { 0 };
        let work = u64::from(pw) * u64::from(ph) * (cost::FILTER * (1 + ops.len() as u64) + blur);
        if !self.ctx.budget.spend(work) {
            return;
        }
        // One shadow under contents that can stay as they are.
        let shadow = match ops {
            [op] if mask.is_none() => effects::shadow(&pm, op, res),
            _ => None,
        };
        let keep = shadow.is_some();
        if let Some(shadow) = shadow {
            pm = shadow;
        } else {
            effects::apply(&mut pm, ops, res);
        }
        if let Some(mask) = mask {
            let n = self.node(i);
            let g = Geom::of(n);
            let mut glyphs = GlyphCache::default();
            let Some(mut rc) = RasterCanvas::new(pw, ph, base, &mut glyphs, &self.ctx.budget) else {
                return;
            };
            rc.push_transform(node_transform(n));
            if let Some(path) = rect_path(0.0, 0.0, g.w, g.h) {
                fill_gradient(&mut rc, &path, mask, (0.0, 0.0, g.w, g.h));
            }
            let m = rc.finish();
            for (px, m) in pm
                .data_mut()
                .chunks_exact_mut(4)
                .zip(m.data().chunks_exact(4))
            {
                for c in px {
                    *c = (u32::from(*c) * u32::from(m[3]) / 255) as u8;
                }
            }
        }
        let img = Image::from_premultiplied(pm.width(), pm.height(), pm.take());
        canvas.push_transform(Transform::from_translate(x, y));
        canvas.draw_image(&img, pw as f32 / res, ph as f32 / res);
        canvas.pop();
        if keep {
            self.paint_contents(canvas, i, false);
        }
    }

    /// The whole-pixel area box `i` and its descendants paint in, `more` px larger, as far as it
    /// can matter on the slide.
    fn painted_area(&self, i: usize, more: f32) -> Option<(f32, f32, f32, f32)> {
        let mut nodes = vec![i];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        while let Some(k) = nodes.pop() {
            if !self.ctx.budget.spend(cost::ITEM) {
                return None;
            }
            let n = self.node(k);
            nodes.extend(n.element_children());
            let out = css::shadows(n.style("box-shadow"))
                .iter()
                .filter(|s| !s.inset)
                .map(|s| f(s.blur * 1.5 + s.spread + s.x.abs().max(s.y.abs())))
                .fold(0.0, f32::max);
            let texts = n.children.iter().filter_map(|c| {
                if let Child::Text(t) = c {
                    Some(t)
                } else {
                    None
                }
            });
            let rects = texts
                .flat_map(|t| t.lines.iter().map(|l| l.rect))
                .chain([n.rect]);
            for r in rects {
                x0 = x0.min(f(r.x) - out);
                y0 = y0.min(f(r.y) - out);
                x1 = x1.max(f(r.x + r.w) + out);
                y1 = y1.max(f(r.y + r.h) + out);
            }
        }
        let (w, h) = (f(self.slide.width).max(1.0), f(self.slide.height).max(1.0));
        let more = more + 1.0;
        x0 = (x0 - more).max(-more).floor();
        y0 = (y0 - more).max(-more).floor();
        x1 = (x1 + more).min(w + more).ceil();
        y1 = (y1 + more).min(h + more).ceil();
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
    }

    /// Paint box `i` and what is in its stacking context (`flat`: see [`Self::collect`]).
    fn paint_contents(&mut self, canvas: &mut dyn Canvas, i: usize, flat: bool) {
        let n = self.node(i);
        let mut pushes = 0;
        self.paint_box(canvas, i, true);
        if clips_overflow(n) && self.push_overflow_clip(canvas, i) {
            pushes += 1;
        }
        let mut items = Vec::new();
        self.collect(i, flat, &mut items);
        items.sort_by_key(|&(bucket, z, _, _)| (bucket, z));
        // Outlines go over the text and the boxes in flow, under what is positioned.
        let above = items.partition_point(|it| it.0 < 2);
        let outlined: Vec<usize> = std::iter::once(i)
            .chain(items.iter().filter(|it| it.3 == Kind::Box).map(|it| it.2))
            .filter(|&k| self.has_outline(k))
            .collect();
        if !outlined.is_empty() {
            let rest = items.split_off(above);
            self.paint_items(canvas, i, items);
            for _ in 0..std::mem::take(&mut pushes) {
                canvas.pop();
            }
            for k in outlined {
                self.paint_outline(canvas, i, k);
            }
            if clips_overflow(n) && self.push_overflow_clip(canvas, i) {
                pushes += 1;
            }
            items = rest;
        }
        self.paint_items(canvas, i, items);
        for _ in 0..pushes {
            canvas.pop();
        }
    }

    fn has_outline(&self, i: usize) -> bool {
        let n = self.node(i);
        n.fragments.is_empty()
            && n.style("outline-style") != "none"
            && n.style("visibility") == "visible"
            && n.style("display") != "none"
    }

    fn paint_outline(&self, canvas: &mut dyn Canvas, root: usize, i: usize) {
        let n = self.node(i);
        let clips = if i == root {
            0
        } else {
            self.push_ancestor_clips(canvas, root, i) + usize::from(clips_overflow(self.node(root)) && self.push_overflow_clip(canvas, root))
        };
        let (snap, g) = snapped(n, &Geom::of(n));
        canvas.push_transform(node_transform(n).pre_concat(snap));
        crate::strokes::outline(canvas, n, &g);
        canvas.pop();
        for _ in 0..clips {
            canvas.pop();
        }
    }

    fn paint_items(&mut self, canvas: &mut dyn Canvas, i: usize, items: Vec<Item>) {
        for (_, _, c, kind) in items {
            if !self.ctx.budget.spend(cost::ITEM) {
                break;
            }
            let clips = self.push_ancestor_clips(canvas, i, c);
            match kind {
                Kind::Context => self.paint_context(canvas, c),
                Kind::Positioned => self.paint_contents(canvas, c, true),
                Kind::Box => self.paint_box(canvas, c, true),
            }
            for _ in 0..clips {
                canvas.pop();
            }
        }
    }

    /// Paint the element's own box, replaced content and (when `text`) its text.
    fn paint_box(&mut self, canvas: &mut dyn Canvas, i: usize, text: bool) {
        let n = self.node(i);
        if n.style("visibility") != "visible" || n.style("display") == "none" {
            return;
        }
        let g = Geom::of(n);
        self.fragments(canvas, n);
        canvas.push_transform(node_transform(n));
        // Blink paints box decorations into the pixel-snapped border box.
        let (snap_ts, gs) = snapped(n, &g);
        canvas.push_transform(snap_ts);
        if n.fragments.is_empty() && !crate::table::row_background(canvas, self.slide, n) {
            self.decorations(canvas, n, &gs);
        }
        canvas.pop();
        self.content(canvas, n, &g);
        let mut clipped = false;
        if text
            && clips_overflow(n)
            && n.style("display") != "inline"
            && let Some(p) = gs.padding_path().and_then(|p| p.transform(snap_ts))
        {
            canvas.push_clip(&p, FillRule::Winding);
            clipped = true;
        }
        if text && n.matrix.is_none() {
            for m in n.pseudo.iter().filter(|p| p.which == "marker") {
                self.marker(canvas, i, &g, m);
            }
        }
        if text {
            let texts: Vec<&TextNode> = n
                .children
                .iter()
                .filter_map(|c| {
                    if let Child::Text(t) = c {
                        Some(t)
                    } else {
                        None
                    }
                })
                .collect();
            if !texts.is_empty() {
                self.clipped_background(canvas, i, &texts);
            }
            for t in texts.iter().filter(|_| n.math.as_ref().is_none_or(|m| m.glyphs.is_empty())) {
                self.text(canvas, n, t, None);
            }
            if let Some(marks) = &n.math {
                self.math(canvas, n, marks);
            }
        }
        if clipped {
            canvas.pop();
        }
        canvas.pop();
    }

    /// The stretched glyphs, fraction bar or root of an element of a formula.
    fn math(&mut self, canvas: &mut dyn Canvas, n: &Node, marks: &MathMarks) {
        let paint = Paint::Solid(color(n.style("color")).unwrap_or(Color::BLACK));
        if let Some(bar) = &marks.bar {
            let (x, y) = if n.matrix.is_some() { (0.0, 0.0) } else { (n.rect.x, n.rect.y) };
            let snap = |v: f64| (v + 0.5).floor();
            // Nothing thicker than 1/16 px vanishes.
            let size = |at: f64, v: f64| {
                (snap(at + v) - snap(at)).max(if v > 0.0625 { 1.0 } else { 0.0 })
            };
            let (left, top) = (snap(x + bar.x), snap(y + bar.y));
            let (w, h) = (size(x + bar.x, bar.w), size(y + bar.y, bar.h));
            let top = top - (h / 2.0).floor();
            if let Some(path) = rect_path(f(left - x), f(top - y), f(w), f(h)) {
                canvas.fill_path(&path, &paint, FillRule::Winding);
            }
        }
        if marks.symbol.is_empty() {
            return;
        }
        let style = TextStyle {
            family: n.style("font-family"),
            size: px(n.style("font-size")),
            weight: font_weight(n),
            italic: n.style("font-style") != "normal",
            letter_spacing: 0.0,
            word_spacing: 0.0,
            rtl: false,
            tabular: false,
            extra: crate::text::Extra::default(),
        };
        let runs = self.ctx.shape(&marks.symbol, &style).runs;
        if let Some((x, y)) = marks.accent {
            canvas.push_transform(Transform::from_translate(f(x), f(y)));
            for run in &runs {
                canvas.draw_glyphs(run, &paint);
            }
            canvas.pop();
            return;
        }
        let Some(mut run) = runs.into_iter().next() else {
            return;
        };
        // The first glyph stands for the character, the others for nothing.
        let mut text = 0..run.text.len();
        run.glyphs = marks
            .glyphs
            .iter()
            .filter_map(|&(id, x, y)| {
                let (x, y) = (f(x), f(y));
                let text = std::mem::replace(&mut text, 0..0);
                Some(PositionedGlyph { id: u16::try_from(id).ok()?, x, y, advance: 0.0, text })
            })
            .collect();
        canvas.draw_glyphs(&run, &paint);
    }

    // ---------------------------------------------------------------- box decorations

    /// Shadows, backgrounds, borders and outline of a box.
    fn decorations(&mut self, canvas: &mut dyn Canvas, n: &Node, g: &Geom) {
        let clip_text = matches!(n.style("-webkit-background-clip"), "text")
            || n.style("background-clip") == "text";
        self.box_shadows(canvas, n, g, false);
        if css::url(n.style("mask-image")).is_none() {
            if !clip_text {
                self.backgrounds(canvas, n, g);
            }
        } else {
            self.masked_background(canvas, n, g);
        }
        self.box_shadows(canvas, n, g, true);
        if let Some((x, y, wider)) = crate::table::collapsed(n, g) {
            canvas.push_transform(Transform::from_translate(x, y));
            borders(canvas, n, &wider);
            canvas.pop();
        } else {
            borders(canvas, n, g);
        }
        crate::strokes::column_rules(canvas, n);
        if !n.fragments.is_empty() {
            crate::strokes::outline(canvas, n, g);
        }
    }

    /// The box of an inline element on several lines, cut open where the lines break.
    fn fragments(&mut self, canvas: &mut dyn Canvas, n: &Node) {
        let last = n.fragments.len().saturating_sub(1);
        let rtl = n.style("direction") == "rtl";
        for (k, r) in n.fragments.iter().enumerate() {
            let snap = |v: f64| (f(v) + 0.5).floor();
            let (x, y) = (snap(r.x), snap(r.y));
            let mut g = Geom::of(n);
            (g.w, g.h) = (snap(r.x + r.w) - x, snap(r.y + r.h) - y);
            // Sides that are open: left is where the previous line left off.
            let (left, right) = if rtl {
                (k < last, k > 0)
            } else {
                (k > 0, k < last)
            };
            for (open, side, corners) in [(right, 1, [1, 2]), (left, 3, [0, 3])] {
                if open {
                    g.border[side] = 0.0;
                    g.padding[side] = 0.0;
                    for c in corners {
                        g.radii[c] = [0.0, 0.0];
                    }
                }
            }
            canvas.push_transform(Transform::from_translate(x, y));
            self.decorations(canvas, n, &g);
            canvas.pop();
        }
    }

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
                    &crate::strokes::grown(&g.inner_radii(g.border), -spread),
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
                    &crate::strokes::grown(&g.radii, spread),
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
        // Lists of other lengths repeat or are cut.
        fn pick<'v>(v: &[&'v str], k: usize) -> &'v str {
            v.get(k % v.len().max(1)).copied().unwrap_or("")
        }
        let inset = |name: &str| match name {
            "padding-box" => g.border,
            "content-box" => g.content_inset(),
            _ => [0.0; 4],
        };
        let clip_to = |name: &str| {
            let inset = inset(name);
            let (x, y, w, h) = g.inset_rect(inset);
            rrect_path(x, y, w, h, &g.inner_radii(inset))
        };
        let clips = css::split_top(n.style("background-clip"), ',');
        let images = n.style("background-image");
        let layers = css::split_top(if images == "none" { "" } else { images }, ',');
        if let Some(c) = color(n.style("background-color"))
            && !c.is_transparent()
            && let Some(p) = clip_to(pick(&clips, layers.len().saturating_sub(1)))
        {
            canvas.fill_path(&p, &Paint::Solid(c), FillRule::Winding);
        }
        let list = |name: &str| css::split_top(n.style(name), ',');
        let (sizes, positions) = (list("background-size"), list("background-position"));
        let (repeats, origins) = (list("background-repeat"), list("background-origin"));
        for (k, layer) in layers.iter().enumerate().rev() {
            let Some(clip) = clip_to(pick(&clips, k)) else {
                continue;
            };
            let origin = match pick(&origins, k) {
                "" => "padding-box",
                o => o,
            };
            let area = g.inset_rect(inset(origin));
            canvas.push_clip(&clip, FillRule::Winding);
            let (size, pos, rep) = (pick(&sizes, k), pick(&positions, k), pick(&repeats, k));
            self.background_layer(canvas, layer, area, size, pos, rep, &clip);
            canvas.pop();
        }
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
        if let Some(gr) = Gradient::parse(layer) {
            let (tw, th) = bg_size(size, aw, ah, None);
            let (ox, oy) = bg_position(pos, aw, ah, tw, th);
            gradient_tiles(canvas, &gr, clip, (ax + ox, ay + oy, tw, th), rep);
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
        let (xs, ys) = tiles(clip.bounds(), (ax + ox, ay + oy, tw, th), rep);
        for &y in &ys {
            for &x in &xs {
                if !canvas.budget().spend(cost::ITEM) {
                    return;
                }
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

    /// `background-clip: text`: the backgrounds of this box or of one around it through the
    /// shapes of the texts.
    fn clipped_background(&mut self, canvas: &mut dyn Canvas, i: usize, texts: &[&TextNode]) {
        let n = self.node(i);
        let mut cur = Some(i);
        while let Some(k) = cur {
            let b = self.node(k);
            cur = b.parent;
            if b.style("-webkit-background-clip") != "text" && b.style("background-clip") != "text"
            {
                if positioned(b) && z_index(b).is_some() {
                    break;
                }
                continue;
            }
            let g = Geom::of(b);
            let undo = node_transform(n).invert().unwrap_or_default();
            let place = undo.pre_concat(node_transform(b));
            let Some(clip) = g.border_path().and_then(|p| p.transform(place)) else {
                continue;
            };
            let (x, y, w, h) = g.inset_rect(g.border);
            canvas.push_clip(&clip, FillRule::Winding);
            if let Some(c) = color(b.style("background-color")).filter(|c| !c.is_transparent()) {
                for t in texts {
                    self.text(canvas, n, t, Some(&Paint::Solid(c)));
                }
            }
            for layer in css::split_top(b.style("background-image"), ',')
                .iter()
                .rev()
            {
                if let Some(Fill::Paint(p)) =
                    Gradient::parse(layer).and_then(|g| g.fill(x, y, w, h))
                {
                    let p = transform_paint(&p, place);
                    for t in texts {
                        self.text(canvas, n, t, Some(&p));
                    }
                }
            }
            canvas.pop();
        }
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

    // ---------------------------------------------------------------- lists

    /// The first line of text in box `i`, with the box it belongs to.
    fn first_line(&self, i: usize) -> Option<(usize, &'a TextLine)> {
        self.node(i).children.iter().find_map(|c| match c {
            Child::Text(t) => t
                .lines
                .iter()
                .find(|l| !l.text.trim().is_empty())
                .map(|l| (i, l)),
            Child::Element(c)
                if matches!(self.node(*c).style("position"), "absolute" | "fixed") =>
            {
                None
            }
            Child::Element(c) => self.first_line(*c),
        })
    }

    /// Paint the marker of list item `i`, beside or at the start of its first line.
    fn marker(&mut self, canvas: &mut dyn Canvas, i: usize, g: &Geom, m: &Pseudo) {
        let n = self.node(i);
        let Some((of, line)) = self.first_line(i) else {
            return;
        };
        let look = Node {
            style: m.style.clone(),
            rect: n.rect,
            size: n.size,
            ..Node::default()
        };
        let size = px(look.style("font-size"));
        let weight = look.style("font-weight").parse().unwrap_or(400.0);
        let family = look.style("font-family").to_owned();
        let style = TextStyle {
            family: &family,
            size,
            weight,
            italic: look.style("font-style") != "normal",
            letter_spacing: 0.0,
            word_spacing: 0.0,
            rtl: n.style("direction") == "rtl",
            tabular: false,
            extra: crate::text::Extra::default(),
        };
        let label = if m.content.is_empty() {
            "x"
        } else {
            m.content.trim_end()
        };
        let shaped = self.ctx.shape(label, &style);
        let ascent = shaped.ascent.round();
        // The baseline of the first line, from the font of its text.
        let owner = self.node(of);
        let family = owner.style("font-family").to_owned();
        let text = TextStyle {
            family: &family,
            size: px(owner.style("font-size")),
            weight: owner.style("font-weight").parse().unwrap_or(400.0),
            italic: owner.style("font-style") != "normal",
            ..style.clone()
        };
        let theirs = self.ctx.shape("x", &text);
        let slack = f(line.rect.h) - theirs.ascent.round() - theirs.descent.round();
        let baseline = f(line.rect.y - n.rect.y) + slack / 2.0 + theirs.ascent.round();
        let inset = g.content_inset();
        let inside = n.style("list-style-position") == "inside";
        let paint = Paint::Solid(color(look.style("color")).unwrap_or(Color::BLACK));
        // From the start edge of the contents, to be mirrored right to left.
        let place = |from_start: f32, width: f32| {
            if style.rtl {
                g.w - inset[1] - from_start - width
            } else {
                inset[3] + from_start
            }
        };
        if m.content.is_empty() {
            // Blink's symbol markers, in whole pixels.
            let two_thirds = (ascent * 2.0 / 3.0).floor();
            let side = ((two_thirds + 1.0) / 2.0).floor();
            let x = place(if inside { 1.0 } else { 1.0 - two_thirds - 8.0 }, side);
            let y = baseline - ascent + (3.0 * (ascent - two_thirds) / 2.0).floor();
            let r = side / 2.0;
            match n.style("list-style-type") {
                "square" => {
                    if let Some(p) = rect_path(x, y, side, side) {
                        canvas.fill_path(&p, &paint, FillRule::Winding);
                    }
                }
                "circle" => {
                    if let Some(p) = ellipse_path(x + r, y + r, r - 0.5, r - 0.5) {
                        canvas.stroke_path(&p, &paint, &StrokeStyle::new(1.0));
                    }
                }
                "disclosure-open" | "disclosure-closed" => {}
                _ => {
                    if let Some(p) = ellipse_path(x + r, y + r, r, r) {
                        canvas.fill_path(&p, &paint, FillRule::Winding);
                    }
                }
            }
            return;
        }
        let trailing = if m.content.ends_with(' ') {
            self.ctx.shape(" ", &style).advance
        } else {
            0.0
        };
        let x = place(
            if inside {
                0.0
            } else {
                -shaped.advance - trailing
            },
            shaped.advance,
        );
        canvas.push_transform(Transform::from_translate(x, baseline));
        for r in &shaped.runs {
            canvas.draw_glyphs(r, &paint);
        }
        canvas.pop();
    }

    // ---------------------------------------------------------------- text

    fn text(&mut self, canvas: &mut dyn Canvas, n: &'a Node, t: &TextNode, fill: Option<&Paint>) {
        if t.lines.is_empty() {
            return;
        }
        let family = n.style("font-family").to_owned();
        let size = px(n.style("font-size"));
        if size <= 0.0 {
            return;
        }
        let weight = font_weight(n);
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
            tabular: false,
            extra: crate::text::Extra {
                settings: n.style("font-variation-settings"),
                no_optical: n.style("font-optical-sizing") == "none",
                features: n.style("font-feature-settings"),
                caps: n.style("font-variant-caps"),
            },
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
        let decoration = self.line_decorations(n);
        let inv = node_transform(n).invert().unwrap_or_default();
        let mode = n.style("writing-mode");
        let vertical = matches!(
            mode,
            "vertical-rl" | "vertical-lr" | "sideways-rl" | "sideways-lr"
        );
        let look = Look {
            style: &style,
            paint: &paint,
            ws: &ws,
            transform: &transform,
            justify,
            shadows: &shadows,
            decoration: &decoration,
            inv,
            clipped: fill.is_some(),
            starts_line: false,
            mixed: mode.starts_with("vertical") && n.style("text-orientation") != "sideways",
        };
        let clamp = LineClamp::of(n, t);
        let (shown, rest) = t.lines.split_at(clamp.map_or(0, |c| c.lines.min(t.lines.len())));
        let last = clamp.map(|c| (shown.len(), c.room));
        let lines: Vec<TextLine> = joined_lines(shown).into_iter().chain(joined_lines(rest)).collect();
        for (k, line) in lines.iter().enumerate() {
            let before = k.checked_sub(1).and_then(|k| lines.get(k));
            let look = Look {
                starts_line: before.is_some_and(|b| b.rect.y + b.rect.h / 2.0 < line.rect.y)
                    || k == 0 && justify && !self.goes_on(n, t),
                ..look
            };
            if let Some(room) = last.filter(|l| k + 1 == l.0).map(|l| l.1) {
                self.shortened_line(canvas, n, line, room, &look);
            } else if line.text == "\u{ad}" {
                // The hyphen of a word divided there.
                let hyphen = if self.ctx.has_hyphen(&style) { "\u{2010}" } else { "-" };
                let line = TextLine {
                    text: hyphen.to_owned(),
                    rect: line.rect,
                };
                self.text_line(canvas, n, &line, &look);
            } else if vertical {
                self.vertical_line(canvas, n, line, &look, mode == "sideways-lr");
            } else if let Some(room) = shortened(&t.lines, line) {
                self.shortened_line(canvas, n, line, room, &look);
            } else {
                self.text_line(canvas, n, line, &look);
            }
        }
    }

    /// Whether text `t` of `n` starts in the middle of a line, behind something else.
    fn goes_on(&self, n: &Node, t: &TextNode) -> bool {
        let Some(start) = t.lines.first().map(|l| l.rect) else {
            return false;
        };
        let ends_here = |r: &presenton_export::snapshot::Rect| {
            (r.x + r.w - start.x).abs() < 1.0 && r.y < start.y + start.h && r.y + r.h > start.y
        };
        let mut cur = Some(n);
        while let Some(n) = cur {
            let found = n.children.iter().any(|c| match c {
                Child::Text(o) => !std::ptr::eq(o, t) && o.lines.iter().any(|l| ends_here(&l.rect)),
                Child::Element(e) => {
                    let e = self.node(*e);
                    e.style("display").starts_with("inline") && ends_here(&e.rect)
                }
            });
            if found {
                return true;
            }
            cur = n
                .parent
                .filter(|_| n.style("display") == "inline")
                .map(|p| self.node(p));
        }
        false
    }

    /// Lines drawn through or under the text of `n`: its own and those of the elements around it
    /// it is in line with.
    fn line_decorations(&self, n: &'a Node) -> Vec<Decoration<'a>> {
        let mut out = Vec::new();
        let mut cur = Some(n);
        while let Some(n) = cur {
            out.extend(Decoration::of(n));
            let own = n.style("display").starts_with("inline-")
                || n.style("float") != "none"
                || matches!(n.style("position"), "absolute" | "fixed");
            cur = n.parent.filter(|_| !own).map(|p| self.node(p));
        }
        out
    }

    /// Paint a line that an ellipsis cuts to `room` px.
    fn shortened_line(
        &mut self,
        canvas: &mut dyn Canvas,
        n: &Node,
        line: &TextLine,
        room: f64,
        look: &Look<'_>,
    ) {
        let r = line.rect;
        let (x, y) = (f(r.x - n.rect.x), f(r.y - n.rect.y));
        if let Some(clip) = rect_path(x, y - f(r.h), f(room), f(r.h) * 3.0) {
            canvas.push_clip(&clip, FillRule::Winding);
            self.text_line(canvas, n, line, look);
            canvas.pop();
        }
        let width = f64::from(self.ctx.shape("\u{2026}", look.style).advance);
        let end = TextLine {
            text: "\u{2026}".to_owned(),
            rect: presenton_export::snapshot::Rect {
                x: r.x + room,
                w: width,
                ..r
            },
        };
        self.text_line(canvas, n, &end, look);
    }

    /// Paint a vertical line: a horizontal one turned a quarter.
    fn vertical_line(
        &mut self,
        canvas: &mut dyn Canvas,
        n: &Node,
        line: &TextLine,
        look: &Look<'_>,
        up: bool,
    ) {
        let r = line.rect;
        // Its box in the coordinates of the element.
        let (x, y, w, h) = match n.matrix {
            Some(m) => {
                let (cx, cy) = r.center();
                let mut p = tiny_skia::Point::from_xy(f(cx), f(cy));
                look.inv.map_point(&mut p);
                let (w, h) = local_size(m, f(r.w), f(r.h));
                (p.x - w / 2.0, p.y - h / 2.0, w, h)
            }
            None => (f(r.x - n.rect.x), f(r.y - n.rect.y), f(r.w), f(r.h)),
        };
        let flat = Node {
            matrix: None,
            ..n.clone()
        };
        let turned = TextLine {
            text: line.text.clone(),
            rect: presenton_export::snapshot::Rect {
                x: n.rect.x,
                y: n.rect.y,
                w: f64::from(h),
                h: f64::from(w),
            },
        };
        canvas.push_transform(if up {
            Transform::from_row(0.0, -1.0, 1.0, 0.0, x, y + h)
        } else {
            Transform::from_row(0.0, 1.0, -1.0, 0.0, x + w, y)
        });
        // Shadows fall where they do on the page.
        let shadows: Vec<css::ShadowLayer> = look
            .shadows
            .iter()
            .map(|s| {
                let (x, y) = if up { (-s.y, s.x) } else { (s.y, -s.x) };
                css::ShadowLayer { x, y, ..*s }
            })
            .collect();
        let look = Look { shadows: &shadows, ..*look };
        self.text_line(canvas, &flat, &turned, &look);
        canvas.pop();
    }

    /// Paint one line of text of `n`.
    fn text_line(&mut self, canvas: &mut dyn Canvas, n: &Node, line: &TextLine, look: &Look<'_>) {
        let Look {
            style,
            paint,
            ws,
            transform,
            justify,
            shadows,
            decoration,
            inv,
            clipped,
            starts_line,
            mixed,
        } = *look;
        let ls = style.letter_spacing;
        let has_matrix = n.matrix.is_some();
        let collapsed = collapse_white_space(&line.text, ws, false);
        let text = transform_text(&collapsed, transform);
        let preserve = matches!(ws, "pre" | "pre-wrap" | "break-spaces");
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
            return;
        }
        let for_vertical = format!("{}\"vert\"", if matches!(style.extra.features, "" | "normal") { String::new() } else { format!("{}, ", style.extra.features) });
        let vertical = TextStyle {
            extra: crate::text::Extra { features: &for_vertical, ..style.extra },
            ..style.clone()
        };
        let mixed = mixed && core.chars().any(|c| stance(c) != Stance::Sideways);
        let mut shaped = self.ctx.shape(&core, if mixed { &vertical } else { style });
        let rect = &line.rect;
        // The fragment's untransformed size: line rects are slide-space bounding boxes.
        let (rect_w, rect_h) = match n.matrix {
            Some(m) => local_size(m, f(rect.w), f(rect.h)),
            None => (f(rect.w), f(rect.h)),
        };
        let sp = if lead || trail {
            self.ctx.shape(" ", style).advance + ls
        } else {
            0.0
        };
        // The snapshot does not say whether figures are tabular; the width does.
        if core.bytes().any(|b| b.is_ascii_digit()) {
            let least = |s: &ShapedLine| {
                [0.0, sp, 2.0 * sp]
                    .iter()
                    .map(|x| (s.advance + x - rect_w).abs())
                    .fold(f32::MAX, f32::min)
            };
            if least(&shaped) > 0.1 {
                let other = self.ctx.shape(
                    &core,
                    &TextStyle {
                        tabular: true,
                        ..style.clone()
                    },
                );
                if least(&other) <= 0.1 {
                    shaped = other;
                }
            }
        }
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
        let (_, mut lead_off, mut width) = best;
        // A fragment runs one way, that of its first strong character.
        let rtl = core.chars().find_map(strong).unwrap_or(style.rtl);
        if justify && !style.rtl && rect_w - width > 0.5 {
            let lead = lead && !starts_line;
            lead_off = if lead { sp } else { 0.0 };
            width = shaped.advance + lead_off + if trail { sp } else { 0.0 };
            lead_off += crate::text::justify(&mut shaped, &core, rect_w - width, lead, trail);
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
            let x = if rtl {
                x0 + rect_w - shaped.advance - lead_off
            } else {
                x0 + lead_off
            };
            (x, p.y - h / 2.0 + top_to_baseline)
        } else {
            let x0 = f(rect.x - n.rect.x);
            let x = if rtl {
                x0 + f(rect.w) - shaped.advance - lead_off
            } else {
                x0 + lead_off
            };
            (x, f(rect.y - n.rect.y) + top_to_baseline)
        };
        let pieces = if mixed {
            let plain = self.ctx.shape(&core, style);
            crate::vertical::split(&shaped, &plain)
        } else {
            shaped.runs.iter().cloned().map(Piece::from).collect()
        };
        for s in shadows.iter().rev().filter(|_| !clipped) {
            let c = color_of(s.color);
            let sigma = f(s.blur) / 2.0;
            let (sx, sy) = (ox + f(s.x), oy + f(s.y));
            if sigma <= 0.0 {
                canvas.push_transform(Transform::from_translate(sx, sy));
                for piece in &pieces {
                    piece.draw_glyphs(canvas, &Paint::Solid(c));
                }
                canvas.pop();
            } else if let Some(b) = Rect::from_xywh(sx, sy - asc, shaped.advance, asc + desc) {
                draw_blurred(canvas, b, sigma, None, &mut |cv| {
                    cv.push_transform(Transform::from_translate(sx, sy));
                    for piece in &pieces {
                        piece.draw_glyphs(cv, &Paint::Solid(c));
                    }
                    cv.pop();
                });
            }
        }
        canvas.push_transform(Transform::from_translate(ox, oy));
        let p = shift_paint(paint, -ox, -oy);
        let stroke = crate::strokes::text_stroke(n).filter(|_| !clipped);
        // Lines sit on whole pixels of an upright page.
        let frac = if has_matrix { 0.0 } else { (f(n.rect.y) + oy).rem_euclid(1.0) };
        if !clipped {
            crate::strokes::decorate(canvas, &shaped, decoration, &p, frac, false);
        }
        let stroke_text = |canvas: &mut dyn Canvas| {
            if let Some((width, color)) = stroke {
                for piece in &pieces {
                    piece.stroke(canvas, width, &Paint::Solid(color));
                }
            }
        };
        let stroke_first = n.style("paint-order").starts_with("stroke");
        if stroke_first {
            stroke_text(canvas);
        }
        for piece in &pieces {
            piece.draw(canvas, &p, !clipped);
        }
        if !stroke_first {
            stroke_text(canvas);
        }
        if !clipped {
            crate::strokes::decorate(canvas, &shaped, decoration, &p, frac, true);
        }
        canvas.pop();
    }
}

/// Lines with the fragments that hold no character joined to the one beside them: a run mixing
/// directions is several fragments, and its text is with one of them.
fn joined_lines(lines: &[TextLine]) -> Vec<TextLine> {
    let mut out: Vec<TextLine> = lines
        .iter()
        .filter(|l| !l.text.is_empty())
        .cloned()
        .collect();
    for empty in lines.iter().filter(|l| l.text.is_empty()) {
        let e = empty.rect;
        let beside = |l: &&mut TextLine| {
            let r = l.rect;
            (r.y - e.y).abs() < 0.1
                && ((r.x + r.w - e.x).abs() < 0.1 || (e.x + e.w - r.x).abs() < 0.1)
        };
        if let Some(l) = out.iter_mut().find(beside) {
            l.rect.x = l.rect.x.min(e.x);
            l.rect.w += e.w;
            if e.x < l.rect.x + 0.1 && l.text.starts_with(|c: char| c.is_ascii_digit()) {
                // Among Arabic letters a percent sign goes left of the number.
                l.text.insert(0, '\u{61c}');
            }
        }
    }
    out
}

/// What an ellipsis leaves of `line`: a narrower fragment without characters at its start.
fn shortened(lines: &[TextLine], line: &TextLine) -> Option<f64> {
    // Runs of mixed direction have such fragments too.
    if line.text.chars().any(|c| strong(c) == Some(true)) {
        return None;
    }
    let r = line.rect;
    lines
        .iter()
        .filter(|l| l.text.is_empty())
        .map(|l| l.rect)
        .find(|e| (e.x - r.x).abs() < 0.02 && (e.y - r.y).abs() < 0.02 && e.w + 0.5 < r.w)
        .map(|e| e.w)
}

/// Whether a character is of a right-to-left script, if it has a direction.
fn strong(c: char) -> Option<bool> {
    if matches!(u32::from(c), 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff | 0x10800..=0x10fff | 0x1e800..=0x1efff)
    {
        // Arabic-Indic digits run left to right.
        return (!matches!(u32::from(c), 0x660..=0x669 | 0x6f0..=0x6f9)).then_some(true);
    }
    (c.is_alphabetic() || c.is_ascii_digit()).then_some(false)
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

fn shift_paint(p: &Paint, dx: f32, dy: f32) -> Paint {
    transform_paint(p, Transform::from_translate(dx, dy))
}

pub(crate) fn transform_paint(p: &Paint, by: Transform) -> Paint {
    let shift = |t: &Transform| by.pre_concat(*t);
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
    res = res.min((MAX_SIDE - 1) as f32 / bw.max(bh));
    let (pw, ph) = ((bw * res).ceil() as u32, (bh * res).ceil() as u32);
    if pw == 0 || ph == 0 {
        return;
    }
    let base = Transform::from_scale(res, res).pre_translate(-bx, -by);
    let mut gc = GlyphCache::default();
    let Some(mut rc) = RasterCanvas::new(pw, ph, base, &mut gc, canvas.budget()) else {
        return;
    };
    draw(&mut rc);
    let mut pm = rc.finish();
    if !canvas.budget().spend(u64::from(pw) * u64::from(ph) * cost::BLUR) {
        return;
    }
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
    if let Some(gradient) = Gradient::parse(n.style("border-image-source")) {
        // Stretched over the border box and seen through the frame, which has sharp corners.
        let (ix, iy, iw, ih) = g.inset_rect(g.border);
        let outer = rect_path(0.0, 0.0, g.w, g.h);
        let ring = match (outer, rect_path(ix, iy, iw, ih)) {
            (Some(a), Some(b)) => concat_paths(&a, &b),
            (a, _) => a,
        };
        if let Some(ring) = ring {
            canvas.push_clip(&ring, FillRule::EvenOdd);
            if let Some(all) = rect_path(0.0, 0.0, g.w, g.h) {
                fill_gradient(canvas, &all, &gradient, (0.0, 0.0, g.w, g.h));
            }
            canvas.pop();
        }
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
    ring_with_styles(canvas, g, &colors, &styles);
}

/// The border ring of `g` in the colours and styles of its sides.
pub(crate) fn ring_with_styles(canvas: &mut dyn Canvas, g: &Geom, colors: &[Option<Color>], styles: &[&str]) {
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
    if visible
        .iter()
        .any(|&k| matches!(styles[k], "dashed" | "dotted" | "double"))
    {
        patterned_borders(canvas, g, colors, styles, &visible);
        return;
    }
    if same_color {
        // Beside a side without a border the ring is infinitely thin, which would still show.
        let round = g.radii.iter().flatten().any(|r| *r > 0.0);
        let clip = (round && visible.len() < 4)
            .then(|| visible.iter().filter_map(|&k| side_area(g, k)).reduce(|a, b| concat_paths(&a, &b).unwrap_or(a)))
            .flatten();
        if let Some(clip) = &clip {
            canvas.push_clip(clip, FillRule::Winding);
        }
        canvas.fill_path(
            &ring,
            &Paint::Solid(colors[visible[0]].unwrap_or(Color::BLACK)),
            FillRule::EvenOdd,
        );
        if clip.is_some() {
            canvas.pop();
        }
        return;
    }
    // Per-side colours: clip the ring to each side's trapezoid.
    for &k in &visible {
        let Some(clip) = side_area(g, k) else {
            continue;
        };
        canvas.push_clip(&clip, FillRule::Winding);
        canvas.fill_path(
            &ring,
            &Paint::Solid(colors[k].unwrap_or(Color::BLACK)),
            FillRule::EvenOdd,
        );
        canvas.pop();
    }
}

/// Dash pattern of a `dashed` or `dotted` line of `len` px, as Blink spaces it: whole dashes at
/// both ends of a line, all alike around a closed one.
pub(crate) fn dashes(style: &str, width: f32, len: f32, closed: bool) -> StrokeStyle {
    /// A line of more is drawn solid: no slide shows it whole.
    const MOST_DASHES: f32 = 5000.0;
    let mut s = StrokeStyle::new(width);
    let dotted = style == "dotted";
    let (dash, gap) = match (dotted, width >= 3.0) {
        (true, _) => (width, width),
        (false, true) => (2.0 * width, width),
        (false, false) => (3.0 * width, 2.0 * width),
    };
    let room = if closed { len } else { len + gap };
    let fewest = (room / (dash + gap)).floor().max(1.0);
    let gap_for = |n: f32| {
        let gaps = if closed { n } else { n - 1.0 };
        if gaps > 0.0 {
            (len - n * dash) / gaps
        } else {
            gap
        }
    };
    let (wide, narrow) = (gap_for(fewest), gap_for(fewest + 1.0));
    if fewest > MOST_DASHES {
        return s;
    }
    let gap = if narrow <= 0.0 || (wide - gap).abs() < (narrow - gap).abs() {
        wide
    } else {
        narrow
    };
    // Blink draws small dots square.
    if dotted && width > 3.0 {
        s.cap = LineCap::Round;
        // Dots are centred on the ends of empty dashes.
        s.dash = Some((vec![0.0, (width + gap).max(0.1)], -width / 2.0));
    } else {
        s.dash = Some((vec![dash, gap.max(0.1)], 0.0));
    }
    s
}

/// Length of a path.
fn path_length(p: &Path) -> f32 {
    let mut len = 0.0;
    chords(p, |a, b| len += a.distance(b));
    len
}

/// The straight parts of a path, with curves as chords.
pub(crate) fn chords(p: &Path, mut each: impl FnMut(tiny_skia::Point, tiny_skia::Point)) {
    use tiny_skia::PathSegment as S;
    const CHORDS: u8 = 16;
    let (mut at, mut start) = (tiny_skia::Point::zero(), tiny_skia::Point::zero());
    for seg in p.segments() {
        // As a cubic with control points `b` and `c`.
        let (b, c, end) = match seg {
            S::MoveTo(q) => {
                (at, start) = (q, q);
                continue;
            }
            S::LineTo(q) => (at, q, q),
            S::Close => (at, start, start),
            S::QuadTo(c, q) => {
                let third = |a: tiny_skia::Point| {
                    tiny_skia::Point::from_xy((a.x + 2.0 * c.x) / 3.0, (a.y + 2.0 * c.y) / 3.0)
                };
                (third(at), third(q), q)
            }
            S::CubicTo(b, c, q) => (b, c, q),
        };
        let from = at;
        for k in 1..=CHORDS {
            let t = f32::from(k) / f32::from(CHORDS);
            let u = 1.0 - t;
            let on = |a: f32, b: f32, c: f32, d: f32| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
            };
            let next = tiny_skia::Point::from_xy(
                on(from.x, b.x, c.x, end.x),
                on(from.y, b.y, c.y, end.y),
            );
            each(at, next);
            at = next;
        }
        at = end;
    }
}

/// Borders of which some are dashed, dotted or double, side by side.
fn patterned_borders(
    canvas: &mut dyn Canvas,
    g: &Geom,
    colors: &[Option<Color>],
    styles: &[&str],
    visible: &[usize],
) {
    let part = |from: f32, to: f32| -> Option<Path> {
        let at = |k: f32| {
            let inset = g.border.map(|b| (b * k).round());
            let (x, y, w, h) = g.inset_rect(inset);
            rrect_path(x, y, w, h, &g.inner_radii(inset))
        };
        let (outer, inner) = (at(from)?, at(to));
        inner.map_or(Some(outer.clone()), |i| concat_paths(&outer, &i))
    };
    let round = g.radii.iter().flatten().any(|r| *r > 0.0);
    let first = visible[0];
    let alike = visible.len() == 4
        && visible.iter().all(|&k| {
            styles[k] == styles[first]
                && colors[k] == colors[first]
                && (g.border[k] - g.border[first]).abs() < 0.01
        });
    // Four alike with round corners are one line around the box.
    let visible = if alike && round {
        &visible[..1]
    } else {
        visible
    };
    for &k in visible {
        let paint = Paint::Solid(colors[k].unwrap_or(Color::BLACK));
        let width = g.border[k];
        let Some(area) = side_area(g, k) else {
            continue;
        };
        let pattern = matches!(styles[k], "dashed" | "dotted");
        // A straight line may be painted to its corners; anything else shares them.
        let clipped = (round || !pattern) && !(alike && round);
        if clipped {
            canvas.push_clip(&area, FillRule::Winding);
        }
        if pattern && round {
            let half = g.border.map(|b| b / 2.0);
            let (x, y, w, h) = g.inset_rect(half);
            if let Some(p) = rrect_path(x, y, w, h, &g.inner_radii(half)) {
                canvas.stroke_path(&p, &paint, &dashes(styles[k], width, path_length(&p), true));
            }
        } else if pattern {
            let m = width / 2.0;
            let (from, to) = [
                ((0.0, m), (g.w, m)),
                ((g.w - m, 0.0), (g.w - m, g.h)),
                ((0.0, g.h - m), (g.w, g.h - m)),
                ((m, 0.0), (m, g.h)),
            ][k];
            let mut pb = PathBuilder::new();
            pb.move_to(from.0, from.1);
            pb.line_to(to.0, to.1);
            if let Some(p) = pb.finish() {
                let len = (to.0 - from.0) + (to.1 - from.1);
                canvas.stroke_path(&p, &paint, &dashes(styles[k], width, len, false));
            }
        } else {
            let rings = if styles[k] == "double" && width >= 3.0 {
                vec![(0.0, 1.0 / 3.0), (2.0 / 3.0, 1.0)]
            } else {
                vec![(0.0, 1.0)]
            };
            for (from, to) in rings {
                if let Some(ring) = part(from, to) {
                    canvas.fill_path(&ring, &paint, FillRule::EvenOdd);
                }
            }
        }
        if clipped {
            canvas.pop();
        }
    }
}

/// The part of the border that belongs to side `k`, cut at the corners.
fn side_area(g: &Geom, k: usize) -> Option<Path> {
    let [t, r, b, l] = g.border;
    let (w, h) = (g.w, g.h);
    let quads = [
        [(0.0, 0.0), (w, 0.0), (w - r, t), (l, t)],
        [(w, 0.0), (w, h), (w - r, h - b), (w - r, t)],
        [(w, h), (0.0, h), (l, h - b), (w - r, h - b)],
        [(0.0, h), (0.0, 0.0), (l, t), (l, h - b)],
    ];
    let q = quads[k];
    // Round corners reach further in than the borders.
    let deep = g.radii.iter().flatten().fold(0.0f32, |a, r| a.max(*r));
    let least = g
        .border
        .iter()
        .copied()
        .filter(|b| *b > 0.0)
        .fold(f32::MAX, f32::min);
    let reach = if deep > least {
        (deep / least).min(w.min(h) / 2.0 / least).max(1.0)
    } else {
        1.0
    };
    let inward = |corner: (f32, f32), inner: (f32, f32)| {
        (
            corner.0 + (inner.0 - corner.0) * reach,
            corner.1 + (inner.1 - corner.1) * reach,
        )
    };
    let q = [q[0], q[1], inward(q[1], q[2]), inward(q[0], q[3])];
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
    pb.finish()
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
            let parts = css::split_ws(other);
            let len = |p: &str, basis: f32| crate::shapes::length(p, basis).map(|v| v.max(0.0));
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
    let (w, h) = (aw - tw, ah - th);
    crate::shapes::position(&css::split_ws(v), w, h).unwrap_or((w / 2.0, h / 2.0))
}

/// Fill `path` with a gradient over `(x, y, w, h)`.
fn fill_gradient(
    canvas: &mut dyn Canvas,
    path: &Path,
    g: &Gradient,
    (x, y, w, h): (f32, f32, f32, f32),
) {
    match g.fill(x, y, w, h) {
        Some(Fill::Paint(p)) => canvas.fill_path(path, &p, FillRule::Winding),
        Some(Fill::Conic(c)) => {
            let b = path.bounds();
            let area = (b.x(), b.y(), b.width(), b.height());
            let res = canvas.resolution().clamp(0.25, 4.0);
            let [pw, ph] = [area.2, area.3].map(|v| (v * res).min(4096.0) as u64);
            if !canvas.budget().spend(pw * ph * cost::CONIC) {
                return;
            }
            if let Some(img) = c.image(area, res) {
                canvas.push_clip(path, FillRule::Winding);
                canvas.push_transform(Transform::from_translate(area.0, area.1));
                canvas.draw_image(&img, area.2, area.3);
                canvas.pop();
                canvas.pop();
            }
        }
        None => {}
    }
}

/// Places of the tiles of a background layer that reach into `area`, on both axes.
fn tiles(area: Rect, (x, y, w, h): (f32, f32, f32, f32), rep: &str) -> (Vec<f32>, Vec<f32>) {
    /// Tiles along one axis at most: enough for one every 2 px of a slide.
    const MOST: usize = 640;
    let on = match rep.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["repeat-x"] => (true, false),
        ["repeat-y"] => (false, true),
        ["no-repeat"] => (false, false),
        [a, b] => (*a != "no-repeat", *b != "no-repeat"),
        _ => (true, true),
    };
    let span = |o: f32, t: f32, lo: f32, hi: f32, on: bool| -> Vec<f32> {
        if !on || t <= 0.0 {
            return vec![o];
        }
        let first = o - ((o - lo) / t).ceil() * t;
        (0..MOST)
            .map(|k| first + k as f32 * t)
            .take_while(|&v| v < hi)
            .collect()
    };
    (
        span(x, w, area.left(), area.right(), on.0),
        span(y, h, area.top(), area.bottom(), on.1),
    )
}

/// A gradient background layer: `tile` is its first tile, repeated as `rep` says, inside `clip`.
fn gradient_tiles(
    canvas: &mut dyn Canvas,
    g: &Gradient,
    clip: &Path,
    tile: (f32, f32, f32, f32),
    rep: &str,
) {
    /// Patterns of more tiles than this are drawn as one picture.
    const MOST: usize = 64;
    let (x, y, w, h) = tile;
    let area = clip.bounds();
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if x <= area.left() && y <= area.top() && x + w >= area.right() && y + h >= area.bottom() {
        fill_gradient(canvas, clip, g, tile);
        return;
    }
    let (xs, ys) = tiles(area, tile, rep);
    let draw = |canvas: &mut dyn Canvas| {
        for &y in &ys {
            for &x in &xs {
                if let Some(path) = rect_path(x, y, w, h) {
                    fill_gradient(canvas, &path, g, (x, y, w, h));
                }
            }
        }
    };
    if xs.len() * ys.len() > MOST {
        draw_blurred(canvas, area, 0.0, None, &mut |cv| draw(cv));
    } else {
        draw(canvas);
    }
}

/// Parse SVG path data.
pub(crate) fn svg_path(d: &str) -> Option<Path> {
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
}
