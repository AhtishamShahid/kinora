//! The `/pdf-maker` export page (`app/(export)/pdf-maker/PdfMakerPage.tsx`) as one
//! self-contained document: what the page's DOM is once React mounted it, plus an in-page
//! runtime (`assets/deck-runtime.js`) for what the page's effects do after mounting.

use std::fmt::Write as _;
use std::io::Read as _;
use std::sync::LazyLock;

use serde_json::{Value, json};

use super::fonts::{
    FontOption, local_font_option_for_family, local_font_options_from_unknown,
    render_local_font_face_css,
};
use super::util::escape_html;
use super::{
    DeckDocument, DeckOptions, DeckSlide, DeckSlideKind, RenderOptions,
    has_template_v2_renderable_ui, js, render_fragment,
};

/// `PDF_PRINT_STYLE` of `PdfMakerPage.tsx` (a global styled-jsx style).
pub const PDF_PRINT_STYLE: &str = include_str!("assets/pdf-print-style.css");

/// `TAILWIND_BROWSER_STYLE_CONTENT` of `lib/tailwind-browser.ts`.
const TAILWIND_BROWSER_STYLE: &str = "\n@import \"tailwindcss/theme\";\n\n@scope ([data-tailwind-runtime-scope]) {\n  @tailwind utilities;\n}\n";

const RUNTIME: &str = include_str!("assets/deck-runtime.js");

fn gunzip(bytes: &[u8]) -> String {
    let mut out = String::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_string(&mut out)
        .expect("vendored gzip asset");
    out
}

static HOST_CSS: LazyLock<String> =
    LazyLock::new(|| gunzip(include_bytes!("assets/pdf-maker-host.css.gz")));
static KATEX_JS: LazyLock<String> =
    LazyLock::new(|| gunzip(include_bytes!("assets/katex.min.js.gz")));

/// The global CSS upstream's `/pdf-maker` page links (Tailwind preflight, app globals,
/// fonts, utilities, KaTeX), in the page's order; inlined by [`super::deck_document`].
#[must_use]
pub fn host_css() -> &'static str {
    &HOST_CSS
}

/// `TEMPLATE_THEME_COLOR_KEYS` / `DEFAULT_TEMPLATE_THEME` of `lib/template-theme.ts`, with the
/// CSS variable `applyPresentationThemeToElement` sets for each.
const THEME: [(&str, &str, &str); 16] = [
    ("primary", "--primary-color", "#4a6ebd"),
    ("background", "--background-color", "#ffffff"),
    ("card", "--card-color", "#e8e8e8"),
    ("stroke", "--stroke", "#d1d1d1"),
    ("primary_text", "--primary-text", "#dedede"),
    ("background_text", "--background-text", "#060301"),
    ("graph_0", "--graph-0", "#09256d"),
    ("graph_1", "--graph-1", "#1c3c86"),
    ("graph_2", "--graph-2", "#3153a0"),
    ("graph_3", "--graph-3", "#476bba"),
    ("graph_4", "--graph-4", "#5d83d4"),
    ("graph_5", "--graph-5", "#749cef"),
    ("graph_6", "--graph-6", "#8cb6ff"),
    ("graph_7", "--graph-7", "#a5d0ff"),
    ("graph_8", "--graph-8", "#bbe7ff"),
    ("graph_9", "--graph-9", "#c8f5ff"),
];

fn record(v: Option<&Value>) -> Option<&serde_json::Map<String, Value>> {
    v.and_then(Value::as_object)
}

/// `normalizedHex`: `/^#?[0-9a-f]{6}$/i` on the trimmed string, lower-cased with `#`.
fn normalized_hex(v: Option<&Value>) -> Option<String> {
    let color = js::trim(v?.as_str()?);
    let hex = color.strip_prefix('#').unwrap_or(color);
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_lowercase()))
}

fn non_empty(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `normalizeTemplateTheme`: CSS variables plus the text font (`{name, url}`).
struct Theme {
    vars: Vec<(&'static str, String)>,
    /// `fonts.textFont` (`name`, `url`).
    text_font: Option<(String, String)>,
}

fn normalize_theme(value: &Value) -> Option<Theme> {
    let root = value.as_object()?;
    let data = record(root.get("data"));
    let nested = record(root.get("theme")).or_else(|| data.and_then(|d| record(d.get("theme"))));
    let colors = nested
        .and_then(|n| record(n.get("colors")))
        .or_else(|| record(root.get("colors")))
        .or_else(|| data.and_then(|d| record(d.get("colors"))))
        .or(nested)
        .or(data)
        .unwrap_or(root);
    if !THEME
        .iter()
        .any(|(key, ..)| normalized_hex(colors.get(*key)).is_some())
    {
        return None;
    }
    let vars = THEME
        .iter()
        .map(|(key, var, default)| {
            (
                *var,
                normalized_hex(colors.get(*key)).unwrap_or_else(|| (*default).to_owned()),
            )
        })
        .collect();
    let fonts = nested
        .and_then(|n| record(n.get("fonts")))
        .or_else(|| record(root.get("fonts")))
        .or_else(|| data.and_then(|d| record(d.get("fonts"))));
    let text_font = record(fonts.and_then(|f| f.get("textFont")))
        .and_then(|f| Some((non_empty(f.get("name"))?, non_empty(f.get("url"))?)));
    Some(Theme { vars, text_font })
}

/// The `<style data-local-font-family>` elements `ensureFontOptionLoaded` keeps in `<head>`.
#[derive(Default)]
struct FontStyles {
    /// (family, source kind, css) in insertion order.
    styles: Vec<(String, &'static str, String)>,
}

impl FontStyles {
    /// `useFontLoader(fonts)`.
    fn load(&mut self, fonts: &Value) {
        for option in local_font_options_from_unknown(Some(fonts)) {
            self.ensure(&option);
        }
    }

    fn ensure(&mut self, option: &FontOption) {
        let css = render_local_font_face_css(option);
        let kind = if local_font_option_for_family(&option.family) == Some(option) {
            "vendor"
        } else {
            "template"
        };
        if let Some(style) = self
            .styles
            .iter_mut()
            .find(|(family, ..)| *family == option.family)
        {
            if style.2 != css && (kind == "template" || style.1 != "template") {
                style.1 = kind;
                style.2 = css;
            }
            return;
        }
        self.styles.push((option.family.clone(), kind, css));
    }
}

/// `String(value)` for a template literal / JSX attribute.
fn js_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.as_f64().map_or_else(|| n.to_string(), js::num_to_string),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(_) | Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// A JSX string-ish attribute: omitted for `null`/`undefined`/booleans.
fn jsx_attr(name: &str, v: Option<&Value>) -> String {
    match v {
        Some(Value::String(_) | Value::Number(_)) => {
            format!(" {name}=\"{}\"", escape_html(&js_string(v)))
        }
        _ => String::new(),
    }
}

/// JSON for an inline `<script>`: no `</script>`, `<!--` or line separators can break out.
fn script_json(v: &Value) -> String {
    serde_json::to_string(v)
        .expect("json")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn script_text(s: &str) -> String {
    // The vendored scripts contain no `</script`; keep it that way for any future update.
    s.replace("</script", "<\\/script")
}

const SLIDE_SIZE: &str = "width: 1280px; height: 720px;";

/// `TemplateV2HtmlSlidePreview` with `fixedSize`.
fn template_v2_markup(fragment: Option<&str>) -> String {
    match fragment {
        Some(html) => format!(
            "<div class=\"relative w-full overflow-hidden bg-white \" style=\"{SLIDE_SIZE}\">\
             <div class=\"absolute left-0 top-0\" style=\"{SLIDE_SIZE} transform-origin: left top; opacity: 1;\">\
             <div dir=\"ltr\" aria-label=\"Template v2 slide preview\" data-tailwind-runtime-scope=\"true\" \
             class=\"block h-full w-full bg-white \" style=\"pointer-events: none;\">{html}</div></div></div>"
        ),
        None => format!(
            "<div class=\"relative flex aspect-video w-full items-center justify-center bg-white text-xs text-gray-500 \" \
             style=\"{SLIDE_SIZE}\">Preview unavailable</div>"
        ),
    }
}

/// `SmartHtmlPdfSlide`; the HTML itself is set by the runtime (`dangerouslySetInnerHTML`).
fn smart_markup(instance: &str) -> String {
    format!(
        "<div class=\"smart-slide-export-root h-[720px] w-[1280px] overflow-hidden bg-white\">\
         <div class=\"smart-slide-export-content h-[720px] w-[1280px] overflow-hidden bg-white\">\
         <div data-smart-slide-instance=\"{}\" data-tailwind-runtime-scope=\"true\" \
         class=\"h-[720px] w-[1280px] overflow-hidden bg-white\"></div></div></div>",
        escape_html(instance)
    )
}

/// `SlideScale`. V1 React layouts are not ported. For a Template V2 slide without renderable
/// `ui` upstream mounts an empty Konva surface: a white 1280x720 box with two blank canvases
/// (pixel ratios 1 and 1.5). The canvases are kept (the runtime gives them a 2D context, as
/// Konva does) because they change how Chromium composites the rest of the page.
fn empty_surface_markup() -> String {
    let canvas = "padding: 0px; margin: 0px; border: 0px; background: transparent; position: absolute; \
                  top: 0px; left: 0px; width: 1280px; height: 720px; display: block;";
    format!(
        "<div class=\"relative h-[720px] w-[1280px] overflow-hidden shadow-none\">\
         <div class=\"relative mx-auto shrink-0\" style=\"{SLIDE_SIZE} overflow: hidden;\">\
         <div class=\"absolute top-0 left-0\" style=\"{SLIDE_SIZE} transform-origin: left top; transform: scale(1);\">\
         <div class=\"relative h-full w-full\"><div data-template-v2-konva-surface=\"\" \
         class=\"relative h-full w-full overflow-hidden bg-white\" style=\"{SLIDE_SIZE}\"><div>\
         <div class=\"konvajs-content\" role=\"presentation\" style=\"position: relative; user-select: none; {SLIDE_SIZE}\">\
         <canvas width=\"1280\" height=\"720\" style=\"{canvas}\"></canvas>\
         <canvas width=\"1920\" height=\"1080\" style=\"{canvas}\"></canvas></div></div>\
         <div data-template-v2-html-text-layer=\"true\" class=\"pointer-events-none absolute inset-0\" style=\"z-index: 5;\">\
         </div></div></div></div></div></div>"
    )
}

/// The slides of the page (`slides.map(...)` of `PdfMakerPage`).
#[derive(Default)]
struct Slides {
    body: String,
    entries: Vec<DeckSlide>,
    smart: Vec<Value>,
    needs_tailwind: bool,
    has_math: bool,
}

impl Slides {
    fn push(
        &mut self,
        position: usize,
        slide: &Value,
        is_v2_presentation: bool,
        render_opts: &RenderOptions<'_>,
    ) {
        let ui = slide.get("ui").unwrap_or(&Value::Null);
        let html_content = slide
            .get("html_content")
            .and_then(Value::as_str)
            .map_or("", js::trim);
        if slide
            .get("layout")
            .and_then(Value::as_str)
            .is_some_and(|l| l.contains("custom"))
            || !html_content.is_empty()
        {
            self.needs_tailwind = true;
        }
        let speaker_note = match slide.get("speaker_note") {
            None | Some(Value::Null) => String::new(),
            v => js_string(v),
        };
        let _ = write!(
            self.body,
            "<div id=\"slide-{}\" data-speaker-note=\"{}\" class=\"main-slide relative flex items-center justify-center\">\
             <div{}{} class=\"slide-export-inner group font-syne\">",
            escape_html(&js_string(slide.get("index"))),
            escape_html(&speaker_note),
            jsx_attr("data-layout", slide.get("layout")),
            jsx_attr("data-group", slide.get("layout_group")),
        );
        let mut charts = Vec::new();
        // `shouldRenderTemplateV2HtmlPreview`.
        let kind = if (is_v2_presentation || has_template_v2_renderable_ui(ui))
            && has_template_v2_renderable_ui(ui)
        {
            let rendered = render_fragment(ui, render_opts);
            if let Some(r) = &rendered {
                self.has_math |= r.html.contains("data-presenton-math=\"true\"");
            }
            self.body.push_str(&template_v2_markup(
                rendered.as_ref().map(|r| r.html.as_str()),
            ));
            charts = rendered.map(|r| r.charts).unwrap_or_default();
            DeckSlideKind::TemplateV2
        } else if !html_content.is_empty() {
            let id = match slide.get("id") {
                None | Some(Value::Null) => position.to_string(),
                v => js_string(v),
            };
            let instance = format!("pdf-smart-{id}");
            self.body.push_str(&smart_markup(&instance));
            self.smart
                .push(json!({ "instanceId": instance, "html": html_content }));
            DeckSlideKind::Smart
        } else {
            self.body.push_str(&empty_surface_markup());
            DeckSlideKind::Other
        };
        self.body.push_str("</div></div>");
        self.entries.push(DeckSlide {
            position,
            index: slide.get("index").and_then(Value::as_i64),
            kind,
            speaker_note,
            charts,
        });
    }
}

/// `useFontLoader(fonts)` and `applyPresentationThemeToElement(wrapper, theme)`: the font
/// styles and the wrapper's inline style.
fn fonts_and_theme(data: &Value, deck_fonts: Option<&Value>) -> (FontStyles, String) {
    let mut font_styles = FontStyles::default();
    if let Some(fonts) = deck_fonts.filter(|f| js::truthy(Some(f))) {
        font_styles.load(fonts);
    }
    let mut wrapper_style = String::new();
    if let Some(theme) = data.get("theme").filter(|t| js::truthy(Some(t)))
        && let Some(theme) = normalize_theme(theme)
    {
        for (var, value) in theme.vars {
            let _ = write!(wrapper_style, "{var}: {value}; ");
        }
        if let Some((name, url)) = theme.text_font {
            font_styles.load(&json!({ name.clone(): url }));
            let quoted = format!("\"{name}\"");
            let _ = write!(
                wrapper_style,
                "font-family: {quoted}; --heading-font-family: {quoted}; --body-font-family: {quoted}; "
            );
        }
    }
    (font_styles, wrapper_style)
}

pub(super) fn deck_document(presentation: &Value, opts: &DeckOptions) -> DeckDocument {
    // `normalizeBackendAssetUrls(data)`.
    let data = opts
        .assets
        .normalize_tree(&js::js_key_order(presentation.clone()));
    let is_v2_presentation = data.get("version").and_then(Value::as_str) == Some("v2-standard");
    let deck_fonts = data.get("fonts").filter(|f| !f.is_null());
    let (font_styles, wrapper_style) = fonts_and_theme(&data, deck_fonts);

    let render_opts = RenderOptions {
        fonts: deck_fonts,
        assets: opts.assets.clone(),
        ..RenderOptions::default()
    };
    let mut slides = Slides::default();
    for (position, slide) in data
        .get("slides")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        slides.push(position, slide, is_v2_presentation, &render_opts);
    }

    let mut html = format!(
        "<!DOCTYPE html><html lang=\"en\" dir=\"ltr\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title>\
         <style data-presenton-host-css=\"true\">{}</style><style>{PDF_PRINT_STYLE}</style>",
        escape_html(&non_empty(data.get("title")).unwrap_or_else(|| "Presentation".to_owned())),
        host_css(),
    );
    for (family, kind, css) in &font_styles.styles {
        let _ = write!(
            html,
            "<style data-local-font-family=\"{}\" data-font-source=\"{kind}\">{css}</style>",
            escape_html(family)
        );
    }
    let config = json!({
        "smart": slides.smart,
        "tailwind": if slides.needs_tailwind { Value::String(opts.tailwind_script_url.clone()) } else { Value::Null },
        "tailwindStyle": TAILWIND_BROWSER_STYLE,
        "chartScript": opts.chart_script_url,
        "datalabelsScript": opts.chart_datalabels_script_url,
        "fontFamilies": font_styles.styles.iter().map(|(family, ..)| family.clone()).collect::<Vec<_>>(),
    });
    let _ = write!(
        html,
        "<script>window.__PRESENTON_DECK__={};</script>",
        script_json(&config)
    );
    let _ = write!(
        html,
        "</head><body class=\"antialiased\"><div class=\"m-0 flex flex-col overflow-visible p-0\">\
         <div id=\"presentation-slides-wrapper\" dir=\"ltr\" class=\"relative m-0 flex w-full flex-col items-start overflow-visible p-0\"{}>",
        if wrapper_style.is_empty() {
            String::new()
        } else {
            format!(" style=\"{}\"", escape_html(wrapper_style.trim_end()))
        }
    );
    html.push_str(&slides.body);
    html.push_str("</div></div>");
    if slides.has_math {
        let _ = write!(
            html,
            "<script data-presenton-katex=\"true\">{}</script>",
            script_text(&KATEX_JS)
        );
    }
    let _ = write!(
        html,
        "<script>{}</script></body></html>",
        script_text(RUNTIME)
    );
    DeckDocument {
        html,
        slides: slides.entries,
    }
}
