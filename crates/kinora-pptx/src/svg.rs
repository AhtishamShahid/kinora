//! SVG icons as native DrawingML vector shapes (`a:custGeom`).
//!
//! Handles the single-colour icon sets Kinora uses (Phosphor regular, bold,
//! fill, thin, light): `path`, `line`, `polyline`, `polygon`, `rect`,
//! `circle` and `ellipse`, filled and/or stroked in one colour, inside `g`
//! groups without transforms. `currentColor` becomes the picture's
//! `svg_color` (black when unset). One element opacity for every element and
//! `fill-opacity` / `stroke-opacity` become alpha; an explicit
//! `stroke-linecap` becomes `a:ln cap`. Anything else (mixed opacity, dashes, markers,
//! transforms, gradients, several colours, text, images) is reported as
//! unsupported and the caller embeds the SVG as an image instead.

use std::f64::consts::{FRAC_PI_2, PI};
use std::fmt::Write as _;

use quick_xml::{Reader, events::Event};

use crate::dml::int;

/// Path coordinates use this grid in both directions.
pub const GRID: f64 = 100_000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cmd {
    Move(f64, f64),
    Line(f64, f64),
    Cubic(f64, f64, f64, f64, f64, f64),
    Quad(f64, f64, f64, f64),
    Close,
}

/// A converted icon.
#[derive(Debug, Clone)]
pub struct Icon {
    /// viewBox width / height (for aspect-preserving placement).
    pub view_w: f64,
    pub view_h: f64,
    /// `a:path` elements on a GRID x GRID canvas.
    pub paths_xml: String,
    /// Fill colour (`RRGGBB`) when any element is filled.
    pub fill: Option<String>,
    /// Stroke colour and width in viewBox units when any element is stroked.
    pub stroke: Option<(String, f64)>,
    pub round_cap: bool,
    /// `a:ln cap` for an explicit `stroke-linecap` (`flat`, `rnd`, `sq`).
    pub cap: Option<&'static str>,
    /// Fill and stroke alpha (`opacity` of the element and its groups times
    /// `fill-opacity` / `stroke-opacity`).
    pub fill_alpha: f64,
    pub stroke_alpha: f64,
    /// `preserveAspectRatio="none"`: the viewBox is stretched to the box.
    pub stretch: bool,
}

#[derive(Clone)]
struct Style {
    fill: Option<String>,
    stroke: Option<String>,
    stroke_width: f64,
    round_cap: bool,
    cap: Option<&'static str>,
    opacity: f64,
    fill_opacity: f64,
    stroke_opacity: f64,
}

/// Replace `currentColor` in the SVG text (used for the image fallback too).
#[must_use]
pub fn recolor(svg: &str, color: Option<&str>) -> String {
    svg.replace("currentColor", color.unwrap_or("#000000"))
}

/// Convert an SVG document; `None` when it uses features this converter does not handle.
#[must_use]
pub fn convert(svg: &str, color: Option<&str>) -> Option<Icon> {
    let current = color
        .and_then(crate::dml::try_parse_color)
        .map_or_else(|| "000000".to_owned(), |c| c.hex);
    let mut reader = Reader::from_str(svg);
    reader.config_mut().allow_dangling_amp = true;
    let mut stack: Vec<Style> = Vec::new();
    let mut view: Option<[f64; 4]> = None;
    let mut fills: Vec<Cmd> = Vec::new();
    let mut strokes: Vec<Cmd> = Vec::new();
    let mut fill_color: Option<String> = None;
    let mut stroke: Option<(String, f64)> = None;
    let mut round_cap = false;
    let mut cap: Option<&'static str> = None;
    let mut fill_alpha: Option<f64> = None;
    let mut stroke_alpha: Option<f64> = None;
    let mut stretch = false;
    // Every drawn element is both filled and stroked: one path carries both.
    let mut all_both = true;
    let mut element_opacity: Option<f64> = None;
    let mut defs_depth = 0usize;
    loop {
        let ev = reader.read_event().ok()?;
        let (e, empty) = match &ev {
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(e) => {
                let name = e.local_name();
                if matches!(name.as_ref(), "defs" | "title" | "desc" | "metadata") {
                    defs_depth = defs_depth.saturating_sub(1);
                } else if defs_depth == 0 {
                    stack.pop();
                }
                continue;
            }
            Event::Eof => break,
            Event::Text(t) if defs_depth == 0 && !stack.is_empty() => {
                if !t.trim().is_empty() {
                    return None;
                }
                continue;
            }
            Event::GeneralRef(r) if defs_depth == 0 && !stack.is_empty() => {
                if !crate::reader::reference(r)?.trim().is_empty() {
                    return None;
                }
                continue;
            }
            _ => continue,
        };
        let local = e.local_name();
        let name = local.as_ref().to_owned();
        if matches!(name.as_str(), "defs" | "title" | "desc" | "metadata") {
            if !empty {
                defs_depth += 1;
            }
            continue;
        }
        if defs_depth > 0 {
            continue;
        }
        let mut attrs = std::collections::HashMap::new();
        for a in e.attributes() {
            let a = a.ok()?;
            let k = a.key.local_name().as_ref().to_owned();
            attrs.insert(k, crate::reader::attribute(&a)?);
        }
        // Inline `style="fill:..;stroke:.."` declarations override attributes.
        if let Some(style) = attrs.get("style").cloned() {
            for decl in style.split(';') {
                if let Some((k, v)) = decl.split_once(':') {
                    attrs.insert(k.trim().to_owned(), v.trim().to_owned());
                }
            }
        }
        if attrs
            .get("stroke-dasharray")
            .is_some_and(|v| !matches!(v.trim(), "" | "none"))
        {
            return None;
        }
        if ["marker-start", "marker-mid", "marker-end"]
            .iter()
            .any(|k| attrs.get(*k).is_some_and(|v| !matches!(v.trim(), "" | "none")))
        {
            return None;
        }
        if attrs.contains_key("transform")
            || attrs.contains_key("clip-path")
            || attrs.contains_key("mask")
            || attrs.contains_key("filter")
        {
            return None;
        }
        let parent = stack.last().cloned().unwrap_or(Style {
            fill: Some("#000".into()),
            stroke: None,
            stroke_width: 1.0,
            round_cap: false,
            cap: None,
            opacity: 1.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
        });
        let mut style = parent;
        if let Some(f) = attrs.get("fill") {
            style.fill = (f != "none").then(|| f.clone());
        }
        if let Some(s) = attrs.get("stroke") {
            style.stroke = (s != "none").then(|| s.clone());
        }
        if let Some(w) = attrs.get("stroke-width") {
            style.stroke_width = num(w)?;
        }
        if let Some(c) = attrs.get("stroke-linecap") {
            style.round_cap = c == "round";
            style.cap = match c.trim() {
                "round" => Some("rnd"),
                "square" => Some("sq"),
                "butt" => Some("flat"),
                _ => style.cap,
            };
        }
        let fraction = |k: &str| attrs.get(k).and_then(|v| num(v.trim_end_matches('%')).map(|n| if v.ends_with('%') { n / 100.0 } else { n }));
        if let Some(o) = fraction("opacity") {
            style.opacity *= o.clamp(0.0, 1.0);
        }
        if let Some(o) = fraction("fill-opacity") {
            style.fill_opacity = o.clamp(0.0, 1.0);
        }
        if let Some(o) = fraction("stroke-opacity") {
            style.stroke_opacity = o.clamp(0.0, 1.0);
        }
        // Fully transparent paint on both channels: embedded as an SVG image.
        if style.fill_opacity == 0.0 && style.stroke_opacity == 0.0 {
            return None;
        }

        if name == "svg" {
            if stack.is_empty() {
                stretch = attrs.get("preserveAspectRatio").is_some_and(|v| v.trim() == "none");
                view = attrs.get("viewBox").and_then(|v| {
                    let n: Vec<f64> = v
                        .split([' ', ','])
                        .filter(|s| !s.is_empty())
                        .filter_map(|s| s.parse().ok())
                        .collect();
                    (n.len() == 4 && n[2] > 0.0 && n[3] > 0.0).then(|| [n[0], n[1], n[2], n[3]])
                });
                if view.is_none() {
                    let w = attrs
                        .get("width")
                        .and_then(|v| num(v.trim_end_matches("px")))?;
                    let h = attrs
                        .get("height")
                        .and_then(|v| num(v.trim_end_matches("px")))?;
                    view = Some([0.0, 0.0, w, h]);
                }
            } else {
                return None;
            }
        } else if name != "g" {
            let cmds = match name.as_str() {
                "path" => parse_path(attrs.get("d").map_or("", String::as_str))?,
                "line" => {
                    let g = |k: &str| attrs.get(k).and_then(|v| num(v)).unwrap_or(0.0);
                    vec![Cmd::Move(g("x1"), g("y1")), Cmd::Line(g("x2"), g("y2"))]
                }
                "polyline" | "polygon" => {
                    let n: Vec<f64> = attrs
                        .get("points")
                        .map_or("", String::as_str)
                        .split([' ', ',', '\n', '\t'])
                        .filter(|s| !s.is_empty())
                        .map(num)
                        .collect::<Option<_>>()?;
                    let mut v: Vec<Cmd> = n
                        .chunks_exact(2)
                        .enumerate()
                        .map(|(i, p)| {
                            if i == 0 {
                                Cmd::Move(p[0], p[1])
                            } else {
                                Cmd::Line(p[0], p[1])
                            }
                        })
                        .collect();
                    if name == "polygon" && !v.is_empty() {
                        v.push(Cmd::Close);
                    }
                    v
                }
                "rect" => rect(&attrs),
                "circle" => {
                    let g = |k: &str| attrs.get(k).and_then(|v| num(v)).unwrap_or(0.0);
                    ellipse(g("cx"), g("cy"), g("r"), g("r"))
                }
                "ellipse" => {
                    let g = |k: &str| attrs.get(k).and_then(|v| num(v)).unwrap_or(0.0);
                    ellipse(g("cx"), g("cy"), g("rx"), g("ry"))
                }
                _ => return None,
            };
            if !cmds.is_empty() {
                let fill_res = match style.fill.as_deref() {
                    Some(f) => Some(resolve(f, &current)?),
                    None => None,
                };
                let stroke_res = match style.stroke.as_deref() {
                    Some(s) => Some(resolve(s, &current)?),
                    None => None,
                };
                all_both &= fill_res.is_some() && stroke_res.is_some();
                // Element (group) opacity must be the same for every drawn element.
                if element_opacity.is_some_and(|o: f64| (o - style.opacity).abs() > 1e-9) {
                    return None;
                }
                element_opacity = Some(style.opacity);
                if let Some(f) = fill_res {
                    let alpha = style.opacity * style.fill_opacity;
                    if fill_color.as_ref().is_some_and(|c| *c != f)
                        || fill_alpha.is_some_and(|a| (a - alpha).abs() > 1e-9)
                    {
                        return None;
                    }
                    fill_color = Some(f);
                    fill_alpha = Some(alpha);
                    fills.extend_from_slice(&cmds);
                }
                if let Some(s) = stroke_res {
                    if stroke.as_ref().is_some_and(|(c, w)| {
                        *c != s || (*w - style.stroke_width).abs() > f64::EPSILON
                    }) {
                        return None;
                    }
                    let alpha = style.opacity * style.stroke_opacity;
                    if stroke_alpha.is_some_and(|a| (a - alpha).abs() > 1e-9) {
                        return None;
                    }
                    stroke = Some((s, style.stroke_width));
                    stroke_alpha = Some(alpha);
                    round_cap |= style.round_cap;
                    cap = cap.or(style.cap);
                    strokes.extend_from_slice(&cmds);
                }
            }
        }
        if !empty {
            stack.push(style);
        }
    }
    let [vx, vy, vw, vh] = view?;
    if fills.is_empty() && strokes.is_empty() {
        return None;
    }
    let groups: Vec<(&Vec<Cmd>, &str)> = if all_both {
        vec![(&fills, "")]
    } else {
        vec![(&fills, r#" stroke="false""#), (&strokes, r#" fill="none" stroke="true""#)]
    };
    let mut paths_xml = String::new();
    let map = |x: f64, y: f64| (int((x - vx) / vw * GRID), int((y - vy) / vh * GRID));
    for (cmds, attrs) in groups {
        if cmds.is_empty() {
            continue;
        }
        let _ = write!(
            paths_xml,
            r#"<a:path w="{g}" h="{g}"{attrs}>"#,
            g = int(GRID)
        );
        for c in cmds {
            match *c {
                Cmd::Move(x, y) => {
                    let (x, y) = map(x, y);
                    let _ = write!(paths_xml, r#"<a:moveTo><a:pt x="{x}" y="{y}"/></a:moveTo>"#);
                }
                Cmd::Line(x, y) => {
                    let (x, y) = map(x, y);
                    let _ = write!(paths_xml, r#"<a:lnTo><a:pt x="{x}" y="{y}"/></a:lnTo>"#);
                }
                Cmd::Quad(x1, y1, x, y) => {
                    let ((x1, y1), (x, y)) = (map(x1, y1), map(x, y));
                    let _ = write!(
                        paths_xml,
                        r#"<a:quadBezTo><a:pt x="{x1}" y="{y1}"/><a:pt x="{x}" y="{y}"/></a:quadBezTo>"#
                    );
                }
                Cmd::Cubic(x1, y1, x2, y2, x, y) => {
                    let ((x1, y1), (x2, y2), (x, y)) = (map(x1, y1), map(x2, y2), map(x, y));
                    let _ = write!(
                        paths_xml,
                        r#"<a:cubicBezTo><a:pt x="{x1}" y="{y1}"/><a:pt x="{x2}" y="{y2}"/><a:pt x="{x}" y="{y}"/></a:cubicBezTo>"#
                    );
                }
                Cmd::Close => paths_xml.push_str("<a:close/>"),
            }
        }
        paths_xml.push_str("</a:path>");
    }
    let has_stroke = stroke.is_some();
    Some(Icon {
        view_w: vw,
        view_h: vh,
        paths_xml,
        fill: fill_color,
        stroke,
        round_cap,
        // A stroke without `stroke-linecap` gets the SVG default, butt (`flat`).
        cap: if has_stroke { cap.or(Some("flat")) } else { cap },
        fill_alpha: fill_alpha.unwrap_or(1.0),
        stroke_alpha: stroke_alpha.unwrap_or(1.0),
        stretch,
    })
}

fn resolve(c: &str, current: &str) -> Option<String> {
    if c == "currentColor" {
        return Some(current.to_owned());
    }
    // pptx-from-json does not read percentage `rgb()` channels; such icons
    // are embedded as SVG images.
    if c.contains('%') {
        return None;
    }
    let parsed = crate::dml::try_parse_color(c)?;
    (parsed.alpha >= 1.0).then_some(parsed.hex)
}

fn num(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn rect(attrs: &std::collections::HashMap<String, String>) -> Vec<Cmd> {
    let g = |k: &str| attrs.get(k).and_then(|v| num(v));
    let (x, y, w, h) = (
        g("x").unwrap_or(0.0),
        g("y").unwrap_or(0.0),
        g("width").unwrap_or(0.0),
        g("height").unwrap_or(0.0),
    );
    if w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let rx = g("rx").or(g("ry")).unwrap_or(0.0).clamp(0.0, w / 2.0);
    let ry = g("ry").or(g("rx")).unwrap_or(0.0).clamp(0.0, h / 2.0);
    if rx <= 0.0 || ry <= 0.0 {
        return vec![
            Cmd::Move(x, y),
            Cmd::Line(x + w, y),
            Cmd::Line(x + w, y + h),
            Cmd::Line(x, y + h),
            Cmd::Close,
        ];
    }
    let mut v = vec![Cmd::Move(x + rx, y), Cmd::Line(x + w - rx, y)];
    arc_to(
        &mut v,
        (x + w - rx, y),
        rx,
        ry,
        0.0,
        false,
        true,
        (x + w, y + ry),
    );
    v.push(Cmd::Line(x + w, y + h - ry));
    arc_to(
        &mut v,
        (x + w, y + h - ry),
        rx,
        ry,
        0.0,
        false,
        true,
        (x + w - rx, y + h),
    );
    v.push(Cmd::Line(x + rx, y + h));
    arc_to(
        &mut v,
        (x + rx, y + h),
        rx,
        ry,
        0.0,
        false,
        true,
        (x, y + h - ry),
    );
    v.push(Cmd::Line(x, y + ry));
    arc_to(&mut v, (x, y + ry), rx, ry, 0.0, false, true, (x + rx, y));
    v.push(Cmd::Close);
    v
}

fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> Vec<Cmd> {
    if rx <= 0.0 || ry <= 0.0 {
        return Vec::new();
    }
    let mut v = vec![Cmd::Move(cx + rx, cy)];
    arc_to(
        &mut v,
        (cx + rx, cy),
        rx,
        ry,
        0.0,
        false,
        true,
        (cx, cy + ry),
    );
    arc_to(
        &mut v,
        (cx, cy + ry),
        rx,
        ry,
        0.0,
        false,
        true,
        (cx - rx, cy),
    );
    arc_to(
        &mut v,
        (cx - rx, cy),
        rx,
        ry,
        0.0,
        false,
        true,
        (cx, cy - ry),
    );
    arc_to(
        &mut v,
        (cx, cy - ry),
        rx,
        ry,
        0.0,
        false,
        true,
        (cx + rx, cy),
    );
    v.push(Cmd::Close);
    v
}

/// Path data tokenizer: commands and numbers (arc flags may be packed, e.g. `011`).
struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tokens<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len()
            && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',')
        {
            self.i += 1;
        }
    }

    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() && c != b'e' && c != b'E' {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }

    fn has_number(&mut self) -> bool {
        self.skip();
        self.s
            .get(self.i)
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
    }

    fn number(&mut self) -> Option<f64> {
        self.skip();
        let start = self.i;
        let s = self.s;
        if matches!(s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        let mut dot = false;
        while let Some(&c) = s.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !dot {
                dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        if matches!(s.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(s.get(self.i), Some(b'-' | b'+')) {
                self.i += 1;
            }
            while s.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
            }
        }
        std::str::from_utf8(&s[start..self.i]).ok()?.parse().ok()
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

#[allow(clippy::many_single_char_names, clippy::too_many_lines)]
fn parse_path(d: &str) -> Option<Vec<Cmd>> {
    let mut t = Tokens {
        s: d.as_bytes(),
        i: 0,
    };
    let mut out = Vec::new();
    let (mut x, mut y) = (0.0, 0.0);
    let (mut sx, mut sy) = (0.0, 0.0);
    // Last control point for S/T reflection.
    let mut last_c: Option<(f64, f64)> = None;
    let mut last_q: Option<(f64, f64)> = None;
    let mut cmd = t.command()?;
    loop {
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        let mut next_c = None;
        let mut next_q = None;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (nx, ny) = (t.number()? + ox, t.number()? + oy);
                out.push(Cmd::Move(nx, ny));
                (x, y, sx, sy) = (nx, ny, nx, ny);
                // Further pairs are implicit line-tos.
                cmd = if rel { b'l' } else { b'L' };
                if !t.has_number() {
                    match t.command() {
                        Some(c) => cmd = c,
                        None => break,
                    }
                }
                last_c = None;
                last_q = None;
                continue;
            }
            b'L' => {
                (x, y) = (t.number()? + ox, t.number()? + oy);
                out.push(Cmd::Line(x, y));
            }
            b'H' => {
                x = t.number()? + ox;
                out.push(Cmd::Line(x, y));
            }
            b'V' => {
                y = t.number()? + if rel { y } else { 0.0 };
                out.push(Cmd::Line(x, y));
            }
            b'C' => {
                let (x1, y1, x2, y2) = (
                    t.number()? + ox,
                    t.number()? + oy,
                    t.number()? + ox,
                    t.number()? + oy,
                );
                (x, y) = (t.number()? + ox, t.number()? + oy);
                out.push(Cmd::Cubic(x1, y1, x2, y2, x, y));
                next_c = Some((x2, y2));
            }
            b'S' => {
                let (x1, y1) = last_c.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy));
                let (x2, y2) = (t.number()? + ox, t.number()? + oy);
                (x, y) = (t.number()? + ox, t.number()? + oy);
                out.push(Cmd::Cubic(x1, y1, x2, y2, x, y));
                next_c = Some((x2, y2));
            }
            b'Q' => {
                let (x1, y1) = (t.number()? + ox, t.number()? + oy);
                (x, y) = (t.number()? + ox, t.number()? + oy);
                out.push(Cmd::Quad(x1, y1, x, y));
                next_q = Some((x1, y1));
            }
            b'T' => {
                let (x1, y1) = last_q.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy));
                (x, y) = (t.number()? + ox, t.number()? + oy);
                out.push(Cmd::Quad(x1, y1, x, y));
                next_q = Some((x1, y1));
            }
            b'A' => {
                let (rx, ry, rot) = (t.number()?, t.number()?, t.number()?);
                let (large, sweep) = (t.flag()?, t.flag()?);
                let (nx, ny) = (t.number()? + ox, t.number()? + oy);
                arc_to(&mut out, (x, y), rx, ry, rot, large, sweep, (nx, ny));
                (x, y) = (nx, ny);
            }
            b'Z' => {
                out.push(Cmd::Close);
                (x, y) = (sx, sy);
            }
            _ => return None,
        }
        last_c = next_c;
        last_q = next_q;
        if !cmd.eq_ignore_ascii_case(&b'Z') && t.has_number() {
            continue;
        }
        if let Some(c) = t.command() {
            cmd = c;
        } else {
            t.skip();
            if t.i < t.s.len() {
                return None;
            }
            break;
        }
    }
    Some(out)
}

/// SVG elliptical arc as cubic Béziers, one per quarter turn or less.
#[allow(
    clippy::too_many_arguments,
    clippy::many_single_char_names,
    clippy::similar_names
)]
fn arc_to(
    out: &mut Vec<Cmd>,
    from: (f64, f64),
    rx: f64,
    ry: f64,
    rot_deg: f64,
    large: bool,
    sweep: bool,
    to: (f64, f64),
) {
    let (x1, y1) = from;
    let (x2, y2) = to;
    if (x1 - x2).abs() < 1e-12 && (y1 - y2).abs() < 1e-12 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx < 1e-12 || ry < 1e-12 {
        out.push(Cmd::Line(x2, y2));
        return;
    }
    let phi = rot_deg.to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cos_p * dx + sin_p * dy;
    let y1p = -sin_p * dx + cos_p * dy;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = (rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p).max(0.0);
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = if den > 0.0 { (num / den).sqrt() } else { 0.0 };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_p * cxp - sin_p * cyp + f64::midpoint(x1, x2);
    let cy = sin_p * cxp + cos_p * cyp + f64::midpoint(y1, y2);
    let ang = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        if a.is_nan() { 0.0 } else { a }
    };
    let theta1 = ang(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut delta = ang(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if !sweep && delta > 0.0 {
        delta -= 2.0 * PI;
    } else if sweep && delta < 0.0 {
        delta += 2.0 * PI;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let segments = ((delta.abs() / FRAC_PI_2) - 1e-7).ceil().max(1.0) as usize;
    #[allow(clippy::cast_precision_loss)]
    let step = delta / segments as f64;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let point = |t: f64| {
        let (s, c) = t.sin_cos();
        (
            cx + rx * c * cos_p - ry * s * sin_p,
            cy + rx * c * sin_p + ry * s * cos_p,
        )
    };
    let deriv = |t: f64| {
        let (s, c) = t.sin_cos();
        (
            -rx * s * cos_p - ry * c * sin_p,
            -rx * s * sin_p + ry * c * cos_p,
        )
    };
    let mut t0 = theta1;
    for i in 0..segments {
        let t1 = t0 + step;
        let p0 = point(t0);
        let p3 = if i + 1 == segments {
            (x2, y2)
        } else {
            point(t1)
        };
        let d0 = deriv(t0);
        let d1 = deriv(t1);
        out.push(Cmd::Cubic(
            p0.0 + k * d0.0,
            p0.1 + k * d0.1,
            p3.0 - k * d1.0,
            p3.1 - k * d1.1,
            p3.0,
            p3.1,
        ));
        t0 = t1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phosphor_fill_arc_counts() {
        let d = "M232,208a8,8,0,0,1-8,8H32a8,8,0,0,1,0-16h8V136a8,8,0,0,1,8-8H72a8,8,0,0,1,8,8v64H96V88a8,8,0,0,1,8-8h32a8,8,0,0,1,8,8V200h16V40a8,8,0,0,1,8-8h40a8,8,0,0,1,8,8V200h8A8,8,0,0,1,232,208Z";
        assert_eq!(parse_path(d).map(|v| v.len()), Some(26));
    }

    #[test]
    fn references_are_text() {
        let icon = |inner: &str| convert(&format!("<svg viewBox=\"0 0 10 10\"><title>a & R&amp;D</title><rect width=\"1&#48;\" height=\"10\"/>{inner}</svg>"), None);
        assert!(icon("&#10;").is_some());
        assert!(icon("&#233;").is_none() && icon("&other;").is_none() && icon("a").is_none());
    }

    #[test]
    fn uniform_opacity_is_alpha() {
        let s = r#"<svg viewBox="0 0 10 10"><rect width="10" height="10" opacity="0.2"/></svg>"#;
        let icon = convert(s, None).expect("converts");
        assert!((icon.fill_alpha - 0.2).abs() < 1e-9);
    }

    #[test]
    fn mixed_element_opacity_is_unsupported() {
        let s = r#"<svg viewBox="0 0 10 10"><rect width="10" height="10" opacity="0.2"/><rect width="5" height="5"/></svg>"#;
        assert!(convert(s, None).is_none());
    }
}
