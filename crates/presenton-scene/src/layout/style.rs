//! Computed styles: cascade application, inheritance, `var()` substitution, value
//! computation, and serialisation in the form Chromium's `getComputedStyle` returns.
//!
//! Only the longhands the deck documents use (the snapshot's recorded properties plus the
//! ones layout needs) are tracked; everything else is ignored.

use std::collections::HashMap;

use super::css::{Cascade, Decl, PseudoElement, parse_declarations, split_top, split_ws, unquote};
use super::dom::Dom;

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
];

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
    /// Computed font size in px.
    pub font_size: f32,
}

impl Style {
    #[must_use]
    pub fn initial() -> Self {
        let mut s = Style {
            values: PROPS.iter().map(|p| std::sync::Arc::from(p.2)).collect(),
            vars: std::sync::Arc::default(),
            font_size: 16.0,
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
}

/// Resolve a specified length to a computed `px`/`%` string; `None` if not a length.
#[must_use]
pub fn compute_length(v: &str, cx: LenCtx) -> Option<String> {
    let v = v.trim();
    if v == "0" {
        return Some("0px".into());
    }
    if let Some(inner) = v.strip_prefix("calc(").and_then(|x| x.strip_suffix(')')) {
        return calc(inner, cx);
    }
    let (num, unit) = split_unit(v)?;
    let px = match unit {
        "px" => num,
        "em" => num * cx.font_size,
        "rem" => num * cx.root_font_size,
        "vw" => num * cx.vw / 100.0,
        "vh" => num * cx.vh / 100.0,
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

fn calc(inner: &str, cx: LenCtx) -> Option<String> {
    // Sums of terms; products/quotients by plain numbers.
    let toks = split_ws(inner);
    let mut px = 0.0f32;
    let mut pct = 0.0f32;
    let mut sign = 1.0f32;
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        match t {
            "+" => sign = 1.0,
            "-" => sign = -1.0,
            _ => {
                let mut factor = 1.0f32;
                while i + 2 < toks.len() + 1 && toks.get(i + 1).is_some_and(|o| *o == "*" || *o == "/") {
                    let n: f32 = toks.get(i + 2)?.parse().ok()?;
                    factor = if toks[i + 1] == "*" { factor * n } else { factor / n };
                    i += 2;
                }
                let t = t.trim_start_matches('(').trim_end_matches(')');
                let c = compute_length(t, cx)?;
                let (a, b) = len_pct(&c)?;
                px += sign * a * factor;
                pct += sign * b * factor;
            }
        }
        i += 1;
    }
    Some(if pct == 0.0 {
        fmt_px_f32(px)
    } else if px == 0.0 {
        format!("{}%", fmt_num(f64::from(pct)))
    } else {
        format!("calc({}% + {px}px)", fmt_num(f64::from(pct)))
    })
}

/// Parse a CSS colour into RGBA (0–255 channels, alpha 0–1).
#[must_use]
pub fn parse_color(v: &str) -> Option<[f32; 4]> {
    let v = v.trim();
    let lower = v.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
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
    named_color(&lower)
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
        "canvas" => 0xffffff,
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

/// Resolve `var()` references in `v`.
fn substitute(v: &str, vars: &HashMap<String, String>, depth: u32) -> Option<String> {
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
            Some(x) if !x.trim().is_empty() || fallback.is_none() => x.clone(),
            _ => fallback?.to_owned(),
        };
        out.push_str(&substitute(&val, vars, depth + 1)?);
        rest = &after[(end + 1).min(after.len())..];
    }
    out.push_str(rest);
    Some(out)
}

/// Inputs to computing one element's style.
pub struct StyleInput<'a> {
    pub cascade: &'a Cascade<'a>,
    pub dom: &'a Dom,
    pub vp: (f32, f32),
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
    let mut decls: Vec<(u8, (u32, u32, u32), usize, &Decl)> = matched.iter().map(|m| (m.key.0, m.key.1, m.key.2, m.decl)).collect();
    let inline_owned: Vec<Decl>;
    let inline_base: std::rc::Rc<Vec<Decl>>;
    if pseudo.is_none() {
        inline_base = parsed_style_attr(element.attr("style").unwrap_or(""));
        inline_owned = extra_inline.map(parse_declarations).unwrap_or_default();
        for (i, d) in inline_base.iter().chain(inline_owned.iter()).enumerate() {
            let rank = if d.important { 3 } else { 1 };
            decls.push((rank, (1, 0, 0), usize::MAX / 2 + i, d));
        }
        // Presentation attributes of replaced elements (width/height on img/canvas/svg).
    }
    if pseudo.is_some() && !decls.iter().any(|d| d.3.name == "content") {
        return None;
    }
    // Inline style beats any selector: rank 1 with specificity (1,0,0) + huge order is
    // equivalent for non-important; for important, author inline beats author rules.
    decls.sort_by(|a, b| (a.0, if a.2 >= usize::MAX / 2 { (u32::MAX, 0, 0) } else { a.1 }, a.2).cmp(&(b.0, if b.2 >= usize::MAX / 2 { (u32::MAX, 0, 0) } else { b.1 }, b.2)));

    static INITIAL: std::sync::LazyLock<Style> = std::sync::LazyLock::new(Style::initial);
    let base: &Style = &INITIAL;
    let parent_style = parent.unwrap_or(base);
    // Start from inherited / initial values.
    let mut specified: Vec<Option<std::borrow::Cow<'_, str>>> = vec![None; PROPS.len()];
    // Custom properties: copy the inherited map only when a declaration changes it
    // (Tailwind re-declares its `--tw-*` defaults on every element).
    let vars_changed = decls.iter().any(|d| d.3.name.starts_with("--") && parent_style.vars.get(&d.3.name) != Some(&d.3.value));
    let mut vars: HashMap<String, String> = if vars_changed { (*parent_style.vars).clone() } else { HashMap::new() };
    for (_, _, _, d) in &decls {
        if d.name.starts_with("--") {
            if vars_changed {
                vars.insert(d.name.clone(), d.value.clone());
            }
        } else if let Some(i) = prop_index(&d.name) {
            specified[i] = Some(std::borrow::Cow::Borrowed(d.value.as_str()));
        }
    }
    // Resolve var() inside custom properties.
    if vars_changed {
        let snapshot = vars.clone();
        for v in vars.values_mut() {
            if v.contains("var(") {
                *v = substitute(v, &snapshot, 0).unwrap_or_default();
            }
        }
    }
    let mut style = Style {
        values: Vec::with_capacity(PROPS.len()),
        vars: if vars_changed { std::sync::Arc::new(vars) } else { std::sync::Arc::clone(&parent_style.vars) },
        font_size: parent_style.font_size,
    };
    // Re-expand shorthands pending var() substitution.
    let mut pending: HashMap<String, Vec<Decl>> = HashMap::new();
    for (i, slot) in specified.iter_mut().enumerate() {
        let Some(v) = slot.as_ref() else { continue };
        if let Some(rest) = v.strip_prefix('\u{1}') {
            let (short, val) = rest.split_once('\u{1}').unwrap_or((rest, ""));
            let expanded = pending.entry(format!("{short}\u{1}{val}")).or_insert_with(|| {
                let val = substitute(val, &style.vars, 0).unwrap_or_default();
                let mut out = Vec::new();
                super::shorthand::expand_value(short, &val, false, &mut out);
                out
            });
            *slot = expanded.iter().find(|d| d.name == PROPS[i].0).map(|d| std::borrow::Cow::Owned(d.value.clone()));
        } else if v.contains("var(") {
            *slot = substitute(v, &style.vars, 0).map(std::borrow::Cow::Owned);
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
    if let Some(v) = &specified[fs_i] {
        let v = v.trim();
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
            _ => {
                let cx = LenCtx { font_size: parent_fs, root_font_size: root_fs, vw: input.vp.0, vh: input.vp.1 };
                compute_length(v, cx).and_then(|c| len_pct(&c)).map_or(parent_fs, |(px, pct)| px + pct * parent_fs / 100.0)
            }
        };
    }
    style.font_size = font_size;
    let cx = LenCtx { font_size, root_font_size: root_fs, vw: input.vp.0, vh: input.vp.1 };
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
    fixup(&mut style, element.tag.as_str());
    Some(style)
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
    "left", "flex-basis", "text-indent", "word-spacing", "border-top-left-radius", "border-top-right-radius",
    "border-bottom-right-radius", "border-bottom-left-radius", "row-gap", "column-gap",
];

fn compute_value(name: &str, v: &str, cx: LenCtx, parent: &Style) -> Option<String> {
    let lower = v.to_ascii_lowercase();
    if name.ends_with("color") || name == "-webkit-text-fill-color" {
        if lower == "currentcolor" {
            return Some(if name == "color" { parent.get("color").to_owned() } else { "currentcolor".to_owned() });
        }
        return parse_color(v).map(fmt_color);
    }
    if LENGTH_PROPS.contains(&name) {
        if matches!(lower.as_str(), "auto" | "none" | "normal" | "fit-content" | "max-content" | "min-content" | "content") {
            return Some(lower);
        }
        if name.ends_with("radius") {
            let first = split_ws(v).first().copied().unwrap_or(v);
            return compute_length(first, cx);
        }
        return compute_length(v, cx);
    }
    match name {
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" | "outline-width"
        | "-webkit-text-stroke-width" => {
            let px = match lower.as_str() {
                "thin" => 1.0,
                "medium" => 3.0,
                "thick" => 5.0,
                _ => parse_px(&compute_length(v, cx)?)?,
            };
            // Chromium snaps border widths: (0, 1) → 1, otherwise floor.
            let px = if name.starts_with("border") || name == "outline-width" {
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
            if let Ok(n) = v.parse::<f32>() {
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
            let n: f32 = if let Some(p) = v.strip_suffix('%') { p.parse::<f32>().ok()? / 100.0 } else { v.parse().ok()? };
            Some(fmt_num(f64::from(n.clamp(0.0, 1.0))))
        }
        "z-index" | "order" => Some(lower),
        "flex-grow" | "flex-shrink" => Some(fmt_num(v.parse::<f64>().ok()?)),
        "display" | "white-space" => Some(lower),
        "font-size" => None,
        "text-align" if lower == "match-parent" => Some(parent.get("text-align").to_owned()),
        "box-shadow" | "text-shadow" if lower != "none" => Some(shadow(v, cx, parent, name == "box-shadow")),
        "clip-path" if lower.starts_with("path(") => Some(requote_path(v)),
        "transform" | "clip-path" | "mask-image" | "background-image" | "filter" | "box-shadow" | "text-shadow"
        | "grid-template-columns" | "grid-template-rows" | "content" | "transform-origin" | "background-position"
        | "background-size" | "object-position" | "rotate" | "scale" | "translate" | "font-variation-settings"
        | "aspect-ratio" => Some(v.to_owned()),
        "justify-content" | "align-items" | "justify-items" | "align-self" | "justify-self" | "align-content" => {
            Some(lower)
        }
        _ => Some(lower),
    }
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
                } else if let Some(c) = parse_color(t) {
                    color = Some(fmt_color(c));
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
    fn numbers_and_colors() {
        assert_eq!(fmt_num(70.270_8), "70.2708");
        assert_eq!(fmt_num(1_100.030_000_000_000_2), "1100.03");
        assert_eq!(fmt_num(0.5), "0.5");
        assert_eq!(fmt_color(parse_color("#E5E7EB").expect("c")), "rgb(229, 231, 235)");
        assert_eq!(fmt_color(parse_color("#3b82f680").expect("c")), "rgba(59, 130, 246, 0.5)");
        assert_eq!(fmt_color(parse_color("rgba(0,0,0,0.35)").expect("c")), "rgba(0, 0, 0, 0.35)");
        assert_eq!(fmt_families("\"Syne\", \"Noto Sans Arabic\", Arial, sans-serif"), "Syne, \"Noto Sans Arabic\", Arial, sans-serif");
        assert_eq!(fmt_families("'Arimo Bold'"), "\"Arimo Bold\"");
    }
}
