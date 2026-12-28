//! `clip-path` basic shapes, and lengths with `calc()`.

use presenton_export::mapper::css::{split_top, split_ws};

use crate::paint::{FillRule, Path, PathBuilder, ellipse_path, rrect_path};

/// Arithmetic nested deeper is not evaluated.
const DEEPEST: usize = 16;

/// A computed length, percentage of `basis` or `calc()`, in px. `None` if it is something else.
#[must_use]
pub fn length(v: &str, basis: f32) -> Option<f32> {
    let mut p = Calc {
        rest: v.trim(),
        basis,
    };
    let out = p.sum(0)?;
    (p.rest.trim().is_empty() && out.is_finite()).then_some(out)
}

struct Calc<'a> {
    rest: &'a str,
    basis: f32,
}

impl Calc<'_> {
    fn take(&mut self, token: &str) -> bool {
        let trimmed = self.rest.trim_start();
        let found = trimmed.strip_prefix(token);
        self.rest = found.unwrap_or(self.rest);
        found.is_some()
    }

    fn sum(&mut self, depth: usize) -> Option<f32> {
        let mut out = self.product(depth)?;
        loop {
            if self.take("+ ") {
                out += self.product(depth)?;
            } else if self.take("- ") {
                out -= self.product(depth)?;
            } else {
                return Some(out);
            }
        }
    }

    fn product(&mut self, depth: usize) -> Option<f32> {
        let mut out = self.value(depth)?;
        loop {
            if self.take("*") {
                out *= self.value(depth)?;
            } else if self.take("/") {
                out /= self.value(depth)?;
            } else {
                return Some(out);
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<f32> {
        if depth > DEEPEST {
            return None;
        }
        for (open, pick) in [
            ("calc(", None),
            ("(", None),
            ("min(", Some(f32::min as fn(f32, f32) -> f32)),
            ("max(", Some(f32::max)),
        ] {
            if self.take(open) {
                let mut out = self.sum(depth + 1)?;
                while let Some(pick) = pick.filter(|_| self.take(",")) {
                    out = pick(out, self.sum(depth + 1)?);
                }
                return self.take(")").then_some(out);
            }
        }
        if self.take("clamp(") {
            let low = self.sum(depth + 1)?;
            let value = self.take(",").then(|| self.sum(depth + 1))??;
            let high = self.take(",").then(|| self.sum(depth + 1))??;
            return self.take(")").then(|| value.min(high).max(low));
        }
        let s = self.rest.trim_start();
        let digits = s
            .char_indices()
            .find(|&(i, c)| {
                let sign = matches!(c, '-' | '+') && i == 0 || c == '-' && s[..i].ends_with(['e', 'E']);
                let exponent = matches!(c, 'e' | 'E') && s[i + 1..].starts_with(|c: char| c.is_ascii_digit() || c == '-');
                let of_number = c.is_ascii_digit() || c == '.' || sign || exponent;
                !of_number
            })
            .map_or(s.len(), |(i, _)| i);
        let n: f32 = s[..digits].parse().ok()?;
        self.rest = &s[digits..];
        let unit = self
            .rest
            .find(|c: char| !(c.is_ascii_alphabetic() || c == '%'))
            .unwrap_or(self.rest.len());
        let (unit, rest) = self.rest.split_at(unit);
        self.rest = rest;
        match unit {
            // Plain numbers are factors, or 0.
            "" | "px" => Some(n),
            "%" => Some(n / 100.0 * self.basis),
            _ => None,
        }
    }
}

/// What a `clip-path` leaves.
#[derive(Debug, Clone)]
pub enum Clip {
    Path(Path, FillRule),
    /// Nothing at all.
    Nothing,
}

/// The clip of a computed `clip-path` in a border box of `w`×`h`; `None` for `none` and for what
/// is not understood, which leaves the box whole.
#[must_use]
pub fn clip_path(v: &str, w: f32, h: f32) -> Option<Clip> {
    let v = v.trim();
    // `border-box` is the default reference box.
    let v = v
        .strip_suffix("border-box")
        .or_else(|| v.strip_prefix("border-box"))
        .unwrap_or(v)
        .trim();
    let (name, args) = v.strip_suffix(')')?.split_once('(')?;
    let args = args.trim();
    let mut rule = FillRule::Winding;
    let path = match name {
        "path" => {
            let mut d = args;
            for (word, r) in [
                ("nonzero", FillRule::Winding),
                ("evenodd", FillRule::EvenOdd),
            ] {
                if let Some(rest) = d.strip_prefix(word) {
                    rule = r;
                    d = rest.trim_start().trim_start_matches(',').trim_start();
                }
            }
            crate::scene::svg_path(d.trim_matches(['"', '\'']))
        }
        "inset" => inset(args, w, h)?,
        "rect" | "xywh" => rect(name == "rect", args, w, h)?,
        "circle" => ellipse(args, w, h, true)?,
        "ellipse" => ellipse(args, w, h, false)?,
        "polygon" => {
            let mut points = Vec::new();
            for (k, part) in split_top(args, ',').iter().enumerate() {
                match (k, *part) {
                    (0, "evenodd") => rule = FillRule::EvenOdd,
                    (0, "nonzero") => {}
                    _ => match split_ws(part).as_slice() {
                        [x, y] => points.push((length(x, w)?, length(y, h)?)),
                        _ => return None,
                    },
                }
            }
            let mut pb = PathBuilder::new();
            for (k, (x, y)) in points.iter().enumerate() {
                if k == 0 {
                    pb.move_to(*x, *y);
                } else {
                    pb.line_to(*x, *y);
                }
            }
            pb.close();
            pb.finish()
        }
        _ => return None,
    };
    Some(path.map_or(Clip::Nothing, |p| Clip::Path(p, rule)))
}

/// What is inside a shape; `None` when it is empty.
type Inside = Option<Path>;

/// Up to four values as top, right, bottom, left.
fn sides<'a>(v: &[&'a str]) -> Option<[&'a str; 4]> {
    Some(match *v {
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

fn round(v: Option<&str>, w: f32, h: f32) -> Option<crate::paint::Radii> {
    let Some(v) = v else { return Some([[0.0; 2]; 4]) };
    let (across, down) = v.split_once('/').unwrap_or((v, v));
    let (across, down) = (sides(&split_ws(across))?, sides(&split_ws(down))?);
    let mut out = [[0.0; 2]; 4];
    for (k, r) in out.iter_mut().enumerate() {
        *r = [length(across[k], w)?.max(0.0), length(down[k], h)?.max(0.0)];
    }
    Some(out)
}

fn split_round(args: &str) -> (&str, Option<&str>) {
    args.split_once("round")
        .map_or((args, None), |(a, b)| (a, Some(b)))
}

fn inset(args: &str, w: f32, h: f32) -> Option<Inside> {
    let (edges, corners) = split_round(args);
    let s = sides(&split_ws(edges))?;
    let (mut t, mut r) = (length(s[0], h)?, length(s[1], w)?);
    let (mut b, mut l) = (length(s[2], h)?, length(s[3], w)?);
    // Insets that meet shrink in proportion, to an empty shape.
    for (a, b, len) in [(&mut t, &mut b, h), (&mut l, &mut r, w)] {
        if *a + *b > len {
            (*a, *b) = (*a * len / (*a + *b), *b * len / (*a + *b));
        }
    }
    Some(rrect_path(l, t, w - l - r, h - t - b, &round(corners, w, h)?))
}

fn rect(edges: bool, args: &str, w: f32, h: f32) -> Option<Inside> {
    let (values, corners) = split_round(args);
    let v = split_ws(values);
    let [a, b, c, d] = v.as_slice() else { return None };
    let or = |v: &str, basis: f32, auto: f32| if v == "auto" { Some(auto) } else { length(v, basis) };
    let (x, y, rw, rh) = if edges {
        let (t, r, b, l) = (or(a, h, 0.0)?, or(b, w, w)?, or(c, h, h)?, or(d, w, 0.0)?);
        (l, t, r - l, b - t)
    } else {
        (length(a, w)?, length(b, h)?, length(c, w)?, length(d, h)?)
    };
    Some(rrect_path(x, y, rw, rh, &round(corners, w, h)?))
}

fn ellipse(args: &str, w: f32, h: f32, circle: bool) -> Option<Inside> {
    let words = split_ws(args);
    let at = words.iter().position(|t| *t == "at");
    let (radii, centre) = words.split_at(at.unwrap_or(words.len()));
    let (cx, cy) = position(centre.get(1..).unwrap_or_default(), w, h)?;
    let (near, far) = (|c: f32, len: f32| c.abs().min((len - c).abs()), |c: f32, len: f32| c.abs().max((len - c).abs()));
    let (nx, ny, fx, fy) = (near(cx, w), near(cy, h), far(cx, w), far(cy, h));
    let (rx, ry) = if circle {
        let r = match radii {
            [] | ["closest-side"] => nx.min(ny),
            ["farthest-side"] => fx.max(fy),
            [v] => length(v, (w.hypot(h)) / std::f32::consts::SQRT_2)?,
            _ => return None,
        };
        (r, r)
    } else {
        let one = |v: &str, basis: f32, near: f32, far: f32| match v {
            "closest-side" => Some(near),
            "farthest-side" => Some(far),
            v => length(v, basis),
        };
        match radii {
            [] => (nx, ny),
            [x, y] => (one(x, w, nx, fx)?, one(y, h, ny, fy)?),
            _ => return None,
        }
    };
    Some(if rx > 0.0 && ry > 0.0 { ellipse_path(cx, cy, rx, ry) } else { None })
}

/// `<position>`: a point in a box of `w`×`h`, or of what is `w`×`h` smaller than one.
pub(crate) fn position(v: &[&str], w: f32, h: f32) -> Option<(f32, f32)> {
    let one = |v: &str, len: f32| match v {
        "center" => Some(len / 2.0),
        "left" | "top" => Some(0.0),
        "right" | "bottom" => Some(len),
        v => length(v, len),
    };
    let vertical = |v: &str| matches!(v, "top" | "bottom");
    match v {
        [] => Some((w / 2.0, h / 2.0)),
        [y] if vertical(y) => Some((w / 2.0, one(y, h)?)),
        [x] => Some((one(x, w)?, h / 2.0)),
        [y, x] if vertical(y) || matches!(*x, "left" | "right") => Some((one(x, w)?, one(y, h)?)),
        [x, y] => Some((one(x, w)?, one(y, h)?)),
        // Three values: an offset goes with the keyword in front.
        [a, b, c] => match length(b, w) {
            Some(_) => position(&[a, b, c, "0px"], w, h),
            None => position(&[a, "0px", b, c], w, h),
        },
        [xe, xo, ye, yo] => {
            let from = |edge: &str, off: &str, len: f32| {
                let off = length(off, len)?;
                Some(if matches!(edge, "right" | "bottom") { len - off } else { off })
            };
            if vertical(xe) { Some((from(ye, yo, w)?, from(xe, xo, h)?)) } else { Some((from(xe, xo, w)?, from(ye, yo, h)?)) }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths() {
        assert_eq!(length("12.5px", 100.0), Some(12.5));
        assert_eq!(length("0", 100.0), Some(0.0));
        assert_eq!(length("calc(100% - 40px)", 100.0), Some(60.0));
        assert_eq!(length("calc(100% + -40px)", 100.0), Some(60.0));
        assert_eq!(length("calc((50% - 10px) * 2 / 4)", 100.0), Some(20.0));
        assert_eq!(length("max(10%, min(30px, 20%))", 100.0), Some(20.0));
        assert_eq!(length("clamp(10px, 50%, 20px)", 100.0), Some(20.0));
        for bad in ["", "auto", "1em", "calc(", "calc(1px", "calc(1px + )", "1px 2px", "calc(1px / 0)", "é"] {
            assert_eq!(length(bad, 100.0), None, "{bad}");
        }
        assert_eq!(length(&"(".repeat(100_000), 1.0), None);
    }

    fn bounds(v: &str) -> Option<[f32; 4]> {
        match clip_path(v, 200.0, 100.0)? {
            Clip::Path(p, _) => {
                let b = p.bounds();
                Some([b.left(), b.top(), b.right(), b.bottom()].map(|v| (v * 100.0).round() / 100.0))
            }
            Clip::Nothing => Some([0.0; 4]),
        }
    }

    #[test]
    fn shapes() {
        for (v, want) in [
            ("polygon(0 0, 100% 0, 100% calc(100% - 40px), 0 100%)", [0.0, 0.0, 200.0, 100.0]),
            ("polygon(evenodd, 10px 10%, calc(50% + 10px) 0, 0 50px) border-box", [0.0, 0.0, 110.0, 50.0]),
            ("inset(calc(10% + 5px) 20px)", [20.0, 15.0, 180.0, 85.0]),
            ("inset(10px 20% 30% 40px round calc(1% + 1px) 3px / 4px)", [40.0, 10.0, 160.0, 70.0]),
            ("inset(60% 0)", [0.0; 4]),
            ("circle(calc(10px + 5px) at calc(100% - 20px) 50%)", [165.0, 35.0, 195.0, 65.0]),
            ("circle()", [50.0, 0.0, 150.0, 100.0]),
            ("circle(at 30px 40px)", [0.0, 10.0, 60.0, 70.0]),
            ("circle(farthest-side at 0 0)", [-200.0, -200.0, 200.0, 200.0]),
            ("circle(0px)", [0.0; 4]),
            ("ellipse(25% 10px at right 10px top 20px)", [140.0, 10.0, 240.0, 30.0]),
            ("ellipse()", [0.0, 0.0, 200.0, 100.0]),
            ("rect(10px auto 50% 5%)", [10.0, 10.0, 200.0, 50.0]),
            ("xywh(10px 20px 50% 10% round 2px)", [10.0, 20.0, 110.0, 30.0]),
            ("path(\"M 0 0 L 10 0 L 0 10 Z\")", [0.0, 0.0, 10.0, 10.0]),
            ("path(evenodd, \"M 0 0 L 10 0 L 0 10 Z\")", [0.0, 0.0, 10.0, 10.0]),
        ] {
            assert_eq!(bounds(v), Some(want), "{v}");
        }
        // Not understood: whole, never gone.
        for v in ["none", "url(\"#c\")", "shape(from 0 0, line to 1em 1em)", "polygon(1em 1em, 2em 1em, 1em 3em)", "inset(1px 2px 3px 4px 5px)", "circle(1px 2px)", "x(", ")", ""] {
            assert!(clip_path(v, 200.0, 100.0).is_none(), "{v}");
        }
    }
}
