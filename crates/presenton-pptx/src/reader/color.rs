//! Theme colours, colour maps and DrawingML colour transforms.

use std::collections::HashMap;

use super::num::js_round;
use super::xml::Node;

#[derive(Debug, Clone, Default)]
pub struct Theme {
    /// `dk1`, `lt1`, `accent1`, ... -> `RRGGBB` (upper case).
    pub colors: HashMap<String, String>,
    pub major_latin: Option<String>,
    pub minor_latin: Option<String>,
    /// `a:fmtScheme/a:lnStyleLst` entries (for `a:lnRef idx`).
    pub line_styles: Vec<Node>,
    pub fill_styles: Vec<Node>,
    pub bg_fill_styles: Vec<Node>,
}

impl Theme {
    #[must_use]
    pub fn parse(root: &Node) -> Self {
        let mut t = Self::default();
        if let Some(scheme) = root.at(&["a:themeElements", "a:clrScheme"]) {
            for c in &scheme.children {
                let value = c.children.iter().find_map(|v| match v.name.as_str() {
                    "a:srgbClr" => v.attr("val").map(str::to_ascii_uppercase),
                    "a:sysClr" => v.attr("lastClr").map(str::to_ascii_uppercase),
                    _ => None,
                });
                if let Some(v) = value {
                    t.colors.insert(c.local().to_owned(), v);
                }
            }
        }
        if let Some(fonts) = root.at(&["a:themeElements", "a:fontScheme"]) {
            t.major_latin = fonts.at(&["a:majorFont", "a:latin"]).and_then(|n| n.attr("typeface")).map(str::to_owned);
            t.minor_latin = fonts.at(&["a:minorFont", "a:latin"]).and_then(|n| n.attr("typeface")).map(str::to_owned);
        }
        if let Some(fmt) = root.at(&["a:themeElements", "a:fmtScheme"]) {
            t.line_styles = fmt.child("a:lnStyleLst").map(|n| n.children.clone()).unwrap_or_default();
            t.fill_styles = fmt.child("a:fillStyleLst").map(|n| n.children.clone()).unwrap_or_default();
            t.bg_fill_styles = fmt.child("a:bgFillStyleLst").map(|n| n.children.clone()).unwrap_or_default();
        }
        t
    }
}

/// A resolved colour: `#RRGGBB` plus alpha in 0..=1.
#[derive(Debug, Clone, PartialEq)]
pub struct Rgba {
    pub hex: String,
    pub alpha: f64,
}

#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub theme: &'a Theme,
    /// Master colour map (`tx1` -> `dk1`, ...).
    pub clr_map: &'a HashMap<String, String>,
    /// `phClr` replacement (style references).
    pub ph: Option<&'a Rgba>,
}

const COLOR_NODES: &[&str] = &["a:srgbClr", "a:schemeClr", "a:prstClr", "a:sysClr", "a:hslClr", "a:scrgbClr"];

/// The colour element inside a fill-like node (`a:solidFill`, `a:fgClr`, `a:gs`, ...).
#[must_use]
pub fn color_child(node: &Node) -> Option<&Node> {
    node.children.iter().find(|c| COLOR_NODES.contains(&c.name.as_str()))
}

/// Resolve a colour element. `None` for unsupported colour kinds.
#[must_use]
pub fn resolve(node: &Node, ctx: Ctx<'_>) -> Option<Rgba> {
    let base = match node.name.as_str() {
        "a:srgbClr" => node.attr("val").map(str::to_ascii_uppercase)?,
        "a:schemeClr" => {
            let val = node.attr("val")?;
            if val == "phClr" {
                let ph = ctx.ph?;
                let mut c = ph.clone();
                apply_transforms(&mut c, node);
                return Some(c);
            }
            let mapped = ctx.clr_map.get(val).map_or(val, String::as_str);
            ctx.theme.colors.get(mapped).or_else(|| ctx.theme.colors.get(val)).cloned()?
        }
        "a:prstClr" => preset(node.attr("val")?)?.to_owned(),
        _ => return None,
    };
    if base.len() != 6 || !base.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut c = Rgba { hex: format!("#{base}"), alpha: 1.0 };
    apply_transforms(&mut c, node);
    Some(c)
}

fn rgb(hex: &str) -> (f64, f64, f64) {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
    (f64::from((v >> 16) & 255), f64::from((v >> 8) & 255), f64::from(v & 255))
}

fn hex(r: f64, g: f64, b: f64) -> String {
    let c = |v: f64| -> u32 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let v = js_round(v.clamp(0.0, 255.0)) as u32;
        v
    };
    format!("#{:02X}{:02X}{:02X}", c(r), c(g), c(b))
}

fn pct(n: &Node) -> f64 {
    n.attr_f64("val").unwrap_or(0.0) / 100_000.0
}

/// Transforms act on the RGB channels directly (`lumMod` scales, `lumOff`
/// adds, `tint` moves towards white, `shade` scales), rounded once at the end.
fn apply_transforms(c: &mut Rgba, node: &Node) {
    let (mut r, mut g, mut b) = rgb(&c.hex);
    let mut changed = false;
    for t in &node.children {
        let k = pct(t);
        match t.name.as_str() {
            "a:alpha" => c.alpha = k,
            "a:lumMod" | "a:shade" => {
                (r, g, b) = (r * k, g * k, b * k);
                changed = true;
            }
            "a:lumOff" => {
                (r, g, b) = (r + 255.0 * k, g + 255.0 * k, b + 255.0 * k);
                changed = true;
            }
            "a:tint" => {
                (r, g, b) = (r + (255.0 - r) * k, g + (255.0 - g) * k, b + (255.0 - b) * k);
                changed = true;
            }
            _ => {}
        }
    }
    if changed {
        c.hex = hex(r, g, b);
    }
}

fn preset(name: &str) -> Option<&'static str> {
    Some(match name {
        "black" => "000000",
        "white" => "FFFFFF",
        "red" => "FF0000",
        "green" => "008000",
        "blue" => "0000FF",
        "yellow" => "FFFF00",
        "cyan" | "aqua" => "00FFFF",
        "magenta" | "fuchsia" => "FF00FF",
        "gray" | "grey" => "808080",
        "silver" => "C0C0C0",
        "maroon" => "800000",
        "navy" => "000080",
        "olive" => "808000",
        "purple" => "800080",
        "teal" => "008080",
        "lime" => "00FF00",
        "orange" => "FFA500",
        _ => return None,
    })
}
