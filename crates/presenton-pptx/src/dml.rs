//! DrawingML building blocks shared by every shape kind: units, colours,
//! fills, outlines and shadows. Everything appends XML text to a `String`.

use std::fmt::Write as _;

use crate::model::{Fill, Gradient, Shadow, Stroke};

/// EMU per CSS px (the slide is 1280 x 720 px = 12 192 000 x 6 858 000 EMU).
pub const EMU_PER_PX: f64 = 9525.0;

#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn emu(px: f64) -> i64 {
    if px.is_finite() {
        (px * EMU_PER_PX).round() as i64
    } else {
        0
    }
}

/// Round to an integer for an OOXML attribute.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn int(v: f64) -> i64 {
    // JavaScript `Math.round`: halves round up (towards +infinity), as pptx-from-json does.
    if v.is_finite() { (v + 0.5).floor() as i64 } else { 0 }
}

/// Degrees to DrawingML angle units (60 000ths of a degree), normalised to [0, 360).
#[must_use]
pub fn angle(deg: f64) -> i64 {
    let d = if deg.is_finite() {
        deg.rem_euclid(360.0)
    } else {
        0.0
    };
    int(d * 60_000.0) % 21_600_000
}

/// Escape text for XML content and attribute values.
#[must_use]
pub fn esc(s: &str) -> std::borrow::Cow<'_, str> {
    // Strip characters XML 1.0 cannot carry (C0 controls other than tab/LF/CR).
    if s.chars()
        .any(|c| (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r'))
    {
        let cleaned: String = s
            .chars()
            .filter(|&c| (c as u32) >= 0x20 || matches!(c, '\t' | '\n' | '\r'))
            .collect();
        return std::borrow::Cow::Owned(quick_xml::escape::escape(cleaned.as_str()).into_owned());
    }
    quick_xml::escape::escape(s)
}

/// A parsed colour: `RRGGBB` plus alpha in [0, 1].
#[derive(Debug, Clone, PartialEq)]
pub struct Color {
    pub hex: String,
    pub alpha: f64,
}

/// Parse `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgb()`/`rgba()` and a few names.
/// Anything unparseable is black.
#[must_use]
pub fn parse_color(s: &str) -> Color {
    try_parse_color(s).unwrap_or(Color {
        hex: "000000".into(),
        alpha: 1.0,
    })
}

#[must_use]
pub fn try_parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        let h = h.to_ascii_uppercase();
        if !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        return match h.len() {
            3 | 4 => {
                let full: String = h.chars().flat_map(|c| [c, c]).collect();
                Some(split_alpha(&full))
            }
            6 | 8 => Some(split_alpha(&h)),
            _ => None,
        };
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
    {
        let inner = inner.strip_suffix(')')?;
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let mut hex = String::new();
        for p in &parts[..3] {
            let v = if let Some(pct) = p.strip_suffix('%') {
                pct.parse::<f64>().ok()? * 2.55
            } else {
                p.parse::<f64>().ok()?
            };
            let _ = write!(hex, "{:02X}", int(v.clamp(0.0, 255.0)));
        }
        let alpha = parts.get(3).and_then(|a| {
            a.strip_suffix('%').map_or_else(
                || a.parse::<f64>().ok(),
                |p| p.parse::<f64>().ok().map(|v| v / 100.0),
            )
        });
        return Some(Color {
            hex,
            alpha: alpha.unwrap_or(1.0).clamp(0.0, 1.0),
        });
    }
    let named = match lower.as_str() {
        "black" => "000000",
        "white" => "FFFFFF",
        "red" => "FF0000",
        "green" => "008000",
        "blue" => "0000FF",
        "gray" | "grey" => "808080",
        "transparent" => {
            return Some(Color {
                hex: "000000".into(),
                alpha: 0.0,
            });
        }
        _ => return None,
    };
    Some(Color {
        hex: named.into(),
        alpha: 1.0,
    })
}

fn split_alpha(h: &str) -> Color {
    if h.len() == 8 {
        let a = u8::from_str_radix(&h[6..], 16).unwrap_or(255);
        Color {
            hex: h[..6].to_owned(),
            alpha: f64::from(a) / 255.0,
        }
    } else {
        Color {
            hex: h.to_owned(),
            alpha: 1.0,
        }
    }
}

/// `<a:srgbClr val=..>` with an `a:alpha` child when the effective opacity is below 1.
pub fn srgb(out: &mut String, color: &str, opacity: Option<f64>) {
    let c = parse_color(color);
    srgb_hex(out, &c.hex, c.alpha * opacity.unwrap_or(1.0));
}

pub fn srgb_hex(out: &mut String, hex: &str, alpha: f64) {
    let alpha = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if alpha < 1.0 {
        let _ = write!(
            out,
            r#"<a:srgbClr val="{hex}"><a:alpha val="{}"/></a:srgbClr>"#,
            int(alpha * 100_000.0)
        );
    } else {
        let _ = write!(out, r#"<a:srgbClr val="{hex}"/>"#);
    }
}

pub fn solid_fill(out: &mut String, color: &str, opacity: Option<f64>) {
    out.push_str("<a:solidFill>");
    srgb(out, color, opacity);
    out.push_str("</a:solidFill>");
}

/// `a:gradFill`: linear (`lin ang`) or radial (`path circle` around `center`).
/// `opacity` multiplies every stop's own opacity.
pub fn grad_fill(out: &mut String, g: &Gradient, opacity: Option<f64>) {
    let radial = g.kind.as_deref() == Some("radial");
    out.push_str(if radial {
        r#"<a:gradFill rotWithShape="1"><a:gsLst>"#
    } else {
        "<a:gradFill><a:gsLst>"
    });
    for s in &g.stops {
        let _ = write!(
            out,
            r#"<a:gs pos="{}">"#,
            int(s.position.clamp(0.0, 100.0) * 1000.0)
        );
        let op = match (s.opacity, opacity) {
            (Some(a), Some(b)) => Some(a * b),
            (a, b) => a.or(b),
        };
        srgb(out, &s.color, op);
        out.push_str("</a:gs>");
    }
    out.push_str("</a:gsLst>");
    if radial {
        let [cx, cy] = g.center.unwrap_or([50.0, 50.0]);
        let (cx, cy) = (
            int(cx.clamp(0.0, 100.0) * 1000.0),
            int(cy.clamp(0.0, 100.0) * 1000.0),
        );
        let _ = write!(
            out,
            r#"<a:path path="circle"><a:fillToRect l="{cx}" t="{cy}" r="{}" b="{}"/></a:path>"#,
            100_000 - cx,
            100_000 - cy
        );
    } else {
        let _ = write!(out, r#"<a:lin ang="{}" scaled="1"/>"#, angle(g.angle));
    }
    out.push_str("</a:gradFill>");
}

/// A shape fill, or `a:noFill` when there is none.
pub fn fill(out: &mut String, f: Option<&Fill>) {
    match f {
        Some(f) => match &f.gradient {
            Some(g) if !g.stops.is_empty() => grad_fill(out, g, f.opacity.filter(|o| *o < 1.0)),
            _ => solid_fill(out, &f.color, f.opacity),
        },
        None => out.push_str("<a:noFill/>"),
    }
}

/// True when the stroke is drawn semi-transparent.
#[must_use]
pub fn stroke_is_translucent(s: Option<&Stroke>) -> bool {
    s.is_some_and(|s| s.opacity.unwrap_or(1.0) * parse_color(&s.color).alpha < 1.0)
}

/// `a:ln` for a stroke.
pub fn line(out: &mut String, s: &Stroke) {
    let _ = write!(out, r#"<a:ln w="{}">"#, emu(s.thickness.max(0.0)));
    solid_fill(out, &s.color, s.opacity);
    if let Some(d) = s.dash.as_deref()
        && let Some(preset) = dash_preset(d)
    {
        let _ = write!(out, r#"<a:prstDash val="{preset}"/>"#);
    }
    out.push_str("</a:ln>");
}

fn dash_preset(d: &str) -> Option<&'static str> {
    Some(match d {
        "dash" => "dash",
        "dashDot" => "dashDot",
        "lgDash" => "lgDash",
        "sysDot" => "sysDot",
        "sysDash" => "sysDash",
        "lgDashDot" => "lgDashDot",
        "lgDashDotDot" => "lgDashDotDot",
        "sysDashDot" => "sysDashDot",
        "sysDashDotDot" => "sysDashDotDot",
        "dot" => "dot",
        _ => return None,
    })
}

/// `a:effectLst` with one outer shadow.
pub fn shadow(out: &mut String, s: &Shadow) {
    let _ = write!(
        out,
        r#"<a:effectLst><a:outerShdw blurRad="{}" dist="{}" dir="{}" rotWithShape="0">"#,
        emu(s.radius.max(0.0)),
        emu(s.offset.max(0.0)),
        angle(s.angle)
    );
    // pptx-from-json always writes the shadow alpha, 100000 included.
    let c = parse_color(&s.color);
    let alpha = c.alpha * s.opacity.unwrap_or(1.0);
    let alpha = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
    let _ = write!(
        out,
        r#"<a:srgbClr val="{}"><a:alpha val="{}"/></a:srgbClr>"#,
        c.hex,
        int(alpha * 100_000.0)
    );
    out.push_str("</a:outerShdw></a:effectLst>");
}

/// `a:xfrm` for a shape (`rot` only when non-zero).
pub fn xfrm(out: &mut String, tag: &str, x: f64, y: f64, w: f64, h: f64, rotation: Option<f64>) {
    let rot = rotation.map_or(0, angle);
    if rot == 0 {
        let _ = write!(out, "<{tag}>");
    } else {
        let _ = write!(out, r#"<{tag} rot="{rot}">"#);
    }
    let _ = write!(
        out,
        r#"<a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></{tag}>"#,
        emu(x),
        emu(y),
        emu(w.max(0.0)),
        emu(h.max(0.0))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(parse_color("#3b82f6").hex, "3B82F6");
        assert_eq!(parse_color("#fff").hex, "FFFFFF");
        let c = parse_color("rgba(255, 0, 0, 0.5)");
        assert_eq!((c.hex.as_str(), c.alpha), ("FF0000", 0.5));
        assert_eq!(parse_color("#00000080").hex, "000000");
        assert_eq!(parse_color("nonsense").hex, "000000");
    }

    #[test]
    fn units() {
        assert_eq!(emu(1.0), 9525);
        assert_eq!(angle(-90.0), 16_200_000);
        assert_eq!(angle(360.0), 0);
    }
}
