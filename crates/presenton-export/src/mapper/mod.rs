//! `BoxSnapshot` → PPTX presentation model (`PptxPresentationModel` JSON, the
//! input of `presenton_pptx`). The rules are clean-room, derived black-box from
//! export-core's `html-to-any` output on the probe corpus in
//! `goldens/pptx/html-probes`; each is documented in `docs/html-pptx-map.md`.
//!
//! Pictures that need pixels the snapshot does not carry (an element's
//! rendering, e.g. a table or a clipped box) are returned as
//! [`RasterRequest`]s; inline SVG markup and `data:` images as [`Asset`]s.
//! Both are referenced from the model by key (`raster/…`, `asset/…`) and
//! resolved by the caller when writing (see [`Mapped::write`]).

mod chart;
pub mod css;
mod order;
mod text;

use std::collections::HashMap;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::snapshot::{Child, Content, DeckSnapshot, Node, Rect, SlideSnapshot};
use css::Rgba;

/// Mapper options.
#[derive(Debug, Clone)]
pub struct MapOptions {
    /// Chart.js canvases become native, editable PPTX charts (decision
    /// `export-native-charts`). When false they are rasterised like other canvases.
    pub native_charts: bool,
}

impl Default for MapOptions {
    fn default() -> Self {
        Self { native_charts: true }
    }
}

/// What a raster request must capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RasterMode {
    /// The element and its descendants, clipped to `clip`.
    Element,
    /// Only the element's own box (background, border, shadow); descendants hidden.
    Background,
}

/// A picture the caller must render: the slide's node `node`, captured into
/// `clip` (slide px), saved as PNG and resolved for `key`.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterRequest {
    pub key: String,
    pub slide: usize,
    pub node: usize,
    pub clip: Rect,
    pub mode: RasterMode,
    /// Capture node `node` with its own `opacity` (and its ancestors') reset to
    /// 1 and its own `transform` removed: the picture in the model carries the
    /// opacity, which the writer applies (export-core's styled-picture path).
    /// Ancestors' opacities must be neutralised too, since the model value is
    /// the cumulative one; `clip` is then the element's untransformed box.
    pub unfaded: bool,
}

/// Bytes the mapper extracted from the snapshot (inline SVG, `data:` URLs).
#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub key: String,
    pub bytes: Vec<u8>,
}

/// The mapper's result.
#[derive(Debug, Clone)]
pub struct Mapped {
    /// `PptxPresentationModel` JSON.
    pub model: Value,
    pub rasters: Vec<RasterRequest>,
    pub assets: Vec<Asset>,
    /// Faded SVG files captured `unfaded`: (raster key, SVG URL). When the SVG
    /// is plain (no filter, clip path, mask, pattern or embedded image),
    /// [`Mapped::write`] bakes the opacity into the capture and writes a plain
    /// picture, as export-core does.
    pub faded_svgs: Vec<(String, String)>,
}

/// Errors from [`Mapped::write`].
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("invalid presentation model: {0}")]
    Model(#[from] serde_json::Error),
    #[error(transparent)]
    Pptx(#[from] presenton_pptx::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

impl Mapped {
    /// The typed presentation model.
    pub fn presentation(&self) -> serde_json::Result<presenton_pptx::Presentation> {
        serde_json::from_value(self.model.clone())
    }

    /// Write `assets` into `dir` (file names are their keys).
    pub fn write_assets(&self, dir: &Path) -> std::io::Result<()> {
        for a in &self.assets {
            let path = dir.join(&a.key);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, &a.bytes)?;
        }
        Ok(())
    }

    /// Write the PPTX. Assets are written to `work_dir`; `raster` returns the PNG
    /// file for a raster request (`None` skips the picture); `url` resolves
    /// network image URLs to local files (`None` skips the picture).
    pub fn write<W: Write + Seek>(
        &self,
        out: W,
        work_dir: &Path,
        raster: &(dyn Fn(&RasterRequest) -> Option<PathBuf> + Sync),
        url: &(dyn Fn(&str) -> Option<PathBuf> + Sync),
    ) -> Result<W, WriteError> {
        self.write_assets(work_dir)?;
        let mut deck = self.presentation()?;
        let baked = self.bake_plain_svgs(&mut deck, work_dir, raster, url)?;
        let rasters: HashMap<&str, &RasterRequest> = self.rasters.iter().map(|r| (r.key.as_str(), r)).collect();
        // The writer's resolver must own its data: resolve every source up front.
        let mut resolved: HashMap<String, Option<PathBuf>> = HashMap::new();
        for shape in deck.slides.iter().flat_map(|s| &s.shapes).chain(&deck.shapes) {
            let presenton_pptx::Shape::Picture(p) = shape else { continue };
            let src = &p.picture;
            let path = if let Some(b) = baked.get(src.path.as_str()) {
                Some(b.clone())
            } else if let Some(r) = rasters.get(src.path.as_str()) {
                raster(r)
            } else if src.path.starts_with("asset/") {
                Some(work_dir.join(&src.path))
            } else if src.is_network {
                url(&src.path)
            } else {
                presenton_pptx::resolve_local(src)
            };
            // export-core stores fetched JPEGs as `.jpg`, whatever the URL says.
            let path = match path {
                Some(p) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpeg")) => {
                    let copy = work_dir.join(format!("asset/url-{}.jpg", resolved.len()));
                    std::fs::create_dir_all(work_dir.join("asset"))?;
                    std::fs::copy(&p, &copy)?;
                    Some(copy)
                }
                other => other,
            };
            resolved.insert(src.path.clone(), path);
        }
        let resolve = move |p: &presenton_pptx::model::PictureSource| -> Option<PathBuf> {
            resolved.get(&p.path).cloned().flatten()
        };
        let options = presenton_pptx::Options { author: None, resolve_picture: Some(&resolve) };
        Ok(presenton_pptx::write_with(&deck, out, &options)?)
    }
}

impl Mapped {
    /// Bake the opacity of plain faded SVGs into their captures; returns the
    /// baked PNG per raster key and clears those pictures' opacity.
    fn bake_plain_svgs(
        &self,
        deck: &mut presenton_pptx::Presentation,
        work_dir: &Path,
        raster: &(dyn Fn(&RasterRequest) -> Option<PathBuf> + Sync),
        url: &(dyn Fn(&str) -> Option<PathBuf> + Sync),
    ) -> std::io::Result<HashMap<String, PathBuf>> {
        let mut baked = HashMap::new();
        for (key, svg) in &self.faded_svgs {
            let Some(req) = self.rasters.iter().find(|r| &r.key == key) else { continue };
            let file = if svg.starts_with("http://") || svg.starts_with("https://") {
                url(svg)
            } else {
                presenton_pptx::resolve_local(&presenton_pptx::model::PictureSource {
                    path: svg.clone(),
                    ..Default::default()
                })
            };
            let Some(markup) = file.and_then(|f| std::fs::read_to_string(f).ok()) else { continue };
            let plain = !["<filter", "<clipPath", "<mask", "<pattern", "<image"].iter().any(|t| markup.contains(t));
            if !plain {
                continue;
            }
            let Some(png) = raster(req).and_then(|p| std::fs::read(p).ok()) else { continue };
            for shape in deck.slides.iter_mut().flat_map(|s| s.shapes.iter_mut()) {
                let presenton_pptx::Shape::Picture(p) = shape else { continue };
                if p.picture.path != *key {
                    continue;
                }
                let alpha = p.opacity.take().unwrap_or(1.0);
                let Some(out) = fade_png(&png, alpha) else { continue };
                let path = work_dir.join(format!("asset/faded-{}.png", baked.len()));
                std::fs::create_dir_all(work_dir.join("asset"))?;
                std::fs::write(&path, out)?;
                baked.insert(key.clone(), path);
            }
        }
        Ok(baked)
    }
}

/// Multiply a PNG's alpha by `alpha` (8-bit, JS rounding).
fn fade_png(bytes: &[u8], alpha: f64) -> Option<Vec<u8>> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let src = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => src.chunks(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    let rgba: Vec<u8> = rgba
        .chunks(4)
        .flat_map(|c| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let a = (f64::from(c[3]) * alpha + 0.5).floor().clamp(0.0, 255.0) as u8;
            [c[0], c[1], c[2], a]
        })
        .collect();
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    Some(out)
}

/// A broken `<img>` (nothing decoded) draws nothing.
fn broken_image(n: &Node) -> bool {
    matches!(&n.content, Some(Content::Image { natural_width, natural_height, .. })
        if *natural_width <= 0.0 || *natural_height <= 0.0)
}

/// Map a whole deck.
#[must_use]
pub fn map_deck(deck: &DeckSnapshot, options: &MapOptions) -> Mapped {
    let mut out = Mapped { model: Value::Null, rasters: Vec::new(), assets: Vec::new(), faded_svgs: Vec::new() };
    let mut slides = Vec::new();
    for (i, s) in deck.slides.iter().enumerate() {
        slides.push(SlideMapper::new(s, i, options, &mut out).run());
    }
    out.model = json!({ "slides": slides });
    out
}

/// Slide size the export pins (px).
const SLIDE_W: f64 = 1280.0;
const SLIDE_H: f64 = 720.0;

pub(crate) struct SlideMapper<'a> {
    pub(crate) s: &'a SlideSnapshot,
    pub(crate) index: usize,
    pub(crate) options: &'a MapOptions,
    pub(crate) out: &'a mut Mapped,
    pub(crate) shapes: Vec<Value>,
    /// Nodes already represented by another shape (text runs, list items, rasterised subtrees).
    pub(crate) consumed: Vec<bool>,
    /// Cumulative opacity per node.
    pub(crate) opacity: Vec<f64>,
    /// Shapes drawn after a node's subtree: (last node of the subtree, shape).
    pub(crate) deferred: Vec<(usize, Value)>,
}

impl<'a> SlideMapper<'a> {
    fn new(s: &'a SlideSnapshot, index: usize, options: &'a MapOptions, out: &'a mut Mapped) -> Self {
        let n = s.nodes.len();
        let mut opacity = vec![1.0; n];
        for i in 0..n {
            let own = s.nodes[i].style("opacity").parse::<f64>().unwrap_or(1.0);
            let parent = s.nodes[i].parent.map_or(1.0, |p| opacity[p]);
            opacity[i] = if i == 0 { own } else { parent * own };
        }
        Self { s, index, options, out, shapes: Vec::new(), consumed: vec![false; n], opacity, deferred: Vec::new() }
    }

    pub(crate) fn node(&self, i: usize) -> &'a Node {
        &self.s.nodes[i]
    }

    fn run(mut self) -> Value {
        let order = order::paint_order(self.s);
        let (background, removed) = self.background(&order);
        // The root's own box is the slide background.
        self.consumed[0] = true;
        for &i in &order {
            if removed.contains(&i) {
                self.consumed[i] = true;
            }
        }
        // Root background: a gradient becomes a full-slide picture; an image is dropped.
        let root = self.node(0);
        if css::gradient(root.style("background-image")).is_some() {
            self.raster(0, Rect { x: 0.0, y: 0.0, w: SLIDE_W, h: SLIDE_H }, RasterMode::Background);
        }
        for &i in &order {
            if !self.consumed[i] {
                self.node_shapes(i);
            }
            self.flush_deferred(Some(i));
        }
        self.flush_deferred(None);
        let mut slide = Map::new();
        if let Some(bg) = background {
            slide.insert("background".into(), json!({ "color": bg.hex() }));
        }
        slide.insert("shapes".into(), Value::Array(std::mem::take(&mut self.shapes)));
        if let Some(n) = &self.s.note {
            slide.insert("note".into(), json!(n));
        }
        Value::Object(slide)
    }

    // ---- slide background ----------------------------------------------------

    /// The slide background colour, and the leading full-slide solid boxes that
    /// it replaces (not drawn).
    fn background(&self, order: &[usize]) -> (Option<Rgba>, Vec<usize>) {
        // The top-most box covering the whole slide with a background, else the root's.
        let cover = order.iter().rev().copied().find(|&i| i != 0 && self.is_cover(self.node(i)) && self.paints_background(self.node(i)));
        // (A root gradient is drawn as a picture instead and sets no colour.)
        let color = match cover {
            Some(i) => self.background_color_of(self.node(i)),
            None => css::color(self.node(0).style("background-color")).filter(|c| !c.is_transparent()).map(unpremultiply),
        };
        let mut removed = Vec::new();
        // Leading full-slide solid boxes (in paint order, skipping boxes that
        // draw nothing) are dropped: the slide background replaces them.
        for &i in order.iter().skip(1) {
            let n = self.node(i);
            if self.is_cover(n) && self.solid_only(n) {
                removed.push(i);
            } else if !self.draws_nothing(n) {
                break;
            }
        }
        (color, removed)
    }

    #[allow(clippy::unused_self)] // method for symmetry with the other box queries
    fn paints_background(&self, n: &Node) -> bool {
        css::color(n.style("background-color")).is_some_and(|c| !c.is_transparent())
            || css::gradient(n.style("background-image")).is_some()
    }

    /// Background colour as export-core reports it: the colour read back from
    /// a transparent canvas (premultiplied 8-bit), alpha dropped; the first
    /// stop of a gradient.
    #[allow(clippy::unused_self)] // method for symmetry with the other box queries
    fn background_color_of(&self, n: &Node) -> Option<Rgba> {
        if let Some(c) = css::color(n.style("background-color")).filter(|c| !c.is_transparent()) {
            return Some(unpremultiply(c));
        }
        css::gradient(n.style("background-image")).and_then(|g| g.stops().first().map(|s| unpremultiply(s.color)))
    }

    /// A box with no background, border or shadow.
    pub(crate) fn draws_nothing_box(&self, n: &Node) -> bool {
        !self.paints_background(n) && !has_border(n) && n.style("box-shadow") == "none"
    }

    fn draws_nothing(&self, n: &Node) -> bool {
        !self.paints_background(n)
            && !has_border(n)
            && n.style("box-shadow") == "none"
            && n.content.is_none()
            && !text::has_inline_text(self.s, n)
    }

    #[allow(clippy::unused_self)] // method for symmetry with the other box queries
    fn is_cover(&self, n: &Node) -> bool {
        let r = n.rect;
        r.x <= 0.0 && r.y <= 0.0 && r.right() >= SLIDE_W && r.bottom() >= SLIDE_H
    }

    /// A box that draws nothing but a solid background colour.
    fn solid_only(&self, n: &Node) -> bool {
        css::color(n.style("background-color")).is_some_and(|c| !c.is_transparent())
            && n.style("background-image") == "none"
            && !has_border(n)
            && n.style("box-shadow") == "none"
            && !text::has_inline_text(self.s, n)
            && n.content.is_none()
    }

    // ---- per node -----------------------------------------------------------

    fn node_shapes(&mut self, i: usize) {
        let n = self.node(i);
        let display = n.style("display");
        if display == "contents" {
            return;
        }
        // Atomic rasters: tables, vertical writing modes.
        if n.tag == "table" || n.style("writing-mode") != "horizontal-tb" {
            self.consume_subtree(i);
            if let Some(clip) = clip_to_slide(n.rect) {
                self.raster(i, clip, RasterMode::Element);
            }
            return;
        }
        // A box drawn by an inline SVG backdrop with text on it: export-core
        // captures the whole box as one picture.
        if i > 0 && self.svg_backdrop_with_text(i) {
            self.consume_subtree(i);
            if let Some(clip) = clip_to_slide(n.rect) {
                self.raster(i, clip, RasterMode::Element);
            }
            return;
        }
        // An image inside transformed boxes: the outermost transformed
        // ancestor is captured whole, as export-core does.
        if matches!(n.content, Some(Content::Image { .. } | Content::Svg { .. }))
            && !broken_image(n)
            && n.matrix.is_some()
            && let Some(k) = self.outer_transformed_ancestor(i)
        {
            self.consume_subtree(k);
            if let Some(v) = intersect(SLIDE, self.node(k).rect) {
                self.raster(k, v, RasterMode::Element);
            }
            return;
        }
        // Partly clipped (by the slide or the nearest overflow ancestor): the
        // visible part of the element as a picture.
        if n.content.is_some()
            && let Some(v) = self.clipped(i)
        {
            self.raster(i, v, RasterMode::Element);
            return;
        }
        match &n.content {
            Some(Content::Image { .. }) => return self.image(i),
            Some(Content::Svg { markup }) => return self.svg(i, markup),
            Some(Content::Canvas { chart, .. }) => {
                if let Some(c) = chart
                    && self.options.native_charts
                    && let Some(model) = chart::chart_model(self, i, c)
                {
                    self.shapes.push(model);
                    return;
                }
                if let Some(clip) = clip_to_slide(n.rect) {
                    self.raster(i, clip, RasterMode::Element);
                }
                return;
            }
            Some(Content::Embed { .. }) => {
                if let Some(clip) = clip_to_slide(n.rect) {
                    self.raster(i, clip, RasterMode::Element);
                }
                return;
            }
            None => {}
        }
        if n.tag == "hr" {
            return self.hr(i);
        }
        if matches!(n.tag.as_str(), "ul" | "ol") {
            self.consume_subtree(i);
            return text::list(self, i);
        }
        let owner = text::has_inline_text(self.s, n);
        if owner {
            return text::text_box(self, i);
        }
        self.box_shape(i, None);
    }

    /// Draw `shape` once node `i`'s subtree has been drawn.
    pub(crate) fn defer(&mut self, i: usize, shape: Value) {
        let mut last = i;
        let mut stack = vec![i];
        while let Some(k) = stack.pop() {
            last = last.max(k);
            stack.extend(self.node(k).element_children());
        }
        self.deferred.push((last, shape));
    }

    fn flush_deferred(&mut self, at: Option<usize>) {
        let mut k = 0;
        while k < self.deferred.len() {
            if at.is_none_or(|j| j >= self.deferred[k].0) {
                let (_, shape) = self.deferred.remove(k);
                self.shapes.push(shape);
            } else {
                k += 1;
            }
        }
    }

    pub(crate) fn consume_subtree(&mut self, i: usize) {
        let mut stack = vec![i];
        while let Some(k) = stack.pop() {
            self.consumed[k] = true;
            stack.extend(self.node(k).element_children());
        }
    }

    /// The visible part of node `i` when it is partly (not wholly) clipped by
    /// the slide or by its nearest overflow-clipping ancestor.
    pub(crate) fn clipped(&self, i: usize) -> Option<Rect> {
        self.clip_info(i).map(|(r, _)| r)
    }

    /// [`Self::clipped`], and whether an overflow ancestor (not only the slide) cuts it.
    pub(crate) fn clip_info(&self, i: usize) -> Option<(Rect, bool)> {
        let r = self.node(i).rect;
        let ancestor = self.ancestor_clip(i);
        let clip = match ancestor {
            Some(c) => intersect(SLIDE, c)?,
            None => SLIDE,
        };
        if contains(clip, r, 0.5) {
            return None;
        }
        let by_ancestor = ancestor.is_some_and(|c| !contains(c, r, 0.5));
        intersect(clip, r).map(|v| (v, by_ancestor))
    }

    /// Rotation of node `i` in degrees, when its accumulated transform is a
    /// pure rotation that comes from a `transform` (export-core ignores the
    /// individual `rotate` property and uses the bounding box).
    pub(crate) fn rotation(&self, i: usize) -> Option<f64> {
        let mut k = Some(i);
        let mut by_transform = false;
        while let Some(j) = k {
            if self.node(j).style("transform") != "none" {
                by_transform = true;
                break;
            }
            k = self.node(j).parent;
        }
        if !by_transform {
            return None;
        }
        rotation_of(self.node(i))
    }

    /// Node `i` has a child `div` holding only an `<svg>` that fills `i`, and
    /// text somewhere below it.
    fn svg_backdrop_with_text(&self, i: usize) -> bool {
        let n = self.node(i);
        let near = |a: f64, b: f64| (a - b).abs() < 1.0;
        let backdrop = n.element_children().any(|c| {
            let w = self.node(c);
            let only: Vec<usize> = w.element_children().collect();
            w.tag == "div"
                && w.children.len() == 1
                && only.len() == 1
                && self.node(only[0]).tag == "svg"
                && near(w.rect.w, n.rect.w)
                && near(w.rect.h, n.rect.h)
        });
        backdrop && self.subtree_has_text(i)
    }

    fn subtree_has_text(&self, i: usize) -> bool {
        self.node(i).children.iter().any(|c| match c {
            crate::snapshot::Child::Text(t) => !t.text.trim().is_empty(),
            crate::snapshot::Child::Element(e) => self.subtree_has_text(*e),
        })
    }

    /// The outermost ancestor (below the slide root) with its own transform.
    fn outer_transformed_ancestor(&self, i: usize) -> Option<usize> {
        let mut found = None;
        let mut p = self.node(i).parent;
        while let Some(k) = p {
            if k == 0 {
                break;
            }
            let a = self.node(k);
            if ["transform", "rotate", "scale"].iter().any(|t| a.style(t) != "none") {
                found = Some(k);
            }
            p = a.parent;
        }
        found
    }

    /// Whether an SVG image lies (within 1 px) exactly over an earlier image
    /// whose parent is cut by a `clip-path`: export-core drops such overlays
    /// (tints drawn over clipped photo frames).
    fn covers_clip_path_image(&self, i: usize) -> bool {
        let r = self.node(i).rect;
        let near = |a: f64, b: f64| (a - b).abs() <= 1.0;
        (0..i).rev().any(|k| {
            let m = self.node(k);
            matches!(m.content, Some(Content::Image { .. }))
                && near(m.rect.x, r.x)
                && near(m.rect.y, r.y)
                && near(m.rect.w, r.w)
                && near(m.rect.h, r.h)
                && m.parent.is_some_and(|p| self.node(p).style("clip-path") != "none")
        })
    }

    /// Whether an ancestor is cut by a `clip-path`.
    fn ancestor_clip_path(&self, i: usize) -> bool {
        let mut p = self.node(i).parent;
        while let Some(k) = p {
            if self.node(k).style("clip-path") != "none" {
                return true;
            }
            p = self.node(k).parent;
        }
        false
    }

    /// The padding box of the nearest ancestor that clips overflow (export-core
    /// only looks at the nearest one).
    fn ancestor_clip(&self, i: usize) -> Option<Rect> {
        let mut p = self.node(i).parent;
        while let Some(k) = p {
            if k == 0 {
                return None;
            }
            let a = self.node(k);
            if clips(a) {
                return Some(padding_box(a));
            }
            p = a.parent;
        }
        None
    }

    pub(crate) fn raster(&mut self, node: usize, clip: Rect, mode: RasterMode) -> String {
        let key = format!("raster/s{}-n{}-{}.png", self.index, node, self.out.rasters.len());
        self.out.rasters.push(RasterRequest { key: key.clone(), slide: self.index, node, clip, mode, unfaded: false });
        self.shapes.push(json!({
            "shape_type": "picture",
            "position": pos(clip),
            "clip": true,
            "object_fit": { "fit": "fill" },
            "picture": { "is_network": false, "path": key },
        }));
        key
    }

    pub(crate) fn asset(&mut self, ext: &str, bytes: Vec<u8>) -> String {
        let key = format!("asset/{}.{ext}", self.out.assets.len());
        self.out.assets.push(Asset { key: key.clone(), bytes });
        key
    }

    // ---- boxes -----------------------------------------------------------------

    /// Fill of a box: the background colour, alpha = cumulative opacity when
    /// below 1, else the colour's alpha.
    pub(crate) fn fill(&self, i: usize) -> Option<Value> {
        let n = self.node(i);
        let op = self.opacity[i];
        if let Some(g) = css::gradient(n.style("background-image"))
            && let Some(v) = gradient_fill(&g)
        {
            let mut v = v;
            if op < 1.0 {
                v["opacity"] = json!(op);
            }
            return Some(v);
        }
        let c = css::color(n.style("background-color")).filter(|c| !c.is_transparent())?;
        let alpha = if op < 1.0 { op } else { c.a };
        // Translucent colours come back from an 8-bit premultiplied round trip.
        let c = unpremultiply(c);
        let mut f = json!({ "color": c.hex() });
        if alpha < 1.0 {
            f["opacity"] = json!(alpha);
        }
        Some(f)
    }

    /// Whether the background needs a picture: a gradient the model cannot
    /// express, or several layers.
    #[allow(clippy::unused_self)] // method for symmetry with the other box queries
    fn background_needs_raster(&self, n: &Node) -> bool {
        let img = n.style("background-image");
        if img == "none" {
            return false;
        }
        let layers = css::split_top(img, ',');
        let _ = layers;
        match css::gradient(img) {
            Some(g) => {
                gradient_fill(&g).is_none()
                    || css::color(n.style("background-color")).is_some_and(|c| !c.is_transparent())
            }
            None => css::url(img).is_none(),
        }
    }

    /// A uniform border as a stroke.
    pub(crate) fn stroke(&self, i: usize) -> Option<Value> {
        let n = self.node(i);
        let b = uniform_border(n)?;
        let c = css::color(&b.color)?;
        if c.is_transparent() || b.width <= 0.0 {
            return None;
        }
        // Element opacity does not reach the stroke (only the fill).
        let mut s = json!({ "color": c.hex(), "thickness": b.width });
        if c.a < 1.0 {
            s["opacity"] = json!(c.a);
        }
        match b.style.as_str() {
            "dashed" => s["dash"] = json!("dash"),
            "dotted" => s["dash"] = json!("sysDot"),
            _ => {}
        }
        Some(s)
    }

    /// The first outer `box-shadow` layer.
    pub(crate) fn shadow(&self, i: usize) -> Option<Value> {
        let n = self.node(i);
        let l = css::shadows(n.style("box-shadow")).into_iter().next().filter(|l| !l.inset)?;
        if l.color.is_transparent() {
            return None;
        }
        let angle = if l.x == 0.0 && l.y == 0.0 { 0.0 } else { l.y.atan2(l.x).to_degrees().rem_euclid(360.0) };
        Some(json!({
            "radius": l.blur + l.spread,
            "offset": l.x.hypot(l.y),
            "color": l.color.hex(),
            "opacity": l.color.a,
            "angle": angle,
        }))
    }

    /// Model geometry kind for a box: plain, rounded (MSO type 5), ellipse
    /// (type 9) or per-corner radii.
    #[allow(clippy::unused_self)] // method for symmetry with the other box queries
    pub(crate) fn geometry(&self, n: &Node, w: f64, h: f64) -> (Option<i64>, Option<f64>, Option<[f64; 4]>) {
        let radii = corner_radii(n);
        if radii.iter().all(|r| *r <= 0.0) {
            return (None, None, None);
        }
        if radii.iter().all(|r| (r - radii[0]).abs() < 1e-6) {
            let r = radii[0];
            // Squareness is judged on the layout size (a scaled box's
            // bounding box carries float noise).
            let (sw, sh) = if n.size.w > 0.0 && n.size.h > 0.0 { (n.size.w, n.size.h) } else { (w, h) };
            if (sw - sh).abs() < 1e-6 && r >= sw / 2.0 - 1e-6 {
                return (Some(9), None, None);
            }
            return (Some(5), Some(r), None);
        }
        (None, None, Some(radii))
    }

    /// A plain box (no text of its own). `text` adds paragraphs to it.
    pub(crate) fn box_shape(&mut self, i: usize, _text: Option<()>) {
        let n = self.node(i);
        let rect = n.rect;
        // Partly clipped: the visible part as a picture.
        if let Some(v) = self.clipped(i) {
            // Inside a scaled/skewed box, export-core captures the clipped
            // box with its contents.
            if n.matrix.is_some() && self.rotation(i).is_none() {
                self.consume_subtree(i);
                self.raster(i, v, RasterMode::Element);
            } else if !self.draws_nothing_box(n) {
                self.raster(i, v, RasterMode::Background);
            }
            return;
        }
        if (n.style("clip-path") != "none" || n.style("mask-image") != "none") && !self.draws_nothing_box(n) {
            if let Some(v) = intersect(SLIDE, rect) {
                self.raster(i, v, RasterMode::Background);
            }
            return;
        }
        if n.style("filter") != "none" && self.paints_background(n) {
            let r = filter_extent(n);
            self.raster(i, r, RasterMode::Background);
            return;
        }
        if let Some(url) = css::url(n.style("background-image"))
            && css::gradient(n.style("background-image")).is_none()
        {
            self.background_image(i, &url);
            return;
        }
        let inset = css::shadows(n.style("box-shadow")).iter().any(|l| l.inset);
        if self.background_needs_raster(n) || inset || border_needs_raster(n) {
            self.raster(i, rect, RasterMode::Background);
            return;
        }
        let fill = self.fill(i);
        let stroke = self.stroke(i);
        let shadow = self.shadow(i);
        if fill.is_some() || stroke.is_some() || shadow.is_some() {
            let shape = self.autoshape(i, rect, fill, stroke, shadow);
            self.shapes.push(shape);
        }
        self.side_borders(i);
    }

    /// An auto shape for node `i` at `rect` (rotation from its transform).
    pub(crate) fn autoshape(&self, i: usize, rect: Rect, fill: Option<Value>, stroke: Option<Value>, shadow: Option<Value>) -> Value {
        let n = self.node(i);
        // A rotated box keeps its own size; other transforms use the bounding box.
        let (w, h) = if self.rotation(i).is_some() { (n.size.w, n.size.h) } else { (rect.w, rect.h) };
        let (position, rotation) = self.placed(i, w, h);
        let mut m = Map::new();
        m.insert("shape_type".into(), json!("autoshape"));
        let (kind, radius, corners) = self.geometry(n, w, h);
        if let Some(k) = kind {
            m.insert("type".into(), json!(k));
        }
        if let Some(r) = radius {
            m.insert("border_radius".into(), json!(r));
        }
        if let Some(c) = corners {
            m.insert("corner_radii".into(), json!(c));
        }
        m.insert("position".into(), position);
        if let Some(r) = rotation {
            m.insert("rotation".into(), json!(r));
        }
        if let Some(f) = fill {
            m.insert("fill".into(), f);
        }
        if let Some(s) = stroke {
            m.insert("stroke".into(), s);
        }
        if let Some(s) = shadow {
            m.insert("shadow".into(), s);
        }
        m.insert("text_wrap".into(), json!(true));
        Value::Object(m)
    }

    /// Position (and rotation) of node `i` drawn with size `w` × `h`.
    ///
    /// A pure rotation keeps the unrotated size and gets `rotation` (whole
    /// degrees); the box is centred like export-core does it, from the AABB:
    /// `x = aabb.x + (aabb_w(θ) - w) / 2` with `aabb_w` the AABB width of the
    /// element's own size at the rounded angle. Other transforms use the AABB.
    pub(crate) fn placed(&self, i: usize, w: f64, h: f64) -> (Value, Option<f64>) {
        let n = self.node(i);
        let r = n.rect;
        match self.rotation(i) {
            Some(deg) => {
                let rounded = deg.round();
                let t = rounded.to_radians();
                let (c, s) = (t.cos().abs(), t.sin().abs());
                let (ow, oh) = (n.size.w, n.size.h);
                let aw = ow * c + oh * s;
                let ah = ow * s + oh * c;
                let x = r.x + (aw - w) / 2.0;
                let y = r.y + (ah - h) / 2.0;
                let rot = rounded.rem_euclid(360.0);
                (json!({ "left": x, "top": y, "width": w, "height": h }), (rot != 0.0).then_some(rot))
            }
            None => (json!({ "left": r.x, "top": r.y, "width": w, "height": h }), None),
        }
    }

    /// Single-side borders as connectors (top, right, bottom, left).
    pub(crate) fn side_borders(&mut self, i: usize) {
        let n = self.node(i);
        if uniform_border(n).is_some() {
            return;
        }
        let r = n.rect;
        let op = self.opacity[i];
        for side in ["top", "right", "bottom", "left"] {
            let w = css::px(n.style(&format!("border-{side}-width")));
            let style = n.style(&format!("border-{side}-style"));
            if w <= 0.0 || matches!(style, "none" | "hidden") {
                continue;
            }
            let Some(c) = css::color(n.style(&format!("border-{side}-color"))).filter(|c| !c.is_transparent()) else {
                continue;
            };
            let position = match side {
                "top" => json!({ "left": r.x, "top": r.y + w / 2.0, "width": r.w, "height": 0.0 }),
                "bottom" => json!({ "left": r.x, "top": r.bottom() - w / 2.0, "width": r.w, "height": 0.0 }),
                "left" => json!({ "left": r.x + w / 2.0, "top": r.y, "width": 0.0, "height": r.h }),
                _ => json!({ "left": r.right() - w / 2.0, "top": r.y, "width": 0.0, "height": r.h }),
            };
            let alpha = if op < 1.0 { op * c.a } else { c.a };
            self.shapes.push(json!({
                "shape_type": "connector", "position": position, "thickness": w,
                "color": c.hex(), "opacity": alpha,
            }));
        }
    }

    fn hr(&mut self, i: usize) {
        let n = self.node(i);
        let w = css::px(n.style("border-top-width"));
        let c = css::color(n.style("border-top-color")).unwrap_or(Rgba::BLACK);
        self.shapes.push(json!({
            "shape_type": "connector", "position": pos(n.rect), "thickness": w,
            "color": c.hex(), "opacity": c.a * self.opacity[i],
        }));
    }

    fn background_image(&mut self, i: usize, url: &str) {
        let n = self.node(i);
        let mut pic = json!({
            "shape_type": "picture",
            "position": pos(n.rect),
            "clip": true,
            "object_fit": { "fit": "fill" },
            "picture": self.picture_source(url),
        });
        let radii = corner_radii(n);
        if radii.iter().any(|r| *r > 0.0) {
            pic["border_radius"] = json!(radii);
        }
        self.shapes.push(pic);
    }

    pub(crate) fn picture_source(&mut self, src: &str) -> Value {
        if let Some(data) = src.strip_prefix("data:") {
            if let Some((meta, payload)) = data.split_once(',') {
                let ext = if meta.contains("svg") {
                    "svg"
                } else if meta.contains("jpeg") || meta.contains("jpg") {
                    "jpg"
                } else {
                    "png"
                };
                let bytes = if meta.ends_with(";base64") { base64_decode(payload) } else { Some(percent_decode(payload)) };
                if let Some(b) = bytes {
                    let key = self.asset(ext, b);
                    return json!({ "is_network": false, "path": key });
                }
            }
            return json!({ "is_network": false, "path": "" });
        }
        let network = src.starts_with("http://") || src.starts_with("https://");
        json!({ "is_network": network, "path": src })
    }

    // ---- images and SVG ----------------------------------------------------------

    /// A faded SVG file: export-core draws it as a styled (rasterised)
    /// picture; the capture carries the opacity.
    fn faded_svg(&mut self, i: usize, src: &str) {
        let n = self.node(i);
        let rect = n.rect;
        // Only the image's own opacity goes through the styled path; a
        // faded ancestor is simply captured.
        let own = n.style("opacity").trim().parse::<f64>().is_ok_and(|o| o < 1.0);
        // A rotated one is drawn unrotated in its own box (the writer's
        // styled path drops rotation), captured without its transform.
        let rotated = own && n.style("transform") != "none" && self.rotation(i).is_some();
        let box_rect = if rotated {
            let (p, _) = self.placed(i, n.size.w, n.size.h);
            let f = |k: &str| p[k].as_f64().unwrap_or(0.0);
            Rect { x: f("left"), y: f("top"), w: f("width"), h: f("height") }
        } else {
            rect
        };
        if let Some(v) = clip_to_slide(box_rect) {
            self.raster(i, v, RasterMode::Element);
            if !own {
                return;
            }
            if let Some(r) = self.out.rasters.last_mut() {
                r.unfaded = true;
                let key = r.key.clone();
                self.out.faded_svgs.push((key, src.to_owned()));
            }
            if let Some(Value::Object(pic)) = self.shapes.last_mut() {
                pic.insert("opacity".into(), json!(self.opacity[i]));
            }
        }
    }

    fn image(&mut self, i: usize) {
        let n = self.node(i);
        let Some(Content::Image { src, .. }) = &n.content else { return };
        if src.is_empty() || src.starts_with("data:image/svg") {
            return;
        }
        if broken_image(n) {
            return;
        }
        let rect = n.rect;
        let path = src.split(['?', '#']).next().unwrap_or("");
        if path.to_ascii_lowercase().ends_with(".svg") && self.covers_clip_path_image(i) {
            return;
        }
        if self.opacity[i] < 1.0 && path.to_ascii_lowercase().ends_with(".svg") {
            self.faded_svg(i, src);
            return;
        }
        let shadow = css::shadows(n.style("box-shadow")).into_iter().find(|l| !l.inset && !l.color.is_transparent());
        if let Some(l) = shadow {
            let e = 2.0 * l.blur + l.spread;
            let s = Rect { x: rect.x + l.x - e, y: rect.y + l.y - e, w: rect.w + 2.0 * e, h: rect.h + 2.0 * e };
            let u = union(rect, s);
            if let Some(v) = clip_to_slide(u) {
                self.raster(i, v, RasterMode::Element);
            }
            return;
        }
        let linear = n.matrix;
        // A rotated, object-fitted image keeps its rotation on the picture; the
        // writer then draws it through its styled-picture path (unrotated box).
        let fitted_rotation = self.rotation(i).filter(|_| matches!(n.style("object-fit"), "cover" | "contain"));
        if (fitted_rotation.is_none() && (self.rotation(i).is_some() || linear.is_some()))
            || n.style("filter") != "none"
            || n.style("clip-path") != "none"
            || self.ancestor_clip_path(i)
        {
            if let Some(v) = clip_to_slide(rect) {
                self.raster(i, v, RasterMode::Element);
            }
            return;
        }
        let source = self.picture_source(src);
        let mut pic = Map::new();
        pic.insert("shape_type".into(), json!("picture"));
        if fitted_rotation.is_some() {
            let (mut position, rot) = self.placed(i, n.size.w, n.size.h);
            // export-core pins the box's top-left corner inside the slide.
            for k in ["left", "top"] {
                if position[k].as_f64().is_some_and(|v| v < 0.0) {
                    position[k] = json!(0.0);
                }
            }
            pic.insert("position".into(), position);
            if let Some(r) = rot {
                pic.insert("rotation".into(), json!(r));
            }
        } else {
            pic.insert("position".into(), pos(rect));
        }
        pic.insert("clip".into(), json!(true));
        let fit = match n.style("object-fit") {
            "cover" => "cover",
            "contain" => "contain",
            _ => "fill",
        };
        let mut of = json!({ "fit": fit });
        if fit != "fill" {
            of["position"] = json!(object_position_percent(n));
        }
        pic.insert("object_fit".into(), of);
        pic.insert("picture".into(), source);
        let mut radii = corner_radii(n);
        if radii.iter().all(|r| *r <= 0.0)
            && let Some(r) = self.clipping_radius(i)
        {
            radii = r;
        }
        if radii.iter().any(|r| *r > 0.0) {
            pic.insert("border_radius".into(), json!(radii));
        }
        if self.opacity[i] < 1.0 {
            pic.insert("opacity".into(), json!(self.opacity[i]));
        }
        if let Some(s) = self.stroke(i) {
            pic.insert("stroke".into(), s);
        }
        self.shapes.push(Value::Object(pic));
    }

    /// Radii of an overflow-clipping ancestor whose box the image fills.
    fn clipping_radius(&self, i: usize) -> Option<[f64; 4]> {
        let rect = self.node(i).rect;
        let mut p = self.node(i).parent;
        while let Some(k) = p {
            if k == 0 {
                return None;
            }
            let a = self.node(k);
            if clips(a) {
                let r = corner_radii(a);
                if r.iter().any(|v| *v > 0.0) && contains(rect, padding_box(a), 0.5) {
                    return Some(r);
                }
                return None;
            }
            p = a.parent;
        }
        None
    }

    fn svg(&mut self, i: usize, markup: &str) {
        let n = self.node(i);
        let rect = n.rect;
        if let Some(deg) = self.rotation(i) {
            // Rotated SVGs go through the styled-picture path, unrotated at their box.
            let key = format!("raster/s{}-n{}-{}.png", self.index, i, self.out.rasters.len());
            self.out.rasters.push(RasterRequest { key: key.clone(), slide: self.index, node: i, clip: rect, mode: RasterMode::Element, unfaded: false });
            let size = n.size;
            let (c, _) = ((rect.x + rect.w / 2.0), 0);
            let position = json!({ "left": c - size.w / 2.0, "top": rect.y + rect.h / 2.0 - size.h / 2.0, "width": size.w, "height": size.h });
            self.shapes.push(json!({
                "shape_type": "picture", "position": position, "clip": true, "rotation": deg.round(),
                "object_fit": { "fit": "fill" }, "picture": { "is_network": false, "path": key },
            }));
            return;
        }
        let markup = with_svg_namespace(markup);
        let key = self.asset("svg", markup.into_bytes());
        let color = css::color(n.style("color")).unwrap_or(Rgba::BLACK);
        let mut pic = json!({
            "shape_type": "picture", "position": pos(rect), "clip": true,
            "object_fit": { "fit": "contain" },
            "picture": { "is_network": false, "path": key, "svg_color": color.hex() },
        });
        if self.opacity[i] < 1.0 {
            pic["opacity"] = json!(self.opacity[i]);
        }
        self.shapes.push(pic);
    }
}

// ---- helpers ------------------------------------------------------------------

/// `object-position` with lengths turned into percentages of the free space
/// (the writer understands keywords and percentages).
fn object_position_percent(n: &Node) -> String {
    let op = n.style("object-position");
    if !op.contains("px") {
        return op.to_owned();
    }
    let Some(Content::Image { natural_width: iw, natural_height: ih, .. }) = &n.content else {
        return op.to_owned();
    };
    let (iw, ih) = (iw.max(1.0), ih.max(1.0));
    let (w, h) = (n.size.w, n.size.h);
    let scale = if n.style("object-fit") == "contain" { (w / iw).min(h / ih) } else { (w / iw).max(h / ih) };
    let free = [w - iw * scale, h - ih * scale];
    let parts: Vec<&str> = op.split_whitespace().collect();
    let out: Vec<String> = parts
        .iter()
        .take(2)
        .enumerate()
        .map(|(k, t)| {
            if t.ends_with("px") {
                let f = free[k.min(1)];
                let p = if f.abs() < 1e-9 { 50.0 } else { css::px(t) / f * 100.0 };
                format!("{p}%")
            } else {
                (*t).to_owned()
            }
        })
        .collect();
    out.join(" ")
}

pub(crate) fn pos(r: Rect) -> Value {
    json!({ "left": r.x, "top": r.y, "width": r.w, "height": r.h })
}

fn unpremultiply(c: Rgba) -> Rgba {
    if c.a >= 1.0 {
        return c;
    }
    let a8 = (c.a * 255.0).round();
    if a8 <= 0.0 {
        return Rgba { a: 0.0, ..c };
    }
    let f = |v: f64| {
        let p = (v * a8 / 255.0).round();
        (p * 255.0 / a8).round().min(255.0)
    };
    Rgba { r: f(c.r), g: f(c.g), b: f(c.b), a: c.a }
}

pub(crate) fn has_border(n: &Node) -> bool {
    ["top", "right", "bottom", "left"].iter().any(|s| {
        css::px(n.style(&format!("border-{s}-width"))) > 0.0
            && !matches!(n.style(&format!("border-{s}-style")), "none" | "hidden")
    })
}

pub(crate) struct Border {
    pub width: f64,
    pub style: String,
    pub color: String,
}

/// The border when all four sides are drawn identically.
pub(crate) fn uniform_border(n: &Node) -> Option<Border> {
    let side = |s: &str| {
        (
            css::px(n.style(&format!("border-{s}-width"))),
            n.style(&format!("border-{s}-style")).to_owned(),
            n.style(&format!("border-{s}-color")).to_owned(),
        )
    };
    let t = side("top");
    if t.0 <= 0.0 || matches!(t.1.as_str(), "none" | "hidden") {
        return None;
    }
    for s in ["right", "bottom", "left"] {
        if side(s) != t {
            return None;
        }
    }
    Some(Border { width: t.0, style: t.1, color: t.2 })
}

/// Non-uniform borders that are not single lines (radius, or differing widths on all sides).
fn border_needs_raster(n: &Node) -> bool {
    if !has_border(n) || uniform_border(n).is_some() {
        return false;
    }
    let drawn: Vec<f64> = ["top", "right", "bottom", "left"]
        .iter()
        .filter(|s| !matches!(n.style(&format!("border-{s}-style")), "none" | "hidden"))
        .map(|s| css::px(n.style(&format!("border-{s}-width"))))
        .filter(|w| *w > 0.0)
        .collect();
    corner_radii(n).iter().any(|r| *r > 0.0) || drawn.len() == 4
}

/// Corner radii (tl, tr, br, bl) in px; percentages resolve against the shorter side.
pub(crate) fn corner_radii(n: &Node) -> [f64; 4] {
    let basis = n.size.w.min(n.size.h);
    ["top-left", "top-right", "bottom-right", "bottom-left"].map(|c| {
        let v = n.style(&format!("border-{c}-radius"));
        let first = v.split_whitespace().next().unwrap_or("0px");
        css::length(first, basis)
    })
}

pub(crate) fn clips(n: &Node) -> bool {
    !matches!(n.style("overflow-x"), "visible") || !matches!(n.style("overflow-y"), "visible")
}

fn padding_box(n: &Node) -> Rect {
    let r = n.rect;
    let (t, rt, b, l) = (
        css::px(n.style("border-top-width")),
        css::px(n.style("border-right-width")),
        css::px(n.style("border-bottom-width")),
        css::px(n.style("border-left-width")),
    );
    Rect { x: r.x + l, y: r.y + t, w: (r.w - l - rt).max(0.0), h: (r.h - t - b).max(0.0) }
}

fn contains(outer: Rect, inner: Rect, tol: f64) -> bool {
    inner.x >= outer.x - tol && inner.y >= outer.y - tol && inner.right() <= outer.right() + tol && inner.bottom() <= outer.bottom() + tol
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let r = a.right().min(b.right());
    let bt = a.bottom().min(b.bottom());
    (r > x && bt > y).then_some(Rect { x, y, w: r - x, h: bt - y })
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect { x, y, w: a.right().max(b.right()) - x, h: a.bottom().max(b.bottom()) - y }
}

const SLIDE: Rect = Rect { x: 0.0, y: 0.0, w: SLIDE_W, h: SLIDE_H };

fn clip_to_slide(r: Rect) -> Option<Rect> {
    intersect(SLIDE, r)
}

fn filter_extent(n: &Node) -> Rect {
    let f = n.style("filter");
    let blur = f
        .split("blur(")
        .nth(1)
        .and_then(|r| r.split(')').next())
        .map_or(0.0, css::px);
    let e = blur * 3.0;
    let r = n.rect;
    Rect { x: r.x - e, y: r.y - e, w: r.w + 2.0 * e, h: r.h + 2.0 * e }
}

/// Rotation in degrees when the accumulated transform is a pure rotation.
pub(crate) fn rotation_of(n: &Node) -> Option<f64> {
    let [a, b, c, d] = n.matrix?;
    let sx = a.hypot(b);
    let sy = c.hypot(d);
    let dot = a * c + b * d;
    if (sx - 1.0).abs() > 1e-4 || (sy - 1.0).abs() > 1e-4 || dot.abs() > 1e-4 || a * d - b * c < 0.0 {
        return None;
    }
    let deg = b.atan2(a).to_degrees();
    (deg.abs() > 1e-9).then_some(deg)
}

fn gradient_fill(g: &css::Gradient) -> Option<Value> {
    let stops = g.stops();
    if stops.len() < 2 || stops.iter().any(|s| s.color.a < 1.0) {
        return None;
    }
    let positions = css::resolved_positions(stops);
    let st: Vec<Value> = stops
        .iter()
        .zip(positions)
        .map(|(s, p)| json!({ "position": p, "color": s.color.hex() }))
        .collect();
    match g {
        css::Gradient::Linear { angle, .. } => Some(json!({ "color": stops[0].color.hex(), "gradient": { "angle": angle - 90.0, "stops": st } })),
        css::Gradient::Radial { prelude, .. } => {
            let p = prelude.trim();
            if !(p.is_empty() || p == "circle" || p == "circle at center" || p == "circle at 50% 50%") {
                return None;
            }
            Some(json!({ "color": stops[0].color.hex(), "gradient": { "kind": "radial", "center": [50, 50], "stops": st } }))
        }
    }
}

fn with_svg_namespace(markup: &str) -> String {
    if markup.contains("xmlns=") {
        markup.to_owned()
    } else {
        markup.replacen("<svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"", 1)
    }
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            #[allow(clippy::cast_possible_truncation)]
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

#[allow(dead_code)]
fn text_children(n: &Node) -> impl Iterator<Item = &crate::snapshot::TextNode> {
    n.children.iter().filter_map(|c| match c {
        Child::Text(t) => Some(t),
        Child::Element(_) => None,
    })
}
