//! Computed styles: cascade application, inheritance, `var()` substitution, value
//! computation, and serialisation in the form Chromium's `getComputedStyle` returns.
//!
//! Only the longhands the deck documents use (the snapshot's recorded properties plus the
//! ones layout needs) are tracked; everything else is ignored.

use std::collections::HashMap;

use super::css::{Cascade, CascadeKey, Decl, PseudoElement, Registered, author_rank, parse_declarations, split_top, split_ws, unquote};
use super::dom::Dom;
use kinora_export::mapper::css;

/// (name, inherited, initial value)
pub const PROPS: &[(&str, bool, &str)] = &[
    ("display", false, "inline"),
    ("position", false, "static"),
    ("visibility", true, "visible"),
    ("opacity", false, "1"),
    ("overflow-x", false, "visible"),
    ("overflow-y", false, "visible"),
    ("z-index", false, "auto"),
    ("transform", false, "none"),
    ("rotate", false, "none"),
    ("scale", false, "none"),
    ("translate", false, "none"),
    ("box-sizing", false, "content-box"),
    ("background-color", false, "transparent"),
    ("background-image", false, "none"),
    ("background-size", false, "auto"),
    ("background-position", false, "0% 0%"),
    ("background-repeat", false, "repeat"),
    ("background-clip", false, "border-box"),
    ("border-top-width", false, "medium"),
    ("border-right-width", false, "medium"),
    ("border-bottom-width", false, "medium"),
    ("border-left-width", false, "medium"),
    ("border-top-style", false, "none"),
    ("border-right-style", false, "none"),
    ("border-bottom-style", false, "none"),
    ("border-left-style", false, "none"),
    ("border-top-color", false, "currentcolor"),
    ("border-right-color", false, "currentcolor"),
    ("border-bottom-color", false, "currentcolor"),
    ("border-left-color", false, "currentcolor"),
    ("border-top-left-radius", false, "0px"),
    ("border-top-right-radius", false, "0px"),
    ("border-bottom-right-radius", false, "0px"),
    ("border-bottom-left-radius", false, "0px"),
    ("box-shadow", false, "none"),
    ("outline-style", false, "none"),
    ("outline-width", false, "medium"),
    ("outline-color", false, "currentcolor"),
    ("outline-offset", false, "0px"),
    ("column-rule-width", false, "3px"),
    ("column-rule-style", false, "none"),
    ("column-rule-color", false, "currentcolor"),
    ("margin-top", false, "0px"),
    ("margin-right", false, "0px"),
    ("margin-bottom", false, "0px"),
    ("margin-left", false, "0px"),
    ("padding-top", false, "0px"),
    ("padding-right", false, "0px"),
    ("padding-bottom", false, "0px"),
    ("padding-left", false, "0px"),
    ("filter", false, "none"),
    ("mask-image", false, "none"),
    ("clip-path", false, "none"),
    ("mix-blend-mode", false, "normal"),
    ("object-fit", false, "fill"),
    ("object-position", false, "50% 50%"),
    ("color", true, "canvastext"),
    ("font-family", true, "initial-family"),
    ("font-size", true, "medium"),
    ("font-weight", true, "normal"),
    ("font-style", true, "normal"),
    ("line-height", true, "normal"),
    ("letter-spacing", true, "normal"),
    ("word-spacing", true, "0px"),
    ("text-align", true, "start"),
    ("text-indent", true, "0px"),
    ("text-transform", true, "none"),
    ("text-decoration-line", false, "none"),
    ("text-decoration-color", false, "currentcolor"),
    ("text-decoration-style", false, "solid"),
    ("text-decoration-thickness", false, "auto"),
    ("text-underline-offset", true, "auto"),
    ("text-decoration-skip-ink", true, "auto"),
    ("paint-order", true, "normal"),
    ("isolation", false, "auto"),
    ("border-image-source", false, "none"),
    ("text-shadow", true, "none"),
    ("-webkit-text-fill-color", true, "currentcolor"),
    ("-webkit-background-clip", false, "border-box"),
    ("-webkit-text-stroke-width", true, "0px"),
    ("white-space", true, "normal"),
    ("vertical-align", false, "baseline"),
    ("direction", true, "ltr"),
    ("writing-mode", true, "horizontal-tb"),
    ("list-style-type", true, "disc"),
    ("list-style-position", true, "outside"),
    ("flex-direction", false, "row"),
    ("justify-content", false, "normal"),
    ("align-items", false, "normal"),
    ("justify-items", false, "normal"),
    ("float", false, "none"),
    // Layout-only.
    ("width", false, "auto"),
    ("height", false, "auto"),
    ("min-width", false, "auto"),
    ("min-height", false, "auto"),
    ("max-width", false, "none"),
    ("max-height", false, "none"),
    ("top", false, "auto"),
    ("right", false, "auto"),
    ("bottom", false, "auto"),
    ("left", false, "auto"),
    ("flex-grow", false, "0"),
    ("flex-shrink", false, "1"),
    ("flex-basis", false, "auto"),
    ("flex-wrap", false, "nowrap"),
    ("align-self", false, "auto"),
    ("align-content", false, "normal"),
    ("justify-self", false, "auto"),
    ("row-gap", false, "normal"),
    ("column-gap", false, "normal"),
    ("grid-template-columns", false, "none"),
    ("grid-template-rows", false, "none"),
    ("grid-column-start", false, "auto"),
    ("grid-column-end", false, "auto"),
    ("grid-row-start", false, "auto"),
    ("grid-row-end", false, "auto"),
    ("grid-auto-flow", false, "row"),
    ("transform-origin", false, "50% 50%"),
    ("overflow-wrap", true, "normal"),
    ("word-break", true, "normal"),
    ("content", false, "normal"),
    ("font-optical-sizing", true, "auto"),
    ("font-variation-settings", true, "normal"),
    ("font-feature-settings", true, "normal"),
    ("order", false, "0"),
    ("aspect-ratio", false, "auto"),
    ("-webkit-text-stroke-color", true, "currentcolor"),
    ("clear", false, "none"),
    ("border-collapse", true, "separate"),
    ("border-spacing", true, "0px"),
    ("table-layout", false, "auto"),
    ("caption-side", true, "top"),
    ("column-count", false, "auto"),
    ("column-width", false, "auto"),
    ("column-fill", false, "balance"),
    ("column-span", false, "none"),
    ("break-inside", false, "auto"),
    ("grid-auto-columns", false, "auto"),
    ("grid-auto-rows", false, "auto"),
    ("grid-template-areas", false, "none"),
    ("text-overflow", false, "clip"),
    ("-webkit-line-clamp", false, "none"),
    ("line-clamp", false, "none"),
    ("text-wrap-mode", true, "wrap"),
    ("text-wrap-style", true, "auto"),
    ("font-variant-numeric", true, "normal"),
    ("font-variant-caps", true, "normal"),
    ("font-kerning", true, "auto"),
    ("hyphens", true, "manual"),
    ("text-orientation", true, "mixed"),
    ("unicode-bidi", false, "normal"),
    ("contain", false, "none"),
    ("backdrop-filter", false, "none"),
    ("perspective", false, "none"),
    ("will-change", false, "auto"),
    ("list-style-image", true, "none"),
    ("background-origin", false, "padding-box"),
    ("text-align-last", true, "auto"),
    ("math-depth", true, "0"),
    ("math-style", true, "normal"),
    ("math-shift", true, "normal"),
];

/// Properties layout does not know, with the values that change nothing.
const UNSUPPORTED: &[(&str, &[&str])] = &[
    ("zoom", &["1", "normal", "100%"]),
    ("shape-outside", &["none"]),
    ("initial-letter", &["normal"]),
    ("offset-path", &["none"]),
    ("text-combine-upright", &["none"]),
    ("box-decoration-break", &["slice"]),
    ("-webkit-box-decoration-break", &["slice"]),
    ("position-area", &["none"]),
    ("line-break", &["auto", "normal", "strict"]),
    ("contain-intrinsic-size", &["none"]),
    ("text-underline-position", &["auto"]),
    ("border-image-width", &["1"]),
    ("mask-composite", &["add"]),
    ("-webkit-mask-composite", &["source-over"]),
    ("border-image-outset", &["0"]),
    ("break-before", &["auto", "avoid"]),
    ("break-after", &["auto", "avoid"]),
];

/// Font-relative units of fonts, measured when some length first asks for them.
#[derive(Debug, Default)]
pub struct FontUnits {
    /// By family list, weight and slant.
    pub known: HashMap<FontKey, Units>,
    pub missing: Option<FontKey>,
}

#[derive(Debug, Clone, Copy)]
pub struct Units {
    /// Advance of `0`, in em.
    pub ch: f32,
    /// x-height, in em.
    pub ex: f32,
    /// Size of scripts and of scripts in scripts, for fonts made for mathematics.
    pub scripts: Option<(f32, f32)>,
}

/// Families, weight, italic, `font-variation-settings` with the optical size in it.
pub type FontKey = (String, u32, bool, String);

pub fn font_key(families: String, weight: f32, italic: bool, settings: &str, auto_size: Option<f32>) -> FontKey {
    let settings = match auto_size {
        // Named first: settings of the author's count.
        Some(size) if settings == "normal" => format!("\"opsz\" {size}"),
        Some(size) => format!("\"opsz\" {size}, {settings}"),
        None => settings.to_owned(),
    };
    (families, weight as u32, italic, settings)
}

fn prop_index(name: &str) -> Option<usize> {
    static INDEX: std::sync::LazyLock<HashMap<&'static str, usize, Fnv>> =
        std::sync::LazyLock::new(|| PROPS.iter().enumerate().map(|(i, p)| (p.0, i)).collect());
    INDEX.get(name).copied()
}

/// FNV-1a: property names are short and trusted, so `SipHash`'s cost buys nothing here.
#[derive(Default, Clone, Copy)]
struct Fnv;

impl std::hash::BuildHasher for Fnv {
    type Hasher = FnvHasher;
    fn build_hasher(&self) -> FnvHasher {
        FnvHasher(0xcbf2_9ce4_8422_2325)
    }
}

struct FnvHasher(u64);

impl std::hash::Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// The computed style of one element (or pseudo-element).
#[derive(Debug, Clone)]
pub struct Style {
    /// Computed values (canonical strings), indexed like [`PROPS`].
    values: Vec<std::sync::Arc<str>>,
    /// Custom properties (inherited).
    pub vars: std::sync::Arc<HashMap<String, String>>,
    /// Custom properties registered with `inherits: false`: this element's own values.
    own_vars: HashMap<String, String>,
    /// Computed font size in px.
    pub font_size: f32,
    /// The size goes back to a length in px, not to a keyword: it is the same in every font.
    absolute_size: bool,
    /// Some declaration asks for something layout does not do.
    pub unsupported: bool,
}

impl Style {
    #[must_use]
    pub fn initial() -> Self {
        let mut s = Style {
            values: PROPS.iter().map(|p| std::sync::Arc::from(p.2)).collect(),
            vars: std::sync::Arc::default(),
            own_vars: HashMap::new(),
            font_size: 16.0,
            absolute_size: false,
            unsupported: false,
        };
        s.finish_initial();
        s
    }

    fn finish_initial(&mut self) {
        self.set("font-size", "16px".into());
        self.set("font-weight", "400".into());
        self.set("color", "rgb(0, 0, 0)".into());
        self.set("font-family", "initial-family".into());
        for p in ["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"] {
            self.set(p, "0px".into());
        }
        self.set("outline-width", "3px".into());
        self.set("background-color", "rgba(0, 0, 0, 0)".into());
    }

    /// Take the inherited properties of `parent`.
    pub fn inherit_from(&mut self, parent: &Self) {
        for (i, (_, inherited, _)) in PROPS.iter().enumerate() {
            if *inherited {
                self.values[i] = std::sync::Arc::clone(&parent.values[i]);
            }
        }
        self.vars = std::sync::Arc::clone(&parent.vars);
        self.font_size = parent.font_size;
        self.absolute_size = parent.absolute_size;
    }

    #[must_use]
    pub fn get(&self, name: &str) -> &str {
        prop_index(name).map_or("", |i| &*self.values[i])
    }

    pub fn set(&mut self, name: &str, v: String) {
        if let Some(i) = prop_index(name) {
            self.values[i] = v.into();
        }
    }

    /// Computed length in px (`None` for `auto`, percentages, keywords).
    #[must_use]
    pub fn px(&self, name: &str) -> Option<f32> {
        parse_px(self.get(name))
    }

    /// A length-percentage: `Some((px, percent))`.
    #[must_use]
    pub fn len_pct(&self, name: &str) -> Option<(f32, f32)> {
        len_pct(self.get(name))
    }

    #[must_use]
    pub fn display(&self) -> &str {
        self.get("display")
    }

    /// Serialisation as `getComputedStyle` reports it (`resolved value`), for the snapshot.
    #[must_use]
    pub fn resolved(&self, name: &str) -> String {
        let v = self.get(name);
        match name {
            "line-height" => match v.parse::<f32>() {
                Ok(n) => fmt_px(n * self.font_size),
                Err(_) => v.to_owned(),
            },
            n if n.ends_with("color") || n == "-webkit-text-fill-color" => {
                if v == "currentcolor" {
                    self.get("color").to_owned()
                } else {
                    v.to_owned()
                }
            }
            "font-family" => {
                if v == "initial-family" {
                    "\"Times New Roman\"".to_owned()
                } else {
                    v.to_owned()
                }
            }
            _ => v.to_owned(),
        }
    }

    /// Weight as a number.
    #[must_use]
    pub fn font_weight(&self) -> f32 {
        self.get("font-weight").parse().unwrap_or(400.0)
    }

    /// The size the font is used at. Blink's font cache tells sizes apart by 1/100 px and rounds
    /// down, which moves glyphs by up to 1/64 px.
    #[must_use]
    pub fn used_size(&self) -> f32 {
        (self.font_size * 100.0).floor() / 100.0
    }

    #[must_use]
    pub fn italic(&self) -> bool {
        self.get("font-style") != "normal"
    }

    /// Font families, unquoted, in order.
    #[must_use]
    pub fn families(&self) -> Vec<String> {
        let v = self.get("font-family");
        if v == "initial-family" {
            return vec!["Times New Roman".into()];
        }
        split_top(v, b',').iter().map(|f| unquote(f.trim()).to_owned()).filter(|f| !f.is_empty()).collect()
    }

    /// Used line height in px (`None` = `normal`).
    #[must_use]
    pub fn line_height_px(&self) -> Option<f32> {
        let v = self.get("line-height");
        if v == "normal" {
            return None;
        }
        if let Ok(n) = v.parse::<f32>() {
            return Some(n * self.font_size);
        }
        parse_px(v)
    }

    /// Letter spacing in px.
    #[must_use]
    pub fn letter_spacing(&self) -> f32 {
        parse_px(self.get("letter-spacing")).unwrap_or(0.0)
    }
}

// ---------------------------------------------------------------------------------------------
// Number / length / colour helpers

/// Chromium's number serialisation: up to 6 significant digits, no exponent in range.
#[must_use]
pub fn fmt_num(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return "0".to_owned();
    }
    let mag = v.abs().log10().floor() as i32;
    if mag >= 6 {
        // `3.35544e+07`, as C++ streams print it.
        let digits = fmt_num(v / 10f64.powi(mag));
        return format!("{digits}e+{mag:02}");
    }
    let decimals = (5 - mag).max(0) as usize;
    let mut s = format!("{v:.decimals$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        "0".clone_into(&mut s);
    }
    s
}

#[must_use]
pub fn fmt_px(v: f32) -> String {
    format!("{}px", fmt_num(f64::from(v)))
}

#[must_use]
pub fn parse_px(v: &str) -> Option<f32> {
    v.strip_suffix("px")?.trim().parse().ok()
}

/// `Npx`, `N%`, or `calc(Npx + M%)` as computed here.
#[must_use]
pub fn len_pct(v: &str) -> Option<(f32, f32)> {
    if let Some(p) = parse_px(v) {
        return Some((p, 0.0));
    }
    if let Some(p) = v.strip_suffix('%').and_then(|n| n.trim().parse::<f32>().ok()) {
        return Some((0.0, p));
    }
    let inner = v.strip_prefix("calc(")?.strip_suffix(')')?;
    let (a, b) = inner.split_once(" + ").or_else(|| inner.split_once(" - "))?;
    let neg = inner.contains(" - ");
    let pa = len_pct(a.trim())?;
    let pb = len_pct(b.trim())?;
    let s = if neg { -1.0 } else { 1.0 };
    Some((pa.0 + s * pb.0, pa.1 + s * pb.1))
}

/// Context for resolving lengths.
#[derive(Debug, Clone, Copy)]
pub struct LenCtx {
    pub font_size: f32,
    pub root_font_size: f32,
    pub vw: f32,
    pub vh: f32,
    /// Advance of `0` and x-height in em.
    pub ch: f32,
    pub ex: f32,
}

/// Resolve a specified length to a computed `px`/`%` string; `None` if not a length.
#[must_use]
pub fn compute_length(v: &str, cx: LenCtx) -> Option<String> {
    let v = v.trim();
    if v == "0" {
        return Some("0px".into());
    }
    if v.ends_with(')') {
        let Calc::Len { px, pct } = math(v, cx)? else { return None };
        return Some(if pct == 0.0 {
            fmt_px_f32(px)
        } else if px == 0.0 {
            format!("{}%", fmt_num(f64::from(pct)))
        } else {
            format!("calc({}% + {px}px)", fmt_num(f64::from(pct)))
        });
    }
    dimension(v, cx)
}

/// Resolve a number with a unit.
fn dimension(v: &str, cx: LenCtx) -> Option<String> {
    let (num, unit) = split_unit(v)?;
    let px = match unit {
        "px" => num,
        "em" => num * cx.font_size,
        "rem" => num * cx.root_font_size,
        "vw" => num * cx.vw / 100.0,
        "vh" | "dvh" | "svh" | "lvh" => num * cx.vh / 100.0,
        "dvw" | "svw" | "lvw" => num * cx.vw / 100.0,
        "ch" => num * cx.font_size * cx.ch,
        "ex" => num * cx.font_size * cx.ex,
        "vmin" => num * cx.vw.min(cx.vh) / 100.0,
        "vmax" => num * cx.vw.max(cx.vh) / 100.0,
        "vi" => num * cx.vw / 100.0,
        "vb" => num * cx.vh / 100.0,
        "pc" => num * 16.0,
        "q" | "Q" => num * 96.0 / 101.6,
        "pt" => num * 4.0 / 3.0,
        "in" => num * 96.0,
        "cm" => num * 96.0 / 2.54,
        "mm" => num * 96.0 / 25.4,
        "%" => return Some(format!("{}%", fmt_num(f64::from(num)))),
        _ => return None,
    };
    Some(fmt_px_f32(px))
}

/// Keep full f32 precision for layout (serialisation rounds later).
fn fmt_px_f32(v: f32) -> String {
    format!("{v}px")
}

/// Split a CSS dimension into number and unit. An `e` belongs to the number only when an
/// exponent follows (`1e3px`), otherwise it starts the unit (`1em`).
fn split_unit(v: &str) -> Option<(f32, &str)> {
    let b = v.as_bytes();
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let sign = |i: usize| i + usize::from(matches!(b.get(i), Some(b'+' | b'-')));
    let mut end = digits(sign(0));
    if b.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let exponent = sign(end + 1);
        if b.get(exponent).is_some_and(u8::is_ascii_digit) {
            end = digits(exponent);
        }
    }
    Some((v[..end].parse().ok()?, &v[end..]))
}

/// A `calc()` value: a number, or a length-percentage.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Calc {
    Num(f32),
    Len { px: f32, pct: f32 },
}

/// Recursive-descent evaluation of a math expression: `+ - * /`, parentheses, `calc`, `min`,
/// `max`, `clamp`, and the constants Tailwind uses. `None` when it is invalid, or compares
/// lengths with percentages (only layout could).
struct Math<'a> {
    s: &'a str,
    cx: LenCtx,
    depth: u8,
}

impl Math<'_> {
    fn skip(&mut self) -> bool {
        let t = self.s.trim_start();
        let any = t.len() < self.s.len();
        self.s = t;
        any
    }

    /// Consume `c` and white space before it; without `c`, nothing.
    fn eat(&mut self, c: char) -> bool {
        self.s.trim_start().strip_prefix(c).map(|r| self.s = r).is_some()
    }

    fn sum(&mut self) -> Option<Calc> {
        let mut v = self.product()?;
        loop {
            // `+` and `-` need white space around them.
            let space = self.skip();
            let sign = match self.s.as_bytes().first() {
                Some(b'+') if space => 1.0,
                Some(b'-') if space => -1.0,
                _ => return Some(v),
            };
            self.s = &self.s[1..];
            let w = self.product()?;
            v = match (v, w) {
                (Calc::Num(a), Calc::Num(b)) => Calc::Num(a + sign * b),
                (Calc::Len { px, pct }, Calc::Len { px: x, pct: p }) => Calc::Len { px: px + sign * x, pct: pct + sign * p },
                _ => return None,
            };
        }
    }

    fn product(&mut self) -> Option<Calc> {
        let mut v = self.term()?;
        loop {
            if self.eat('*') {
                v = match (v, self.term()?) {
                    (Calc::Num(a), Calc::Num(b)) => Calc::Num(a * b),
                    (Calc::Len { px, pct }, Calc::Num(n)) | (Calc::Num(n), Calc::Len { px, pct }) => {
                        // `0% * infinity` must not become NaN.
                        let times = |x: f32| if x == 0.0 { 0.0 } else { x * n };
                        Calc::Len { px: times(px), pct: times(pct) }
                    }
                    _ => return None,
                };
            } else if self.eat('/') {
                let Calc::Num(n) = self.term()? else { return None };
                v = match v {
                    Calc::Num(a) => Calc::Num(a / n),
                    Calc::Len { px, pct } => Calc::Len { px: px / n, pct: pct / n },
                };
            } else {
                return Some(v);
            }
        }
    }

    fn term(&mut self) -> Option<Calc> {
        self.skip();
        if self.depth > 32 {
            return None;
        }
        self.depth += 1;
        let v = self.term_inner();
        self.depth -= 1;
        v
    }

    fn term_inner(&mut self) -> Option<Calc> {
        if self.eat('(') {
            let v = self.sum()?;
            return self.eat(')').then_some(v);
        }
        let word = self.s.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '%' | '-' | '+'))).unwrap_or(self.s.len());
        let (token, rest) = self.s.split_at(word);
        let name = token.to_ascii_lowercase();
        if let Some(inside) = rest.strip_prefix('(') {
            self.s = inside;
            let mut args = vec![self.sum()?];
            while self.eat(',') {
                args.push(self.sum()?);
            }
            if !self.eat(')') {
                return None;
            }
            return Self::function(name.trim_start_matches("-webkit-"), &args);
        }
        // The number may run into an operator: `2-1px` is one invalid token, `2*3` is not.
        self.s = rest;
        match name.trim_start_matches(['+', '-']) {
            "infinity" => return Some(Calc::Num(if name.starts_with('-') { f32::MIN } else { f32::MAX })),
            "pi" => return Some(Calc::Num(std::f32::consts::PI)),
            "e" => return Some(Calc::Num(std::f32::consts::E)),
            _ => {}
        }
        if let Ok(n) = token.parse::<f32>() {
            return n.is_finite().then_some(Calc::Num(n));
        }
        let (px, pct) = len_pct(&dimension(token, self.cx)?)?;
        Some(Calc::Len { px, pct })
    }

    fn function(name: &str, args: &[Calc]) -> Option<Calc> {
        if name == "calc" {
            return if let [one] = args { Some(*one) } else { None };
        }
        // Comparable only when all are numbers, all pure lengths or all pure percentages.
        let plain = |f: fn(&Calc) -> Option<f32>| args.iter().map(f).collect::<Option<Vec<f32>>>();
        type Wrap = fn(f32) -> Calc;
        let (values, wrap): (Vec<f32>, Wrap) = if let Some(v) = plain(|c| if let Calc::Num(n) = c { Some(*n) } else { None }) {
            (v, Calc::Num)
        } else if let Some(v) = plain(|c| if let Calc::Len { px, pct: 0.0 } = c { Some(*px) } else { None }) {
            (v, |px| Calc::Len { px, pct: 0.0 })
        } else {
            let v = plain(|c| if let Calc::Len { px: 0.0, pct } = c { Some(*pct) } else { None })?;
            (v, |pct| Calc::Len { px: 0.0, pct })
        };
        match (name, values.as_slice()) {
            ("min", [first, more @ ..]) => Some(wrap(more.iter().fold(*first, |a, b| a.min(*b)))),
            ("max", [first, more @ ..]) => Some(wrap(more.iter().fold(*first, |a, b| a.max(*b)))),
            ("clamp", [low, value, high]) => Some(wrap(low.max(value.min(*high)))),
            ("abs", [v]) => Some(wrap(v.abs())),
            _ => None,
        }
    }
}

/// Evaluate `v` when it is a math function.
fn math(v: &str, cx: LenCtx) -> Option<Calc> {
    let lower = v.trim_start().to_ascii_lowercase();
    if !["calc(", "min(", "max(", "clamp(", "-webkit-calc(", "abs("].iter().any(|f| lower.starts_with(f)) {
        return None;
    }
    let mut m = Math { s: v, cx, depth: 0 };
    let value = m.sum()?;
    m.skip();
    // `calc(infinity * 1px)` is as long as lengths get.
    let limit = |x: f32| if x.is_nan() { 0.0 } else { x.clamp(-33_554_432.0, 33_554_432.0) };
    m.s.is_empty().then_some(match value {
        Calc::Num(n) => Calc::Num(if n.is_nan() { 0.0 } else { n }),
        Calc::Len { px, pct } => Calc::Len { px: limit(px), pct: limit(pct) },
    })
}

/// A plain number, or a math function giving one.
fn number(v: &str, cx: LenCtx) -> Option<f32> {
    if let Ok(n) = v.parse::<f32>() {
        return Some(n);
    }
    match math(v, cx)? {
        Calc::Num(n) => Some(n),
        Calc::Len { .. } => None,
    }
}

/// Parse a CSS colour into RGBA (0–255 channels, alpha 0–1).
#[must_use]
pub fn parse_color(v: &str) -> Option<[f32; 4]> {
    let v = v.trim();
    let lower = v.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        if !hex.is_ascii() {
            return None;
        }
        let h = |s: &str| u8::from_str_radix(s, 16).ok().map(f32::from);
        let d = |c: char| -> Option<f32> { c.to_digit(16).map(|x| (x * 17) as f32) };
        let cs: Vec<char> = hex.chars().collect();
        return match cs.len() {
            3 => Some([d(cs[0])?, d(cs[1])?, d(cs[2])?, 1.0]),
            4 => Some([d(cs[0])?, d(cs[1])?, d(cs[2])?, d(cs[3])? / 255.0]),
            6 => Some([h(&hex[0..2])?, h(&hex[2..4])?, h(&hex[4..6])?, 1.0]),
            8 => Some([h(&hex[0..2])?, h(&hex[2..4])?, h(&hex[4..6])?, h(&hex[6..8])? / 255.0]),
            _ => None,
        };
    }
    if let Some(args) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|a| a.strip_suffix(')'))
    {
        let parts: Vec<&str> = args.split([',', '/', ' ']).map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.len() < 3 {
            return None;
        }
        let ch = |s: &str| -> Option<f32> {
            if let Some(p) = s.strip_suffix('%') {
                p.parse::<f32>().ok().map(|x| x * 2.55)
            } else {
                s.parse().ok()
            }
        };
        let a = match parts.get(3) {
            Some(s) => {
                if let Some(p) = s.strip_suffix('%') {
                    p.parse::<f32>().ok()? / 100.0
                } else {
                    s.parse().ok()?
                }
            }
            None => 1.0,
        };
        return Some([ch(parts[0])?, ch(parts[1])?, ch(parts[2])?, a.clamp(0.0, 1.0)]);
    }
    if let Some(args) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|a| a.strip_suffix(')'))
    {
        let parts: Vec<&str> = args.split([',', '/', ' ']).map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.len() < 3 {
            return None;
        }
        let h: f32 = parts[0].trim_end_matches("deg").parse().ok()?;
        let s: f32 = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let l: f32 = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let a: f32 = parts.get(3).map_or(Some(1.0), |x| {
            x.strip_suffix('%').map_or_else(|| x.parse().ok(), |p| p.parse::<f32>().ok().map(|n| n / 100.0))
        })?;
        let f = |n: f32| {
            let k = (n + h / 30.0).rem_euclid(12.0);
            let a2 = s * l.min(1.0 - l);
            (l - a2 * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0
        };
        return Some([f(0.0), f(8.0), f(4.0), a]);
    }
    if let Some(c) = named_color(&lower) {
        return Some(c);
    }
    let c = if lower.starts_with("color-mix(") { css::color(&color_mix(&lower, 0)?)? } else { css::authored_color(&lower)? };
    Some([c.r as f32, c.g as f32, c.b as f32, c.a.clamp(0.0, 1.0) as f32])
}

/// The computed value of a colour as Chromium serialises it: `rgb()` for the older syntaxes,
/// while `oklch()`, `oklab()` and mixed colours stay in their colour space.
pub fn color_value(v: &str) -> Option<String> {
    let v = v.trim();
    let lower = v.to_ascii_lowercase();
    if lower.starts_with("color-mix(") {
        return color_mix(&lower, 0);
    }
    let modern = ["oklch(", "oklab("].into_iter().find_map(|f| Some((f, lower.strip_prefix(f)?.strip_suffix(')')?)));
    let Some((function, inner)) = modern else { return parse_color(v).map(fmt_color) };
    css::color(&lower)?;
    let (main, alpha) = inner.split_once('/').map_or((inner, None), |(m, a)| (m, Some(a)));
    // Full-scale values of the components' percentages.
    let scales: [f64; 3] = if function == "oklch(" { [1.0, 0.4, 360.0] } else { [1.0, 0.4, 0.4] };
    let number = |t: &str, scale: f64| -> Option<String> {
        let t = t.trim();
        if t == "none" {
            return Some(t.to_owned());
        }
        Some(fmt_num(match t.strip_suffix('%') {
            Some(p) => p.parse::<f64>().ok()? / 100.0 * scale,
            None => t.trim_end_matches("deg").parse().ok()?,
        }))
    };
    let parts: Vec<String> = main.split_whitespace().zip(scales).map(|(t, scale)| number(t, scale)).collect::<Option<_>>()?;
    let alpha = alpha.and_then(|a| number(a, 1.0)).filter(|a| a != "1").map_or_else(String::new, |a| format!(" / {a}"));
    Some(format!("{function}{}{alpha})", parts.join(" ")))
}

/// Whether a computed colour is in one of the newer colour spaces.
pub fn is_modern(v: &str) -> bool {
    ["oklch(", "oklab(", "color("].iter().any(|f| v.starts_with(f))
}

/// `color-mix(in <space>, <color> [<percentage>], <color> [<percentage>])`, computed. Mixed in
/// sRGB or Oklab (any other space counts as Oklab, which Tailwind asks for).
fn color_mix(v: &str, depth: u8) -> Option<String> {
    if depth > 4 {
        return None;
    }
    let args = v.strip_prefix("color-mix(")?.strip_suffix(')')?;
    let parts = split_top(args, b',');
    let [space, a, b] = parts.as_slice() else { return None };
    let srgb = space.split_whitespace().nth(1) == Some("srgb");
    // Components in the mixing space with alpha, and the share.
    let side = |s: &str| -> Option<([f64; 4], Option<f64>)> {
        let mut color = None;
        let mut share = None;
        for t in split_ws(s.trim()) {
            if let Some(p) = t.strip_suffix('%').and_then(|p| p.parse::<f64>().ok()) {
                share = Some(p.clamp(0.0, 100.0) / 100.0);
                continue;
            }
            let t = if t.starts_with("color-mix(") { color_mix(t, depth + 1)? } else { t.to_owned() };
            color = Some(if srgb {
                let c = parse_color(&t)?;
                [f64::from(c[0]) / 255.0, f64::from(c[1]) / 255.0, f64::from(c[2]) / 255.0, f64::from(c[3])]
            } else {
                to_oklab(&t)?
            });
        }
        Some((color?, share))
    };
    let ((x, p), (y, q)) = (side(a)?, side(b)?);
    let (p, q) = match (p, q) {
        (None, None) => (0.5, 0.5),
        (Some(p), None) => (p, 1.0 - p),
        (None, Some(q)) => (1.0 - q, q),
        (Some(p), Some(q)) => (p, q),
    };
    let sum = p + q;
    if sum <= 0.0 {
        return None;
    }
    // Premultiplied by alpha, so a transparent side only fades the other colour.
    let (x_weight, y_weight) = (x[3] * p / sum, y[3] * q / sum);
    let alpha = x_weight + y_weight;
    let mixed: [f64; 3] = std::array::from_fn(|i| if alpha > 0.0 { (x[i] * x_weight + y[i] * y_weight) / alpha } else { 0.0 });
    let alpha = alpha * sum.min(1.0);
    let parts = mixed.map(fmt_num).join(" ");
    let alpha = if alpha >= 1.0 { String::new() } else { format!(" / {}", fmt_num(alpha)) };
    Some(if srgb { format!("color(srgb {parts}{alpha})") } else { format!("oklab({parts}{alpha})") })
}

/// Oklab components and alpha of a colour.
fn to_oklab(v: &str) -> Option<[f64; 4]> {
    if let Some(value) = color_value(v).filter(|c| c.starts_with("okl")) {
        let inner = value[6..].trim_end_matches(')').replace('/', " ").replace("none", "0");
        let n: Vec<f64> = inner.split_whitespace().filter_map(|t| t.parse().ok()).collect();
        let (a, b) = if value.starts_with("oklch(") {
            let hue = n.get(2)?.to_radians();
            (n.get(1)? * hue.cos(), n.get(1)? * hue.sin())
        } else {
            (*n.get(1)?, *n.get(2)?)
        };
        return Some([*n.first()?, a, b, n.get(3).copied().unwrap_or(1.0)]);
    }
    let c = parse_color(v)?;
    let linear = |v: f32| {
        let v = f64::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let (r, g, b) = (linear(c[0]), linear(c[1]), linear(c[2]));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    Some([
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
        f64::from(c[3]),
    ])
}

/// A property value kept as text, with what later steps should not have to understand worked
/// out: math functions, relative lengths and colours.
fn lower_values(v: &str, cx: LenCtx, depth: u8) -> String {
    if depth > 8 {
        return v.to_owned();
    }
    let args = |t: &str| {
        let list: Vec<String> = split_top(t, b',').iter().map(|a| split_ws(a.trim()).iter().map(|t| token(t, cx, depth)).collect::<Vec<_>>().join(" ")).collect();
        list.join(", ")
    };
    fn token(t: &str, cx: LenCtx, depth: u8) -> String {
        if t.starts_with(['"', '\'']) || t.to_ascii_lowercase().starts_with("url(") || t.to_ascii_lowercase().starts_with("path(") {
            return t.to_owned();
        }
        if let Some(value) = math(t, cx) {
            return match value {
                Calc::Num(n) => fmt_num(f64::from(n)),
                Calc::Len { .. } => compute_length(t, cx).unwrap_or_else(|| t.to_owned()),
            };
        }
        if let Some((_, unit)) = split_unit(t)
            && matches!(unit, "em" | "rem" | "vw" | "vh" | "pt")
            && let Some(l) = dimension(t, cx)
        {
            return l;
        }
        let function = t.find('(').filter(|_| t.ends_with(')'));
        if (function.is_some() || t.starts_with('#'))
            && let Some(c) = color_value(t)
        {
            return c;
        }
        match function {
            Some(open) if open > 0 => format!("{}({})", &t[..open], lower_values(&t[open + 1..t.len() - 1], cx, depth + 1)),
            _ => t.to_owned(),
        }
    }
    args(v)
}

#[allow(clippy::unreadable_literal, clippy::match_same_arms)] // CSS named-colour table, as written in the spec
fn named_color(n: &str) -> Option<[f32; 4]> {
    let rgb = match n {
        "transparent" => return Some([0.0, 0.0, 0.0, 0.0]),
        "black" => 0x000000,
        "white" => 0xffffff,
        "red" => 0xff0000,
        "green" => 0x008000,
        "blue" => 0x0000ff,
        "yellow" => 0xffff00,
        "orange" => 0xffa500,
        "purple" => 0x800080,
        "gray" | "grey" => 0x808080,
        "silver" => 0xc0c0c0,
        "navy" => 0x000080,
        "teal" => 0x008080,
        "maroon" => 0x800000,
        "olive" => 0x808000,
        "lime" => 0x00ff00,
        "aqua" | "cyan" => 0x00ffff,
        "fuchsia" | "magenta" => 0xff00ff,
        "lightgray" | "lightgrey" => 0xd3d3d3,
        "darkgray" | "darkgrey" => 0xa9a9a9,
        "whitesmoke" => 0xf5f5f5,
        "gold" => 0xffd700,
        "pink" => 0xffc0cb,
        "brown" => 0xa52a2a,
        "canvastext" => 0x000000,
        "canvas" | "field" => 0xffffff,
        "fieldtext" | "buttontext" | "buttonborder" => 0x000000,
        "buttonface" => 0xefefef,
        "-webkit-link" | "linktext" => 0x0000ee,
        _ => return None,
    };
    Some([((rgb >> 16) & 255) as f32, ((rgb >> 8) & 255) as f32, (rgb & 255) as f32, 1.0])
}

/// `rgb(r, g, b)` / `rgba(r, g, b, a)` as Chromium serialises a computed colour.
#[must_use]
pub fn fmt_color(c: [f32; 4]) -> String {
    let ch = |x: f32| x.round().clamp(0.0, 255.0) as u8;
    if c[3] >= 1.0 {
        format!("rgb({}, {}, {})", ch(c[0]), ch(c[1]), ch(c[2]))
    } else {
        format!("rgba({}, {}, {}, {})", ch(c[0]), ch(c[1]), ch(c[2]), fmt_alpha(c[3]))
    }
}

fn fmt_alpha(a: f32) -> String {
    // Alpha is kept as 8 bits; print 2 decimals when that round-trips, else 3.
    let byte = (a * 255.0).round();
    let two = (f64::from(byte) / 255.0 * 100.0).round() / 100.0;
    let v = if ((two * 255.0).round() as f32 - byte).abs() < 0.5 {
        two
    } else {
        (f64::from(byte) / 255.0 * 1000.0).round() / 1000.0
    };
    fmt_num(v)
}

/// Font-family list serialisation: identifiers unquoted, other names in double quotes.
#[must_use]
pub fn fmt_families(v: &str) -> String {
    split_top(v, b',')
        .iter()
        .map(|f| {
            let f = f.trim();
            let quoted = f.starts_with('"') || f.starts_with('\'');
            let name = unquote(f);
            let generic = matches!(
                name,
                "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui" | "math" | "emoji"
                    | "ui-serif" | "ui-sans-serif" | "ui-monospace" | "ui-rounded" | "fangsong"
                    | "-webkit-body" | "-webkit-pictograph"
            );
            if generic && !quoted {
                return name.to_owned();
            }
            let ident = name.split(' ').all(|w| {
                !w.is_empty()
                    && !w.starts_with(|c: char| c.is_ascii_digit())
                    && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii())
            }) && !name.contains(' ');
            if ident && !generic {
                name.to_owned()
            } else {
                format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

// ---------------------------------------------------------------------------------------------
// Style resolution

/// The custom properties `var()` sees on one element.
struct Vars<'a> {
    inherited: &'a HashMap<String, String>,
    own: &'a HashMap<String, String>,
    registered: &'a HashMap<&'a str, &'a Registered>,
}

impl Vars<'_> {
    fn get(&self, name: &str) -> Option<&str> {
        self.own
            .get(name)
            .or_else(|| self.inherited.get(name))
            .map(String::as_str)
            .or_else(|| self.registered.get(name).and_then(|r| r.initial.as_deref()))
    }
}

/// A value declared for an element in style `s`, with its `var()` references resolved.
pub fn with_vars(v: &str, s: &Style, registered: &HashMap<&str, &Registered>) -> Option<String> {
    substitute(v, &Vars { inherited: &s.vars, own: &s.own_vars, registered }, 0)
}

/// Longest value `var()` references may expand to; nested references could grow without end.
const MAX_VALUE: usize = 1 << 16;

/// Resolve `var()` references in `v`.
fn substitute(v: &str, vars: &Vars<'_>, depth: u32) -> Option<String> {
    if !v.contains("var(") {
        return Some(v.to_owned());
    }
    if depth > 16 {
        return None;
    }
    let mut out = String::new();
    let mut rest = v;
    while let Some(p) = rest.find("var(") {
        out.push_str(&rest[..p]);
        let after = &rest[p + 4..];
        let mut depth_p = 1;
        let mut end = after.len();
        for (i, c) in after.char_indices() {
            match c {
                '(' => depth_p += 1,
                ')' => {
                    depth_p -= 1;
                    if depth_p == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let inner = &after[..end];
        let (name, fallback) = inner.split_once(',').map_or((inner.trim(), None), |(a, b)| (a.trim(), Some(b.trim())));
        let val = match vars.get(name) {
            Some(x) if !x.trim().is_empty() || fallback.is_none() => x,
            _ => fallback?,
        };
        out.push_str(&substitute(val, vars, depth + 1)?);
        if out.len() > MAX_VALUE {
            return None;
        }
        rest = &after[(end + 1).min(after.len())..];
    }
    out.push_str(rest);
    Some(out)
}

/// Cascade position of presentational attributes: after the user agent's styles, before all of
/// the author's.
const HINT_RANK: u32 = (1 << 16) - 1;

/// Inputs to computing one element's style.
pub struct StyleInput<'a> {
    pub cascade: &'a Cascade<'a>,
    pub dom: &'a Dom,
    pub vp: (f32, f32),
    pub units: &'a std::cell::RefCell<FontUnits>,
}

/// Parsed declarations of a `style` attribute, memoised per thread (style attributes repeat
/// across the slides of a deck and across autofit restyles).
fn parsed_style_attr(text: &str) -> std::rc::Rc<Vec<Decl>> {
    thread_local! {
        static CACHE: std::cell::RefCell<HashMap<String, std::rc::Rc<Vec<Decl>>>> = std::cell::RefCell::new(HashMap::new());
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(v) = c.get(text) {
            return std::rc::Rc::clone(v);
        }
        if c.len() > 50_000 {
            c.clear();
        }
        let v = std::rc::Rc::new(parse_declarations(text));
        c.insert(text.to_owned(), std::rc::Rc::clone(&v));
        v
    })
}

/// Compute the style of `el` (or its pseudo-element) given its parent's style.
#[must_use]
pub fn compute(input: &StyleInput<'_>, el: usize, parent: Option<&Style>, pseudo: Option<PseudoElement>, extra_inline: Option<&str>) -> Option<Style> {
    let matched = input.cascade.matched(input.dom, el, pseudo);
    let element = input.dom.element(el)?;
    let mut decls: Vec<(CascadeKey, &Decl)> = matched.iter().map(|m| (m.key, m.decl)).collect();
    let inline_owned: Vec<Decl>;
    let inline_base: std::rc::Rc<Vec<Decl>>;
    let hints: Vec<Decl>;
    if pseudo.is_none() {
        hints = super::hints::declarations(input.dom, el);
        decls.extend(hints.iter().enumerate().map(|(i, d)| ((HINT_RANK, (0, 0, 0, 0), i), d)));
        inline_base = parsed_style_attr(element.attr("style").unwrap_or(""));
        inline_owned = extra_inline.map(parse_declarations).unwrap_or_default();
        for (i, d) in inline_base.iter().chain(inline_owned.iter()).enumerate() {
            // Inline style beats any selector.
            let rank = if d.important { author_rank(true) + 0xffff } else { author_rank(false) };
            decls.push(((rank, (u32::MAX, 0, 0, 0), i), d));
        }
    }
    let generated = match pseudo {
        None => true,
        Some(PseudoElement::FirstLetter | PseudoElement::FirstLine | PseudoElement::Marker) => !decls.is_empty(),
        Some(_) => decls.iter().any(|d| d.1.name == "content"),
    };
    if !generated {
        return None;
    }
    decls.sort_by_key(|d| d.0);

    static INITIAL: std::sync::LazyLock<Style> = std::sync::LazyLock::new(Style::initial);
    let base: &Style = &INITIAL;
    let parent_style = parent.unwrap_or(base);
    // Start from inherited / initial values.
    let mut specified: Vec<Option<std::borrow::Cow<'_, str>>> = vec![None; PROPS.len()];
    // Custom properties: copy the inherited map only when a declaration changes it
    // (Tailwind re-declares its `--tw-*` defaults on every element).
    let registered = &input.cascade.registered;
    let inherits = |name: &str| registered.get(name).is_none_or(|r| r.inherits);
    let vars_changed = decls
        .iter()
        .any(|(_, d)| d.name.starts_with("--") && inherits(&d.name) && parent_style.vars.get(&d.name) != Some(&d.value));
    let mut vars: HashMap<String, String> = if vars_changed { (*parent_style.vars).clone() } else { HashMap::new() };
    let mut own_vars: HashMap<String, String> = HashMap::new();
    // Logical properties need the flow of the element first.
    let flow = {
        let last = |name: &str| {
            let v = decls.iter().rev().find(|(_, d)| d.name == name).map(|(_, d)| d.value.trim());
            match v {
                Some("initial") => base.get(name).to_owned(),
                None | Some("inherit" | "unset" | "revert" | "revert-layer") => parent_style.get(name).to_owned(),
                Some(v) if v.contains("var(") => parent_style.get(name).to_owned(),
                Some(v) => v.to_ascii_lowercase(),
            }
        };
        (last("direction") == "rtl", last("writing-mode"))
    };
    for (_, d) in &decls {
        if d.name.starts_with("--") {
            let inherited = inherits(&d.name);
            if inherited && !vars_changed {
                continue;
            }
            let map = if inherited { &mut vars } else { &mut own_vars };
            match d.value.as_str() {
                "initial" => {
                    map.remove(&d.name);
                }
                // Not a length, number or colour: the registered initial value.
                "" if registered.get(d.name.as_str()).is_some_and(|r| r.typed) => {
                    map.remove(&d.name);
                }
                "inherit" | "unset" | "revert" | "revert-layer" if inherited => match parent_style.vars.get(&d.name) {
                    Some(v) => drop(map.insert(d.name.clone(), v.clone())),
                    None => drop(map.remove(&d.name)),
                },
                "inherit" => {
                    if let Some(v) = parent_style.own_vars.get(&d.name) {
                        map.insert(d.name.clone(), v.clone());
                    }
                }
                _ => drop(map.insert(d.name.clone(), d.value.clone())),
            }
        } else if let Some(i) = prop_index(&d.name).or_else(|| prop_index(&super::shorthand::physical(&d.name, flow.0, &flow.1)?)) {
            specified[i] = Some(std::borrow::Cow::Borrowed(d.value.as_str()));
        }
    }
    // Resolve var() inside custom properties. One that cannot be resolved is not set at all.
    let unresolved = |map: &HashMap<String, String>| map.values().any(|v| v.contains("var("));
    if unresolved(&vars) || unresolved(&own_vars) {
        let (vars_before, own_before) = (vars.clone(), own_vars.clone());
        let inherited = if vars_changed { &vars_before } else { &*parent_style.vars };
        let seen = Vars { inherited, own: &own_before, registered };
        for map in [&mut vars, &mut own_vars] {
            map.retain(|_, v| {
                if !v.contains("var(") {
                    return true;
                }
                match substitute(v, &seen, 0) {
                    Some(x) => {
                        *v = x;
                        true
                    }
                    None => false,
                }
            });
        }
    }
    let mut style = Style {
        values: Vec::with_capacity(PROPS.len()),
        vars: if vars_changed { std::sync::Arc::new(vars) } else { std::sync::Arc::clone(&parent_style.vars) },
        own_vars,
        font_size: parent_style.font_size,
        absolute_size: parent_style.absolute_size,
        unsupported: false,
    };
    style.unsupported = decls.iter().any(|(_, d)| UNSUPPORTED.iter().any(|(name, fine)| *name == d.name && !fine.contains(&d.value.trim()) && !matches!(d.value.trim(), "initial" | "unset" | "inherit" | "revert")))
        || input.cascade.container_hit.replace(false);
    let seen = Vars { inherited: &style.vars, own: &style.own_vars, registered };
    // Re-expand shorthands pending var() substitution.
    let mut pending: HashMap<String, Vec<Decl>> = HashMap::new();
    for (i, slot) in specified.iter_mut().enumerate() {
        let Some(v) = slot.as_ref() else { continue };
        if let Some(rest) = v.strip_prefix('\u{1}') {
            let (short, val) = rest.split_once('\u{1}').unwrap_or((rest, ""));
            let expanded = pending.entry(format!("{short}\u{1}{val}")).or_insert_with(|| {
                let val = substitute(val, &seen, 0).unwrap_or_default();
                let mut out = Vec::new();
                super::shorthand::expand_value(short, &val, false, &mut out);
                for d in &mut out {
                    if let Some(p) = super::shorthand::physical(&d.name, flow.0, &flow.1) {
                        d.name = p;
                    }
                }
                out
            });
            *slot = expanded.iter().find(|d| d.name == PROPS[i].0).map(|d| std::borrow::Cow::Owned(d.value.clone()));
        } else if v.contains("var(") {
            *slot = substitute(v, &seen, 0).map(std::borrow::Cow::Owned);
            if slot.as_deref() == Some("") {
                *slot = None;
            }
        }
    }
    // Computed values, font-size first (em units depend on it).
    let fs_i = prop_index("font-size").expect("font-size");
    let parent_fs = parent_style.font_size;
    let root_fs = 16.0;
    let mut font_size = parent_fs;
    let family_i = prop_index("font-family").expect("font-family");
    let families = match specified[family_i].as_deref().map(str::trim) {
        None | Some("inherit" | "unset" | "revert" | "revert-layer") => parent_style.get("font-family").to_owned(),
        Some("initial") => base.get("font-family").to_owned(),
        Some(v) => fmt_families(v),
    };
    if let Some(v) = &specified[fs_i] {
        let v = v.trim();
        let relative = split_unit(v).is_some_and(|(_, unit)| matches!(unit, "em" | "rem" | "%" | "ex" | "ch"));
        style.absolute_size = match v {
            "inherit" | "unset" | "smaller" | "larger" | "revert" | "revert-layer" | "math" => style.absolute_size,
            _ if relative => style.absolute_size,
            "initial" | "medium" | "xx-small" | "x-small" | "small" | "large" | "x-large" | "xx-large" | "xxx-large" => false,
            _ => true,
        };
        font_size = match v {
            "inherit" | "unset" => parent_fs,
            "initial" | "medium" => 16.0,
            "xx-small" => 9.0,
            "x-small" => 10.0,
            "small" => 13.0,
            "large" => 18.0,
            "x-large" => 24.0,
            "xx-large" => 32.0,
            "xxx-large" => 48.0,
            "smaller" => parent_fs / 1.2,
            "larger" => parent_fs * 1.2,
            "math" => {
                let depth = specified[prop_index("math-depth").expect("math-depth")].as_deref().and_then(|v| math_depth(v.trim(), parent_style));
                match depth {
                    Some(depth) => parent_fs * script_scale(input, parent_style, depth),
                    None => parent_fs,
                }
            }
            _ => {
                let cx = LenCtx { font_size: parent_fs, root_font_size: root_fs, vw: input.vp.0, vh: input.vp.1, ch: 0.5, ex: 0.5 };
                compute_length(v, cx).and_then(|c| len_pct(&c)).map_or(parent_fs, |(px, pct)| px + pct * parent_fs / 100.0)
            }
        };
    }
    // Sizes that come from a keyword are smaller where `monospace` is the only family.
    let (mono, parent_mono) = (families == "monospace", parent_style.get("font-family") == "monospace");
    if !style.absolute_size {
        let keyword = specified[fs_i].as_deref().is_some_and(|v| matches!(v.trim(), "initial" | "medium" | "xx-small" | "x-small" | "small" | "large" | "x-large" | "xx-large" | "xxx-large"));
        if mono && (keyword || !parent_mono) {
            font_size *= 13.0 / 16.0;
        } else if parent_mono && !mono && !keyword {
            font_size *= 16.0 / 13.0;
        }
    }
    style.font_size = font_size;
    let mut cx = LenCtx { font_size, root_font_size: root_fs, vw: input.vp.0, vh: input.vp.1, ch: 0.5, ex: 0.5 };
    let asks = |units: &[&str]| specified.iter().flatten().any(|v| v.bytes().any(|b| b.is_ascii_digit()) && units.iter().any(|u| has_unit(v, u)));
    if asks(&["ch", "ex"]) {
        let weight = specified[prop_index("font-weight").expect("font-weight")].as_deref().and_then(|v| compute_value("font-weight", v.trim(), cx, parent_style));
        let slant = specified[prop_index("font-style").expect("font-style")].as_deref().map_or(parent_style.italic(), |v| !matches!(v.trim(), "normal" | "initial"));
        let weight = weight.as_deref().unwrap_or(parent_style.get("font-weight")).parse::<f32>().unwrap_or(400.0);
        let own = |name: &str| specified[prop_index(name).unwrap_or(0)].as_deref().map(str::trim).filter(|v| !matches!(*v, "inherit" | "unset")).unwrap_or(parent_style.get(name));
        let settings = compute_value("font-variation-settings", own("font-variation-settings"), cx, parent_style);
        let auto = !matches!(own("font-optical-sizing"), "none");
        let key = font_key(families, weight, slant, settings.as_deref().unwrap_or("normal"), auto.then_some(font_size));
        let mut units = input.units.borrow_mut();
        match units.known.get(&key) {
            Some(u) => (cx.ch, cx.ex) = (u.ch, u.ex * style.used_size() / font_size.max(0.01)),
            None => units.missing = Some(key),
        }
    }
    style.unsupported |= asks(&["cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax", "lh", "rlh", "ic", "cap"]);
    // `currentcolor` inside `color-mix()`: the element's own colour (the parent's in `color`).
    let color_i = prop_index("color").expect("color");
    let mixed = |v: &str, color: &str| v.to_ascii_lowercase().replace("currentcolor", &color.replace(", ", ","));
    let has_mix = |v: &str| v.contains("color-mix(") && v.to_ascii_lowercase().contains("currentcolor");
    let parent_color = parent_style.get("color").to_owned();
    if let Some(v) = specified[color_i].as_deref().filter(|v| has_mix(v)) {
        specified[color_i] = Some(std::borrow::Cow::Owned(mixed(v, &parent_color)));
    }
    if specified.iter().flatten().any(|v| has_mix(v)) {
        let own = specified[color_i].as_deref().and_then(color_value).unwrap_or(parent_color);
        for slot in specified.iter_mut().flatten().filter(|v| has_mix(v)) {
            *slot = std::borrow::Cow::Owned(mixed(slot, &own));
        }
    }
    for (i, (name, inherited, _)) in PROPS.iter().enumerate() {
        let inherited_value = || std::sync::Arc::clone(&parent_style.values[i]);
        let initial_value = || std::sync::Arc::clone(&base.values[i]);
        let v = match specified[i].as_deref().map(str::trim) {
            Some("inherit") => inherited_value(),
            Some("initial") => initial_value(),
            None | Some("unset" | "revert" | "revert-layer") => {
                if *inherited {
                    inherited_value()
                } else {
                    initial_value()
                }
            }
            Some(v) => compute_value(name, v, cx, parent_style).map_or_else(|| if *inherited { inherited_value() } else { initial_value() }, std::sync::Arc::from),
        };
        style.values.push(v);
    }
    let fs = fmt_px_f32(font_size);
    style.values[fs_i] = fs.into();
    if element.ns != super::dom::Namespace::MathMl {
        // `math` means nothing outside MathML.
        match style.display() {
            "math" | "inline math" => style.set("display", "inline".into()),
            "block math" => style.set("display", "block".into()),
            _ => {}
        }
    }
    style.unsupported |= matches!(style.display(), "ruby" | "ruby-text" | "run-in");
    fixup(&mut style, element.tag.as_str());
    Some(style)
}

/// The computed `math-depth`.
fn math_depth(v: &str, parent: &Style) -> Option<i32> {
    let inherited: i32 = parent.get("math-depth").parse().unwrap_or(0);
    // As wide as Chromium keeps it.
    let keep = |d: i32| d.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    if v == "auto-add" {
        return Some(keep(inherited + i32::from(parent.get("math-style") == "compact")));
    }
    if let Some(by) = v.strip_prefix("add(").and_then(|v| v.strip_suffix(')')) {
        return Some(keep(inherited.saturating_add(by.trim().parse().ok()?)));
    }
    v.parse().ok().map(keep)
}

/// `font-size: math`: what a change of `math-depth` does to the inherited size.
fn script_scale(input: &StyleInput<'_>, parent: &Style, depth: i32) -> f32 {
    let before: i32 = parent.get("math-depth").parse().unwrap_or(0);
    if before == depth {
        return 1.0;
    }
    let key = super::text::font_key(parent);
    let mut units = input.units.borrow_mut();
    let factors = if let Some(u) = units.known.get(&key) {
        u.scripts
    } else {
        units.missing = Some(key);
        None
    };
    super::math::script_scale(before, depth, factors)
}

fn fixup(style: &mut Style, _tag: &str) {
    // Border widths are 0 when the style is none/hidden.
    for side in ["top", "right", "bottom", "left"] {
        let st = style.get(&format!("border-{side}-style")).to_owned();
        if st == "none" || st == "hidden" {
            style.set(&format!("border-{side}-width"), "0px".into());
        }
    }
    if matches!(style.get("outline-style"), "none") {
        // getComputedStyle still reports the specified width; keep as is.
    }
    // `white-space` as the legacy keyword for its two parts.
    let white_space = match (style.get("white-space"), style.get("text-wrap-mode")) {
        ("normal", "nowrap") => Some("nowrap"),
        ("nowrap", "wrap") => Some("normal"),
        ("pre", "wrap") => Some("pre-wrap"),
        ("pre-wrap", "nowrap") => Some("pre"),
        _ => None,
    };
    if let Some(v) = white_space {
        style.set("white-space", v.into());
    }
    // overflow: visible pairs with a non-visible value become auto.
    let (x, y) = (style.get("overflow-x").to_owned(), style.get("overflow-y").to_owned());
    if x == "visible" && !matches!(y.as_str(), "visible" | "clip") {
        style.set("overflow-x", "auto".into());
    }
    if y == "visible" && !matches!(x.as_str(), "visible" | "clip") {
        style.set("overflow-y", "auto".into());
    }
}

const LENGTH_PROPS: &[&str] = &[
    "margin-top", "margin-right", "margin-bottom", "margin-left", "padding-top", "padding-right", "padding-bottom",
    "padding-left", "width", "height", "min-width", "min-height", "max-width", "max-height", "top", "right", "bottom",
    "left", "outline-offset", "text-decoration-thickness", "text-underline-offset", "flex-basis", "text-indent", "word-spacing", "border-top-left-radius", "border-top-right-radius",
    "border-bottom-right-radius", "border-bottom-left-radius", "row-gap", "column-gap", "column-width",
];

/// Whether some number in `v` has this unit.
fn has_unit(v: &str, unit: &str) -> bool {
    v.match_indices(unit).any(|(at, _)| {
        let before = v[..at].bytes().next_back();
        let after = v[at + unit.len()..].bytes().next();
        before.is_some_and(|b| b.is_ascii_digit() || b == b'.') && !after.is_some_and(|b| b.is_ascii_alphanumeric())
            // `#1ch` and the like are not lengths, nor are names such as `x1ch`.
            && !v[..at].rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '#')).next().is_some_and(|w| w.contains(|c: char| c.is_ascii_alphabetic() || c == '#'))
    })
}

/// `min()`, `max()` and `clamp()` of lengths and percentages, which only layout can compare:
/// `clamp(low, value, high)` with computed arguments.
fn limits(v: &str, cx: LenCtx) -> Option<String> {
    let open = v.find('(')?;
    let args: Vec<String> = split_top(v[open + 1..].strip_suffix(')')?, b',')
        .iter()
        .map(|a| {
            let a = a.trim();
            compute_length(a, cx).or_else(|| compute_length(&format!("calc({a})"), cx))
        })
        .collect::<Option<_>>()?;
    Some(match (v[..open].trim(), args.as_slice()) {
        ("min", [a, b]) => format!("clamp(-33554432px, {a}, {b})"),
        ("max", [a, b]) => format!("clamp({b}, {a}, 33554432px)"),
        ("clamp", [low, value, high]) => format!("clamp({low}, {value}, {high})"),
        _ => return None,
    })
}

/// What makes a value kept as text need [`lower_values`].
const LOWERED: &[&str] = &["calc(", "min(", "max(", "clamp(", "oklch(", "oklab(", "color-mix(", "rem", "em", "vw", "vh"];

fn compute_value(name: &str, v: &str, cx: LenCtx, parent: &Style) -> Option<String> {
    let lower = v.to_ascii_lowercase();
    if name.ends_with("color") || name == "-webkit-text-fill-color" {
        if lower == "currentcolor" {
            return Some(if name == "color" { parent.get("color").to_owned() } else { "currentcolor".to_owned() });
        }
        return color_value(v);
    }
    if LENGTH_PROPS.contains(&name) {
        if matches!(lower.as_str(), "auto" | "none" | "normal" | "fit-content" | "max-content" | "min-content" | "content" | "from-font" | "stretch" | "-webkit-fill-available") {
            return Some(lower);
        }
        if name.ends_with("radius") {
            let radii: Vec<String> = split_ws(v).iter().take(2).filter_map(|r| compute_length(r, cx)).collect();
            return match radii.as_slice() {
                [h, v] if h != v => Some(format!("{h} {v}")),
                [h, ..] => Some(h.clone()),
                [] => None,
            };
        }
        let sized = matches!(name, "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height" | "flex-basis");
        return compute_length(v, cx).or_else(|| if sized { limits(&lower, cx) } else { None });
    }
    match name {
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" | "outline-width"
        | "column-rule-width" | "-webkit-text-stroke-width" => {
            let px = match lower.as_str() {
                "thin" => 1.0,
                "medium" => 3.0,
                "thick" => 5.0,
                _ => parse_px(&compute_length(v, cx)?)?,
            };
            // Chromium snaps border widths: (0, 1) → 1, otherwise floor.
            let px = if name.starts_with("border") || matches!(name, "outline-width" | "column-rule-width") {
                if px > 0.0 && px < 1.0 { 1.0 } else { px.floor() }
            } else {
                px
            };
            Some(fmt_px_f32(px))
        }
        "font-weight" => {
            let pw = parent.font_weight();
            Some(match lower.as_str() {
                "normal" => "400".into(),
                "bold" => "700".into(),
                "bolder" => fmt_num(f64::from(if pw < 350.0 { 400.0 } else if pw < 550.0 { 700.0 } else { 900.0f32.max(pw) })),
                "lighter" => fmt_num(if pw < 550.0 { 100.0 } else if pw < 750.0 { 400.0 } else { 700.0 }),
                n => fmt_num(f64::from(n.parse::<f32>().ok()?.clamp(1.0, 1000.0))),
            })
        }
        "font-style" => Some(if lower.starts_with("oblique") { "oblique".into() } else { lower }),
        "font-family" => Some(fmt_families(v)),
        "line-height" => {
            if lower == "normal" {
                return Some(lower);
            }
            if let Some(n) = number(v, cx) {
                return Some(format!("{n}"));
            }
            let c = compute_length(v, cx)?;
            let (px, pct) = len_pct(&c)?;
            Some(fmt_px_f32(px + pct * cx.font_size / 100.0))
        }
        "letter-spacing" => {
            if lower == "normal" {
                return Some(lower);
            }
            let c = compute_length(v, cx)?;
            let (px, pct) = len_pct(&c)?;
            Some(fmt_px_f32(px + pct * cx.font_size / 100.0))
        }
        "opacity" => {
            let n: f32 = if let Some(p) = v.strip_suffix('%') { p.parse::<f32>().ok()? / 100.0 } else { number(v, cx)? };
            Some(fmt_num(f64::from(n.clamp(0.0, 1.0))))
        }
        "z-index" | "order" => Some(match math(v, cx) {
            Some(Calc::Num(n)) => fmt_num(f64::from(n.round().clamp(-2e9, 2e9))),
            _ => lower,
        }),
        "flex-grow" | "flex-shrink" => Some(fmt_num(v.parse::<f64>().ok().or_else(|| number(v, cx).map(f64::from))?)),
        "math-depth" => math_depth(&lower, parent).map(|d| d.to_string()),
        "display" | "white-space" => Some(lower),
        "font-size" => None,
        // Sizes inside `minmax()` and friends too.
        "grid-template-columns" | "grid-template-rows" | "grid-auto-columns" | "grid-auto-rows"
            if LOWERED.iter().any(|f| lower.contains(f)) =>
        {
            Some(lower_values(v, cx, 0))
        }
        "border-spacing" => Some(split_ws(v).iter().filter_map(|t| compute_length(t, cx)).collect::<Vec<_>>().join(" ")),
        "backdrop-filter" if lower != "none" => Some(split_ws(v).iter().map(|f| lower_values(f, cx, 0)).collect::<Vec<_>>().join(" ")),
        "grid-template-areas" | "grid-column-start" | "grid-column-end" | "grid-row-start" | "grid-row-end" | "list-style-type"
        | "list-style-image" | "font-feature-settings" => Some(v.to_owned()),
        "vertical-align" => Some(compute_length(v, cx).unwrap_or(lower)),
        // Centred unless the table says otherwise.
        "text-align" if lower == "-internal-center" => Some(match parent.get("text-align") {
            "start" => "center".to_owned(),
            other => other.to_owned(),
        }),
        "text-align" if lower == "match-parent" => Some(parent.get("text-align").to_owned()),
        "box-shadow" | "text-shadow" if lower != "none" => Some(shadow(v, cx, parent, name == "box-shadow")),
        "clip-path" if lower.starts_with("path(") => Some(requote_path(v)),
        "filter" if lower != "none" => Some(
            split_ws(v)
                .iter()
                .map(|f| match f.strip_prefix("drop-shadow(").and_then(|a| a.strip_suffix(')')) {
                    Some(args) => format!("drop-shadow({})", shadow(args, cx, parent, false)),
                    None => lower_values(f, cx, 0),
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
        "transform" | "rotate" if lower.contains("calc(") && plain_angles(v).is_some() => {
            compute_value(name, &plain_angles(v)?, cx, parent)
        }
        "transform" | "clip-path" | "mask-image" | "background-image" | "border-image-source" | "transform-origin"
        | "background-position" | "background-size" | "object-position" | "rotate" | "scale" | "translate"
            if LOWERED.iter().any(|f| lower.contains(f)) =>
        {
            Some(lower_values(v, cx, 0))
        }
        "transform" | "clip-path" | "mask-image" | "background-image" | "border-image-source" | "filter" | "box-shadow" | "text-shadow"
        | "grid-template-columns" | "grid-template-rows" | "grid-auto-columns" | "grid-auto-rows" | "content" | "transform-origin" | "background-position"
        | "background-size" | "object-position" | "rotate" | "scale" | "translate" | "font-variation-settings"
        | "aspect-ratio" => Some(v.to_owned()),
        "justify-content" | "align-items" | "justify-items" | "align-self" | "justify-self" | "align-content" => {
            Some(lower)
        }
        _ => Some(lower),
    }
}

/// `v` with its products of an angle and numbers (`calc(90deg * -1)`) worked out, up to the first
/// other `calc()`.
fn plain_angles(v: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = v;
    while let Some((before, angle, after)) = first_angle(rest) {
        out.push_str(before);
        out.push_str(&angle);
        rest = after;
    }
    (rest.len() < v.len()).then(|| out + rest)
}

/// What is before the first `calc()`, its angle, and what is after it.
fn first_angle(v: &str) -> Option<(&str, String, &str)> {
    let (before, rest) = v.split_once("calc(")?;
    let (inner, after) = rest.split_once(')')?;
    let mut angle = 1.0f64;
    let mut unit = "";
    for factor in inner.split('*') {
        let mut parts = factor.split('/');
        let first = parts.next()?.trim();
        let digits = first.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(first.len());
        if digits < first.len() {
            unit = &first[digits..];
        }
        angle *= first[..digits].parse::<f64>().ok()?;
        for by in parts {
            angle /= by.trim().parse::<f64>().ok()?;
        }
    }
    (matches!(unit, "deg" | "turn" | "rad" | "grad") && angle.is_finite()).then(|| (before, format!("{}{unit}", fmt_num(angle)), after))
}

/// `path('…')` → `path("…")` as Chromium serialises it.
fn requote_path(v: &str) -> String {
    let inner = v.trim().trim_start_matches("path(").trim_end_matches(')').trim();
    let body = unquote(inner);
    let toks: Vec<String> = body
        .split_whitespace()
        .map(|t| t.parse::<f32>().map_or_else(|_| t.to_owned(), |n| fmt_num(f64::from(n))))
        .collect();
    format!("path(\"{}\")", toks.join(" "))
}

/// Computed `box-shadow` / `text-shadow`: per layer `color x y [blur [spread]] [inset]`.
fn shadow(v: &str, cx: LenCtx, parent: &Style, box_shadow: bool) -> String {
    split_top(v, b',')
        .iter()
        .map(|layer| {
            let mut color = None;
            let mut lens = Vec::new();
            let mut inset = false;
            for t in split_ws(layer.trim()) {
                if t.eq_ignore_ascii_case("inset") {
                    inset = true;
                } else if let Some(c) = color_value(t) {
                    color = Some(c);
                } else if let Some(l) = compute_length(t, cx) {
                    lens.push(l);
                }
            }
            let color = color.unwrap_or_else(|| parent.get("color").to_owned());
            while lens.len() < if box_shadow { 4 } else { 3 } {
                lens.push("0px".to_owned());
            }
            let mut out = format!("{color} {}", lens.join(" "));
            if inset {
                out.push_str(" inset");
            }
            out
        })
        .collect::<Vec<_>>()
        .join(", ")
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions() {
        assert_eq!(split_unit("0.5em"), Some((0.5, "em")));
        assert_eq!(split_unit("-1.25em"), Some((-1.25, "em")));
        assert_eq!(split_unit("2e1px"), Some((20.0, "px")));
        assert_eq!(split_unit("1e-1px"), Some((0.1, "px")));
        assert_eq!(split_unit(".5rem"), Some((0.5, "rem")));
        assert_eq!(split_unit("12"), Some((12.0, "")));
        assert_eq!(split_unit("auto"), None);
    }

    #[test]
    fn math_functions() {
        let cx = LenCtx { font_size: 20.0, root_font_size: 16.0, vw: 1280.0, vh: 720.0, ch: 0.5, ex: 0.5 };
        let l = |v: &str| compute_length(v, cx);
        assert_eq!(l("calc(0.25rem * 4)").as_deref(), Some("16px"));
        assert_eq!(l("calc(calc(0.25rem * 3) * calc(1 - 0))").as_deref(), Some("12px"));
        assert_eq!(l("calc((100% - 20px) / 2)").as_deref(), Some("calc(50% + -10px)"));
        assert_eq!(l("calc(1/2 * 100%)").as_deref(), Some("50%"));
        assert_eq!(l("calc(100%*-1)").as_deref(), Some("-100%"));
        assert_eq!(l("min(2em, 30px)").as_deref(), Some("30px"));
        assert_eq!(l("clamp(1rem, 10vw, 48px)").as_deref(), Some("48px"));
        assert_eq!(l("calc(infinity * 1px)").as_deref(), Some("33554432px"));
        for bad in ["calc(", "calc()", "calc(1px +)", "calc(1px 2px)", "calc(1px * 2px)", "min(50%, 20px)", "calc(2)"] {
            assert_eq!(l(bad), None, "{bad}");
        }
        assert_eq!(l(&"calc(".repeat(10_000)), None);
        assert_eq!(number("calc(1.75 / 1.25)", cx), Some(1.4));
    }

    #[test]
    fn values_kept_as_text() {
        let cx = LenCtx { font_size: 20.0, root_font_size: 16.0, vw: 1280.0, vh: 720.0, ch: 0.5, ex: 0.5 };
        let l = |v: &str| lower_values(v, cx, 0);
        assert_eq!(l("calc(calc(1 / 2 * 100%) * -1) calc(0.25rem*4)"), "-50% 16px");
        assert_eq!(l("rotate(calc(45deg)) translate(1em,2px)"), "rotate(calc(45deg)) translate(20px, 2px)");
        assert_eq!(l("linear-gradient(to right in oklab, oklch(70% 0.1 20) 0%, #fff calc(50% + 10%))"), "linear-gradient(to right in oklab, oklch(0.7 0.1 20) 0%, rgb(255, 255, 255) 60%)");
        assert_eq!(l("url(data:a,calc(1px+2px)) , drop-shadow(0 0 1rem #000)"), "url(data:a,calc(1px+2px)), drop-shadow(0 0 16px rgb(0, 0, 0))");
    }

    #[test]
    fn mixed_colors() {
        let c = |v: &str| parse_color(v).map(fmt_color);
        assert_eq!(c("color-mix(in oklab, #fff 10%, transparent)").as_deref(), Some("rgba(255, 255, 255, 0.1)"));
        assert_eq!(color_value("color-mix(in oklab, oklch(0.746 0.16 232.661) 40%, transparent)").as_deref(), Some("oklab(0.746 -0.0970448 -0.12721 / 0.4)"));
        assert_eq!(color_value("oklch(98.5% 0 none)").as_deref(), Some("oklch(0.985 0 none)"));
        assert_eq!(color_value("oklch(0.5 0.1 20 / 50%)").as_deref(), Some("oklch(0.5 0.1 20 / 0.5)"));
        assert_eq!(color_value("color-mix(in srgb, #fff 20%, transparent)").as_deref(), Some("color(srgb 1 1 1 / 0.2)"));
        assert_eq!(c("color-mix(in srgb, #ff0000, #0000ff)").as_deref(), Some("rgb(128, 0, 128)"));
        // Chromium: color-mix(in oklab, red, blue) = oklab(0.5400 0.0962 -0.0929).
        assert_eq!(c("color-mix(in oklab, red, blue)").as_deref(), Some("rgb(140, 83, 162)"));
        assert_eq!(c("oklch(70.4% 0.04 256.788)").as_deref(), Some("rgb(144, 161, 185)"));
        assert_eq!(c("rebeccapurple").as_deref(), Some("rgb(102, 51, 153)"));
        assert_eq!(c("#\u{e9}\u{e9}\u{e9}a"), None);
    }

    #[test]
    fn numbers_and_colors() {
        assert_eq!(fmt_num(70.270_8), "70.2708");
        assert_eq!(fmt_num(1_100.030_000_000_000_2), "1100.03");
        assert_eq!(fmt_num(0.5), "0.5");
        assert_eq!(fmt_px(33_554_432.0), "3.35544e+07px");
        assert_eq!(parse_px("3.35544e+07px"), Some(33_554_400.0));
        assert_eq!(fmt_color(parse_color("#E5E7EB").expect("c")), "rgb(229, 231, 235)");
        assert_eq!(fmt_color(parse_color("#3b82f680").expect("c")), "rgba(59, 130, 246, 0.5)");
        assert_eq!(fmt_color(parse_color("rgba(0,0,0,0.35)").expect("c")), "rgba(0, 0, 0, 0.35)");
        assert_eq!(fmt_families("\"Syne\", \"Noto Sans Arabic\", Arial, sans-serif"), "Syne, \"Noto Sans Arabic\", Arial, sans-serif");
        assert_eq!(fmt_families("'Arimo Bold'"), "\"Arimo Bold\"");
    }
}
