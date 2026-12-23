//! CSS gradients as paints: linear, radial and conic ones, repeating or not, with stops in
//! percent, lengths or angles, interpolated premultiplied in sRGB or Oklab.

use presenton_export::mapper::css::{self, Rgba};

use crate::paint::{Color, Image, Paint, Spread, Stop, Transform};

/// Steps between two stops where a straight line in sRGB is not the right mix.
const STEPS: u32 = 16;
/// Repetitions of a pattern written out as stops at most.
const MOST_REPEATS: f32 = 64.0;

/// Where a stop is along the gradient line.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    /// Part of the line (or of the full turn).
    Part(f32),
    /// CSS px.
    Px(f32),
}

#[derive(Debug, Clone, PartialEq)]
enum Shape {
    /// Direction as an angle in degrees (0 = up).
    Linear(f32),
    /// Towards a corner: signs of x and y.
    Corner(f32, f32),
    /// Shape, size and position as written.
    Radial(String),
    /// Start angle in degrees and position as written.
    Conic(f32, String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    shape: Shape,
    repeating: bool,
    oklab: bool,
    stops: Vec<(Rgba, Option<At>)>,
}

/// How to draw a gradient over a box.
#[derive(Debug, Clone, PartialEq)]
pub enum Fill {
    Paint(Paint),
    /// Conic gradients are drawn as pictures.
    Conic(Conic),
}

/// A conic gradient around `(cx, cy)` in the box's coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct Conic {
    cx: f32,
    cy: f32,
    /// Degrees clockwise from the top.
    from: f32,
    stops: Vec<Stop>,
    repeating: bool,
}

fn angle(v: &str) -> Option<f32> {
    let v = v.trim();
    if v == "0" {
        return Some(0.0);
    }
    [
        ("grad", 0.9),
        ("deg", 1.0),
        ("turn", 360.0),
        ("rad", 180.0 / std::f32::consts::PI),
    ]
    .iter()
    .find_map(|(unit, k)| Some(v.strip_suffix(unit)?.trim().parse::<f32>().ok()? * k))
}

fn at(v: &str) -> Option<At> {
    if let Some(p) = v.strip_suffix('%') {
        return Some(At::Part(p.parse::<f32>().ok()? / 100.0));
    }
    if let Some(a) = angle(v).filter(|_| v != "0") {
        return Some(At::Part(a / 360.0));
    }
    v.strip_suffix("px").unwrap_or(v).parse().ok().map(At::Px)
}

fn color_of(c: Rgba) -> Color {
    let b = |x: f64| x.round().clamp(0.0, 255.0) as u8;
    Color {
        r: b(c.r),
        g: b(c.g),
        b: b(c.b),
        a: c.a.clamp(0.0, 1.0) as f32,
    }
}

/// `a` and `b` mixed premultiplied at `t`.
fn mix(a: Rgba, b: Rgba, t: f64, oklab: bool) -> Rgba {
    let (u, v) = if oklab {
        (css::oklab(a), css::oklab(b))
    } else {
        ([a.r, a.g, a.b, a.a], [b.r, b.g, b.b, b.a])
    };
    let alpha = u[3] * (1.0 - t) + v[3] * t;
    let m = |n: usize| {
        if alpha > 0.0 {
            (u[n] * u[3] * (1.0 - t) + v[n] * v[3] * t) / alpha
        } else {
            0.0
        }
    };
    if oklab {
        css::oklab_to_rgba(m(0), m(1), m(2), alpha)
    } else {
        Rgba {
            r: m(0),
            g: m(1),
            b: m(2),
            a: alpha,
        }
    }
}

impl Gradient {
    /// Parse one gradient of a computed `background-image`.
    #[must_use]
    pub fn parse(v: &str) -> Option<Self> {
        let v = v.trim();
        let (name, args) = v.strip_suffix(')')?.split_once('(')?;
        let (repeating, kind) = name
            .strip_prefix("repeating-")
            .map_or((false, name), |k| (true, k));
        let args = css::split_top(args, ',');
        let first = args.first()?.trim();
        let is_stop = css::split_ws(first)
            .first()
            .is_some_and(|t| css::color(t).is_some());
        let (prelude, rest) = if is_stop {
            ("", &args[..])
        } else {
            (first, &args[1..])
        };
        let padded = format!(" {prelude}");
        let (line, space) = padded
            .split_once(" in ")
            .map_or((padded.trim(), None), |(l, s)| (l.trim(), Some(s.trim())));
        // Without a space it is Oklab as soon as one colour is in a newer syntax.
        let modern = [
            "oklch(", "oklab(", "color(", " lab(", " lch(", "(lab(", "(lch(",
        ]
        .iter()
        .any(|f| v.contains(f));
        let oklab = space.map_or(modern, |s| s.starts_with("oklab") || s.starts_with("oklch"));
        let shape = match kind {
            "linear-gradient" => match line.strip_prefix("to ") {
                Some(to) => {
                    let has = |s: &str| to.split_whitespace().any(|t| t == s);
                    let sign =
                        |minus: bool, plus: bool| f32::from(i8::from(plus) - i8::from(minus));
                    match (
                        sign(has("left"), has("right")),
                        sign(has("top"), has("bottom")),
                    ) {
                        (0.0, y) => Shape::Linear(if y < 0.0 { 0.0 } else { 180.0 }),
                        (x, 0.0) => Shape::Linear(if x < 0.0 { 270.0 } else { 90.0 }),
                        (x, y) => Shape::Corner(x, y),
                    }
                }
                None if line.is_empty() => Shape::Linear(180.0),
                None => Shape::Linear(angle(line)?),
            },
            "radial-gradient" => Shape::Radial(line.to_owned()),
            "conic-gradient" => {
                let (from, place) = line
                    .split_once("at ")
                    .map_or((line, ""), |(f, p)| (f.trim(), p.trim()));
                let from = from.strip_prefix("from").map_or(Some(0.0), angle)?;
                Shape::Conic(from, place.to_owned())
            }
            _ => return None,
        };
        let mut stops: Vec<(Rgba, Option<At>)> = Vec::new();
        for a in rest {
            let toks = css::split_ws(a);
            let color = css::color(toks.first()?)?;
            let mut places = toks[1..].iter().map(|t| at(t));
            stops.push((color, places.next().flatten()));
            if let Some(second) = places.next() {
                stops.push((color, second));
            }
        }
        (!stops.is_empty()).then_some(Self {
            shape,
            repeating,
            oklab,
            stops,
        })
    }

    /// Stop positions along a line of `len` px (0..=1 is the line), then the colours between
    /// them where they do not mix linearly.
    fn resolved(&self, len: f32) -> Vec<Stop> {
        let list: Vec<css::Stop> = self
            .stops
            .iter()
            .map(|(color, at)| css::Stop {
                color: *color,
                pos: at.map(|at| {
                    f64::from(match at {
                        At::Part(p) => p,
                        At::Px(px) => px / len.max(1e-6),
                    }) * 100.0
                }),
            })
            .collect();
        let places: Vec<f32> = css::resolved_positions(&list)
            .iter()
            .map(|p| (p / 100.0) as f32)
            .collect();
        let mut out: Vec<Stop> = Vec::new();
        for (i, ((color, _), &offset)) in self.stops.iter().zip(&places).enumerate() {
            if let Some((before, from)) = i
                .checked_sub(1)
                .map(|k| (self.stops[k].0, places[k]))
                .filter(|(_, from)| offset > *from)
            {
                if self.oklab
                    || (before.a - color.a).abs() > 1e-6 && before.a > 0.0 && color.a > 0.0
                {
                    for k in 1..STEPS {
                        let t = k as f32 / STEPS as f32;
                        out.push(Stop {
                            offset: from + (offset - from) * t,
                            color: color_of(mix(before, *color, f64::from(t), self.oklab)),
                        });
                    }
                } else if before.a <= 0.0 {
                    // A transparent end has the other end's colour.
                    out.push(Stop {
                        offset: from,
                        color: color_of(Rgba { a: 0.0, ..*color }),
                    });
                } else if color.a <= 0.0 {
                    out.push(Stop {
                        offset,
                        color: color_of(Rgba { a: 0.0, ..before }),
                    });
                }
            }
            out.push(Stop {
                offset,
                color: color_of(*color),
            });
        }
        out
    }

    /// The gradient over the box `(x, y, w, h)`.
    #[must_use]
    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32) -> Option<Fill> {
        match &self.shape {
            Shape::Linear(_) | Shape::Corner(..) => {
                let (dx, dy) = match self.shape {
                    Shape::Linear(a) => (a.to_radians().sin(), -a.to_radians().cos()),
                    // Across the diagonal between the two other corners.
                    Shape::Corner(sx, sy) => {
                        let n = w.hypot(h).max(1e-6);
                        (sx * h / n, sy * w / n)
                    }
                    _ => return None,
                };
                let len = (w * dx).abs() + (h * dy).abs();
                let (stops, from, to) = self.normalized(len);
                let (cx, cy) = (x + w / 2.0, y + h / 2.0);
                let point = |t: f32| (cx + dx * len * (t - 0.5), cy + dy * len * (t - 0.5));
                let ((x1, y1), (x2, y2)) = (point(from), point(to));
                Some(Fill::Paint(Paint::Linear {
                    x1,
                    y1,
                    x2,
                    y2,
                    stops,
                    spread: self.spread(),
                    transform: Transform::identity(),
                }))
            }
            Shape::Radial(prelude) => {
                let ((cx, cy), (rx, ry)) = radial(prelude, w, h);
                if rx <= 0.0 || ry <= 0.0 {
                    return self
                        .stops
                        .last()
                        .map(|s| Fill::Paint(Paint::Solid(color_of(s.0))));
                }
                let mut stops = self.resolved(rx);
                if self.repeating {
                    stops = unrolled(&stops);
                }
                let far = stops.last().map_or(1.0, |s| s.offset).max(1e-6);
                let far = if self.repeating { far } else { far.max(1.0) };
                for s in &mut stops {
                    s.offset /= far;
                }
                Some(Fill::Paint(Paint::Radial {
                    fx: 0.0,
                    fy: 0.0,
                    cx: 0.0,
                    cy: 0.0,
                    r: rx * far,
                    stops,
                    spread: self.spread(),
                    transform: Transform::from_row(1.0, 0.0, 0.0, ry / rx, x + cx, y + cy),
                }))
            }
            Shape::Conic(from, place) => {
                let (cx, cy) = position(place, w, h);
                Some(Fill::Conic(Conic {
                    cx: x + cx,
                    cy: y + cy,
                    from: *from,
                    stops: self.resolved(360.0),
                    repeating: self.repeating,
                }))
            }
        }
    }

    fn spread(&self) -> Spread {
        if self.repeating {
            Spread::Repeat
        } else {
            Spread::Pad
        }
    }

    /// Stops in 0..=1 between two places on the line, which is all of it unless stops lie
    /// outside or the gradient repeats.
    fn normalized(&self, len: f32) -> (Vec<Stop>, f32, f32) {
        let mut stops = self.resolved(len);
        let first = stops.first().map_or(0.0, |s| s.offset);
        let last = stops.last().map_or(1.0, |s| s.offset);
        let (from, to) = if self.repeating {
            (first, last)
        } else {
            (first.min(0.0), last.max(1.0))
        };
        if to - from < 1e-6 {
            return (stops, 0.0, 1.0);
        }
        for s in &mut stops {
            s.offset = (s.offset - from) / (to - from);
        }
        (stops, from, to)
    }
}

/// Stops of a repeating gradient that does not start at 0, from 0 to the end of a period.
fn unrolled(stops: &[Stop]) -> Vec<Stop> {
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return Vec::new();
    };
    let period = last.offset - first.offset;
    if first.offset <= 1e-6 || period <= 1e-6 {
        return stops.to_vec();
    }
    // The period that contains 0, turned to start there.
    let shift = (first.offset / period).ceil().min(MOST_REPEATS) * period;
    let turned: Vec<Stop> = stops
        .iter()
        .chain(stops)
        .enumerate()
        .map(|(i, s)| Stop {
            offset: s.offset - shift + if i >= stops.len() { period } else { 0.0 },
            ..*s
        })
        .collect();
    let mut out: Vec<Stop> = Vec::new();
    for pair in turned.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        for edge in [0.0, period] {
            if a.offset < edge && edge < b.offset {
                out.push(Stop {
                    offset: edge,
                    color: between(&a, &b, edge),
                });
            }
        }
        if (0.0..=period).contains(&b.offset) {
            out.push(b);
        }
    }
    out.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    out
}

fn between(a: &Stop, b: &Stop, offset: f32) -> Color {
    let t = if b.offset > a.offset {
        (offset - a.offset) / (b.offset - a.offset)
    } else {
        1.0
    };
    let m = |u: u8, v: u8| (f32::from(u) + (f32::from(v) - f32::from(u)) * t).round() as u8;
    Color {
        r: m(a.color.r, b.color.r),
        g: m(a.color.g, b.color.g),
        b: m(a.color.b, b.color.b),
        a: a.color.a + (b.color.a - a.color.a) * t,
    }
}

/// A `<position>` in a `w`×`h` box.
fn position(v: &str, w: f32, h: f32) -> (f32, f32) {
    let toks: Vec<&str> = v.split_whitespace().collect();
    let (mut x, mut y) = (toks.first().copied(), toks.get(1).copied());
    if matches!(x, Some("top" | "bottom")) || matches!(y, Some("left" | "right")) {
        std::mem::swap(&mut x, &mut y);
    }
    let comp = |p: Option<&str>, len: f32| match p {
        None | Some("center") => len / 2.0,
        Some("left" | "top") => 0.0,
        Some("right" | "bottom") => len,
        Some(p) => css::length(p, f64::from(len)) as f32,
    };
    (comp(x, w), comp(y, h))
}

/// Centre and radii of a radial gradient.
fn radial(prelude: &str, w: f32, h: f32) -> ((f32, f32), (f32, f32)) {
    let toks: Vec<&str> = prelude.split_whitespace().collect();
    let cut = toks.iter().position(|t| *t == "at").unwrap_or(toks.len());
    let shape = &toks[..cut];
    let (cx, cy) = position(&toks.get(cut + 1..).unwrap_or_default().join(" "), w, h);
    let sizes: Vec<&&str> = shape
        .iter()
        .filter(|t| t.ends_with("px") || t.ends_with('%'))
        .collect();
    let circle = shape.contains(&"circle") || sizes.len() == 1 && !shape.contains(&"ellipse");
    let radii = match sizes.as_slice() {
        [r] => {
            let r = css::length(r, f64::from(w)) as f32;
            (r, r)
        }
        [rx, ry, ..] => (
            css::length(rx, f64::from(w)) as f32,
            css::length(ry, f64::from(h)) as f32,
        ),
        [] => {
            let near = (cx.abs().min((w - cx).abs()), cy.abs().min((h - cy).abs()));
            let far = (cx.abs().max((w - cx).abs()), cy.abs().max((h - cy).abs()));
            let corner = |s: (f32, f32)| {
                if circle {
                    (s.0.hypot(s.1), s.0.hypot(s.1))
                } else {
                    (
                        s.0 * std::f32::consts::SQRT_2,
                        s.1 * std::f32::consts::SQRT_2,
                    )
                }
            };
            match shape
                .iter()
                .find(|t| t.contains("side") || t.contains("corner"))
            {
                Some(&"closest-side") if circle => (near.0.min(near.1), near.0.min(near.1)),
                Some(&"closest-side") => near,
                Some(&"farthest-side") if circle => (far.0.max(far.1), far.0.max(far.1)),
                Some(&"farthest-side") => far,
                Some(&"closest-corner") => corner(near),
                _ => corner(far),
            }
        }
    };
    ((cx, cy), radii)
}

impl Conic {
    fn color(&self, turn: f32) -> Color {
        let (Some(first), Some(last)) = (self.stops.first(), self.stops.last()) else {
            return Color::TRANSPARENT;
        };
        let mut t = turn;
        if self.repeating && last.offset > first.offset {
            t = first.offset + (t - first.offset).rem_euclid(last.offset - first.offset);
        }
        if t < first.offset {
            return first.color;
        }
        let k = self.stops.partition_point(|s| s.offset <= t);
        match self.stops.get(k) {
            Some(next) => between(&self.stops[k - 1], next, t),
            None => last.color,
        }
    }

    /// A picture of `w`×`h` px at `scale` pixels per px, of the area starting at `(x, y)`.
    #[must_use]
    pub fn image(&self, (x, y, w, h): (f32, f32, f32, f32), scale: f32) -> Option<Image> {
        const MOST: f32 = 4096.0;
        const SUB: [f32; 3] = [1.0 / 6.0, 0.5, 5.0 / 6.0];
        let (pw, ph) = (
            (w * scale).round().clamp(1.0, MOST) as u32,
            (h * scale).round().clamp(1.0, MOST) as u32,
        );
        if !(w > 0.0 && h > 0.0) {
            return None;
        }
        let mut px = Vec::with_capacity(pw as usize * ph as usize * 4);
        for j in 0..ph {
            for i in 0..pw {
                let mut sum = [0.0f32; 4];
                for sy in SUB {
                    for sx in SUB {
                        let dx = x + (i as f32 + sx) / pw as f32 * w - self.cx;
                        let dy = y + (j as f32 + sy) / ph as f32 * h - self.cy;
                        let turn =
                            ((dx.atan2(-dy).to_degrees() - self.from) / 360.0).rem_euclid(1.0);
                        let c = self.color(turn);
                        for (s, v) in sum.iter_mut().zip([
                            f32::from(c.r) * c.a,
                            f32::from(c.g) * c.a,
                            f32::from(c.b) * c.a,
                            255.0 * c.a,
                        ]) {
                            *s += v;
                        }
                    }
                }
                px.extend(sum.map(|s| (s / 9.0).round().clamp(0.0, 255.0) as u8));
            }
        }
        Some(Image::from_premultiplied(pw, ph, px))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear(v: &str, w: f32, h: f32) -> (Vec<Stop>, [f32; 4]) {
        match Gradient::parse(v).and_then(|g| g.fill(0.0, 0.0, w, h)) {
            Some(Fill::Paint(Paint::Linear {
                x1,
                y1,
                x2,
                y2,
                stops,
                ..
            })) => (stops, [x1, y1, x2, y2].map(f32::round)),
            other => panic!("{v}: {other:?}"),
        }
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact by construction
    fn lines_and_corners() {
        assert_eq!(
            linear("linear-gradient(90deg, #fff, #000)", 200.0, 100.0).1,
            [0.0, 50.0, 200.0, 50.0]
        );
        assert_eq!(
            linear("linear-gradient(#fff 0%, #000 100%)", 200.0, 100.0).1,
            [100.0, 0.0, 100.0, 100.0]
        );
        // The middle colour runs through the two other corners.
        assert_eq!(
            linear("linear-gradient(to right bottom, #fff, #000)", 200.0, 100.0).1,
            [60.0, -30.0, 140.0, 130.0]
        );
        assert_eq!(
            linear(
                "repeating-linear-gradient(90deg, #fff 10px, #000 30px)",
                200.0,
                100.0
            )
            .1,
            [10.0, 50.0, 30.0, 50.0]
        );
    }

    #[test]
    fn mixing() {
        for v in [
            "linear-gradient(to right in oklab, rgb(255, 0, 0), rgb(0, 0, 255))",
            "linear-gradient(to right, oklch(0.627955 0.257683 29.2339) 0%, rgb(0, 0, 255) 100%)",
        ] {
            let (stops, _) = linear(v, 100.0, 100.0);
            assert_eq!(stops.len(), 17);
            let c = stops[8].color;
            assert_eq!((c.r, c.g, c.b), (140, 83, 162));
        }
        assert_eq!(
            linear(
                "linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255))",
                1.0,
                1.0
            )
            .0
            .len(),
            2
        );
        // A transparent end keeps the other one's colour.
        let (stops, _) = linear(
            "linear-gradient(rgb(255, 0, 0) 0%, rgba(0, 0, 0, 0) 50%)",
            10.0,
            100.0,
        );
        assert_eq!(
            stops[1],
            Stop {
                offset: 0.5,
                color: Color {
                    r: 255,
                    g: 0,
                    b: 0,
                    a: 0.0
                }
            }
        );
        let (stops, _) = linear(
            "linear-gradient(rgb(0, 0, 0) 1px, rgba(0, 0, 0, 0) 1px)",
            10.0,
            100.0,
        );
        assert!(stops.iter().all(|s| (s.offset - 0.01).abs() < 1e-6));
    }

    #[test]
    fn radial_and_conic() {
        assert_eq!(
            radial("circle at 0% 0%", 30.0, 40.0),
            ((0.0, 0.0), (50.0, 50.0))
        );
        assert_eq!(
            radial("closest-side at right top", 30.0, 40.0).0,
            (30.0, 0.0)
        );
        assert_eq!(radial("20px 10px", 30.0, 40.0).1, (20.0, 10.0));
        let Some(Fill::Conic(c)) =
            Gradient::parse("conic-gradient(from 90deg, #f00 0% 25%, #00f 25% 100%)")
                .and_then(|g| g.fill(0.0, 0.0, 10.0, 10.0))
        else {
            panic!()
        };
        assert_eq!((c.color(0.1).r, c.color(0.3).b), (255, 255));
        let img = c.image((0.0, 0.0, 10.0, 10.0), 1.0).expect("image");
        let px = img.pixels().expect("pixels");
        // From the right, a quarter clockwise: the lower right is red.
        assert_eq!(&px[(8 * 10 + 8) * 4..][..4], [255, 0, 0, 255]);
        assert_eq!(&px[(10 + 8) * 4..][..4], [0, 0, 255, 255]);
        assert_eq!(Gradient::parse("url(a.png)"), None);
    }
}
