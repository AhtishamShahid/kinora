//! A Chart.js 4 look-alike: paints a chart configuration (`{type, data, options}` as the
//! Template V2 renderer emits it, or a [`ChartSnapshot`] read back from a live chart) onto a
//! [`Canvas`]. Covered: bar (vertical, horizontal, stacked), line/area (tension, fill,
//! points), pie, doughnut, polar area, radar, scatter, bubble; category / linear / radial
//! scales (Chart.js tick generation, grace, `beginAtZero`), grid lines, borders, axis titles,
//! the legend, the title, and chartjs-plugin-datalabels labels with Presenton's formatter and
//! contrast colours. The layout follows Chart.js's box layout (padding, legend, title, axis
//! sizes from measured tick labels).
//!
//! Charts that ran in `presenton-smart` carry the drawing Chart.js itself made; [`replay`]
//! repeats it instead.

use presenton_export::mapper::css;
use presenton_export::snapshot::{CanvasDrawing, CanvasLine, CanvasOp, CanvasPaint, CanvasText, ChartSnapshot};
use serde_json::Value;

use crate::paint::{
    Canvas, Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Spread, Stop, StrokeStyle, Transform,
    rect_path,
};
use crate::scene::Ctx;
use crate::text::TextStyle;

/// A Chart.js configuration.
#[derive(Debug, Clone, Default)]
pub struct ChartConfig {
    pub kind: String,
    pub labels: Vec<Value>,
    pub datasets: Vec<Value>,
    pub options: Value,
}

impl ChartConfig {
    /// From a live-chart snapshot (functions appear as the string `"function"`).
    #[must_use]
    pub fn from_snapshot(c: &ChartSnapshot) -> Self {
        Self {
            kind: c.kind.clone(),
            labels: c.labels.clone(),
            datasets: c.datasets.clone(),
            options: c.options.clone(),
        }
    }

    /// From a Chart.js config object (`{type, data: {labels, datasets}, options}`), e.g.
    /// `presenton_scene::html::ChartSpec::config`.
    #[must_use]
    pub fn from_config(v: &Value) -> Self {
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        Self {
            kind: v
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("bar")
                .to_owned(),
            labels: data
                .get("labels")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            datasets: data
                .get("datasets")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            options: v.get("options").cloned().unwrap_or(Value::Null),
        }
    }
}

// ------------------------------------------------------------------ value helpers

fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    (!cur.is_null()).then_some(cur)
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn boolean(v: Option<&Value>, default: bool) -> bool {
    v.and_then(Value::as_bool).unwrap_or(default)
}

fn string(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| *s != "function")
}

fn parse_color(s: &str) -> Option<Color> {
    let named = match s.trim().to_ascii_lowercase().as_str() {
        "white" => Some("#ffffff"),
        "black" => Some("#000000"),
        "red" => Some("#ff0000"),
        "green" => Some("#008000"),
        "blue" => Some("#0000ff"),
        "gray" | "grey" => Some("#808080"),
        _ => None,
    };
    let c = css::color(named.unwrap_or(s))?;
    let b = |x: f64| x.round().clamp(0.0, 255.0) as u8;
    Some(Color {
        r: b(c.r),
        g: b(c.g),
        b: b(c.b),
        a: c.a.clamp(0.0, 1.0) as f32,
    })
}

/// A colour option that may be an array indexed by data index.
fn color_at(v: Option<&Value>, i: usize) -> Option<Color> {
    match v? {
        Value::String(s) => parse_color(s),
        Value::Array(a) => a
            .get(i % a.len().max(1))
            .and_then(Value::as_str)
            .and_then(parse_color),
        _ => None,
    }
}

fn num_at(v: Option<&Value>, i: usize) -> Option<f64> {
    match v? {
        Value::Array(a) => num(a.get(i % a.len().max(1))),
        other => num(Some(other)),
    }
}

/// Chart.js data value of a raw entry (`{x, y}`, `{y}`, number).
fn y_value(raw: &Value, horizontal: bool) -> Option<f64> {
    match raw {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Object(o) => {
            num(o.get(if horizontal { "x" } else { "y" })).or_else(|| num(o.get("value")))
        }
        _ => None,
    }
}

/// Presenton's `chartValue`.
fn chart_value(raw: &Value) -> f64 {
    match raw {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Object(o) => num(o.get("y"))
            .or_else(|| num(o.get("value")))
            .or_else(|| num(o.get("data")))
            .unwrap_or(0.0),
        other => num(Some(other)).unwrap_or(0.0),
    }
}

/// Presenton's `formatValue` (compact numbers).
#[must_use]
pub fn format_value(value: f64) -> String {
    const SUF: [&str; 12] = [
        "", "K", "M", "B", "T", "Qa", "Qi", "Sx", "Sp", "Oc", "No", "Dc",
    ];
    if !value.is_finite() {
        return String::new();
    }
    let abs = value.abs();
    if abs < 1000.0 {
        if abs % 1.0 == 0.0 {
            return js_num(value);
        }
        let s = js_num((value * 10.0).round() / 10.0);
        return s.strip_suffix(".0").map(str::to_owned).unwrap_or(s);
    }
    let mut idx = (abs.log10() / 3.0).floor() as usize;
    if idx >= SUF.len() {
        return format!("{value:.2e}");
    }
    let scaled_fmt = |v: f64| {
        let a = v.abs();
        let d = if a >= 100.0 {
            0
        } else if a >= 10.0 {
            1
        } else {
            2
        };
        let p = 10f64.powi(d);
        js_num((v * p).round() / p)
    };
    let mut formatted = scaled_fmt(value / 1000f64.powi(idx as i32));
    if formatted.parse::<f64>().is_ok_and(|v| v.abs() >= 1000.0) && idx < SUF.len() - 1 {
        idx += 1;
        formatted = scaled_fmt(value / 1000f64.powi(idx as i32));
    }
    format!("{formatted}{}", SUF[idx])
}

/// JavaScript `String(number)` for ordinary magnitudes.
fn js_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e21 {
        return format!("{}", v as i64);
    }
    let s = format!("{v}");
    s
}

/// Chart.js's default numeric tick format (`Intl.NumberFormat` with the tick spacing's
/// decimals, en-US grouping).
fn default_tick_format(v: f64, spacing: f64) -> String {
    let mut decimals = 0usize;
    if spacing > 0.0 && spacing < 1.0 {
        decimals = ((-spacing.log10()).ceil() as usize).min(20);
        let p = 10f64.powi(decimals as i32);
        if ((spacing * p).round() - spacing * p).abs() > 1e-9 {
            decimals += 1;
        }
    }
    let s = format!("{v:.decimals$}");
    let (int, frac) = s
        .split_once('.')
        .map_or((s.as_str(), None), |(a, b)| (a, Some(b)));
    let neg = int.starts_with('-');
    let digits = int.trim_start_matches('-');
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let mut out = if neg && grouped != "0" {
        format!("-{grouped}")
    } else {
        grouped
    };
    if let Some(fr) = frac {
        let fr = fr.trim_end_matches('0');
        if !fr.is_empty() {
            out.push('.');
            out.push_str(fr);
        }
    }
    out
}

// ------------------------------------------------------------------ fonts and text

#[derive(Debug, Clone)]
struct Font {
    family: String,
    size: f32,
    weight: f32,
    italic: bool,
    line_height: f32,
}

impl Font {
    fn resolve(opts: &Value, local: Option<&Value>, default_size: f32) -> Font {
        let global = get(opts, &["font"]);
        let pick = |k: &str| {
            local
                .and_then(|l| l.get(k))
                .filter(|v| !v.is_null())
                .or_else(|| global.and_then(|g| g.get(k)))
        };
        let family = string(pick("family"))
            .unwrap_or("'Helvetica Neue', 'Helvetica', 'Arial', sans-serif")
            .to_owned();
        let size = num(pick("size")).unwrap_or(f64::from(default_size)) as f32;
        let weight = match pick("weight") {
            Some(Value::String(s)) if s == "bold" => 700.0,
            Some(v) => num(Some(v)).unwrap_or(400.0) as f32,
            None => 400.0,
        };
        let italic = string(pick("style")).is_some_and(|s| s == "italic");
        let lh = num(pick("lineHeight")).unwrap_or(1.2) as f32;
        Font {
            family,
            size,
            weight,
            italic,
            line_height: size * lh,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq)]
enum Baseline {
    Top,
    Middle,
    Bottom,
    Hanging,
    Ideographic,
    Alphabetic,
}

/// Ascent and descent of the em box of a font of `size` px, which canvas text is aligned by:
/// the typographic ones (or those of the line, `other`) in proportion.
pub(crate) fn em_box(face: &crate::paint::FontFace, size: f32, other: (f32, f32)) -> (f32, f32) {
    use skrifa::raw::TableProvider as _;
    let typographic = skrifa::FontRef::from_index(&face.data, face.index)
        .ok()
        .and_then(|f| f.os2().ok())
        .map(|t| (f32::from(t.s_typo_ascender()), -f32::from(t.s_typo_descender())));
    typographic
        .into_iter()
        .chain([other])
        .find(|(up, down)| *up > 0.0 && up + down > 0.0)
        .map_or((size, 0.0), |(up, down)| (up / (up + down) * size, down / (up + down) * size))
}

struct Painter<'a, 'r> {
    /// Repeating what Chart.js drew, to the pixel.
    recorded: bool,
    ctx: &'a mut Ctx<'r>,
    /// Whether text may use `@font-face` fonts (see [`Ctx::chart_web_fonts`]).
    web_fonts: bool,
}

impl Painter<'_, '_> {
    /// The family list Chromium's canvas uses: without web fonts unless allowed.
    fn family(&self, font: &Font) -> String {
        if self.web_fonts {
            return font.family.clone();
        }
        let kept: Vec<String> = crate::fonts::parse_family_list(&font.family)
            .into_iter()
            .filter(|f| !self.ctx.fonts.is_web_family(f))
            .map(|f| format!("\"{f}\""))
            .collect();
        kept.join(", ")
    }

    fn style<'f>(family: &'f str, font: &Font) -> TextStyle<'f> {
        TextStyle {
            family,
            size: font.size,
            weight: font.weight,
            italic: font.italic,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            rtl: false,
            tabular: false,
            extra: crate::text::Extra::default(),
        }
    }

    fn measure(&mut self, text: &str, font: &Font) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let family = self.family(font);
        self.ctx.shape(text, &Self::style(&family, font)).advance
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        canvas: &mut dyn Canvas,
        text: &str,
        font: &Font,
        color: Color,
        x: f32,
        y: f32,
        align: Align,
        base: Baseline,
        rotate: f32,
    ) {
        if text.is_empty() || color.is_transparent() {
            return;
        }
        let family = self.family(font);
        let shaped = self.ctx.shape(text, &Self::style(&family, font));
        let dx = match align {
            Align::Left => 0.0,
            Align::Center => -shaped.advance / 2.0,
            Align::Right => -shaped.advance,
        };
        // Those of the first font, whichever ones the characters come from.
        let main = self.ctx.shape(" ", &Self::style(&family, font));
        let line = (main.ascent, main.descent);
        // The places charts are given here without Chart.js are made for the line's own metrics.
        let face = main.runs.first().filter(|_| self.recorded);
        let (up, down) = face.map_or(line, |r| em_box(&r.font, font.size, line));
        let dy = match base {
            Baseline::Top => up,
            Baseline::Middle => (up - down) / 2.0,
            Baseline::Bottom => -down,
            Baseline::Hanging => line.0 * 0.8,
            Baseline::Ideographic => -line.1,
            Baseline::Alphabetic => 0.0,
        };
        // Glyphs stand on whole pixels of the canvas.
        let dy = if self.recorded && rotate == 0.0 { (y + dy + 0.5).floor() - y } else { dy };
        canvas.push_transform(
            Transform::from_translate(x, y).pre_concat(Transform::from_rotate(rotate)),
        );
        canvas.push_transform(Transform::from_translate(dx, dy));
        for r in &shaped.runs {
            canvas.draw_glyphs(r, &Paint::Solid(color));
        }
        canvas.pop();
        canvas.pop();
    }
}

// ------------------------------------------------------------------ scales

#[derive(Debug, Clone)]
struct LinearScale {
    min: f64,
    max: f64,
    ticks: Vec<f64>,
    spacing: f64,
    reverse: bool,
}

fn nice_num(range: f64) -> f64 {
    let rounded = range.round();
    let range = if (range - rounded).abs() <= range / 1000.0 {
        rounded
    } else {
        range
    };
    let nice = 10f64.powf(range.log10().floor());
    let fraction = range / nice;
    let f = if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    f * nice
}

fn decimal_places(x: f64) -> i32 {
    if !x.is_finite() {
        return 0;
    }
    let mut e = 1.0;
    let mut p = 0;
    while ((x * e).round() / e - x).abs() > 1e-12 && p < 20 {
        e *= 10.0;
        p += 1;
    }
    p
}

/// Chart.js `generateTicks` (bounds `ticks`, no explicit min/max/step).
fn generate_ticks(
    rmin: f64,
    rmax: f64,
    max_ticks: usize,
    opt_min: Option<f64>,
    opt_max: Option<f64>,
    step: Option<f64>,
) -> (Vec<f64>, f64) {
    let unit = step.unwrap_or(1.0);
    let max_spaces = (max_ticks.max(2) - 1) as f64;
    let mut spacing = step.unwrap_or_else(|| nice_num((rmax - rmin) / max_spaces / unit) * unit);
    if spacing < 1e-14 && opt_min.is_none() && opt_max.is_none() {
        return (vec![rmin, rmax], rmax - rmin);
    }
    let num_spaces = (rmax / spacing).ceil() - (rmin / spacing).floor();
    if num_spaces > max_spaces && step.is_none() {
        spacing = nice_num(num_spaces * spacing / max_spaces / unit) * unit;
    }
    let mut nice_min = (rmin / spacing).floor() * spacing;
    let mut nice_max = (rmax / spacing).ceil() * spacing;
    let mut ns = (nice_max - nice_min) / spacing;
    ns = if (ns - ns.round()).abs() <= spacing / 1000.0 {
        ns.round()
    } else {
        ns.ceil()
    };
    let dp = decimal_places(spacing).max(decimal_places(nice_min));
    let factor = 10f64.powi(dp);
    nice_min = (nice_min * factor).round() / factor;
    nice_max = (nice_max * factor).round() / factor;
    let mut ticks = Vec::new();
    let mut j = 0;
    if let Some(m) = opt_min {
        ticks.push(m);
        if nice_min <= m {
            j = 1;
        }
    }
    while f64::from(j) < ns {
        let v = ((nice_min + f64::from(j) * spacing) * factor).round() / factor;
        if opt_max.is_some_and(|m| v > m) {
            break;
        }
        ticks.push(v);
        j += 1;
    }
    match opt_max {
        Some(m) => {
            if ticks.last().is_none_or(|l| (l - m).abs() > 1e-9) {
                ticks.push(m);
            }
        }
        None => ticks.push(nice_max),
    }
    (ticks, spacing)
}

fn grace(min: f64, max: f64, grace: Option<&Value>, begin_at_zero: bool) -> (f64, f64) {
    let range = (max - min) / 2.0;
    let change = match grace {
        Some(Value::String(s)) if s.ends_with('%') => {
            s.trim_end_matches('%').parse::<f64>().unwrap_or(0.0) / 100.0 * range
        }
        Some(v) => num(Some(v)).unwrap_or(0.0),
        None => 0.0,
    };
    let keep = |v: f64, add: f64| {
        if begin_at_zero && v == 0.0 {
            0.0
        } else {
            v + add
        }
    };
    (keep(min, -change.abs()), keep(max, change))
}

fn linear_scale(
    opts: &Value,
    dmin: f64,
    dmax: f64,
    length: f32,
    font_lh: f32,
    horizontal: bool,
) -> LinearScale {
    let begin_at_zero = boolean(get(opts, &["beginAtZero"]), false);
    let opt_min =
        num(get(opts, &["min"])).or_else(|| num(get(opts, &["suggestedMin"])).map(|s| s.min(dmin)));
    let opt_max =
        num(get(opts, &["max"])).or_else(|| num(get(opts, &["suggestedMax"])).map(|s| s.max(dmax)));
    let (mut min, mut max) = (dmin, dmax);
    if !min.is_finite() || !max.is_finite() {
        min = 0.0;
        max = 1.0;
    }
    if let Some(m) = opt_min {
        min = m;
    }
    if let Some(m) = opt_max {
        max = m;
    }
    if begin_at_zero {
        min = min.min(0.0);
        max = max.max(0.0);
    }
    if (min - max).abs() < f64::EPSILON {
        let offset = if max == 0.0 { 1.0 } else { (max * 0.05).abs() };
        max += offset;
        if !begin_at_zero {
            min -= offset;
        }
    }
    let (gmin, gmax) = grace(min, max, get(opts, &["grace"]), begin_at_zero);
    let explicit_min = num(get(opts, &["min"]));
    let explicit_max = num(get(opts, &["max"]));
    let lh = f64::from(font_lh.max(1.0));
    let limit = if horizontal {
        (f64::from(length) / lh.clamp(1.0, 40.0)).ceil()
    } else {
        (f64::from(length) / lh.min(40.0)).ceil()
    };
    let max_ticks = num(get(opts, &["ticks", "maxTicksLimit"]))
        .unwrap_or(11.0)
        .min(limit)
        .max(2.0) as usize;
    let step = num(get(opts, &["ticks", "stepSize"]));
    let (ticks, spacing) = generate_ticks(gmin, gmax, max_ticks, explicit_min, explicit_max, step);
    let (mut smin, mut smax) = (gmin, gmax);
    if string(get(opts, &["bounds"])).unwrap_or("ticks") == "ticks" && !ticks.is_empty() {
        smin = ticks.iter().copied().fold(f64::MAX, f64::min);
        smax = ticks.iter().copied().fold(f64::MIN, f64::max);
    }
    LinearScale {
        min: smin,
        max: smax,
        ticks,
        spacing,
        reverse: boolean(get(opts, &["reverse"]), false),
    }
}

impl LinearScale {
    fn pixel(&self, v: f64, start: f32, end: f32) -> f32 {
        let t = if self.max > self.min {
            (v - self.min) / (self.max - self.min)
        } else {
            0.0
        };
        let t = if self.reverse { 1.0 - t } else { t };
        start + (end - start) * t as f32
    }
}

fn tick_label(opts: &Value, v: f64, spacing: f64) -> String {
    let ticks = get(opts, &["ticks"]);
    let custom = ticks.is_some_and(|t| {
        t.get("presentonFormat").is_some()
            || t.get("callback").and_then(Value::as_str) == Some("function")
    });
    if custom {
        format_value(v)
    } else {
        default_tick_format(v, spacing)
    }
}

// ------------------------------------------------------------------ painter

#[derive(Debug, Clone, Copy)]
struct Area {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Area {
    fn w(&self) -> f32 {
        self.right - self.left
    }
    fn h(&self) -> f32 {
        self.bottom - self.top
    }
}

fn padding(v: Option<&Value>) -> [f32; 4] {
    match v {
        Some(Value::Object(o)) => {
            let g = |k: &str| num(o.get(k)).unwrap_or(0.0) as f32;
            [g("top"), g("right"), g("bottom"), g("left")]
        }
        Some(v) => [num(Some(v)).unwrap_or(0.0) as f32; 4],
        None => [0.0; 4],
    }
}

fn stroke(width: f32) -> StrokeStyle {
    StrokeStyle::new(width)
}

fn line_path(x1: f32, y1: f32, x2: f32, y2: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    pb.finish()
}

// ------------------------------------------------------------------ recorded drawings

/// How wide a recorded text in a font of this `(size, weight, italic)` is.
pub fn text_width(ctx: &mut Ctx<'_>, text: &str, family: &str, (size, weight, italic): (f32, f32, bool)) -> f32 {
    let font = Font { family: family.to_owned(), size, weight, italic, line_height: size };
    Painter { ctx, web_fonts: true, recorded: true }.measure(text, &font)
}

/// Repeat a recorded canvas drawing in a `w`×`h` box at the canvas origin. The recording comes
/// from untrusted scripts, so nothing in it is taken to be sensible.
pub fn replay(ctx: &mut Ctx<'_>, canvas: &mut dyn Canvas, drawing: &CanvasDrawing, w: f32, h: f32) {
    let Some(bounds) = rect_path(0.0, 0.0, w, h) else { return };
    if !(drawing.width > 0.0 && drawing.height > 0.0) {
        return;
    }
    let mut p = Painter { ctx, web_fonts: true, recorded: true };
    canvas.push_clip(&bounds, FillRule::Winding);
    canvas.push_transform(Transform::from_scale(w / drawing.width, h / drawing.height));
    let mut clips = 0usize;
    for op in &drawing.ops {
        match op {
            CanvasOp::Fill { path, paint, alpha, evenodd } => {
                if let (Some(path), Some(paint)) = (recorded_path(path), recorded_paint(paint, *alpha)) {
                    canvas.fill_path(&path, &paint, rule(*evenodd));
                }
            }
            CanvasOp::Stroke { path, paint, alpha, line } => {
                if let (Some(path), Some(paint), Some(style)) =
                    (recorded_path(path), recorded_paint(paint, *alpha), recorded_line(line))
                {
                    canvas.stroke_path(&path, &paint, &style);
                }
            }
            CanvasOp::Text(text) => p.recorded_text(canvas, text),
            CanvasOp::Clip { path, evenodd } => {
                // An empty clip hides everything drawn under it.
                let nothing = || rect_path(-2.0, -2.0, 1.0, 1.0).unwrap_or_else(|| bounds.clone());
                canvas.push_clip(&recorded_path(path).unwrap_or_else(nothing), rule(*evenodd));
                clips += 1;
            }
            CanvasOp::Unclip => {
                if clips > 0 {
                    canvas.pop();
                    clips -= 1;
                }
            }
        }
    }
    for _ in 0..clips + 2 {
        canvas.pop();
    }
}

fn rule(evenodd: bool) -> FillRule {
    if evenodd { FillRule::EvenOdd } else { FillRule::Winding }
}

fn recorded_path(flat: &[f32]) -> Option<Path> {
    const FAR: f32 = 100_000.0;
    let mut pb = PathBuilder::new();
    let mut rest = flat;
    while let Some((&verb, tail)) = rest.split_first() {
        let count = match verb as i32 {
            0 | 1 => 2,
            2 => 6,
            _ => 0,
        };
        let points = tail.get(..count)?;
        if !points.iter().all(|v| v.is_finite()) {
            return None;
        }
        let c = |i: usize| points[i].clamp(-FAR, FAR);
        match verb as i32 {
            0 => pb.move_to(c(0), c(1)),
            1 => pb.line_to(c(0), c(1)),
            2 => pb.cubic_to(c(0), c(1), c(2), c(3), c(4), c(5)),
            _ => pb.close(),
        }
        rest = &tail[count..];
    }
    pb.finish()
}

fn recorded_paint(paint: &CanvasPaint, alpha: f32) -> Option<Paint> {
    if let Some(color) = &paint.color {
        return Some(Paint::Solid(recorded_color(color).with_alpha(alpha.clamp(0.0, 1.0))));
    }
    let stops: Vec<Stop> = paint
        .stops
        .iter()
        .map(|(offset, color)| Stop { offset: offset.clamp(0.0, 1.0), color: recorded_color(color).with_alpha(alpha.clamp(0.0, 1.0)) })
        .collect();
    let [a, b, c, d, e, f] = paint.m.unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let transform = Transform::from_row(a, b, c, d, e, f);
    transform.invert()?;
    let last = stops.last()?.color;
    let spread = Spread::Pad;
    if let Some([x1, y1, x2, y2]) = paint.linear {
        // A canvas paints nothing with a gradient between equal points.
        return ((x1, y1) != (x2, y2)).then_some(Paint::Linear { x1, y1, x2, y2, stops, spread, transform });
    }
    let [fx, fy, r0, cx, cy, r] = paint.radial?;
    if r <= 0.0 {
        return Some(Paint::Solid(last));
    }
    // The start circle's radius becomes an offset of the stops.
    let inner = (r0 / r).clamp(0.0, 1.0);
    let stops = stops.into_iter().map(|s| Stop { offset: inner + s.offset * (1.0 - inner), ..s }).collect();
    Some(Paint::Radial { fx, fy, cx, cy, r, stops, spread, transform })
}

fn recorded_color(s: &str) -> Color {
    let c = css::authored_color(s).unwrap_or(css::Rgba::BLACK);
    let b = |x: f64| x.round().clamp(0.0, 255.0) as u8;
    Color { r: b(c.r), g: b(c.g), b: b(c.b), a: c.a.clamp(0.0, 1.0) as f32 }
}

fn recorded_line(line: &CanvasLine) -> Option<StrokeStyle> {
    if !(line.width > 0.0 && line.width < 10_000.0) {
        return None;
    }
    let mut style = StrokeStyle::new(line.width);
    style.cap = match line.cap.as_str() {
        "round" => LineCap::Round,
        "square" => LineCap::Square,
        _ => LineCap::Butt,
    };
    style.join = match line.join.as_str() {
        "round" => LineJoin::Round,
        "bevel" => LineJoin::Bevel,
        _ => LineJoin::Miter,
    };
    style.miter_limit = line.miter.clamp(1.0, 100.0);
    // Dashes too short to see would only cost time.
    let usable = line.dash.iter().all(|d| d.is_finite() && *d >= 0.0) && line.dash.iter().sum::<f32>() >= 0.5;
    if usable && line.dash.len() <= 32 {
        style.dash = Some((line.dash.clone(), if line.dash_offset.is_finite() { line.dash_offset } else { 0.0 }));
    }
    Some(style)
}

impl Painter<'_, '_> {
    fn recorded_text(&mut self, canvas: &mut dyn Canvas, t: &CanvasText) {
        let [a, b, c, d, e, f] = t.m;
        let transform = Transform::from_row(a, b, c, d, e, f);
        if transform.invert().is_none() || !(t.font.size > 0.0 && t.font.size < 2000.0) {
            return;
        }
        let Some(Paint::Solid(color)) = recorded_paint(&t.paint, t.alpha) else { return };
        let font = Font {
            family: t.font.family.clone(),
            size: t.font.size,
            weight: t.font.weight,
            italic: t.font.italic,
            line_height: t.font.size,
        };
        let align = match t.align.as_str() {
            "center" => Align::Center,
            "right" => Align::Right,
            _ => Align::Left,
        };
        let base = match t.baseline.as_str() {
            "top" => Baseline::Top,
            "hanging" => Baseline::Hanging,
            "middle" => Baseline::Middle,
            "bottom" => Baseline::Bottom,
            "ideographic" => Baseline::Ideographic,
            _ => Baseline::Alphabetic,
        };
        if (a, b, c, d) == (1.0, 0.0, 0.0, 1.0) {
            self.text(canvas, &t.text, &font, color, t.x + e, t.y + f, align, base, 0.0);
            return;
        }
        canvas.push_transform(transform);
        self.text(canvas, &t.text, &font, color, t.x, t.y, align, base, 0.0);
        canvas.pop();
    }
}

/// Paint `cfg` into a `w`×`h` box at the canvas origin.
pub fn paint(ctx: &mut Ctx<'_>, canvas: &mut dyn Canvas, cfg: &ChartConfig, w: f32, h: f32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let web_fonts = ctx.chart_web_fonts;
    let mut p = Painter { ctx, web_fonts, recorded: false };
    let opts = &cfg.options;
    let kind = cfg.kind.as_str();
    let pad = padding(get(opts, &["layout", "padding"]));
    let mut area = Area {
        left: pad[3],
        top: pad[0],
        right: w - pad[1],
        bottom: h - pad[2],
    };

    // Title and legend boxes.
    if boolean(get(opts, &["plugins", "title", "display"]), false) {
        let font = Font::resolve(opts, get(opts, &["plugins", "title", "font"]), 12.0);
        let lines: Vec<String> = match get(opts, &["plugins", "title", "text"]) {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        if !lines.is_empty() {
            let tp = padding(get(opts, &["plugins", "title", "padding"]));
            let tpad = if get(opts, &["plugins", "title", "padding"]).is_some_and(Value::is_number)
            {
                [tp[0], 0.0, tp[0], 0.0]
            } else {
                tp
            };
            let height = font.line_height * lines.len() as f32 + tpad[0] + tpad[2];
            let color = color_at(get(opts, &["plugins", "title", "color"]), 0)
                .unwrap_or(Color::rgba(0x66, 0x66, 0x66, 1.0));
            for (i, l) in lines.iter().enumerate() {
                let y = area.top + tpad[0] + font.line_height * (i as f32 + 0.5);
                p.text(
                    canvas,
                    l,
                    &font,
                    color,
                    (area.left + area.right) / 2.0,
                    y,
                    Align::Center,
                    Baseline::Middle,
                    0.0,
                );
            }
            area.top += height;
        }
    }
    let legend_items = legend_items(cfg);
    if boolean(get(opts, &["plugins", "legend", "display"]), true) && !legend_items.is_empty() {
        legend(&mut p, canvas, opts, &legend_items, &mut area);
    }

    match kind {
        "pie" | "doughnut" => arc_chart(&mut p, canvas, cfg, area, kind == "doughnut"),
        "polarArea" => polar_chart(&mut p, canvas, cfg, area),
        "radar" => radar_chart(&mut p, canvas, cfg, area),
        _ => cartesian(&mut p, canvas, cfg, area, w, h),
    }
}

struct LegendItem {
    text: String,
    fill: Option<Color>,
    stroke: Option<Color>,
    stroke_width: f32,
}

fn legend_items(cfg: &ChartConfig) -> Vec<LegendItem> {
    match cfg.kind.as_str() {
        "pie" | "doughnut" | "polarArea" => {
            let ds = cfg.datasets.first();
            cfg.labels
                .iter()
                .enumerate()
                .map(|(i, l)| LegendItem {
                    text: label_text(l),
                    fill: ds.and_then(|d| color_at(d.get("backgroundColor"), i)),
                    stroke: ds.and_then(|d| color_at(d.get("borderColor"), i)),
                    stroke_width: ds
                        .and_then(|d| num_at(d.get("borderWidth"), i))
                        .unwrap_or(0.0) as f32,
                })
                .collect()
        }
        _ => {
            // With `usePointStyle` the legend shows the dataset's first point.
            let point = boolean(
                get(
                    &cfg.options,
                    &["plugins", "legend", "labels", "usePointStyle"],
                ),
                false,
            );
            cfg.datasets
                .iter()
                .map(|d| {
                    let kind = string(d.get("type")).unwrap_or(cfg.kind.as_str());
                    let pt = point && kind != "bar";
                    let pick = |pk: &str, k: &str| {
                        if pt {
                            d.get(pk).filter(|v| !v.is_null()).or_else(|| d.get(k))
                        } else {
                            d.get(k)
                        }
                    };
                    LegendItem {
                        text: d
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        fill: color_at(pick("pointBackgroundColor", "backgroundColor"), 0),
                        stroke: color_at(pick("pointBorderColor", "borderColor"), 0),
                        stroke_width: num_at(pick("pointBorderWidth", "borderWidth"), 0)
                            .unwrap_or(if pt { 1.0 } else { 0.0 })
                            as f32,
                    }
                })
                .collect()
        }
    }
}

fn label_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(label_text).collect::<Vec<_>>().join(" "),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn legend(
    p: &mut Painter<'_, '_>,
    canvas: &mut dyn Canvas,
    opts: &Value,
    items: &[LegendItem],
    area: &mut Area,
) {
    let lo = get(opts, &["plugins", "legend", "labels"])
        .cloned()
        .unwrap_or(Value::Null);
    let font = Font::resolve(opts, lo.get("font"), 12.0);
    let fs = font.size;
    let pad = num(lo.get("padding")).unwrap_or(10.0) as f32;
    let point = boolean(lo.get("usePointStyle"), false);
    let mut box_h = num(lo.get("boxHeight")).map_or(fs, |v| v as f32);
    let mut box_w = num(lo.get("boxWidth")).map_or(fs, |v| v as f32);
    if point {
        box_h = box_h.min(fs);
        box_w = num(lo.get("pointStyleWidth")).map_or(box_h, |v| v as f32);
    }
    let item_h = fs.max(box_h);
    let position = string(get(opts, &["plugins", "legend", "position"]))
        .unwrap_or("top")
        .to_owned();
    let color = color_at(lo.get("color"), 0)
        .or_else(|| color_at(get(opts, &["color"]), 0))
        .unwrap_or(Color::rgba(0x66, 0x66, 0x66, 1.0));
    let widths: Vec<f32> = items
        .iter()
        .map(|it| box_w + fs / 2.0 + p.measure(&it.text, &font))
        .collect();
    let horizontal = position == "top" || position == "bottom";
    if horizontal {
        let max_w = area.w();
        let line_h = item_h + pad;
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut row_w: Vec<f32> = Vec::new();
        for (i, iw) in widths.iter().enumerate() {
            if rows.is_empty() || row_w.last().copied().unwrap_or(0.0) + iw + 2.0 * pad > max_w {
                rows.push(Vec::new());
                row_w.push(0.0);
            }
            if let Some(r) = rows.last_mut() {
                r.push(i);
            }
            if let Some(l) = row_w.last_mut() {
                *l += iw + pad;
            }
        }
        let height = rows.len() as f32 * line_h + 10.0;
        let top = if position == "top" {
            area.top
        } else {
            area.bottom - height
        };
        for (r, row) in rows.iter().enumerate() {
            let mut x = area.left + (max_w - row_w[r]) / 2.0 + pad / 2.0;
            let y = top + 10.0 / 2.0 + pad / 2.0 + r as f32 * line_h;
            for &i in row {
                legend_item(
                    p, canvas, &items[i], &font, color, x, y, box_w, box_h, point,
                );
                x += widths[i] + pad;
            }
        }
        if position == "top" {
            area.top += height;
        } else {
            area.bottom -= height;
        }
    } else {
        let col_w = widths.iter().copied().fold(0.0, f32::max) + pad * 2.0;
        let total_h = items.len() as f32 * (item_h + pad);
        let x0 = if position == "left" {
            area.left + pad
        } else {
            area.right - col_w + pad
        };
        let mut y = (area.top + area.bottom) / 2.0 - total_h / 2.0;
        for it in items {
            legend_item(p, canvas, it, &font, color, x0, y, box_w, box_h, point);
            y += item_h + pad;
        }
        if position == "left" {
            area.left += col_w;
        } else {
            area.right -= col_w;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn legend_item(
    p: &mut Painter<'_, '_>,
    canvas: &mut dyn Canvas,
    it: &LegendItem,
    font: &Font,
    color: Color,
    x: f32,
    y: f32,
    box_w: f32,
    box_h: f32,
    point: bool,
) {
    let fs = font.size;
    let cy = y + fs / 2.0;
    if point {
        let r = box_h * std::f32::consts::SQRT_2 / 2.0;
        if let Some(path) = crate::paint::ellipse_path(x + box_w / 2.0, cy, r, r) {
            if let Some(f) = it.fill {
                canvas.fill_path(&path, &Paint::Solid(f), FillRule::Winding);
            }
            if let Some(s) = it.stroke
                && it.stroke_width > 0.0
            {
                canvas.stroke_path(&path, &Paint::Solid(s), &stroke(it.stroke_width));
            }
        }
    } else if let Some(path) = rect_path(x, cy - box_h / 2.0, box_w, box_h) {
        if let Some(f) = it.fill {
            canvas.fill_path(&path, &Paint::Solid(f), FillRule::Winding);
        }
        if let Some(s) = it.stroke
            && it.stroke_width > 0.0
        {
            canvas.stroke_path(
                &path,
                &Paint::Solid(s),
                &stroke(it.stroke_width.min(box_w / 2.0)),
            );
        }
    }
    p.text(
        canvas,
        &it.text,
        font,
        color,
        x + box_w + fs / 2.0,
        cy,
        Align::Left,
        Baseline::Middle,
        0.0,
    );
}

// ------------------------------------------------------------------ cartesian charts

struct Axis<'v> {
    opts: &'v Value,
    display: bool,
    font: Font,
    ticks_display: bool,
    tick_len: f32,
    tick_pad: f32,
    title: Option<(String, Font, Color, [f32; 2])>,
}

fn axis<'v>(opts: &'v Value, chart: &'v Value) -> Axis<'v> {
    let display = opts.get("display").and_then(Value::as_bool).unwrap_or(true);
    let font = Font::resolve(chart, get(opts, &["ticks", "font"]), 12.0);
    let ticks_display = boolean(get(opts, &["ticks", "display"]), true);
    let tick_len = if boolean(get(opts, &["grid", "drawTicks"]), true) {
        num(get(opts, &["grid", "tickLength"])).unwrap_or(8.0) as f32
    } else {
        0.0
    };
    let tick_pad = num(get(opts, &["ticks", "padding"])).unwrap_or(3.0) as f32;
    let title = if boolean(get(opts, &["title", "display"]), false) {
        let text = string(get(opts, &["title", "text"]))
            .unwrap_or("")
            .to_owned();
        let f = Font::resolve(chart, get(opts, &["title", "font"]), 12.0);
        let c = color_at(get(opts, &["title", "color"]), 0)
            .or_else(|| color_at(get(chart, &["color"]), 0))
            .unwrap_or(Color::rgba(0x66, 0x66, 0x66, 1.0));
        let tp = padding(get(opts, &["title", "padding"]));
        let tp = if get(opts, &["title", "padding"]).is_some_and(Value::is_object) {
            [tp[0], tp[2]]
        } else if get(opts, &["title", "padding"]).is_some() {
            [tp[0], tp[0]]
        } else {
            [4.0, 4.0]
        };
        (!text.is_empty()).then_some((text, f, c, tp))
    } else {
        None
    };
    Axis {
        opts,
        display,
        font,
        ticks_display,
        tick_len,
        tick_pad,
        title,
    }
}

impl Axis<'_> {
    fn title_size(&self) -> f32 {
        self.title
            .as_ref()
            .map_or(0.0, |(_, f, _, p)| f.line_height + p[0] + p[1])
    }
    fn tick_color(&self, chart: &Value) -> Color {
        color_at(get(self.opts, &["ticks", "color"]), 0)
            .or_else(|| color_at(get(chart, &["color"]), 0))
            .unwrap_or(Color::rgba(0x66, 0x66, 0x66, 1.0))
    }
}

/// A dataset's resolved bar/line/point styles.
struct Ds<'v> {
    v: &'v Value,
    kind: String,
    values: Vec<Option<f64>>,
    xs: Vec<Option<f64>>,
}

fn cartesian(
    p: &mut Painter<'_, '_>,
    canvas: &mut dyn Canvas,
    cfg: &ChartConfig,
    mut area: Area,
    cw: f32,
    ch: f32,
) {
    let opts = &cfg.options;
    let base_kind = cfg.kind.as_str();
    let horizontal = base_kind == "bar" && string(get(opts, &["indexAxis"])) == Some("y");
    let numeric_x = matches!(base_kind, "scatter" | "bubble");
    let scales = get(opts, &["scales"]).cloned().unwrap_or(Value::Null);
    let null = Value::Null;
    let xo = scales.get("x").unwrap_or(&null);
    let yo = scales.get("y").unwrap_or(&null);
    // Index axis (category) and value axis.
    let (cat_o, val_o) = if horizontal { (yo, xo) } else { (xo, yo) };
    let stacked = boolean(cat_o.get("stacked"), false) || boolean(val_o.get("stacked"), false);
    let ds: Vec<Ds<'_>> = cfg
        .datasets
        .iter()
        .filter(|d| !boolean(d.get("hidden"), false))
        .map(|d| {
            let data = d
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ds {
                v: d,
                kind: string(d.get("type")).unwrap_or(base_kind).to_owned(),
                values: data.iter().map(|r| y_value(r, horizontal)).collect(),
                xs: data
                    .iter()
                    .map(|r| r.get("x").and_then(|x| num(Some(x))))
                    .collect(),
            }
        })
        .collect();
    let n_cat = if numeric_x {
        0
    } else {
        cfg.labels
            .len()
            .max(ds.iter().map(|d| d.values.len()).max().unwrap_or(0))
    };

    // Value range.
    let (mut vmin, mut vmax) = (f64::MAX, f64::MIN);
    if stacked {
        for i in 0..n_cat {
            let (mut pos, mut neg) = (0.0, 0.0);
            for d in &ds {
                if let Some(Some(v)) = d.values.get(i) {
                    if *v >= 0.0 {
                        pos += v;
                    } else {
                        neg += v;
                    }
                }
            }
            vmin = vmin.min(neg).min(pos);
            vmax = vmax.max(pos).max(neg);
        }
    } else {
        for d in &ds {
            for v in d.values.iter().flatten() {
                vmin = vmin.min(*v);
                vmax = vmax.max(*v);
            }
        }
    }
    let (mut xmin, mut xmax) = (f64::MAX, f64::MIN);
    if numeric_x {
        for d in &ds {
            for v in d.xs.iter().flatten() {
                xmin = xmin.min(*v);
                xmax = xmax.max(*v);
            }
        }
    }
    let cat_axis = axis(cat_o, opts);
    let val_axis = axis(val_o, opts);
    let cat_labels: Vec<String> = (0..n_cat)
        .map(|i| cfg.labels.get(i).map(label_text).unwrap_or_default())
        .collect();

    // Pass 1: scale sizes. The vertical axis width depends on its tick labels, which depend
    // on the area height; Chart.js iterates, one refinement is enough here.
    let (x_axis, y_axis) = if horizontal {
        (&val_axis, &cat_axis)
    } else {
        (&cat_axis, &val_axis)
    };
    let x_h = if x_axis.display {
        (if x_axis.ticks_display {
            x_axis.font.line_height + 2.0 * x_axis.tick_pad
        } else {
            0.0
        }) + x_axis.tick_len
            + x_axis.title_size()
    } else {
        0.0
    };
    let y_area_h = area.h() - x_h;
    let build_val = |len: f32, horiz: bool| {
        linear_scale(
            val_o,
            if vmin >= f64::MAX { 0.0 } else { vmin },
            if vmax <= f64::MIN { 1.0 } else { vmax },
            len,
            val_axis.font.line_height,
            horiz,
        )
    };
    let y_labels: Vec<String> = if horizontal {
        cat_labels.clone()
    } else {
        let s = build_val(y_area_h, false);
        s.ticks
            .iter()
            .map(|t| tick_label(val_o, *t, s.spacing))
            .collect()
    };
    let y_label_w = y_labels
        .iter()
        .map(|l| p.measure(l, &y_axis.font))
        .fold(0.0, f32::max);
    let y_w = if y_axis.display {
        (if y_axis.ticks_display {
            y_label_w + 2.0 * y_axis.tick_pad
        } else {
            0.0
        }) + y_axis.tick_len
            + y_axis.title_size()
    } else {
        0.0
    };
    // Tick label overhang paddings.
    // Scale paddings (Chart.js `_calculatePadding` / `handleMaxPadding`): the chart area
    // keeps half a tick label plus the tick padding from the canvas edges.
    let mut chart = Area {
        left: area.left + y_w,
        top: area.top,
        right: area.right,
        bottom: area.bottom - x_h,
    };
    if y_axis.display && y_axis.ticks_display {
        let half = y_axis.font.line_height / 2.0 + y_axis.tick_pad;
        chart.top = chart.top.max(half);
        chart.bottom = chart.bottom.min(ch - half);
    }
    let cat_offset = cat_o
        .get("offset")
        .and_then(Value::as_bool)
        .unwrap_or(ds.iter().any(|d| d.kind == "bar"));
    let x_scale_lin = |len: f32| {
        if horizontal {
            Some(build_val(len, true))
        } else if numeric_x {
            Some(linear_scale(
                xo,
                if xmin >= f64::MAX { 0.0 } else { xmin },
                if xmax <= f64::MIN { 1.0 } else { xmax },
                len,
                cat_axis.font.line_height,
                true,
            ))
        } else {
            None
        }
    };
    if x_axis.display && x_axis.ticks_display {
        let (first, last, offset) = if let Some(s) = x_scale_lin(chart.w()) {
            (
                s.ticks
                    .first()
                    .map(|t| tick_label(x_axis.opts, *t, s.spacing))
                    .unwrap_or_default(),
                s.ticks
                    .last()
                    .map(|t| tick_label(x_axis.opts, *t, s.spacing))
                    .unwrap_or_default(),
                0.0,
            )
        } else {
            let slot = if cat_offset {
                chart.w() / n_cat.max(1) as f32 / 2.0
            } else {
                0.0
            };
            (
                cat_labels.first().cloned().unwrap_or_default(),
                cat_labels.last().cloned().unwrap_or_default(),
                slot,
            )
        };
        let width = chart.w().max(1.0);
        let pad = |label: &str, p: &mut Painter<'_, '_>| {
            let half = p.measure(label, &x_axis.font) / 2.0;
            ((half - offset + x_axis.tick_pad) * width / (width - offset).max(1.0)).max(0.0)
        };
        let (pl, pr) = (pad(&first, p), pad(&last, p));
        chart.left = chart.left.max(pl);
        chart.right = chart.right.min(cw - pr);
    }
    if chart.w() <= 1.0 || chart.h() <= 1.0 {
        return;
    }
    area = chart;
    let val_scale = build_val(if horizontal { area.w() } else { area.h() }, horizontal);
    let x_num = if numeric_x {
        x_scale_lin(area.w())
    } else {
        None
    };

    // Category geometry.
    let (cat_start, cat_end) = if horizontal {
        (area.top, area.bottom)
    } else {
        (area.left, area.right)
    };
    let cat_px = |i: f64| -> f32 {
        let n = n_cat as f64;
        if cat_offset {
            cat_start + ((i + 0.5) / n.max(1.0)) as f32 * (cat_end - cat_start)
        } else if n_cat <= 1 {
            (cat_start + cat_end) / 2.0
        } else {
            cat_start + (i / (n - 1.0)) as f32 * (cat_end - cat_start)
        }
    };
    let (vstart, vend) = if horizontal {
        (area.left, area.right)
    } else {
        (area.bottom, area.top)
    };
    let vpx = |v: f64| val_scale.pixel(v, vstart, vend);
    let xpx = |v: f64| {
        x_num
            .as_ref()
            .map_or(area.left, |s| s.pixel(v, area.left, area.right))
    };

    // Grid lines.
    let grid_line =
        |canvas: &mut dyn Canvas, o: &Value, x1: f32, y1: f32, x2: f32, y2: f32, i: usize| {
            if !boolean(get(o, &["grid", "display"]), true)
                || !boolean(get(o, &["grid", "drawOnChartArea"]), true)
            {
                return;
            }
            let c = color_at(get(o, &["grid", "color"]), i).unwrap_or(Color::rgba(0, 0, 0, 0.1));
            let lw = num_at(get(o, &["grid", "lineWidth"]), i).unwrap_or(1.0) as f32;
            if let Some(path) = line_path(x1, y1, x2, y2) {
                canvas.stroke_path(&path, &Paint::Solid(c), &stroke(lw));
            }
        };
    let tick_mark =
        |canvas: &mut dyn Canvas, o: &Value, x1: f32, y1: f32, x2: f32, y2: f32, i: usize| {
            if !boolean(get(o, &["grid", "display"]), true)
                || !boolean(get(o, &["grid", "drawTicks"]), true)
            {
                return;
            }
            let c = color_at(get(o, &["grid", "tickColor"]), i)
                .or_else(|| color_at(get(o, &["grid", "color"]), i))
                .unwrap_or(Color::rgba(0, 0, 0, 0.1));
            let lw = num_at(get(o, &["grid", "tickWidth"]), i)
                .or_else(|| num_at(get(o, &["grid", "lineWidth"]), i))
                .unwrap_or(1.0) as f32;
            if let Some(path) = line_path(x1, y1, x2, y2) {
                canvas.stroke_path(&path, &Paint::Solid(c), &stroke(lw));
            }
        };
    let align_px = |v: f32, w: f32| {
        if (w as i32) % 2 == 1 {
            v.floor() + 0.5
        } else {
            v.round()
        }
    };

    // Value axis grid + labels.
    let vcolor = val_axis.tick_color(opts);
    for (i, t) in val_scale.ticks.iter().enumerate() {
        let pxv = align_px(vpx(*t), 1.0);
        let label = tick_label(val_o, *t, val_scale.spacing);
        if horizontal {
            if val_axis.display {
                grid_line(canvas, val_o, pxv, area.top, pxv, area.bottom, i);
                tick_mark(
                    canvas,
                    val_o,
                    pxv,
                    area.bottom,
                    pxv,
                    area.bottom + val_axis.tick_len,
                    i,
                );
                if val_axis.ticks_display {
                    p.text(
                        canvas,
                        &label,
                        &val_axis.font,
                        vcolor,
                        vpx(*t),
                        area.bottom + val_axis.tick_len + val_axis.tick_pad,
                        Align::Center,
                        Baseline::Top,
                        0.0,
                    );
                }
            }
        } else if val_axis.display {
            grid_line(canvas, val_o, area.left, pxv, area.right, pxv, i);
            tick_mark(
                canvas,
                val_o,
                area.left - val_axis.tick_len,
                pxv,
                area.left,
                pxv,
                i,
            );
            if val_axis.ticks_display {
                p.text(
                    canvas,
                    &label,
                    &val_axis.font,
                    vcolor,
                    area.left - val_axis.tick_len - val_axis.tick_pad,
                    vpx(*t),
                    Align::Right,
                    Baseline::Middle,
                    0.0,
                );
            }
        }
    }
    // Category / x axis grid + labels.
    let ccolor = cat_axis.tick_color(opts);
    if let Some(xs) = &x_num {
        for (i, t) in xs.ticks.iter().enumerate() {
            let pxv = align_px(xs.pixel(*t, area.left, area.right), 1.0);
            if cat_axis.display {
                grid_line(canvas, xo, pxv, area.top, pxv, area.bottom, i);
                tick_mark(
                    canvas,
                    xo,
                    pxv,
                    area.bottom,
                    pxv,
                    area.bottom + cat_axis.tick_len,
                    i,
                );
                if cat_axis.ticks_display {
                    let label = tick_label(xo, *t, xs.spacing);
                    p.text(
                        canvas,
                        &label,
                        &cat_axis.font,
                        ccolor,
                        xs.pixel(*t, area.left, area.right),
                        area.bottom + cat_axis.tick_len + cat_axis.tick_pad,
                        Align::Center,
                        Baseline::Top,
                        0.0,
                    );
                }
            }
        }
    } else if cat_axis.display {
        // Grid lines at category boundaries when offset, else at the labels.
        let n_lines = if cat_offset { n_cat + 1 } else { n_cat };
        let grid_offset = boolean(get(cat_o, &["grid", "offset"]), cat_offset);
        for i in 0..n_lines {
            let pos = if grid_offset && cat_offset {
                cat_start + (i as f32 / n_cat.max(1) as f32) * (cat_end - cat_start)
            } else {
                cat_px(i as f64)
            };
            let pv = align_px(pos, 1.0);
            if horizontal {
                grid_line(canvas, cat_o, area.left, pv, area.right, pv, i);
                tick_mark(
                    canvas,
                    cat_o,
                    area.left - cat_axis.tick_len,
                    pv,
                    area.left,
                    pv,
                    i,
                );
            } else {
                grid_line(canvas, cat_o, pv, area.top, pv, area.bottom, i);
                tick_mark(
                    canvas,
                    cat_o,
                    pv,
                    area.bottom,
                    pv,
                    area.bottom + cat_axis.tick_len,
                    i,
                );
            }
        }
        if cat_axis.ticks_display {
            // Chart.js autoSkip: at most floor(length / tickSize (+1 without offset)) labels,
            // keeping every ceil(n / limit)-th.
            let pad_skip = num(get(cat_o, &["ticks", "autoSkipPadding"])).unwrap_or(3.0) as f32;
            let tick_size = if horizontal {
                cat_axis.font.line_height + pad_skip
            } else {
                cat_labels
                    .iter()
                    .map(|l| p.measure(l, &cat_axis.font))
                    .fold(0.0, f32::max)
                    + pad_skip
            };
            let length = (cat_end - cat_start).abs();
            let mut skip = 1usize;
            if boolean(get(cat_o, &["ticks", "autoSkip"]), true) && tick_size > 0.0 {
                let limit = num(get(cat_o, &["ticks", "maxTicksLimit"]))
                    .map_or_else(
                        || {
                            (length / tick_size + if cat_offset { 0.0 } else { 1.0 }).floor()
                                as usize
                        },
                        |m| m as usize,
                    )
                    .max(1);
                if n_cat > limit {
                    skip = n_cat.div_ceil(limit);
                }
            }
            for (i, l) in cat_labels.iter().enumerate() {
                if i % skip != 0 {
                    continue;
                }
                if horizontal {
                    p.text(
                        canvas,
                        l,
                        &cat_axis.font,
                        ccolor,
                        area.left - cat_axis.tick_len - cat_axis.tick_pad,
                        cat_px(i as f64),
                        Align::Right,
                        Baseline::Middle,
                        0.0,
                    );
                } else {
                    p.text(
                        canvas,
                        l,
                        &cat_axis.font,
                        ccolor,
                        cat_px(i as f64),
                        area.bottom + cat_axis.tick_len + cat_axis.tick_pad,
                        Align::Center,
                        Baseline::Top,
                        0.0,
                    );
                }
            }
        }
    }
    // Axis titles.
    if let Some((t, f, c, tp)) = &x_axis.title
        && x_axis.display
    {
        let y = area.bottom + x_h - tp[1] - f.line_height / 2.0;
        p.text(
            canvas,
            t,
            f,
            *c,
            (area.left + area.right) / 2.0,
            y,
            Align::Center,
            Baseline::Middle,
            0.0,
        );
    }
    if let Some((t, f, c, tp)) = &y_axis.title
        && y_axis.display
    {
        let x = area.left - y_w + tp[0] + f.line_height / 2.0;
        p.text(
            canvas,
            t,
            f,
            *c,
            x,
            (area.top + area.bottom) / 2.0,
            Align::Center,
            Baseline::Middle,
            -90.0,
        );
    }

    // Datasets.
    let n_bar = ds.iter().filter(|d| d.kind == "bar").count().max(1);
    let bar_groups = if stacked { 1 } else { n_bar };
    let mut labels: Vec<Label> = Vec::new();
    let mut pos_acc = vec![0.0f64; n_cat];
    let mut neg_acc = vec![0.0f64; n_cat];
    let mut bar_index = 0usize;
    let zero = vpx(0.0f64.clamp(val_scale.min, val_scale.max));
    for (di, d) in ds.iter().enumerate() {
        if d.kind == "bar" {
            {
                let cat_pct = num(d.v.get("categoryPercentage")).unwrap_or(0.8) as f32;
                let bar_pct = num(d.v.get("barPercentage")).unwrap_or(0.9) as f32;
                let slot = (cat_end - cat_start).abs() / n_cat.max(1) as f32;
                let chunk = slot * cat_pct / bar_groups as f32;
                let mut size = chunk * bar_pct;
                if let Some(m) = num(d.v.get("maxBarThickness")) {
                    size = size.min(m as f32);
                }
                if let Some(t) = num(d.v.get("barThickness")) {
                    size = t as f32;
                }
                let group = if stacked { 0 } else { bar_index };
                bar_index += 1;
                let radius_cfg = d.v.get("presentonBarRadius");
                let radius = match radius_cfg {
                    Some(r) => num(r.get("radius")).unwrap_or(7.0) as f32,
                    None => match d.v.get("borderRadius") {
                        Some(Value::String(s)) if s == "function" => 7.0,
                        other => num(other).unwrap_or(0.0) as f32,
                    },
                };
                let value_end_only = radius_cfg.is_some()
                    || d.v.get("borderRadius").and_then(Value::as_str) == Some("function");
                for (i, v) in d.values.iter().enumerate() {
                    let Some(v) = *v else { continue };
                    if i >= n_cat {
                        break;
                    }
                    let center = cat_px(i as f64) - slot * cat_pct / 2.0
                        + chunk * group as f32
                        + chunk / 2.0;
                    let (b, e) = if stacked {
                        let acc = if v >= 0.0 {
                            &mut pos_acc[i]
                        } else {
                            &mut neg_acc[i]
                        };
                        let base = *acc;
                        *acc += v;
                        (vpx(base), vpx(base + v))
                    } else {
                        (zero, vpx(v))
                    };
                    let fill = color_at(d.v.get("backgroundColor"), i)
                        .unwrap_or(Color::rgba(0, 0, 0, 0.1));
                    let bw = num_at(d.v.get("borderWidth"), i).unwrap_or(0.0) as f32;
                    let bc = color_at(d.v.get("borderColor"), i);
                    let len = (e - b).abs();
                    let r = radius.min(size / 2.0).min(len);
                    // Corner radii on the value end (Presenton rounds the bar's end).
                    let positive = if horizontal { e >= b } else { e <= b };
                    let radii = if !value_end_only {
                        [[r, r]; 4]
                    } else if horizontal {
                        if positive {
                            [[0.0; 2], [r, r], [r, r], [0.0; 2]]
                        } else {
                            [[r, r], [0.0; 2], [0.0; 2], [r, r]]
                        }
                    } else if positive {
                        [[r, r], [r, r], [0.0; 2], [0.0; 2]]
                    } else {
                        [[0.0; 2], [0.0; 2], [r, r], [r, r]]
                    };
                    let (x, y, w, h) = if horizontal {
                        (b.min(e), center - size / 2.0, len, size)
                    } else {
                        (center - size / 2.0, b.min(e), size, len)
                    };
                    if let Some(path) = crate::paint::rrect_path(x, y, w, h, &radii) {
                        canvas.fill_path(&path, &Paint::Solid(fill), FillRule::Winding);
                        if bw > 0.0
                            && let Some(c) = bc
                        {
                            canvas.stroke_path(&path, &Paint::Solid(c), &stroke(bw));
                        }
                    }
                    let (bx, by, ex, ey) = if horizontal {
                        (b, center, e, center)
                    } else {
                        (center, b, center, e)
                    };
                    labels.push(Label {
                        ds: di,
                        index: i,
                        raw: d
                            .v
                            .get("data")
                            .and_then(|a| a.get(i))
                            .cloned()
                            .unwrap_or(Value::Null),
                        start: (bx, by),
                        end: (ex, ey),
                        dir: None,
                        el: ElKind::Bar,
                        fill: Some(fill),
                        radius: 0.0,
                    });
                }
            }
        } else {
            {
                // Line / scatter / bubble points.
                let mut pts: Vec<Option<(f32, f32)>> = Vec::new();
                for (i, v) in d.values.iter().enumerate() {
                    let Some(v) = *v else {
                        pts.push(None);
                        continue;
                    };
                    let x = if numeric_x {
                        d.xs.get(i).copied().flatten().map_or(area.left, xpx)
                    } else {
                        cat_px(i as f64)
                    };
                    let y = if stacked && d.kind == "line" {
                        pos_acc[i.min(n_cat.saturating_sub(1))] += v;
                        vpx(pos_acc[i.min(n_cat.saturating_sub(1))])
                    } else {
                        vpx(v)
                    };
                    pts.push(Some((x, y)));
                }
                let show_line = match d.kind.as_str() {
                    "scatter" | "bubble" => boolean(d.v.get("showLine"), false),
                    _ => boolean(d.v.get("showLine"), true),
                };
                let tension = num(d.v.get("tension")).unwrap_or(0.0) as f32;
                let path = line_through(&pts, tension, area);
                let fill_mode = d.v.get("fill");
                let fill_on = match fill_mode {
                    Some(Value::Bool(b)) => *b,
                    Some(Value::String(s)) => s != "false",
                    Some(Value::Number(_)) => true,
                    _ => false,
                };
                if fill_on && let Some(fc) = color_at(d.v.get("backgroundColor"), 0) {
                    let target = match fill_mode.and_then(Value::as_str) {
                        Some("start") => vstart,
                        Some("end") => vend,
                        _ => zero,
                    };
                    if let Some(area_path) = area_path(&pts, tension, area, target, horizontal) {
                        canvas.push_clip(
                            &crate::paint::rect_path(area.left, area.top, area.w(), area.h())
                                .unwrap_or_else(|| area_path.clone()),
                            FillRule::Winding,
                        );
                        canvas.fill_path(&area_path, &Paint::Solid(fc), FillRule::Winding);
                        canvas.pop();
                    }
                }
                if show_line && let Some(path) = &path {
                    let c =
                        color_at(d.v.get("borderColor"), 0).unwrap_or(Color::rgba(0, 0, 0, 0.1));
                    let w = num_at(d.v.get("borderWidth"), 0).unwrap_or(3.0) as f32;
                    let mut s = stroke(w);
                    s.join = match string(d.v.get("borderJoinStyle")) {
                        Some("round") => LineJoin::Round,
                        Some("bevel") => LineJoin::Bevel,
                        _ => LineJoin::Miter,
                    };
                    s.cap = match string(d.v.get("borderCapStyle")) {
                        Some("round") => LineCap::Round,
                        Some("square") => LineCap::Square,
                        _ => LineCap::Butt,
                    };
                    if let Some(Value::Array(dash)) = d.v.get("borderDash")
                        && !dash.is_empty()
                    {
                        s.dash = Some((
                            dash.iter()
                                .filter_map(|x| num(Some(x)))
                                .map(|x| x as f32)
                                .collect(),
                            0.0,
                        ));
                    }
                    canvas.stroke_path(path, &Paint::Solid(c), &s);
                }
                // Points.
                let default_r = 3.0;
                for (i, pt) in pts.iter().enumerate() {
                    let Some((x, y)) = *pt else { continue };
                    let r = if d.kind == "bubble" {
                        d.v.get("data")
                            .and_then(|a| a.get(i))
                            .and_then(|o| num(o.get("r")))
                            .unwrap_or(3.0) as f32
                    } else {
                        num_at(d.v.get("pointRadius"), i)
                            .or_else(|| num_at(d.v.get("radius"), i))
                            .unwrap_or(default_r) as f32
                    };
                    let fill = color_at(d.v.get("pointBackgroundColor"), i)
                        .or_else(|| color_at(d.v.get("backgroundColor"), i));
                    let sc = color_at(d.v.get("pointBorderColor"), i)
                        .or_else(|| color_at(d.v.get("borderColor"), i));
                    let sw = num_at(d.v.get("pointBorderWidth"), i).unwrap_or(1.0) as f32;
                    if r > 0.0
                        && let Some(path) = crate::paint::ellipse_path(x, y, r, r)
                    {
                        if let Some(f) = fill {
                            canvas.fill_path(&path, &Paint::Solid(f), FillRule::Winding);
                        }
                        if sw > 0.0
                            && let Some(c) = sc
                        {
                            canvas.stroke_path(&path, &Paint::Solid(c), &stroke(sw));
                        }
                    }
                    labels.push(Label {
                        ds: di,
                        index: i,
                        raw: d
                            .v
                            .get("data")
                            .and_then(|a| a.get(i))
                            .cloned()
                            .unwrap_or(Value::Null),
                        start: (x, y),
                        end: (x, y),
                        dir: Some((0.0, -1.0)),
                        el: ElKind::Point,
                        fill,
                        radius: r,
                    });
                }
            }
        }
    }
    // Borders (drawn after datasets, as Chart.js's z=1 layer).
    for (o, ax, is_x) in [(xo, x_axis, true), (yo, y_axis, false)] {
        if !ax.display || !boolean(get(o, &["border", "display"]), true) {
            continue;
        }
        let c = color_at(get(o, &["border", "color"]), 0).unwrap_or(Color::rgba(0, 0, 0, 0.1));
        let w = num(get(o, &["border", "width"])).unwrap_or(1.0) as f32;
        let path = if is_x {
            let y = align_px(area.bottom, w);
            line_path(area.left, y, area.right, y)
        } else {
            let x = align_px(area.left, w);
            line_path(x, area.top, x, area.bottom)
        };
        if let Some(path) = path {
            canvas.stroke_path(&path, &Paint::Solid(c), &stroke(w));
        }
    }
    datalabels(p, canvas, cfg, &labels, area);
}

fn line_through(pts: &[Option<(f32, f32)>], tension: f32, area: Area) -> Option<Path> {
    let segs = segments(pts);
    let mut pb = PathBuilder::new();
    for seg in segs {
        add_curve(&mut pb, &seg, tension, area, true);
    }
    pb.finish()
}

fn segments(pts: &[Option<(f32, f32)>]) -> Vec<Vec<(f32, f32)>> {
    let mut out: Vec<Vec<(f32, f32)>> = vec![Vec::new()];
    for p in pts {
        match p {
            Some(p) => {
                if let Some(s) = out.last_mut() {
                    s.push(*p);
                }
            }
            None => out.push(Vec::new()),
        }
    }
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

/// Chart.js `splineCurve` control points (with `capBezierPoints` to the chart area).
fn add_curve(pb: &mut PathBuilder, pts: &[(f32, f32)], tension: f32, area: Area, move_first: bool) {
    let Some(&(x0, y0)) = pts.first() else { return };
    if move_first {
        pb.move_to(x0, y0);
    } else {
        pb.line_to(x0, y0);
    }
    if tension <= 0.0 || pts.len() < 3 {
        for &(x, y) in &pts[1..] {
            pb.line_to(x, y);
        }
        return;
    }
    let n = pts.len();
    let mut ctrl: Vec<((f32, f32), (f32, f32))> = Vec::with_capacity(n);
    for i in 0..n {
        let prev = pts[i.saturating_sub(1)];
        let cur = pts[i];
        let next = pts[(i + 1).min(n - 1)];
        let d01 = ((cur.0 - prev.0).powi(2) + (cur.1 - prev.1).powi(2)).sqrt();
        let d12 = ((next.0 - cur.0).powi(2) + (next.1 - cur.1).powi(2)).sqrt();
        let mut s01 = d01 / (d01 + d12);
        let mut s12 = d12 / (d01 + d12);
        if !s01.is_finite() {
            s01 = 0.0;
        }
        if !s12.is_finite() {
            s12 = 0.0;
        }
        let fa = tension * s01;
        let fb = tension * s12;
        let cap = |p: (f32, f32)| {
            (
                p.0.clamp(area.left, area.right),
                p.1.clamp(area.top, area.bottom),
            )
        };
        let prev_c = cap((
            cur.0 - fa * (next.0 - prev.0),
            cur.1 - fa * (next.1 - prev.1),
        ));
        let next_c = cap((
            cur.0 + fb * (next.0 - prev.0),
            cur.1 + fb * (next.1 - prev.1),
        ));
        ctrl.push((prev_c, next_c));
    }
    for i in 1..n {
        let (_, c1) = ctrl[i - 1];
        let (c2, _) = ctrl[i];
        pb.cubic_to(c1.0, c1.1, c2.0, c2.1, pts[i].0, pts[i].1);
    }
}

fn area_path(
    pts: &[Option<(f32, f32)>],
    tension: f32,
    area: Area,
    target: f32,
    horizontal: bool,
) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for seg in segments(pts) {
        let (first, last) = (seg[0], seg[seg.len() - 1]);
        add_curve(&mut pb, &seg, tension, area, true);
        if horizontal {
            pb.line_to(target, last.1);
            pb.line_to(target, first.1);
        } else {
            pb.line_to(last.0, target);
            pb.line_to(first.0, target);
        }
        pb.close();
    }
    pb.finish()
}

// ------------------------------------------------------------------ arc charts

fn arc_path(cx: f32, cy: f32, inner: f32, outer: f32, a0: f32, a1: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let sweep = a1 - a0;
    let steps = ((sweep.abs() / (std::f32::consts::FRAC_PI_2)).ceil() as usize).max(1);
    let seg = sweep / steps as f32;
    let k = 4.0 / 3.0 * (seg / 4.0).tan();
    let arc = |pb: &mut PathBuilder, r: f32, from: f32, n: usize, step: f32, kk: f32| {
        for s in 0..n {
            let t0 = from + step * s as f32;
            let t1 = t0 + step;
            let (c0, s0, c1, s1) = (t0.cos(), t0.sin(), t1.cos(), t1.sin());
            pb.cubic_to(
                cx + r * (c0 - kk * s0),
                cy + r * (s0 + kk * c0),
                cx + r * (c1 + kk * s1),
                cy + r * (s1 - kk * c1),
                cx + r * c1,
                cy + r * s1,
            );
        }
    };
    pb.move_to(cx + outer * a0.cos(), cy + outer * a0.sin());
    arc(&mut pb, outer, a0, steps, seg, k);
    if inner > 0.0 {
        pb.line_to(cx + inner * a1.cos(), cy + inner * a1.sin());
        arc(&mut pb, inner, a1, steps, -seg, -k);
    } else {
        pb.line_to(cx, cy);
    }
    pb.close();
    pb.finish()
}

fn cutout(opts: &Value, ds: Option<&Value>, doughnut: bool, outer: f32) -> f32 {
    let v = ds
        .and_then(|d| d.get("cutout"))
        .or_else(|| get(opts, &["cutout"]));
    match v {
        Some(Value::String(s)) if s.ends_with('%') => {
            s.trim_end_matches('%').parse::<f32>().unwrap_or(0.0) / 100.0 * outer
        }
        Some(v) => num(Some(v)).map_or(if doughnut { outer * 0.5 } else { 0.0 }, |x| x as f32),
        None => {
            if doughnut {
                outer * 0.5
            } else {
                0.0
            }
        }
    }
}

fn arc_chart(
    p: &mut Painter<'_, '_>,
    canvas: &mut dyn Canvas,
    cfg: &ChartConfig,
    area: Area,
    doughnut: bool,
) {
    let opts = &cfg.options;
    let rotation = num(get(opts, &["rotation"])).unwrap_or(0.0) as f32;
    let circumference = num(get(opts, &["circumference"])).unwrap_or(360.0) as f32;
    let n_ds = cfg.datasets.len().max(1);
    let max_bw = cfg
        .datasets
        .iter()
        .map(|d| num_at(d.get("borderWidth"), 0).unwrap_or(2.0) as f32)
        .fold(0.0, f32::max);
    let max_size = ((area.w().min(area.h()) - 0.0) / 2.0).max(0.0);
    let outer_total = (max_size - max_bw / 2.0).max(0.0);
    let inner_total = cutout(opts, None, doughnut, outer_total).max(0.0);
    let ring = (outer_total - inner_total) / n_ds as f32;
    let (cx, cy) = (
        (area.left + area.right) / 2.0,
        (area.top + area.bottom) / 2.0,
    );
    let mut labels = Vec::new();
    for (di, d) in cfg.datasets.iter().enumerate() {
        let vals: Vec<f64> = d
            .get("data")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|v| chart_value(v).abs()).collect())
            .unwrap_or_default();
        let total: f64 = vals.iter().sum();
        if total <= 0.0 {
            continue;
        }
        let outer = outer_total - ring * di as f32;
        let inner = outer - ring;
        let mut a = (rotation - 90.0).to_radians();
        let full = circumference.to_radians();
        for (i, v) in vals.iter().enumerate() {
            let sweep = full * (*v / total) as f32;
            let fill = color_at(d.get("backgroundColor"), i).unwrap_or(Color::rgba(0, 0, 0, 0.1));
            let bw = num_at(d.get("borderWidth"), i).unwrap_or(2.0) as f32;
            let bc = color_at(d.get("borderColor"), i).unwrap_or(Color::WHITE);
            if sweep > 0.0
                && let Some(path) = arc_path(cx, cy, inner.max(0.0), outer, a, a + sweep)
            {
                canvas.fill_path(&path, &Paint::Solid(fill), FillRule::Winding);
                if bw > 0.0 {
                    let mut s = stroke(bw * 2.0);
                    s.join = LineJoin::Bevel;
                    // borderAlign 'center': a stroke clipped to the arc doubles as Chart.js's
                    // inner-half stroke look while keeping neighbours separated.
                    canvas.push_clip(&path, FillRule::Winding);
                    canvas.stroke_path(&path, &Paint::Solid(bc), &stroke(bw));
                    canvas.pop();
                    let _ = s;
                }
            }
            let mid = a + sweep / 2.0;
            let raw = d
                .get("data")
                .and_then(|x| x.get(i))
                .cloned()
                .unwrap_or(Value::Null);
            let rmid = (inner.max(0.0) + outer) / 2.0;
            labels.push(Label {
                ds: di,
                index: i,
                raw,
                start: (cx + rmid * mid.cos(), cy + rmid * mid.sin()),
                end: (cx + outer * mid.cos(), cy + outer * mid.sin()),
                dir: Some((mid.cos(), mid.sin())),
                el: ElKind::Arc,
                fill: Some(fill),
                radius: 0.0,
            });
            a += sweep;
        }
    }
    datalabels(p, canvas, cfg, &labels, area);
}

/// The radial scale geometry: centre and drawing radius.
fn radial_geom(
    p: &mut Painter<'_, '_>,
    cfg: &ChartConfig,
    area: Area,
    with_labels: bool,
) -> (f32, f32, f32, Font) {
    let opts = &cfg.options;
    let ro = get(opts, &["scales", "r"]).cloned().unwrap_or(Value::Null);
    let font = Font::resolve(opts, get(&ro, &["pointLabels", "font"]), 12.0);
    let (cx, cy) = (
        (area.left + area.right) / 2.0,
        (area.top + area.bottom) / 2.0,
    );
    let mut r = area.w().min(area.h()) / 2.0;
    if with_labels && boolean(get(&ro, &["pointLabels", "display"]), true) {
        let maxw = cfg
            .labels
            .iter()
            .map(|l| p.measure(&label_text(l), &font))
            .fold(0.0, f32::max);
        let pad = num(get(&ro, &["pointLabels", "padding"])).unwrap_or(5.0) as f32;
        r = (r - (maxw.min(area.w() / 4.0)).max(font.line_height) - pad).max(r * 0.3);
    }
    (cx, cy, r.max(0.0), font)
}

#[allow(clippy::too_many_arguments)]
fn radial_grid(
    p: &mut Painter<'_, '_>,
    canvas: &mut dyn Canvas,
    cfg: &ChartConfig,
    cx: f32,
    cy: f32,
    r: f32,
    scale: &LinearScale,
    spokes: usize,
    polygon: bool,
) {
    let opts = &cfg.options;
    let ro = get(opts, &["scales", "r"]).cloned().unwrap_or(Value::Null);
    let grid_c = color_at(get(&ro, &["grid", "color"]), 0).unwrap_or(Color::rgba(0, 0, 0, 0.1));
    let grid_on = boolean(get(&ro, &["grid", "display"]), true);
    for t in &scale.ticks {
        let rr = scale.pixel(*t, 0.0, r);
        if rr <= 0.0 || !grid_on {
            continue;
        }
        let path = if polygon && spokes >= 3 {
            let mut pb = PathBuilder::new();
            for k in 0..spokes {
                let a =
                    -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::TAU / spokes as f32;
                let (x, y) = (cx + rr * a.cos(), cy + rr * a.sin());
                if k == 0 {
                    pb.move_to(x, y);
                } else {
                    pb.line_to(x, y);
                }
            }
            pb.close();
            pb.finish()
        } else {
            crate::paint::ellipse_path(cx, cy, rr, rr)
        };
        if let Some(path) = path {
            canvas.stroke_path(&path, &Paint::Solid(grid_c), &stroke(1.0));
        }
    }
    if polygon && boolean(get(&ro, &["angleLines", "display"]), true) {
        let c =
            color_at(get(&ro, &["angleLines", "color"]), 0).unwrap_or(Color::rgba(0, 0, 0, 0.1));
        for k in 0..spokes {
            let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::TAU / spokes as f32;
            if let Some(path) = line_path(cx, cy, cx + r * a.cos(), cy + r * a.sin()) {
                canvas.stroke_path(&path, &Paint::Solid(c), &stroke(1.0));
            }
        }
    }
    // Tick labels with backdrops.
    if boolean(get(&ro, &["ticks", "display"]), true) && boolean(ro.get("display"), true) {
        let font = Font::resolve(opts, get(&ro, &["ticks", "font"]), 12.0);
        let color = color_at(get(&ro, &["ticks", "color"]), 0)
            .or_else(|| color_at(get(opts, &["color"]), 0))
            .unwrap_or(Color::rgba(0x66, 0x66, 0x66, 1.0));
        let backdrop = if boolean(get(&ro, &["ticks", "showLabelBackdrop"]), true) {
            color_at(get(&ro, &["ticks", "backdropColor"]), 0)
                .or(Some(Color::rgba(255, 255, 255, 0.75)))
        } else {
            None
        };
        for t in &scale.ticks {
            let rr = scale.pixel(*t, 0.0, r);
            if rr <= 0.0
                && (*t - scale.min).abs() < f64::EPSILON
                && !boolean(get(&ro, &["beginAtZero"]), false)
            {
                continue;
            }
            let label = tick_label(&ro, *t, scale.spacing);
            let y = cy - rr;
            if let Some(b) = backdrop {
                let w = p.measure(&label, &font);
                if let Some(path) = rect_path(
                    cx - w / 2.0 - 2.0,
                    y - font.size / 2.0 - 2.0,
                    w + 4.0,
                    font.size + 4.0,
                ) {
                    canvas.fill_path(&path, &Paint::Solid(b), FillRule::Winding);
                }
            }
            p.text(
                canvas,
                &label,
                &font,
                color,
                cx,
                y,
                Align::Center,
                Baseline::Middle,
                0.0,
            );
        }
    }
}

fn data_range(cfg: &ChartConfig) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for d in &cfg.datasets {
        for v in d
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(x) = y_value(v, false) {
                lo = lo.min(x);
                hi = hi.max(x);
            }
        }
    }
    if lo >= f64::MAX { (0.0, 1.0) } else { (lo, hi) }
}

fn radial_scale(cfg: &ChartConfig, r: f32, begin_default: bool) -> LinearScale {
    let ro = get(&cfg.options, &["scales", "r"])
        .cloned()
        .unwrap_or(Value::Null);
    let mut o = ro.clone();
    if o.get("beginAtZero").is_none()
        && begin_default
        && let Some(m) = o.as_object_mut()
    {
        m.insert("beginAtZero".into(), Value::Bool(true));
    }
    let (lo, hi) = data_range(cfg);
    let font = Font::resolve(&cfg.options, get(&ro, &["ticks", "font"]), 12.0);
    // Radial scales use half the drawing area for the tick limit.
    linear_scale(&o, lo, hi, r, font.line_height * 1.5, false)
}

fn polar_chart(p: &mut Painter<'_, '_>, canvas: &mut dyn Canvas, cfg: &ChartConfig, area: Area) {
    let (cx, cy, r, _) = radial_geom(p, cfg, area, false);
    let scale = radial_scale(cfg, r, true);
    let Some(d) = cfg.datasets.first() else {
        return;
    };
    let vals: Vec<f64> = d
        .get("data")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(chart_value).collect())
        .unwrap_or_default();
    let n = vals.len().max(1);
    let step = std::f32::consts::TAU / n as f32;
    let mut labels = Vec::new();
    for (i, v) in vals.iter().enumerate() {
        let a0 = -std::f32::consts::FRAC_PI_2 + step * i as f32;
        let rr = scale.pixel(*v, 0.0, r).max(0.0);
        let fill = color_at(d.get("backgroundColor"), i).unwrap_or(Color::rgba(0, 0, 0, 0.1));
        if let Some(path) = arc_path(cx, cy, 0.0, rr, a0, a0 + step) {
            canvas.fill_path(&path, &Paint::Solid(fill), FillRule::Winding);
            let bw = num_at(d.get("borderWidth"), i).unwrap_or(2.0) as f32;
            if bw > 0.0 {
                let bc = color_at(d.get("borderColor"), i).unwrap_or(Color::WHITE);
                canvas.stroke_path(&path, &Paint::Solid(bc), &stroke(bw));
            }
        }
        let mid = a0 + step / 2.0;
        labels.push(Label {
            ds: 0,
            index: i,
            raw: d
                .get("data")
                .and_then(|x| x.get(i))
                .cloned()
                .unwrap_or(Value::Null),
            start: (cx + rr / 2.0 * mid.cos(), cy + rr / 2.0 * mid.sin()),
            end: (cx + rr * mid.cos(), cy + rr * mid.sin()),
            dir: Some((mid.cos(), mid.sin())),
            el: ElKind::Arc,
            fill: Some(fill),
            radius: 0.0,
        });
    }
    radial_grid(p, canvas, cfg, cx, cy, r, &scale, 0, false);
    datalabels(p, canvas, cfg, &labels, area);
}

fn radar_chart(p: &mut Painter<'_, '_>, canvas: &mut dyn Canvas, cfg: &ChartConfig, area: Area) {
    let (cx, cy, r, plabel_font) = radial_geom(p, cfg, area, true);
    let scale = radial_scale(cfg, r, false);
    let n = cfg.labels.len().max(
        cfg.datasets
            .iter()
            .filter_map(|d| d.get("data").and_then(Value::as_array).map(Vec::len))
            .max()
            .unwrap_or(0),
    );
    if n == 0 {
        return;
    }
    radial_grid(p, canvas, cfg, cx, cy, r, &scale, n, true);
    let ro = get(&cfg.options, &["scales", "r"])
        .cloned()
        .unwrap_or(Value::Null);
    if boolean(get(&ro, &["pointLabels", "display"]), true) {
        let c = color_at(get(&ro, &["pointLabels", "color"]), 0)
            .or_else(|| color_at(get(&cfg.options, &["color"]), 0))
            .unwrap_or(Color::rgba(0x66, 0x66, 0x66, 1.0));
        let pad = num(get(&ro, &["pointLabels", "padding"])).unwrap_or(5.0) as f32;
        for (k, l) in cfg.labels.iter().enumerate() {
            let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::TAU / n as f32;
            let (x, y) = (cx + (r + pad) * a.cos(), cy + (r + pad) * a.sin());
            let align = if a.cos().abs() < 0.05 {
                Align::Center
            } else if a.cos() > 0.0 {
                Align::Left
            } else {
                Align::Right
            };
            let base = if a.sin().abs() < 0.05 {
                Baseline::Middle
            } else if a.sin() > 0.0 {
                Baseline::Top
            } else {
                Baseline::Bottom
            };
            p.text(
                canvas,
                &label_text(l),
                &plabel_font,
                c,
                x,
                y,
                align,
                base,
                0.0,
            );
        }
    }
    let mut labels = Vec::new();
    for (di, d) in cfg.datasets.iter().enumerate() {
        let vals: Vec<Option<f64>> = d
            .get("data")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|v| y_value(v, false)).collect())
            .unwrap_or_default();
        let pts: Vec<Option<(f32, f32)>> = vals
            .iter()
            .enumerate()
            .map(|(k, v)| {
                v.map(|v| {
                    let a =
                        -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::TAU / n as f32;
                    let rr = scale.pixel(v, 0.0, r).max(0.0);
                    (cx + rr * a.cos(), cy + rr * a.sin())
                })
            })
            .collect();
        let mut pb = PathBuilder::new();
        for (k, pt) in pts.iter().flatten().enumerate() {
            if k == 0 {
                pb.move_to(pt.0, pt.1);
            } else {
                pb.line_to(pt.0, pt.1);
            }
        }
        pb.close();
        if let Some(path) = pb.finish() {
            if boolean(d.get("fill"), true)
                && let Some(fc) = color_at(d.get("backgroundColor"), 0)
            {
                canvas.fill_path(&path, &Paint::Solid(fc), FillRule::Winding);
            }
            let bc = color_at(d.get("borderColor"), 0).unwrap_or(Color::rgba(0, 0, 0, 0.1));
            let bw = num_at(d.get("borderWidth"), 0).unwrap_or(3.0) as f32;
            canvas.stroke_path(&path, &Paint::Solid(bc), &stroke(bw));
        }
        for (i, pt) in pts.iter().enumerate() {
            let Some((x, y)) = *pt else { continue };
            let rad = num_at(d.get("pointRadius"), i).unwrap_or(3.0) as f32;
            let fill = color_at(d.get("pointBackgroundColor"), i)
                .or_else(|| color_at(d.get("backgroundColor"), i));
            if rad > 0.0
                && let Some(path) = crate::paint::ellipse_path(x, y, rad, rad)
            {
                if let Some(f) = fill {
                    canvas.fill_path(&path, &Paint::Solid(f), FillRule::Winding);
                }
                if let Some(c) = color_at(d.get("pointBorderColor"), i)
                    .or_else(|| color_at(d.get("borderColor"), i))
                {
                    let w = num_at(d.get("pointBorderWidth"), i).unwrap_or(1.0) as f32;
                    if w > 0.0 {
                        canvas.stroke_path(&path, &Paint::Solid(c), &stroke(w));
                    }
                }
            }
            let (dx, dy) = (x - cx, y - cy);
            let len = (dx * dx + dy * dy).sqrt().max(1e-3);
            labels.push(Label {
                ds: di,
                index: i,
                raw: d
                    .get("data")
                    .and_then(|a| a.get(i))
                    .cloned()
                    .unwrap_or(Value::Null),
                start: (x, y),
                end: (x, y),
                dir: Some((dx / len, dy / len)),
                el: ElKind::Point,
                fill,
                radius: rad,
            });
        }
    }
    datalabels(p, canvas, cfg, &labels, area);
}

// ------------------------------------------------------------------ datalabels

#[derive(Debug, Clone, Copy, PartialEq)]
enum ElKind {
    Bar,
    Arc,
    Point,
}

struct Label {
    ds: usize,
    index: usize,
    raw: Value,
    /// Element base (bar base / arc centroid / point) and end (bar tip / arc outer edge).
    start: (f32, f32),
    end: (f32, f32),
    /// Unit direction for arcs and points.
    dir: Option<(f32, f32)>,
    el: ElKind,
    fill: Option<Color>,
    radius: f32,
}

fn relative_luminance(c: Color) -> f64 {
    let ch = |v: f64| {
        let n = v / 255.0;
        if n <= 0.04045 {
            n / 12.92
        } else {
            ((n + 0.055) / 1.055).powf(2.4)
        }
    };
    let a = f64::from(c.a);
    let comp = |v: u8| f64::from(v) * a + 255.0 * (1.0 - a);
    ch(comp(c.r)) * 0.2126 + ch(comp(c.g)) * 0.7152 + ch(comp(c.b)) * 0.0722
}

/// Presenton's `contrastTextColor`.
fn contrast_text(bg: Color) -> Color {
    let l = relative_luminance(bg);
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    let light = 1.0;
    let dark = relative_luminance(Color::rgba(16, 24, 40, 1.0));
    if ratio(l, light) >= ratio(l, dark) {
        Color::WHITE
    } else {
        Color::rgba(0x10, 0x18, 0x28, 1.0)
    }
}

fn datalabels(
    p: &mut Painter<'_, '_>,
    canvas: &mut dyn Canvas,
    cfg: &ChartConfig,
    labels: &[Label],
    area: Area,
) {
    let opts = &cfg.options;
    let Some(dl) = get(opts, &["plugins", "datalabels"]) else {
        return;
    };
    let display = match dl.get("display") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s != "false",
        _ => true,
    };
    if !display {
        return;
    }
    let font = Font::resolve(opts, dl.get("font"), 12.0);
    let anchor = string(dl.get("anchor")).unwrap_or("center").to_owned();
    let align = string(dl.get("align")).unwrap_or("center").to_owned();
    let offset = num(dl.get("offset")).unwrap_or(4.0) as f32;
    let presenton_pos = string(dl.get("presentonPosition"));
    let outside = presenton_pos == Some("outside") || (anchor == "end" && align == "end");
    let outside_color = string(dl.get("presentonOutsideColor"))
        .or_else(|| string(dl.get("color")))
        .and_then(parse_color)
        .or_else(|| color_at(get(opts, &["color"]), 0))
        .unwrap_or(Color::rgba(0x47, 0x54, 0x67, 1.0));
    let fixed_color = string(dl.get("color")).and_then(parse_color);
    let hydrated = dl.get("presentonPosition").is_some()
        || dl.get("formatter").and_then(Value::as_str) == Some("function");
    for l in labels {
        let text = if hydrated || dl.get("formatter").is_none() {
            if hydrated {
                format_value(chart_value(&l.raw))
            } else {
                default_label(&l.raw)
            }
        } else {
            default_label(&l.raw)
        };
        if text.is_empty() {
            continue;
        }
        let color = if hydrated {
            if outside || l.el == ElKind::Point {
                outside_color
            } else {
                l.fill.map_or(outside_color, contrast_text)
            }
        } else {
            fixed_color.unwrap_or(outside_color)
        };
        let _ = (l.ds, l.index);
        // Anchor point.
        let (ax, ay) = match anchor.as_str() {
            "start" => l.start,
            "end" => l.end,
            _ => match l.el {
                ElKind::Bar => ((l.start.0 + l.end.0) / 2.0, (l.start.1 + l.end.1) / 2.0),
                _ => l.start,
            },
        };
        let anchor_pt = if l.el == ElKind::Arc && anchor == "center" {
            l.start
        } else {
            (ax, ay)
        };
        // Orientation vector.
        let (vx, vy) = match l.dir {
            Some(d) => d,
            None => {
                let (dx, dy) = (l.end.0 - l.start.0, l.end.1 - l.start.1);
                let len = (dx * dx + dy * dy).sqrt();
                if len < 1e-3 {
                    (0.0, -1.0)
                } else {
                    (dx / len, dy / len)
                }
            }
        };
        let w = p.measure(&text, &font);
        let h = font.line_height;
        // chartjs-plugin-datalabels `aligned`: shift by half the label size plus offset.
        let (dx, dy) = match align.as_str() {
            "start" => (-vx, -vy),
            "end" => (vx, vy),
            "right" => (1.0, 0.0),
            "left" => (-1.0, 0.0),
            "top" => (0.0, -1.0),
            "bottom" => (0.0, 1.0),
            _ => (0.0, 0.0),
        };
        let r = if l.el == ElKind::Point { l.radius } else { 0.0 };
        let (mut x, mut y) = (anchor_pt.0, anchor_pt.1);
        if dx != 0.0 || dy != 0.0 {
            // Distance from the label centre to its edge along (dx, dy).
            let sx = if dx.abs() > 1e-6 {
                (w / 2.0) / dx.abs()
            } else {
                f32::MAX
            };
            let sy = if dy.abs() > 1e-6 {
                (h / 2.0) / dy.abs()
            } else {
                f32::MAX
            };
            let edge = sx.min(sy);
            x += dx * (edge + offset + r);
            y += dy * (edge + offset + r);
        }
        if boolean(dl.get("clamp"), false) && l.el == ElKind::Bar {
            // Keep the label centre within the element area.
            let (minx, maxx) = (l.start.0.min(l.end.0), l.start.0.max(l.end.0));
            let (miny, maxy) = (l.start.1.min(l.end.1), l.start.1.max(l.end.1));
            if maxx - minx > 1.0 {
                x = x.clamp(minx, maxx);
            }
            if maxy - miny > 1.0 {
                y = y.clamp(miny, maxy);
            }
        }
        let _ = area;
        p.text(
            canvas,
            &text,
            &font,
            color,
            x,
            y,
            Align::Center,
            Baseline::Middle,
            0.0,
        );
    }
}

fn default_label(raw: &Value) -> String {
    match raw {
        Value::Number(n) => js_num(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_values() {
        assert_eq!(format_value(12.0), "12");
        assert_eq!(format_value(12.25), "12.3");
        assert_eq!(format_value(1500.0), "1.5K");
        assert_eq!(format_value(25_000.0), "25K");
        assert_eq!(format_value(2_500_000.0), "2.5M");
        assert_eq!(format_value(999_999.0), "1M");
    }

    #[test]
    fn ticks_like_chartjs() {
        // Data 8..20, beginAtZero, grace 8% → 0..21.6 → ticks 0, 2.5? Chart.js picks a nice
        // spacing for the tick limit.
        let (t, s) = generate_ticks(0.0, 21.6, 11, None, None, None);
        assert!((s - 5.0).abs() < 1e-9);
        assert_eq!(t, vec![0.0, 5.0, 10.0, 15.0, 20.0, 25.0]);
        assert_eq!(default_tick_format(1500.0, 500.0), "1,500");
        assert_eq!(default_tick_format(0.5, 0.1), "0.5");
    }
}
