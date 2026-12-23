//! Parsing of the computed-style strings recorded in a snapshot.

/// An sRGB colour with alpha, components 0–255 (alpha 0–1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    pub const BLACK: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };

    /// `#RRGGBB` (alpha dropped).
    #[must_use]
    pub fn hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", byte(self.r), byte(self.g), byte(self.b))
    }

    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.a <= 0.0
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn byte(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

/// A length in px from a computed value such as `12.5px`; 0 for anything else.
#[must_use]
pub fn px(v: &str) -> f64 {
    v.trim().strip_suffix("px").and_then(|n| n.trim().parse().ok()).unwrap_or(0.0)
}

/// A length in px, or a percentage of `basis`.
#[must_use]
pub fn length(v: &str, basis: f64) -> f64 {
    let v = v.trim();
    if let Some(p) = v.strip_suffix('%') {
        return p.trim().parse::<f64>().map_or(0.0, |p| p / 100.0 * basis);
    }
    px(v)
}

/// Split at top-level commas (not inside parentheses).
#[must_use]
pub fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(s[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out.retain(|p| !p.is_empty());
    out
}

/// Split at top-level whitespace.
#[must_use]
pub fn split_ws(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' => {
                depth += 1;
                start.get_or_insert(i);
            }
            ')' => depth -= 1,
            c if c.is_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                start.get_or_insert(i);
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

fn num(s: &str) -> Option<f64> {
    s.trim().parse().ok()
}

/// A number or percentage (`pct_scale` maps 100 % to that value).
fn num_pct(s: &str, pct_scale: f64) -> Option<f64> {
    let s = s.trim();
    if s == "none" {
        return Some(0.0);
    }
    match s.strip_suffix('%') {
        Some(p) => num(p).map(|p| p / 100.0 * pct_scale),
        None => num(s),
    }
}

fn hue(s: &str) -> Option<f64> {
    let s = s.trim();
    if s == "none" {
        return Some(0.0);
    }
    if let Some(d) = s.strip_suffix("deg") {
        return num(d);
    }
    if let Some(t) = s.strip_suffix("turn") {
        return num(t).map(|t| t * 360.0);
    }
    if let Some(r) = s.strip_suffix("rad") {
        return num(r).map(f64::to_degrees);
    }
    num(s)
}

fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn srgb_to_linear(c: f64) -> f64 {
    if c.abs() <= 0.040_45 { c / 12.92 } else { c.signum() * ((c.abs() + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(r: f64, g: f64, b: f64, a: f64) -> Rgba {
    Rgba { r: linear_to_srgb(r) * 255.0, g: linear_to_srgb(g) * 255.0, b: linear_to_srgb(b) * 255.0, a }
}

fn oklab_to_rgba(l: f64, a: f64, b: f64, alpha: f64) -> Rgba {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    from_linear(
        4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3,
        -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701 * s3,
        alpha,
    )
}

fn lab_to_rgba(l: f64, a: f64, b: f64, alpha: f64) -> Rgba {
    // CIE Lab (D50) -> XYZ D50 -> XYZ D65 (Bradford) -> linear sRGB.
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let e = 216.0 / 24389.0;
    let k = 24389.0 / 27.0;
    let f3 = |f: f64| if f * f * f > e { f * f * f } else { (116.0 * f - 16.0) / k };
    let x = f3(fx) * 0.964_22;
    let y = if l > k * e { fy * fy * fy } else { l / k };
    let z = f3(fz) * 0.825_21;
    let xd = 0.955_473_452_704_218_2 * x - 0.023_098_536_874_261_423 * y + 0.063_259_308_661_021_7 * z;
    let yd = -0.028_369_706_963_208_136 * x + 1.009_995_458_005_822_6 * y + 0.021_041_398_966_943_008 * z;
    let zd = 0.012_314_001_688_319_899 * x - 0.020_507_696_433_477_912 * y + 1.330_365_936_608_075_1 * z;
    from_linear(
        3.240_969_941_904_521 * xd - 1.537_383_177_570_093_4 * yd - 0.498_610_760_293_003_3 * zd,
        -0.969_243_636_280_879_8 * xd + 1.875_967_501_507_720_7 * yd + 0.041_555_057_407_175_6 * zd,
        0.055_630_079_696_993_6 * xd - 0.203_976_958_888_976_57 * yd + 1.056_971_514_242_878_6 * zd,
        alpha,
    )
}

/// Parse a computed colour: `rgb()`/`rgba()`, `#hex`, `transparent`, and the
/// CSS Color 4 forms Chromium keeps in computed values (`oklch()`, `oklab()`,
/// `lab()`, `lch()`, `color(srgb|srgb-linear|display-p3 …)`), converted to sRGB.
#[must_use]
pub fn color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    if lower == "transparent" {
        return Some(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });
    }
    if lower == "currentcolor" {
        return None;
    }
    if let Some(h) = lower.strip_prefix('#') {
        let full: String = match h.len() {
            3 | 4 => h.chars().flat_map(|c| [c, c]).collect(),
            6 | 8 => h.to_owned(),
            _ => return None,
        };
        let v = |i: usize| u8::from_str_radix(&full[i..i + 2], 16).ok().map(f64::from);
        let a = if full.len() == 8 { v(6)? / 255.0 } else { 1.0 };
        return Some(Rgba { r: v(0)?, g: v(2)?, b: v(4)?, a });
    }
    let open = lower.find('(')?;
    let func = &lower[..open];
    let inner = lower[open + 1..].strip_suffix(')')?;
    let (main, alpha) = match inner.split_once('/') {
        Some((m, a)) => (m, num_pct(a, 1.0)?),
        None => (inner, 1.0),
    };
    let parts: Vec<&str> = main.split([',', ' ']).filter(|p| !p.is_empty()).collect();
    match func {
        "rgb" | "rgba" => {
            if parts.len() < 3 {
                return None;
            }
            let a = if parts.len() >= 4 { num_pct(parts[3], 1.0)? } else { alpha };
            Some(Rgba { r: num_pct(parts[0], 255.0)?, g: num_pct(parts[1], 255.0)?, b: num_pct(parts[2], 255.0)?, a })
        }
        "oklab" if parts.len() >= 3 => {
            Some(oklab_to_rgba(num_pct(parts[0], 1.0)?, num_pct(parts[1], 0.4)?, num_pct(parts[2], 0.4)?, alpha))
        }
        "oklch" if parts.len() >= 3 => {
            let (l, c, h) = (num_pct(parts[0], 1.0)?, num_pct(parts[1], 0.4)?, hue(parts[2])?.to_radians());
            Some(oklab_to_rgba(l, c * h.cos(), c * h.sin(), alpha))
        }
        "lab" if parts.len() >= 3 => {
            Some(lab_to_rgba(num_pct(parts[0], 100.0)?, num_pct(parts[1], 125.0)?, num_pct(parts[2], 125.0)?, alpha))
        }
        "lch" if parts.len() >= 3 => {
            let (l, c, h) = (num_pct(parts[0], 100.0)?, num_pct(parts[1], 150.0)?, hue(parts[2])?.to_radians());
            Some(lab_to_rgba(l, c * h.cos(), c * h.sin(), alpha))
        }
        "color" if parts.len() >= 4 => {
            let (r, g, b) = (num_pct(parts[1], 1.0)?, num_pct(parts[2], 1.0)?, num_pct(parts[3], 1.0)?);
            match parts[0] {
                "srgb" => Some(Rgba { r: r * 255.0, g: g * 255.0, b: b * 255.0, a: alpha }),
                "srgb-linear" => Some(from_linear(r, g, b, alpha)),
                "display-p3" => {
                    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
                    Some(from_linear(
                        1.224_940_2 * r - 0.224_940_2 * g,
                        -0.042_056_95 * r + 1.042_056_95 * g,
                        -0.019_637_55 * r - 0.078_636_05 * g + 1.098_273_6 * b,
                        alpha,
                    ))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// One `box-shadow` / `text-shadow` layer as Chromium serialises it
/// (`rgba(0, 0, 0, 0.25) 0px 4px 12px 0px [inset]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowLayer {
    pub color: Rgba,
    pub x: f64,
    pub y: f64,
    pub blur: f64,
    pub spread: f64,
    pub inset: bool,
}

#[must_use]
pub fn shadows(v: &str) -> Vec<ShadowLayer> {
    if v.trim() == "none" {
        return Vec::new();
    }
    split_top(v, ',')
        .into_iter()
        .filter_map(|layer| {
            let mut color = Rgba::BLACK;
            let mut lens = Vec::new();
            let mut inset = false;
            for tok in split_ws(layer) {
                if tok == "inset" {
                    inset = true;
                } else if tok.ends_with("px") || tok == "0" {
                    lens.push(px(tok));
                } else if let Some(c) = color_token(tok) {
                    color = c;
                }
            }
            if lens.len() < 2 {
                return None;
            }
            Some(ShadowLayer {
                color,
                x: lens[0],
                y: lens[1],
                blur: lens.get(2).copied().unwrap_or(0.0),
                spread: lens.get(3).copied().unwrap_or(0.0),
                inset,
            })
        })
        .collect()
}

fn color_token(tok: &str) -> Option<Rgba> {
    color(tok)
}

/// A gradient colour stop: colour and position in percent (`None` when implicit).
#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    pub color: Rgba,
    pub pos: Option<f64>,
}

/// A parsed `linear-gradient()` / `radial-gradient()`.
#[derive(Debug, Clone, PartialEq)]
pub enum Gradient {
    /// CSS angle in degrees (0 = to top, 90 = to right).
    Linear { angle: f64, stops: Vec<Stop> },
    /// `shape` is the raw shape/size/position prelude (`circle`, `ellipse at top left`, …; empty when absent).
    Radial { prelude: String, stops: Vec<Stop> },
}

impl Gradient {
    #[must_use]
    pub fn stops(&self) -> &[Stop] {
        match self {
            Gradient::Linear { stops, .. } | Gradient::Radial { stops, .. } => stops,
        }
    }
}

/// Stop positions in percent, with implicit positions distributed evenly
/// between explicit ones (CSS rules).
#[must_use]
pub fn resolved_positions(stops: &[Stop]) -> Vec<f64> {
    let n = stops.len();
    let mut pos: Vec<Option<f64>> = stops.iter().map(|s| s.pos).collect();
    if n == 0 {
        return Vec::new();
    }
    if pos[0].is_none() {
        pos[0] = Some(0.0);
    }
    if pos[n - 1].is_none() {
        pos[n - 1] = Some(100.0);
    }
    let mut max = 0.0f64;
    for p in pos.iter_mut().flatten() {
        if *p < max {
            *p = max;
        }
        max = max.max(*p);
    }
    let mut i = 0;
    while i < n {
        if pos[i].is_some() {
            i += 1;
            continue;
        }
        let start = i - 1;
        let mut end = i;
        while pos[end].is_none() {
            end += 1;
        }
        let (a, b) = (pos[start].unwrap_or(0.0), pos[end].unwrap_or(100.0));
        #[allow(clippy::cast_precision_loss)]
        for (k, p) in pos.iter_mut().enumerate().take(end).skip(start + 1) {
            *p = Some(a + (b - a) * (k - start) as f64 / (end - start) as f64);
        }
        i = end;
    }
    pos.into_iter().map(|p| p.unwrap_or(0.0)).collect()
}

fn parse_stops(args: &[&str]) -> Option<Vec<Stop>> {
    let mut out = Vec::new();
    for a in args {
        let toks = split_ws(a);
        let c = color(toks.first()?)?;
        let mut positions = toks[1..].iter().filter_map(|t| t.strip_suffix('%').and_then(|p| p.parse::<f64>().ok()));
        let first = positions.next();
        out.push(Stop { color: c, pos: first });
        if let Some(second) = positions.next() {
            out.push(Stop { color: c, pos: Some(second) });
        }
    }
    Some(out)
}

/// Parse one gradient image layer. Returns `None` for other images and
/// for gradient syntax this parser does not cover (e.g. length stops).
#[must_use]
pub fn gradient(v: &str) -> Option<Gradient> {
    let v = v.trim();
    let (kind, inner) = if let Some(r) = v.strip_prefix("linear-gradient(") {
        ("linear", r.strip_suffix(')')?)
    } else {
        ("radial", v.strip_prefix("radial-gradient(")?.strip_suffix(')')?)
    };
    let args = split_top(inner, ',');
    let first = *args.first()?;
    let first_is_color = color(split_ws(first).first()?).is_some();
    if kind == "linear" {
        let (angle, rest) = if first_is_color {
            (180.0, &args[..])
        } else if let Some(d) = first.strip_suffix("deg") {
            (d.trim().parse().ok()?, &args[1..])
        } else if let Some(t) = first.strip_suffix("turn") {
            (t.trim().parse::<f64>().ok()? * 360.0, &args[1..])
        } else {
            let dir = first.strip_prefix("to ")?;
            let a = match dir.trim() {
                "top" => 0.0,
                "right" => 90.0,
                "bottom" => 180.0,
                "left" => 270.0,
                "top right" | "right top" => 45.0,
                "bottom right" | "right bottom" => 135.0,
                "bottom left" | "left bottom" => 225.0,
                "top left" | "left top" => 315.0,
                _ => return None,
            };
            (a, &args[1..])
        };
        return Some(Gradient::Linear { angle, stops: parse_stops(rest)? });
    }
    let (prelude, rest) = if first_is_color { (String::new(), &args[..]) } else { (first.to_owned(), &args[1..]) };
    Some(Gradient::Radial { prelude, stops: parse_stops(rest)? })
}

/// The `url(...)` of a background image layer.
#[must_use]
pub fn url(v: &str) -> Option<String> {
    let v = v.trim();
    let inner = v.strip_prefix("url(")?.strip_suffix(')')?.trim();
    let inner = inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(inner);
    Some(inner.replace("\\\"", "\"").replace("\\'", "'"))
}

/// Linear part of a computed `transform` (`matrix(a, b, c, d, e, f)`), if any.
#[must_use]
pub fn matrix(v: &str) -> Option<[f64; 6]> {
    let v = v.trim();
    if let Some(inner) = v.strip_prefix("matrix(").and_then(|r| r.strip_suffix(')')) {
        let n: Vec<f64> = inner.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if n.len() == 6 {
            return Some([n[0], n[1], n[2], n[3], n[4], n[5]]);
        }
    }
    if let Some(inner) = v.strip_prefix("matrix3d(").and_then(|r| r.strip_suffix(')')) {
        let n: Vec<f64> = inner.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if n.len() == 16 {
            return Some([n[0], n[1], n[4], n[5], n[12], n[13]]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(color("rgb(255, 0, 0)").map(|c| c.hex()), Some("#FF0000".into()));
        let c = color("rgba(0, 128, 255, 0.5)").expect("rgba");
        assert!((c.a - 0.5).abs() < 1e-9);
        assert_eq!(color("oklch(0.627955 0.257683 29.2339)").map(|c| c.hex()), Some("#FF0000".into()));
        assert_eq!(color("oklab(0.627955 0.224863 0.125846)").map(|c| c.hex()), Some("#FF0000".into()));
        assert_eq!(color("color(srgb 1 0 0 / 0.5)").map(|c| (c.hex(), c.a)), Some(("#FF0000".into(), 0.5)));
        assert_eq!(color("lab(54.2905 80.8049 69.891)").map(|c| c.hex()), Some("#FF0000".into()));
    }

    #[test]
    fn gradients_and_shadows() {
        let g = gradient("linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255))").expect("linear");
        assert!(matches!(g, Gradient::Linear { angle, .. } if (angle - 90.0).abs() < 1e-9));
        let g = gradient("linear-gradient(rgb(255, 0, 0) 0%, rgb(0, 255, 0) 50%, rgb(0, 0, 255) 100%)").expect("default");
        assert!(matches!(&g, Gradient::Linear { angle, stops } if (*angle - 180.0).abs() < 1e-9 && stops.len() == 3));
        assert_eq!(resolved_positions(g.stops()), vec![0.0, 50.0, 100.0]);
        let s = shadows("rgba(0, 0, 0, 0.25) 0px 4px 12px 0px, rgb(255, 0, 0) 5px 5px 0px 0px inset");
        assert_eq!(s.len(), 2);
        assert!((s[0].blur - 12.0).abs() < 1e-9 && s[1].inset);
    }
}
