//! Native rendering of export snapshots (docs/export-design.md §5.2, §5.3, §6 S6).
//!
//! Input is the [`presenton_export::snapshot`] `BoxSnapshot` (the same schema the browser
//! and the native layout produce). Outputs:
//!
//! * [`pdf`]: a vector PDF (krilla): 960×540 pt pages, glyph runs in subset embedded fonts
//!   (selectable text), vector shapes, SVG, images, natively drawn charts; browser-printed
//!   pages of Smart slides are copied in for mixed decks ([`PdfPage::Pdf`]).
//! * [`raster`]: PNG at any scale (template previews, the PreviewSlide tool, PNG pictures
//!   requested by the PPTX mapper, see [`Renderer::render_request`]).
//! * [`chart`]: a Chart.js-compatible chart painter used by both.
//!
//! Text is shaped with parley (harfrust + ICU4X, bidi, per-cluster fallback), so CJK and
//! RTL scripts render with the fallback chain of [`fonts`].

// Graphics code converts constantly between the snapshot's f64 CSS px, f32 geometry and
// integer device pixels; every such value is bounded by slide/canvas sizes, so the
// numeric-cast lints are noise here. Painting code is also naturally written with short
// coordinate names (x, y, w, h, ...).
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::manual_midpoint,
    clippy::match_same_arms,
    clippy::single_match_else,
    clippy::type_complexity
)]

use std::sync::Arc;

use presenton_export::mapper::{RasterMode, RasterRequest};
use presenton_export::snapshot::SlideSnapshot;

pub mod budget;
pub mod chart;
pub mod effects;
pub mod fonts;
pub mod gradient;
pub mod image;
pub mod paint;
pub mod pdf;
pub mod raster;
pub mod resources;
pub mod scene;
pub mod shapes;
mod strokes;
pub mod svg;
mod svgeffects;
mod svgtext;
mod table;
pub mod text;
mod vertical;
mod woff;

pub use fonts::FontLibrary;
pub use resources::{DirResources, NoResources, Resources};
pub use scene::PaintMode;

use budget::Budget;
use paint::{Canvas, Color, Transform};
use raster::{GlyphCache, RasterCanvas};
use scene::Ctx;

/// Slide size in CSS px (1280×720) and page size in pt (960×540).
pub const SLIDE_WIDTH: f32 = 1280.0;
pub const SLIDE_HEIGHT: f32 = 720.0;
pub const PAGE_WIDTH_PT: f32 = 960.0;
pub const PAGE_HEIGHT_PT: f32 = 540.0;

/// Rendering errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid raster size {0}x{1}")]
    Size(u32, u32),
    #[error("the slide takes too much work to draw")]
    TooMuchWork,
    #[error("PNG encoding failed")]
    Png,
    #[error(transparent)]
    Pdf(#[from] pdf::PdfError),
}

/// One page of a PDF.
#[derive(Debug, Clone)]
pub enum PdfPage<'a> {
    /// Drawn natively from a snapshot.
    Slide(&'a SlideSnapshot),
    /// Page `page` (0-based) of a PDF printed elsewhere (the browser path), copied as is.
    Pdf { bytes: Arc<Vec<u8>>, page: usize },
}

/// A renderer: fonts, resources and caches shared by every slide of one export.
pub struct Renderer<'r> {
    ctx: Ctx<'r>,
    glyphs: GlyphCache,
    /// Work left for all pictures.
    work: u64,
    last_work: u64,
    /// Work one picture or page may take ([`budget::PICTURE`]).
    pub picture_work: u64,
    /// Page background drawn below every slide (white, as Chromium's print and screenshot).
    pub background: Option<Color>,
}

impl<'r> Renderer<'r> {
    #[must_use]
    pub fn new(fonts: FontLibrary, res: &'r dyn Resources) -> Self {
        Self {
            ctx: Ctx::new(fonts, res),
            glyphs: GlyphCache::default(),
            work: budget::RENDERER,
            last_work: 0,
            picture_work: budget::PICTURE,
            background: Some(Color::WHITE),
        }
    }

    /// Give the next picture its share of the work.
    fn begin(&mut self) {
        self.ctx.budget.refill(self.work.min(self.picture_work));
    }

    /// Work the last picture took, in the units of [`budget::PICTURE`].
    #[must_use]
    pub fn last_work(&self) -> u64 {
        self.last_work
    }

    /// Whether the picture was finished within its share.
    fn end(&mut self) -> Result<(), Error> {
        let share = self.work.min(self.picture_work);
        self.last_work = share - self.ctx.budget.left();
        self.work -= self.last_work;
        if self.ctx.budget.exhausted() { Err(Error::TooMuchWork) } else { Ok(()) }
    }

    /// Render a slide to a premultiplied RGBA pixmap at `scale` device px per CSS px.
    pub fn render_pixmap(
        &mut self,
        slide: &SlideSnapshot,
        scale: f32,
    ) -> Result<tiny_skia::Pixmap, Error> {
        let (w, h) = slide_size(slide);
        self.render_area(
            slide,
            PaintMode::Slide,
            (0.0, 0.0, w, h),
            scale,
            self.background,
        )
    }

    /// Render a slide to PNG bytes.
    pub fn render_png(&mut self, slide: &SlideSnapshot, scale: f32) -> Result<Vec<u8>, Error> {
        let pm = self.render_pixmap(slide, scale)?;
        raster::encode_png(&pm).ok_or(Error::Png)
    }

    /// Render a mapper [`RasterRequest`] (one node, clipped to `clip`) to PNG with a
    /// transparent background.
    pub fn render_request(
        &mut self,
        slide: &SlideSnapshot,
        req: &RasterRequest,
        scale: f32,
    ) -> Result<Vec<u8>, Error> {
        let c = req.clip;
        let mode = match req.mode {
            RasterMode::Element if req.unfaded => PaintMode::Unfaded {
                node: req.node,
                origin: (c.x as f32, c.y as f32),
            },
            RasterMode::Element => PaintMode::Subtree(req.node),
            RasterMode::Background => PaintMode::Background(req.node),
        };
        let pm = self.render_area(
            slide,
            mode,
            (c.x as f32, c.y as f32, c.w as f32, c.h as f32),
            scale,
            None,
        )?;
        raster::encode_png(&pm).ok_or(Error::Png)
    }

    fn render_area(
        &mut self,
        slide: &SlideSnapshot,
        mode: PaintMode,
        (x, y, w, h): (f32, f32, f32, f32),
        scale: f32,
        background: Option<Color>,
    ) -> Result<tiny_skia::Pixmap, Error> {
        let (pw, ph) = (
            (w * scale).round().max(1.0) as u32,
            (h * scale).round().max(1.0) as u32,
        );
        let base = Transform::from_scale(scale, scale).pre_translate(-x, -y);
        self.begin();
        let mut canvas = RasterCanvas::new(pw, ph, base, &mut self.glyphs, &self.ctx.budget)
            .ok_or_else(|| no_canvas(&self.ctx.budget, pw, ph))?;
        if let Some(bg) = background {
            canvas.clear(bg);
        }
        scene::paint_slide(&mut self.ctx, &mut canvas, slide, mode);
        let pixmap = canvas.finish();
        self.end()?;
        Ok(pixmap)
    }

    /// The fonts, with the faces read so far.
    #[must_use]
    pub fn into_fonts(self) -> FontLibrary {
        self.ctx.fonts
    }

    /// How wide a text of a canvas is drawn, in px.
    pub fn text_width(&mut self, text: &str, family: &str, size: f32, weight: f32, italic: bool) -> f32 {
        chart::text_width(&mut self.ctx, text, family, (size, weight, italic))
    }

    /// Render a chart configuration (Chart.js `{type, data, options}`) to PNG.
    pub fn chart_png(
        &mut self,
        config: &serde_json::Value,
        w: f32,
        h: f32,
        scale: f32,
    ) -> Result<Vec<u8>, Error> {
        let (pw, ph) = (
            (w * scale).round().max(1.0) as u32,
            (h * scale).round().max(1.0) as u32,
        );
        self.begin();
        let mut canvas = RasterCanvas::new(
            pw,
            ph,
            Transform::from_scale(scale, scale),
            &mut self.glyphs,
            &self.ctx.budget,
        )
        .ok_or_else(|| no_canvas(&self.ctx.budget, pw, ph))?;
        chart::paint(
            &mut self.ctx,
            &mut canvas,
            &chart::ChartConfig::from_config(config),
            w,
            h,
        );
        let pixmap = canvas.finish();
        self.end()?;
        raster::encode_png(&pixmap).ok_or(Error::Png)
    }

    /// Build a PDF from native slides and/or browser-printed pages, in order. Every page is
    /// 960×540 pt.
    pub fn render_pdf(&mut self, pages: &[PdfPage<'_>]) -> Result<Vec<u8>, Error> {
        let settings = krilla::SerializeSettings {
            compress_content_streams: true,
            ..krilla::SerializeSettings::default()
        };
        let mut doc = krilla::Document::new_with(settings);
        let mut res = pdf::PdfResources::default();
        let mut loaded: Vec<(Arc<Vec<u8>>, krilla::pdf::PdfDocument, usize)> = Vec::new();
        for page in pages {
            match page {
                PdfPage::Slide(slide) => {
                    let (w, h) = slide_size(slide);
                    let settings =
                        krilla::page::PageSettings::from_wh(PAGE_WIDTH_PT, PAGE_HEIGHT_PT)
                            .ok_or(Error::Size(PAGE_WIDTH_PT as u32, PAGE_HEIGHT_PT as u32))?;
                    let mut p = doc.start_page_with(settings);
                    let mut surface = p.surface();
                    let base = Transform::from_scale(PAGE_WIDTH_PT / w, PAGE_HEIGHT_PT / h);
                    self.begin();
                    let mut canvas = pdf::PdfCanvas::new(&mut surface, &mut res, base, &self.ctx.budget);
                    if let Some(bg) = self.background
                        && let Some(r) = paint::rect_path(0.0, 0.0, w, h)
                    {
                        canvas.fill_path(&r, &paint::Paint::Solid(bg), paint::FillRule::Winding);
                    }
                    scene::paint_slide(&mut self.ctx, &mut canvas, slide, PaintMode::Slide);
                    canvas.finish();
                    surface.finish();
                    p.finish();
                    self.end()?;
                }
                PdfPage::Pdf { bytes, page } => {
                    let idx = match loaded.iter().position(|(b, _, _)| Arc::ptr_eq(b, bytes)) {
                        Some(i) => i,
                        None => {
                            let (d, n) = pdf::load_pdf(bytes.as_ref().clone())?;
                            loaded.push((Arc::clone(bytes), d, n));
                            loaded.len() - 1
                        }
                    };
                    let (_, d, n) = &loaded[idx];
                    if *page >= *n {
                        return Err(pdf::PdfError::Embedded(format!("page {page} of {n}")).into());
                    }
                    doc.embed_pdf_pages(d, &[*page]);
                }
            }
        }
        doc.finish()
            .map_err(|e| pdf::PdfError::Serialize(format!("{e:?}")).into())
    }
}

fn no_canvas(budget: &Budget, w: u32, h: u32) -> Error {
    if budget.exhausted() { Error::TooMuchWork } else { Error::Size(w, h) }
}

fn slide_size(slide: &SlideSnapshot) -> (f32, f32) {
    let w = if slide.width > 0.0 {
        slide.width as f32
    } else {
        SLIDE_WIDTH
    };
    let h = if slide.height > 0.0 {
        slide.height as f32
    } else {
        SLIDE_HEIGHT
    };
    (w, h)
}
