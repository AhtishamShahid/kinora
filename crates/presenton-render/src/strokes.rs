//! Lines beside the borders: outlines, the rules between columns and stroked text.

use presenton_export::snapshot::{COLUMN_RULES, Node};

use crate::paint::{
    Canvas, Color, FillRule, GlyphRun, LineJoin, Paint, Path, PathBuilder, Radii, StrokeStyle, Transform, rect_path,
};
use crate::raster::{GlyphCache, run_path};
use crate::scene::{Geom, color, dashes, px, ring_with_styles};
use crate::text::{ShapedLine, spreads};

/// `outline` with `outline-offset` around the border box `g`.
pub(crate) fn outline(canvas: &mut dyn Canvas, n: &Node, g: &Geom) {
    let style = n.style("outline-style");
    let w = px(n.style("outline-width"));
    if matches!(style, "none" | "hidden") || w <= 0.0 {
        return;
    }
    let Some(c) = color(n.style("outline-color")).filter(|c| !c.is_transparent()) else {
        return;
    };
    // An offset inwards stops where the outline meets itself.
    let offset = px(n.style("outline-offset")).max(-(g.w.min(g.h) / 2.0));
    let out = offset + w;
    let radii = g.constrained_radii().map(|c| if c[0] > 0.0 && c[1] > 0.0 { c.map(|r| (r + out).max(0.0)) } else { [0.0; 2] });
    let ring = Geom {
        w: (g.w + 2.0 * out).max(2.0 * w),
        h: (g.h + 2.0 * out).max(2.0 * w),
        border: [w; 4],
        padding: [0.0; 4],
        radii,
    };
    canvas.push_transform(Transform::from_translate(-out, -out));
    ring_with_styles(canvas, &ring, &[Some(c); 4], &[if style == "auto" { "solid" } else { style }; 4]);
    canvas.pop();
}

/// Radii of a rounded box `by` larger (or smaller) on every side: sharp corners stay sharp, and
/// small radii grow less (css-backgrounds-3, `box-shadow` spread).
pub(crate) fn grown(r: &Radii, by: f32) -> Radii {
    r.map(|c| {
        if c[0] <= 0.0 || c[1] <= 0.0 {
            return [0.0, 0.0];
        }
        c.map(|r| {
            let share = if by > 0.0 && r < by { 1.0 + (r / by - 1.0).powi(3) } else { 1.0 };
            (r + by * share).max(0.0)
        })
    })
}

/// `column-rule` of a multi-column box.
pub(crate) fn column_rules(canvas: &mut dyn Canvas, n: &Node) {
    let rules = n.style(COLUMN_RULES);
    let (style, width) = (n.style("column-rule-style"), px(match n.style("column-rule-width") {
        "" => "3px",
        width => width,
    }));
    if rules.is_empty() || width <= 0.0 {
        return;
    }
    let Some(c) = color(n.style("column-rule-color")).filter(|c| !c.is_transparent()) else {
        return;
    };
    let paint = Paint::Solid(c);
    for rule in rules.split(',') {
        let v: Vec<f32> = rule.split_whitespace().filter_map(|v| v.parse().ok()).collect();
        let [x, y, h] = v[..] else { continue };
        let left = (x - width / 2.0).round();
        let mut strip = |from: f32, to: f32| {
            if let Some(p) = rect_path(left + from, y, to - from, h) {
                canvas.fill_path(&p, &paint, FillRule::Winding);
            }
        };
        match style {
            "dashed" | "dotted" => {
                let mut pb = PathBuilder::new();
                pb.move_to(left + width / 2.0, y);
                pb.line_to(left + width / 2.0, y + h);
                if let Some(p) = pb.finish() {
                    canvas.stroke_path(&p, &paint, &dashes(style, width, h, false));
                }
            }
            "double" if width >= 3.0 => {
                let third = (width / 3.0).round();
                strip(0.0, third);
                strip(width - third, width);
            }
            _ => strip(0.0, width),
        }
    }
}

/// `-webkit-text-stroke`: width and colour, if there is any.
pub(crate) fn text_stroke(n: &Node) -> Option<(f32, Color)> {
    let w = px(n.style("-webkit-text-stroke-width"));
    if w <= 0.0 {
        return None;
    }
    let c = color(n.style("-webkit-text-stroke-color")).or_else(|| color(n.style("color")))?;
    (!c.is_transparent()).then_some((w, c))
}

/// Stroke the outlines of a line's glyphs.
pub(crate) fn stroke_glyphs(canvas: &mut dyn Canvas, run: &GlyphRun, width: f32, paint: &Paint) {
    let style = StrokeStyle { join: LineJoin::Miter, ..StrokeStyle::new(width) };
    let mut glyphs = GlyphCache::default();
    if let Some(path) = run_path(&mut glyphs, run) {
        canvas.stroke_path(&path, paint, &style);
    }
}

/// `text-decoration` of one element, for all text in line with it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Decoration<'a> {
    line: &'a str,
    style: &'a str,
    color: Option<Color>,
    thickness: &'a str,
    offset: &'a str,
    skip_ink: bool,
    font_size: f32,
}

impl<'a> Decoration<'a> {
    pub fn of(n: &'a Node) -> Option<Self> {
        let line = n.style("text-decoration-line");
        (!matches!(line, "" | "none")).then(|| Self {
            line,
            style: n.style("text-decoration-style"),
            color: color(n.style("text-decoration-color")),
            thickness: n.style("text-decoration-thickness"),
            offset: n.style("text-underline-offset"),
            skip_ink: n.style("text-decoration-skip-ink") != "none",
            font_size: px(n.style("font-size")),
        })
    }

    fn thickness(&self, shaped: &ShapedLine) -> f32 {
        match self.thickness {
            "" | "auto" => self.font_size / 10.0,
            "from-font" => shaped.underline_size,
            v => crate::shapes::length(v, self.font_size).map_or(1.0, f32::round),
        }
        .max(1.0)
    }
}

/// Draw the lines of `decorations` that go under the text (`over`: those that go over it), in
/// the coordinates of the line, whose baseline is `frac` px below a whole pixel.
pub(crate) fn decorate(
    canvas: &mut dyn Canvas,
    shaped: &ShapedLine,
    decorations: &[Decoration<'_>],
    text: &Paint,
    frac: f32,
    over: bool,
) {
    let ascent = shaped.ascent.round();
    for d in decorations {
        let t = d.thickness(shaped);
        let paint = d.color.map_or_else(|| text.clone(), Paint::Solid);
        let second = if d.style == "double" { t + 1.0 } else { 0.0 };
        // Where each line and the second one of a double line start.
        let mut tops = Vec::new();
        if over {
            if d.line.contains("line-through") {
                let y = ascent * 2.0 / 3.0 - ascent - t / 2.0;
                tops.push((y - (second / 2.0).floor(), second));
            }
        } else {
            if d.line.contains("underline") {
                let gap = crate::shapes::length(d.offset, d.font_size)
                    .map_or_else(|| (t / 2.0).ceil().max(1.0), f32::round);
                tops.push((gap, second));
            }
            if d.line.contains("overline") {
                tops.push((-ascent - t.floor(), -second));
            }
        }
        for (top, second) in tops {
            let at = |y: f32| (y + frac + 0.5).floor() - frac;
            let gaps = if over || !d.skip_ink {
                Vec::new()
            } else {
                let wave = if d.style == "wavy" { 2.0 * t + 1.0 } else { 0.0 };
                let (low, high) = (top.min(top + second), top.max(top + second) + t + wave);
                inked(shaped, low, high, t.min(13.0))
            };
            for (from, to) in pieces(shaped.advance, &gaps) {
                let clipped = !gaps.is_empty();
                if clipped {
                    let Some(clip) = rect_path(from, top - 100.0 - t, to - from, 200.0 + 4.0 * t) else {
                        continue;
                    };
                    canvas.push_clip(&clip, FillRule::Winding);
                }
                let width = shaped.advance;
                line(canvas, d.style, width, at(top), t, &paint);
                if second != 0.0 {
                    line(canvas, "solid", width, at(top + second), t, &paint);
                }
                if clipped {
                    canvas.pop();
                }
            }
        }
    }
}

/// One line of a text decoration, from its upper edge `y` on.
fn line(canvas: &mut dyn Canvas, style: &str, width: f32, y: f32, t: f32, paint: &Paint) {
    let mut pb = PathBuilder::new();
    let stroke = match style {
        "dotted" | "dashed" => {
            let t = t.round();
            pb.move_to(0.0, y + t / 2.0);
            pb.line_to(width, y + t / 2.0);
            dashes(style, t, width, false)
        }
        "wavy" => {
            // As Blink draws it: one cubic a period, lower half first.
            let period = 1.0 + 2.0 * (2.0 * t + 0.5).round();
            let swing = 0.5 + (3.0 * t + 0.5).round();
            let middle = y + t + 1.0 + t / 2.0;
            let mut x = 0.0;
            pb.move_to(x, middle);
            // Text is as long as it is; periods are 3 px and more.
            while x < width.min(20_000.0) {
                let half = x + period / 2.0;
                pb.cubic_to(half, middle + swing, half, middle - swing, x + period, middle);
                x += period;
            }
            StrokeStyle::new(t)
        }
        _ => {
            if let Some(r) = rect_path(0.0, y, width, t.floor()) {
                canvas.fill_path(&r, paint, FillRule::Winding);
            }
            return;
        }
    };
    let (Some(path), Some(clip)) = (pb.finish(), rect_path(0.0, y - 100.0, width, 200.0)) else {
        return;
    };
    canvas.push_clip(&clip, FillRule::Winding);
    canvas.stroke_path(&path, paint, &stroke);
    canvas.pop();
}

/// What `gaps` (in order) leave of `0..width`.
fn pieces(width: f32, gaps: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let mut from = 0.0f32;
    for (a, b) in gaps.iter().copied().chain([(width, width)]) {
        if a > from + 0.5 {
            out.push((from, a));
        }
        from = from.max(b);
    }
    out
}

/// Where glyphs cross the band between `top` and `bottom`, each `more` wider on both sides.
fn inked(shaped: &ShapedLine, top: f32, bottom: f32, more: f32) -> Vec<(f32, f32)> {
    let mut cache = GlyphCache::default();
    let mut out = Vec::new();
    for run in &shaped.runs {
        for glyph in &run.glyphs {
            // Lines run through under ideographs.
            if run.text.get(glyph.text.clone()).is_some_and(|t| t.chars().any(spreads)) {
                continue;
            }
            let one = GlyphRun {
                glyphs: vec![glyph.clone()],
                ..run.clone()
            };
            let across = run_path(&mut cache, &one).and_then(|p| crossing(&p, top, bottom));
            out.extend(across.map(|(a, b)| (a - more, b + more)));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// The leftmost and rightmost point of an outline within a band.
fn crossing(path: &Path, top: f32, bottom: f32) -> Option<(f32, f32)> {
    let bounds = path.bounds();
    if bounds.bottom() <= top || bounds.top() >= bottom {
        return None;
    }
    let mut out: Option<(f32, f32)> = None;
    crate::scene::chords(path, |a, b| {
        let (low, high) = if a.y < b.y { (a, b) } else { (b, a) };
        if high.y <= top || low.y >= bottom {
            return;
        }
        let slope = if high.y > low.y { (high.x - low.x) / (high.y - low.y) } else { 0.0 };
        for x in [
            low.x + slope * (top - low.y).max(0.0),
            high.x - slope * (high.y - bottom).max(0.0),
        ] {
            let (l, r) = out.unwrap_or((x, x));
            out = Some((l.min(x), r.max(x)));
        }
    });
    out
}
