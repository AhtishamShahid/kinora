//! Exact port of upstream's Template V2 JSON→HTML renderer
//! (`servers/nextjs/lib/template-v2-json-to-html.ts` and everything it pulls in) and of the
//! `/pdf-maker` export page as a self-contained deck document.

use std::cell::RefCell;

use serde_json::Value;

mod assets;
pub mod chart;
mod deck;
mod flow;
mod fonts;
mod infographic;
pub mod js;
mod render;
mod svg_color;
mod svg_recolor;
pub mod text;
mod util;

pub use chart::{ChartData, ChartKind, ChartPoint, Series as ChartSeries};
pub use deck::{PDF_PRINT_STYLE, host_css};
pub use render::MathRender;
pub use svg_color::SVG_UPDATE_ROUTE;
pub use svg_recolor::Paint;
pub use text::{RenderFont, TextMeasure};

/// How backend asset paths (`/static/...`, `/app_data/...`) are resolved, i.e. the runtime
/// `utils/api.ts` (`resolveBackendAssetUrl`) runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetEnv {
    /// Server side (Node, no `window`): assets become absolute on the configured FastAPI
    /// origin (`NEXT_PUBLIC_FAST_API`), else `http://127.0.0.1:5001`. This is what produced
    /// `goldens/templates`.
    Server {
        configured_fastapi_url: Option<String>,
    },
    /// In the browser on the web/docker runtime (the `/pdf-maker` page): same-origin paths.
    /// `page_origin` is `window.location.origin`.
    Browser {
        page_origin: String,
        configured_fastapi_url: Option<String>,
    },
}

impl Default for AssetEnv {
    fn default() -> Self {
        Self::Server {
            configured_fastapi_url: None,
        }
    }
}

/// Options of `templateV2UiToHtml` / `templateV2UiToHtmlFragment`.
#[derive(Clone, Default)]
pub struct RenderOptions<'a> {
    /// The template's / presentation's `fonts` value (font map or list), as upstream passes it.
    pub fonts: Option<&'a Value>,
    pub assets: AssetEnv,
    /// `measureRenderText`: the width of a single line of text. `None` is upstream's
    /// server-side fallback (`length * size * (bold ? 0.58 : 0.5)`), which produced the
    /// goldens; in the browser upstream measures with a canvas, which only changes the
    /// flex-basis of unsized text in row flex layouts.
    pub text_measure: Option<TextMeasure<'a>>,
    /// Renders LaTeX runs as KaTeX MathML (`renderToString(latex, {displayMode, output:
    /// "mathml"})`). `None` leaves the math span empty (the deck document fills it in-page
    /// with the same KaTeX build).
    pub math: Option<MathRender<'a>>,
}

impl std::fmt::Debug for RenderOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderOptions")
            .field("fonts", &self.fonts)
            .field("assets", &self.assets)
            .field("text_measure", &self.text_measure.is_some())
            .field("math", &self.math.is_some())
            .finish()
    }
}

/// A Chart.js chart the renderer emitted as `<canvas data-presenton-chart>` (canvases carry
/// no id; charts are listed in document order).
///
/// Exposed so the PPTX mapper can build native charts without re-parsing the HTML.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartSpec {
    /// `id` of the source JSON element, when it has one.
    pub element_id: Option<String>,
    /// Normalised chart kind.
    pub kind: ChartKind,
    /// The element box in its parent's pixels (left, top, width, height) when absolutely
    /// placed; `None` inside flex/grid layouts.
    pub frame: Option<[f64; 4]>,
    /// Canvas size in CSS pixels (width, height).
    pub size: [f64; 2],
    /// The normalised data (categories, colours, series) the config was built from.
    pub data: ChartData,
    /// The exact Chart.js configuration serialised into `data-chart-config`.
    pub config: Value,
}

/// Result of rendering one Template V2 slide.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub html: String,
    pub charts: Vec<ChartSpec>,
}

/// `templateV2UiToHtml`: the standalone HTML document (`goldens/templates/*/*.html`).
#[must_use]
pub fn template_v2_ui_to_html(ui: &Value, opts: &RenderOptions<'_>) -> Option<String> {
    render_document(ui, opts).map(|r| r.html)
}

/// `templateV2UiToHtmlFragment`: the slide fragment the `/pdf-maker` page injects.
#[must_use]
pub fn template_v2_ui_to_html_fragment(ui: &Value, opts: &RenderOptions<'_>) -> Option<String> {
    render_fragment(ui, opts).map(|r| r.html)
}

fn render_with(ui: &Value, opts: &RenderOptions<'_>, fragment: bool) -> Option<Rendered> {
    let ui = js::js_key_order(ui.clone());
    let payload = render::render_payload(&ui, &opts.assets)?;
    let measure: TextMeasure<'_> = opts.text_measure.unwrap_or(&text::server_measure);
    let ctx = render::Ctx {
        measure,
        math: opts.math,
        charts: RefCell::new(Vec::new()),
    };
    let html = if fragment {
        ctx.json_to_html_fragment(&payload, opts.fonts)
    } else {
        ctx.json_to_html(&payload, opts.fonts)
    };
    Some(Rendered {
        html,
        charts: ctx.charts.into_inner(),
    })
}

/// Standalone document plus the chart configurations it contains.
#[must_use]
pub fn render_document(ui: &Value, opts: &RenderOptions<'_>) -> Option<Rendered> {
    render_with(ui, opts, false)
}

/// Fragment plus the chart configurations it contains.
#[must_use]
pub fn render_fragment(ui: &Value, opts: &RenderOptions<'_>) -> Option<Rendered> {
    render_with(ui, opts, true)
}

/// `hasTemplateV2RenderableUi`.
#[must_use]
pub fn has_template_v2_renderable_ui(ui: &Value) -> bool {
    let record = util::rec(Some(ui));
    !util::arr(record.get("components")).is_empty() || !util::arr(record.get("elements")).is_empty()
}

/// Options of [`deck_document`].
#[derive(Debug, Clone)]
pub struct DeckOptions {
    /// How asset URLs resolve inside the document. The export page is loaded by the browser,
    /// so the default is [`AssetEnv::Browser`] on the server's public origin.
    pub assets: AssetEnv,
    /// URL (or path) of the vendored Chart.js UMD bundle (`/vendor/chart-4.5.1.umd.min.js`
    /// upstream). The document only references it; the caller serves it.
    pub chart_script_url: String,
    /// URL of the vendored chartjs-plugin-datalabels bundle.
    pub chart_datalabels_script_url: String,
    /// URL of the vendored Tailwind browser runtime, used only when the deck has Smart
    /// (html_content) or `custom` slides.
    pub tailwind_script_url: String,
}

/// What kind of slide a deck page holds; decides which export path can handle it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckSlideKind {
    /// Rendered from `slide.ui` by the Template V2 renderer.
    TemplateV2,
    /// LLM-written HTML (`slide.html_content`): needs the browser.
    Smart,
    /// Anything else (blank / V1 React layouts): rendered as an empty 1280x720 white page.
    Other,
}

/// One `.main-slide` of the deck document.
#[derive(Debug, Clone, PartialEq)]
pub struct DeckSlide {
    /// Position in the deck (0-based, document order).
    pub position: usize,
    /// `slide.index` (the DOM id is `slide-{index}`).
    pub index: Option<i64>,
    pub kind: DeckSlideKind,
    /// `data-speaker-note`.
    pub speaker_note: String,
    pub charts: Vec<ChartSpec>,
}

/// The `/pdf-maker` equivalent page.
#[derive(Debug, Clone, PartialEq)]
pub struct DeckDocument {
    pub html: String,
    pub slides: Vec<DeckSlide>,
}

/// Build the self-contained export page for a presentation: the same DOM contract as
/// upstream's `/pdf-maker` (`#presentation-slides-wrapper > .main-slide[data-speaker-note] >
/// .slide-export-inner.font-syne > slide`), `PDF_PRINT_STYLE`, presentation `@font-face`
/// rules, theme CSS variables, the autofit pass and Chart.js rendering.
///
/// `presentation` is the presentation JSON as `/api/export-presentation-data/{id}` returns it
/// (FastAPI `PresentationWithSlides`: `slides`, `fonts`, `theme`, `version`, ...).
///
/// When the page is loaded, `window.__PRESENTON_JSON_CHARTS__.status` becomes `"ready"`
/// once every chart has been drawn, and `document.documentElement.dataset.presentonDeck`
/// becomes `"ready"` after fonts loaded and text was fitted.
#[must_use]
pub fn deck_document(presentation: &Value, opts: &DeckOptions) -> DeckDocument {
    deck::deck_document(presentation, opts)
}
