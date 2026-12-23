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

/// A colour as an author writes it: everything [`color`] reads plus the CSS named colours and
/// `hsl()`/`hwb()`, which never appear in computed styles.
#[must_use]
pub fn authored_color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if let Some(c) = color(s) {
        return Some(c);
    }
    let lower = s.to_ascii_lowercase();
    if let Some(rgb) = named(&lower) {
        let ch = |shift: u32| f64::from((rgb >> shift) & 255);
        return Some(Rgba { r: ch(16), g: ch(8), b: ch(0), a: 1.0 });
    }
    let (func, inner) = lower.split_once('(')?;
    let inner = inner.strip_suffix(')')?.replace('/', " / ").replace(',', " ");
    let parts: Vec<&str> = inner.split_whitespace().filter(|p| *p != "/").collect();
    let [h, a, b, rest @ ..] = parts.as_slice() else { return None };
    let alpha = match rest {
        [] => 1.0,
        [x] => num_pct(x, 1.0)?.clamp(0.0, 1.0),
        _ => return None,
    };
    let percent = |v: &str| v.trim_end_matches('%').parse::<f64>().ok().map(|v| (v / 100.0).clamp(0.0, 1.0));
    let (h, a, b) = (hue(h)?, percent(a)?, percent(b)?);
    let hsl = |s: f64, l: f64, n: f64| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    let ch = |n: f64| match func {
        "hsl" | "hsla" => Some(255.0 * hsl(a, b, n)),
        "hwb" if a + b >= 1.0 => Some(255.0 * a / (a + b)),
        "hwb" => Some(255.0 * (hsl(1.0, 0.5, n) * (1.0 - a - b) + a)),
        _ => None,
    };
    Some(Rgba { r: ch(0.0)?, g: ch(8.0)?, b: ch(4.0)?, a: alpha })
}

/// The CSS named colours.
#[allow(clippy::unreadable_literal, clippy::too_many_lines)] // the table as the specification writes it
fn named(name: &str) -> Option<u32> {
    Some(match name {
        "aliceblue" => 0xf0f8ff,
        "antiquewhite" => 0xfaebd7,
        "aqua" | "cyan" => 0x00ffff,
        "aquamarine" => 0x7fffd4,
        "azure" => 0xf0ffff,
        "beige" => 0xf5f5dc,
        "bisque" => 0xffe4c4,
        "black" => 0x000000,
        "blanchedalmond" => 0xffebcd,
        "blue" => 0x0000ff,
        "blueviolet" => 0x8a2be2,
        "brown" => 0xa52a2a,
        "burlywood" => 0xdeb887,
        "cadetblue" => 0x5f9ea0,
        "chartreuse" => 0x7fff00,
        "chocolate" => 0xd2691e,
        "coral" => 0xff7f50,
        "cornflowerblue" => 0x6495ed,
        "cornsilk" => 0xfff8dc,
        "crimson" => 0xdc143c,
        "darkblue" => 0x00008b,
        "darkcyan" => 0x008b8b,
        "darkgoldenrod" => 0xb8860b,
        "darkgray" | "darkgrey" => 0xa9a9a9,
        "darkgreen" => 0x006400,
        "darkkhaki" => 0xbdb76b,
        "darkmagenta" => 0x8b008b,
        "darkolivegreen" => 0x556b2f,
        "darkorange" => 0xff8c00,
        "darkorchid" => 0x9932cc,
        "darkred" => 0x8b0000,
        "darksalmon" => 0xe9967a,
        "darkseagreen" => 0x8fbc8f,
        "darkslateblue" => 0x483d8b,
        "darkslategray" | "darkslategrey" => 0x2f4f4f,
        "darkturquoise" => 0x00ced1,
        "darkviolet" => 0x9400d3,
        "deeppink" => 0xff1493,
        "deepskyblue" => 0x00bfff,
        "dimgray" | "dimgrey" => 0x696969,
        "dodgerblue" => 0x1e90ff,
        "firebrick" => 0xb22222,
        "floralwhite" => 0xfffaf0,
        "forestgreen" => 0x228b22,
        "fuchsia" | "magenta" => 0xff00ff,
        "gainsboro" => 0xdcdcdc,
        "ghostwhite" => 0xf8f8ff,
        "gold" => 0xffd700,
        "goldenrod" => 0xdaa520,
        "gray" | "grey" => 0x808080,
        "green" => 0x008000,
        "greenyellow" => 0xadff2f,
        "honeydew" => 0xf0fff0,
        "hotpink" => 0xff69b4,
        "indianred" => 0xcd5c5c,
        "indigo" => 0x4b0082,
        "ivory" => 0xfffff0,
        "khaki" => 0xf0e68c,
        "lavender" => 0xe6e6fa,
        "lavenderblush" => 0xfff0f5,
        "lawngreen" => 0x7cfc00,
        "lemonchiffon" => 0xfffacd,
        "lightblue" => 0xadd8e6,
        "lightcoral" => 0xf08080,
        "lightcyan" => 0xe0ffff,
        "lightgoldenrodyellow" => 0xfafad2,
        "lightgreen" => 0x90ee90,
        "lightgray" | "lightgrey" => 0xd3d3d3,
        "lightpink" => 0xffb6c1,
        "lightsalmon" => 0xffa07a,
        "lightseagreen" => 0x20b2aa,
        "lightskyblue" => 0x87cefa,
        "lightslategray" | "lightslategrey" => 0x778899,
        "lightsteelblue" => 0xb0c4de,
        "lightyellow" => 0xffffe0,
        "lime" => 0x00ff00,
        "limegreen" => 0x32cd32,
        "linen" => 0xfaf0e6,
        "maroon" => 0x800000,
        "mediumaquamarine" => 0x66cdaa,
        "mediumblue" => 0x0000cd,
        "mediumorchid" => 0xba55d3,
        "mediumpurple" => 0x9370db,
        "mediumseagreen" => 0x3cb371,
        "mediumslateblue" => 0x7b68ee,
        "mediumspringgreen" => 0x00fa9a,
        "mediumturquoise" => 0x48d1cc,
        "mediumvioletred" => 0xc71585,
        "midnightblue" => 0x191970,
        "mintcream" => 0xf5fffa,
        "mistyrose" => 0xffe4e1,
        "moccasin" => 0xffe4b5,
        "navajowhite" => 0xffdead,
        "navy" => 0x000080,
        "oldlace" => 0xfdf5e6,
        "olive" => 0x808000,
        "olivedrab" => 0x6b8e23,
        "orange" => 0xffa500,
        "orangered" => 0xff4500,
        "orchid" => 0xda70d6,
        "palegoldenrod" => 0xeee8aa,
        "palegreen" => 0x98fb98,
        "paleturquoise" => 0xafeeee,
        "palevioletred" => 0xdb7093,
        "papayawhip" => 0xffefd5,
        "peachpuff" => 0xffdab9,
        "peru" => 0xcd853f,
        "pink" => 0xffc0cb,
        "plum" => 0xdda0dd,
        "powderblue" => 0xb0e0e6,
        "purple" => 0x800080,
        "rebeccapurple" => 0x663399,
        "red" => 0xff0000,
        "rosybrown" => 0xbc8f8f,
        "royalblue" => 0x4169e1,
        "saddlebrown" => 0x8b4513,
        "salmon" => 0xfa8072,
        "sandybrown" => 0xf4a460,
        "seagreen" => 0x2e8b57,
        "seashell" => 0xfff5ee,
        "sienna" => 0xa0522d,
        "silver" => 0xc0c0c0,
        "skyblue" => 0x87ceeb,
        "slateblue" => 0x6a5acd,
        "slategray" | "slategrey" => 0x708090,
        "snow" => 0xfffafa,
        "springgreen" => 0x00ff7f,
        "steelblue" => 0x4682b4,
        "tan" => 0xd2b48c,
        "teal" => 0x008080,
        "thistle" => 0xd8bfd8,
        "tomato" => 0xff6347,
        "turquoise" => 0x40e0d0,
        "violet" => 0xee82ee,
        "wheat" => 0xf5deb3,
        "white" => 0xffffff,
        "whitesmoke" => 0xf5f5f5,
        "yellow" => 0xffff00,
        "yellowgreen" => 0x9acd32,
        _ => return None,
    })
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
        if !h.is_ascii() {
            return None;
        }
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

/// [`gradient`] for a painter: also accepts an interpolation space (`in oklab`, as Tailwind CSS
/// 4 writes) and adds stops where a gradient in Oklab differs from the sRGB one between them.
#[must_use]
pub fn painted_gradient(v: &str) -> Option<Gradient> {
    const STEPS: u32 = 16;
    let v = v.trim();
    let open = v.find('(')?;
    let first = split_top(v[open + 1..].strip_suffix(')')?, ',').first().copied()?;
    let line = format!(" {}", first.trim());
    let space = line.split_once(" in ").map(|(line, space)| (line.trim(), space.trim()));
    let mut g = match space {
        Some((line, _)) => {
            let rest = &v[open + 1 + v[open + 1..].find(first)? + first.len()..];
            let rest = if line.is_empty() { rest.trim_start_matches([',', ' ']) } else { rest };
            gradient(&format!("{}{line}{rest}", &v[..=open]))?
        }
        None => gradient(v)?,
    };
    // Without a space it is Oklab as soon as one colour is in a newer syntax.
    let modern = ["oklch(", "oklab(", "color(", " lab(", " lch("].iter().any(|f| v.contains(f));
    if space.map_or(!modern, |(_, s)| s != "oklab") {
        return Some(g);
    }
    let (Gradient::Linear { stops, .. } | Gradient::Radial { stops, .. }) = &mut g;
    let positions = resolved_positions(stops);
    let mut out: Vec<Stop> = Vec::new();
    for (i, (stop, at)) in stops.iter().zip(&positions).enumerate() {
        if i > 0 && *at > positions[i - 1] {
            let (a, b, from) = (oklab(stops[i - 1].color), oklab(stop.color), positions[i - 1]);
            for k in 1..STEPS {
                let t = f64::from(k) / f64::from(STEPS);
                // Premultiplied, so a transparent end does not darken the middle.
                let alpha = a[3] * (1.0 - t) + b[3] * t;
                let mixed = |n: usize| if alpha > 0.0 { (a[n] * a[3] * (1.0 - t) + b[n] * b[3] * t) / alpha } else { 0.0 };
                out.push(Stop { color: oklab_to_rgba(mixed(0), mixed(1), mixed(2), alpha), pos: Some(from + (at - from) * t) });
            }
        }
        out.push(Stop { pos: Some(*at), ..stop.clone() });
    }
    *stops = out;
    Some(g)
}

/// Oklab components and alpha.
fn oklab(c: Rgba) -> [f64; 4] {
    let (r, g, b) = (srgb_to_linear(c.r / 255.0), srgb_to_linear(c.g / 255.0), srgb_to_linear(c.b / 255.0));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
        c.a,
    ]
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
    fn gradients_in_oklab() {
        // Middle of red and blue: Chromium paints rgb(140, 83, 162).
        for v in ["linear-gradient(to right in oklab, rgb(255, 0, 0), rgb(0, 0, 255))", "linear-gradient(to right, oklch(0.627955 0.257683 29.2339) 0%, rgb(0, 0, 255) 100%)"] {
            let g = painted_gradient(v).expect("gradient");
            assert!(matches!(g, Gradient::Linear { angle: 90.0, .. }));
            let mid = g.stops().iter().find(|s| s.pos == Some(50.0)).expect("middle").color;
            assert_eq!((mid.r.round(), mid.g.round(), mid.b.round()), (140.0, 83.0, 162.0), "{v}");
        }
        assert_eq!(painted_gradient("linear-gradient(in oklab, #fff 0%, #000 100%)").map(|g| g.stops().len()), Some(17));
        assert_eq!(painted_gradient("radial-gradient(circle at 20% 30% in oklab, #fff, #000)").map(|g| matches!(g, Gradient::Radial { prelude, .. } if prelude == "circle at 20% 30%")), Some(true));
        let plain = "linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255))";
        assert_eq!(painted_gradient(plain), gradient(plain));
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
