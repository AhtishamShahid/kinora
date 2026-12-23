//! The parts of `template-v2-text.ts`, `markdown-text.ts`, `text-runs.ts` and `lib/math.ts`
//! that the HTML renderer and the flow layout use.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::js;
use super::util::{Rec, arr, as_rec, raw_str, strict_bool, strict_num};

/// `RenderTextFont` (`fontFromRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct RenderFont {
    pub family: String,
    pub size: f64,
    pub color: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub line_height: f64,
    pub letter_spacing: f64,
    pub opacity: f64,
}

impl RenderFont {
    /// `DEFAULT_FONT`.
    #[must_use]
    pub fn default_font() -> Self {
        Self {
            family: "Arial".to_owned(),
            size: 18.0,
            color: "#111827".to_owned(),
            bold: false,
            italic: false,
            underline: false,
            line_height: 1.15,
            letter_spacing: 0.0,
            opacity: 1.0,
        }
    }

    /// `fontToSource`: the stored font record, in its key order.
    #[must_use]
    pub fn to_source(&self) -> Rec {
        let mut m = Map::new();
        m.insert("family".into(), Value::String(self.family.clone()));
        m.insert("size".into(), js::num(self.size));
        m.insert("color".into(), Value::String(self.color.clone()));
        m.insert("bold".into(), Value::Bool(self.bold));
        m.insert("italic".into(), Value::Bool(self.italic));
        m.insert("underline".into(), Value::Bool(self.underline));
        m.insert("line_height".into(), js::num(self.line_height));
        m.insert("letter_spacing".into(), js::num(self.letter_spacing));
        m.insert("opacity".into(), js::num(self.opacity));
        m
    }
}

/// Measures a single line of text the way `measureRenderText` does: canvas `measureText` in
/// a browser, `length × size × 0.5` (0.58 bold) on the server.
pub type TextMeasure<'a> = &'a dyn Fn(&str, &RenderFont) -> f64;

/// The server-side (`typeof document === "undefined"`) text measurement.
#[must_use]
pub fn server_measure(text: &str, font: &RenderFont) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let len = js::len16(text) as f64;
    len * font.size * if font.bold { 0.58 } else { 0.5 }
}

/// `fontFromRecord`.
#[must_use]
pub fn font_from_record(font: Option<&Rec>, fallback: &RenderFont) -> RenderFont {
    let get = |k: &str| font.and_then(|f| f.get(k));
    let s = |k: &str| raw_str(get(k)).map(str::to_owned);
    RenderFont {
        family: s("family").unwrap_or_else(|| fallback.family.clone()),
        size: strict_num(get("size")).unwrap_or(fallback.size),
        color: s("color").unwrap_or_else(|| fallback.color.clone()),
        bold: strict_bool(get("bold")).unwrap_or(fallback.bold),
        italic: strict_bool(get("italic")).unwrap_or(fallback.italic),
        underline: strict_bool(get("underline")).unwrap_or(
            raw_str(get("text_decoration")) == Some("underline")
                || raw_str(get("textDecoration")) == Some("underline")
                || fallback.underline,
        ),
        line_height: strict_num(get("line_height"))
            .or_else(|| strict_num(get("lineHeight")))
            .unwrap_or(fallback.line_height),
        letter_spacing: strict_num(get("letter_spacing"))
            .or_else(|| strict_num(get("letterSpacing")))
            .unwrap_or(fallback.letter_spacing),
        opacity: strict_num(get("opacity")).unwrap_or(fallback.opacity),
    }
}

/// `rawFont`.
#[must_use]
pub fn raw_font(element: &Rec) -> RenderFont {
    font_from_record(as_rec(element.get("font")), &RenderFont::default_font())
}

static DISPLAY_RES: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    let any = r"[^\n\r\x{2028}\x{2029}]*?";
    [
        Regex::new(&format!(r"\*\*({any})\*\*")).expect("regex"),
        Regex::new(&format!(r"__({any})__")).expect("regex"),
        Regex::new(&format!(r"\*({any})\*")).expect("regex"),
        Regex::new(&format!(r"_({any})_")).expect("regex"),
    ]
});

/// `displayText`.
#[must_use]
pub fn display_text(text: &str) -> String {
    let mut s = text.to_owned();
    for re in DISPLAY_RES.iter() {
        s = re.replace_all(&s, "$1").into_owned();
    }
    s
}

/// `normalizeMathLatex`.
#[must_use]
pub fn normalize_math_latex(value: Option<&Value>) -> String {
    let Some(Value::String(v)) = value else {
        return String::new();
    };
    let trimmed = slice16(js::trim(v), 0, 4000);
    let n = js::len16(&trimmed);
    for (open, close) in [("$$", "$$"), ("\\[", "\\]")] {
        if trimmed.starts_with(open) && trimmed.ends_with(close) && n > 4 {
            return js::trim(&slice16(&trimmed, 2, n - 2)).to_owned();
        }
    }
    trimmed
}

/// `String.prototype.slice(start, end)` with UTF-16 indexes (clamped, non-negative).
#[must_use]
pub fn slice16(s: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let end = end.min(units.len());
    if start >= end {
        return String::new();
    }
    String::from_utf16_lossy(&units[start..end])
}

/// A `TextRun` (`PlainTextRun | LatexTextRun`) as the text helpers build them.
#[derive(Debug, Clone, PartialEq)]
pub enum TextRun {
    Text {
        text: String,
        font: Option<Rec>,
    },
    Latex {
        latex: String,
        display_mode: bool,
        font: Option<Rec>,
    },
}

impl TextRun {
    /// `textRunContent`.
    #[must_use]
    pub fn content(&self) -> &str {
        match self {
            Self::Text { text, .. } => text,
            Self::Latex { latex, .. } => latex,
        }
    }

    #[must_use]
    pub fn font(&self) -> Option<&Rec> {
        match self {
            Self::Text { font, .. } | Self::Latex { font, .. } => font.as_ref(),
        }
    }

    #[must_use]
    pub fn is_latex(&self) -> bool {
        matches!(self, Self::Latex { .. })
    }
}

fn runs_content(runs: &[TextRun]) -> String {
    runs.iter().map(TextRun::content).collect()
}

fn font_json(font: Option<&Rec>) -> String {
    font.map_or_else(
        || "null".to_owned(),
        |f| js::json(&Value::Object(f.clone())),
    )
}

/// `rawRunRecordToTextRun`.
fn raw_run_record_to_text_run(value: &Value, fallback: &RenderFont) -> Option<TextRun> {
    let record = as_rec(Some(value))?;
    let font = Some(font_from_record(as_rec(record.get("font")), fallback).to_source());
    if raw_str(record.get("type")) == Some("latex") {
        let latex = normalize_math_latex(record.get("latex"));
        if latex.is_empty() {
            return None;
        }
        let dm = super::util::nn(record.get("display_mode"), record.get("displayMode"));
        return Some(TextRun::Latex {
            latex,
            display_mode: strict_bool(dm).unwrap_or(false),
            font,
        });
    }
    let text = raw_str(record.get("text")).unwrap_or("");
    if text.is_empty() {
        return None;
    }
    Some(TextRun::Text {
        text: text.to_owned(),
        font,
    })
}

/// `rawRunRecordContent`.
fn raw_run_record_content(value: &Value) -> String {
    let Some(record) = as_rec(Some(value)) else {
        return String::new();
    };
    if raw_str(record.get("type")) == Some("latex") {
        normalize_math_latex(record.get("latex"))
    } else {
        raw_str(record.get("text")).unwrap_or("").to_owned()
    }
}

/// `rawTextContent`.
#[must_use]
pub fn raw_text_content(element: &Rec) -> String {
    let runs = arr(element.get("runs"));
    if !runs.is_empty() {
        let content: String = runs.iter().map(raw_run_record_content).collect();
        if !content.is_empty() {
            return content;
        }
    }
    raw_stored_text_content(element)
}

fn raw_stored_text_content(element: &Rec) -> String {
    raw_str(element.get("text")).unwrap_or("").to_owned()
}

fn raw_source_text_runs(element: &Rec) -> Vec<TextRun> {
    let font = raw_font(element);
    let runs: Vec<TextRun> = arr(element.get("runs"))
        .iter()
        .filter_map(|r| raw_run_record_to_text_run(r, &font))
        .collect();
    if runs.is_empty() {
        let content = raw_text_content(element);
        vec![TextRun::Text {
            text: if content.is_empty() {
                " ".to_owned()
            } else {
                content
            },
            font: Some(font.to_source()),
        }]
    } else {
        runs
    }
}

fn raw_text_has_runs(element: &Rec) -> bool {
    arr(element.get("runs"))
        .iter()
        .any(|r| !raw_run_record_content(r).is_empty())
}

static MARKDOWN_SYNTAX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\*\*|__|\*|_)[^\n\r\x{2028}\x{2029}]+(\*\*|__|\*|_)").expect("regex")
});

fn contains_markdown_syntax(text: &str) -> bool {
    MARKDOWN_SYNTAX.is_match(text)
}

fn append_run_text(runs: &mut Vec<TextRun>, text: &str, font: Option<&Rec>) {
    if text.is_empty() {
        return;
    }
    if let Some(TextRun::Text { text: prev, .. }) = runs.last_mut() {
        prev.push_str(text);
        return;
    }
    runs.push(TextRun::Text {
        text: text.to_owned(),
        font: font.cloned(),
    });
}

fn reconcile_text_runs_with_stored_text(runs: Vec<TextRun>, stored: &str) -> Vec<TextRun> {
    if runs.iter().any(TextRun::is_latex) || stored.is_empty() || runs.is_empty() {
        return runs;
    }
    if contains_markdown_syntax(stored) || runs_content(&runs) == stored {
        return runs;
    }
    let mut reconciled = Vec::new();
    let mut cursor = 0;
    for run in &runs {
        let TextRun::Text {
            text: run_text,
            font,
        } = run
        else {
            continue;
        };
        if run_text.is_empty() {
            continue;
        }
        let Some(rel) = stored.get(cursor..).and_then(|s| s.find(run_text.as_str())) else {
            return runs;
        };
        let index = cursor + rel;
        append_run_text(&mut reconciled, &stored[cursor..index], font.as_ref());
        reconciled.push(run.clone());
        cursor = index + run_text.len();
    }
    append_run_text(
        &mut reconciled,
        &stored[cursor..],
        runs.last().and_then(TextRun::font),
    );
    if runs_content(&reconciled) == stored {
        reconciled
    } else {
        runs
    }
}

// ---- markdown-text.ts ----

fn parse_markdown_text(text: &str) -> Vec<(String, bool, bool)> {
    let mut parsed = Vec::new();
    let mut index = 0;
    while index < text.len() {
        if let Some(d) = ["**", "__"]
            .into_iter()
            .find(|d| text[index..].starts_with(d))
        {
            let from = index + d.len();
            if let Some(close) = text[from..].find(d).map(|c| c + from)
                && close > from
            {
                parsed.push((text[from..close].to_owned(), true, false));
                index = close + d.len();
                continue;
            }
        }
        if let Some(d) = ["*", "_"]
            .into_iter()
            .find(|d| text[index..].starts_with(d))
        {
            let from = index + d.len();
            if let Some(close) = text[from..].find(d).map(|c| c + from)
                && close > from
            {
                parsed.push((text[from..close].to_owned(), false, true));
                index = close + d.len();
                continue;
            }
        }
        let step = text[index..].chars().next().map_or(1, char::len_utf8);
        let from = index + step;
        let next = ["**", "__", "*", "_"]
            .iter()
            .filter_map(|d| text.get(from..).and_then(|s| s.find(d)).map(|i| i + from))
            .min();
        let end = next.unwrap_or(text.len());
        parsed.push((text[index..end].to_owned(), false, false));
        index = end;
    }
    parsed
}

fn merge_font(font: Option<&Rec>, bold: bool, italic: bool) -> Option<Rec> {
    if !bold && !italic {
        return font.cloned();
    }
    let mut out = font.cloned().unwrap_or_default();
    if bold {
        out.insert("bold".into(), Value::Bool(true));
    }
    if italic {
        out.insert("italic".into(), Value::Bool(true));
    }
    Some(out)
}

/// `renderMarkdownTextRuns`.
fn render_markdown_text_runs(runs: &[TextRun]) -> Vec<TextRun> {
    let mut rendered: Vec<TextRun> = Vec::new();
    for run in runs {
        let TextRun::Text { text, font } = run else {
            rendered.push(run.clone());
            continue;
        };
        for (t, bold, italic) in parse_markdown_text(text) {
            let f = merge_font(font.as_ref(), bold, italic);
            if t.is_empty() {
                continue;
            }
            if let Some(TextRun::Text {
                text: prev,
                font: pf,
            }) = rendered.last_mut()
                && font_json(pf.as_ref()) == font_json(f.as_ref())
            {
                prev.push_str(&t);
                continue;
            }
            rendered.push(TextRun::Text { text: t, font: f });
        }
    }
    if rendered.is_empty() {
        rendered.push(TextRun::Text {
            text: " ".to_owned(),
            font: None,
        });
    }
    rendered
}

/// `normalizeRawTextMarkdownElement(element).runs`.
#[must_use]
pub fn normalize_raw_text_markdown_runs(element: &Rec) -> Vec<TextRun> {
    let original = raw_source_text_runs(element);
    let raw_text = raw_stored_text_content(element);
    let _ = raw_text_has_runs(element);
    let source = reconcile_text_runs_with_stored_text(original, &raw_text);
    render_markdown_text_runs(&source)
}

/// `measureNoWrapTextWidth`.
#[must_use]
pub fn measure_no_wrap_text_width(text: &str, font: &RenderFont, measure: TextMeasure<'_>) -> f64 {
    js::max_of(
        std::iter::once(1.0).chain(
            split_lines(text)
                .into_iter()
                .map(|line| measure(line, font)),
        ),
    )
}

/// `text.split(/\r?\n/)`.
#[must_use]
pub fn split_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' {
            let end = if i > start && b[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            out.push(&text[start..end]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&text[start..]);
    out
}
