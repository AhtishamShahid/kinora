//! `<text>` of SVG drawings: its glyphs take its place as shapes, set in the fonts of the slide.

use std::collections::HashMap;
use std::fmt::Write as _;

use usvg::roxmltree::{Document, Node, ParsingOptions};

use crate::paint::Path;
use crate::raster::{GlyphCache, run_path};
use crate::text::{Extra, ShapedLine, TextStyle, transform_text};

/// What the names of elements with strokes of a fixed width start with.
pub(crate) const FIXED_STROKE: &str = "kinora-fixed-stroke-";
/// Characters of one drawing that are set.
const MOST_CHARACTERS: usize = 20_000;
/// Attributes that placed and set the text and mean nothing to its shapes.
const USED: &[&str] = &[
    "x", "y", "dx", "dy", "rotate", "textLength", "lengthAdjust", "font-family", "font-size",
    "font-weight", "font-style", "font-variation-settings", "letter-spacing", "word-spacing",
    "text-anchor", "dominant-baseline", "alignment-baseline", "text-transform",
];

/// Shapes a line of text.
pub(crate) type Shape<'a> = dyn FnMut(&str, &TextStyle<'_>) -> ShapedLine + 'a;

/// Markup that HTML allows and XML does not, put right.
#[must_use]
pub(crate) fn well_formed(markup: &str) -> String {
    let mut out = markup.replace("&nbsp;", "&#160;");
    let Some(at) = out.find("<svg").map(|p| p + "<svg".len()) else {
        return out;
    };
    let tag = out[at..].find('>').map_or("", |end| &out[at..at + end]);
    let mut missing = String::new();
    if !tag.contains("xmlns=") {
        missing.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    }
    if out.contains("xlink:") && !out.contains("xmlns:xlink") {
        missing.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
    }
    out.insert_str(at, &missing);
    mark_fixed_strokes(&out).unwrap_or(out)
}

/// Name the elements whose strokes are not scaled: usvg keeps names, but not this property.
fn mark_fixed_strokes(markup: &str) -> Option<String> {
    const FIXED: &str = "vector-effect=\"non-scaling-stroke\"";
    let mut pieces = markup.split(FIXED);
    let mut out = pieces.next()?.to_owned();
    for (k, piece) in pieces.enumerate() {
        let before = out.rfind('<').map_or("", |at| &out[at..]);
        let after = piece.split('>').next().unwrap_or("");
        if !before.contains(" id=") && !after.contains(" id=") {
            let _ = write!(out, "id=\"{FIXED_STROKE}{k}\"");
        }
        out.push_str(piece);
    }
    Some(out)
}

/// `markup` with its texts as shapes; pictures of colour glyphs are added to `images`.
pub(crate) fn outlined(
    markup: &str,
    size: Option<(f32, f32)>,
    images: &mut HashMap<String, Vec<u8>>,
    shape: &mut Shape<'_>,
) -> Option<String> {
    if !markup.contains("<text") || crate::svg::too_deep(markup) {
        return None;
    }
    let options = ParsingOptions {
        allow_dtd: false,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(markup, options).ok()?;
    let mut setter = Setter {
        size,
        images,
        shape,
        glyphs: GlyphCache::default(),
        left: MOST_CHARACTERS,
    };
    let mut out = String::with_capacity(markup.len() * 2);
    let mut done = 0;
    for node in doc.descendants().filter(|n| n.has_tag_name("text")) {
        let range = node.range();
        // Not one inside another.
        if range.start < done {
            continue;
        }
        out.push_str(&markup[done..range.start]);
        setter.text(node, &mut out);
        done = range.end;
    }
    out.push_str(&markup[done..]);
    Some(out)
}

/// The value of a property at `node`, from its `style` or its attributes.
fn own<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    let style = node.attribute("style").and_then(|style| {
        style
            .rsplit(';')
            .filter_map(|d| d.split_once(':'))
            .find(|(n, _)| n.trim() == name)
            .map(|(_, v)| v.trim())
    });
    style
        .or_else(|| node.attribute(name).map(str::trim))
        .filter(|v| *v != "inherit")
}

/// The same for an inherited property.
fn inherited<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.ancestors().find_map(|n| own(n, name))
}

fn font_size(node: Node<'_, '_>) -> f32 {
    let mut factor = 1.0;
    for n in node.ancestors() {
        let Some(v) = own(n, "font-size") else {
            continue;
        };
        let number = |unit: &str| v.strip_suffix(unit).and_then(|v| v.trim().parse::<f32>().ok());
        if let Some(em) = number("rem") {
            return factor * em * 16.0;
        } else if let Some(em) = number("em") {
            factor *= em;
        } else if let Some(percent) = number("%") {
            factor *= percent / 100.0;
        } else if let Some(px) = number("px").or_else(|| v.parse().ok()) {
            return factor * px;
        } else {
            break;
        }
    }
    factor * 16.0
}

/// Lengths of a list attribute; `whole` is what percentages are of.
fn lengths(node: Node<'_, '_>, name: &str, whole: f32) -> Vec<f32> {
    let Some(v) = node.attribute(name) else {
        return Vec::new();
    };
    let em = |v: &str| {
        let n: f32 = v.strip_suffix("em")?.parse().ok()?;
        Some(n * font_size(node))
    };
    v.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .map(|t| crate::shapes::length(t, whole).or_else(|| em(t)).unwrap_or(0.0))
        .collect()
}

/// A character of a text with where it is put.
struct Placed<'a, 'd> {
    c: char,
    node: Node<'a, 'd>,
    x: Option<f32>,
    y: Option<f32>,
    dx: f32,
    dy: f32,
}

/// Characters set together.
struct Run<'a, 'd> {
    node: Node<'a, 'd>,
    line: ShapedLine,
    x: f32,
    y: f32,
    size: f32,
}

struct Setter<'a, 's> {
    size: Option<(f32, f32)>,
    images: &'a mut HashMap<String, Vec<u8>>,
    shape: &'a mut Shape<'s>,
    glyphs: GlyphCache,
    /// Characters that may still be set.
    left: usize,
}

impl Setter<'_, '_> {
    /// Size of the viewport `node` is in, in user units.
    fn viewport(&self, node: Node<'_, '_>) -> (f32, f32) {
        let svg = node.ancestors().find(|n| n.has_tag_name("svg"));
        let view = svg.and_then(|n| n.attribute("viewBox")).map(|v| {
            v.split(|c: char| c == ',' || c.is_whitespace())
                .filter_map(|t| t.parse::<f32>().ok())
                .collect::<Vec<_>>()
        });
        if let Some([_, _, w, h]) = view.as_deref() {
            return (*w, *h);
        }
        let own = |name: &str| {
            svg.and_then(|n| n.attribute(name))
                .and_then(|v| crate::shapes::length(v, 0.0))
                .filter(|v| *v > 0.0)
        };
        let (w, h) = self.size.unwrap_or((100.0, 100.0));
        if svg.is_some_and(|n| n.parent().is_some_and(|p| p.is_root())) && self.size.is_some() {
            return (w, h);
        }
        (own("width").unwrap_or(w), own("height").unwrap_or(h))
    }

    fn collect<'a, 'd>(&mut self, node: Node<'a, 'd>, out: &mut Vec<Placed<'a, 'd>>) {
        let start = out.len();
        for child in node.children() {
            if child.is_text() {
                let preserve = inherited(node, "white-space").is_some_and(|v| v.starts_with("pre"))
                    || node
                        .ancestors()
                        .find_map(|n| {
                            n.attribute(("http://www.w3.org/XML/1998/namespace", "space"))
                        })
                        == Some("preserve");
                let transform = inherited(node, "text-transform").unwrap_or("none");
                for c in transform_text(child.text().unwrap_or(""), transform).chars() {
                    let c = if matches!(c, '\n' | '\t' | '\r') { ' ' } else { c };
                    let after_space = out.last().is_none_or(|p| p.c == ' ');
                    if c == ' ' && after_space && !preserve || self.left == 0 {
                        continue;
                    }
                    self.left -= 1;
                    out.push(Placed {
                        c,
                        node,
                        x: None,
                        y: None,
                        dx: 0.0,
                        dy: 0.0,
                    });
                }
            } else if child.has_tag_name("tspan") || child.has_tag_name("a") {
                self.collect(child, out);
            }
        }
        let (w, h) = self.viewport(node);
        let chars = out.get_mut(start..).unwrap_or_default();
        for (p, x) in chars.iter_mut().zip(lengths(node, "x", w)) {
            p.x = p.x.or(Some(x));
        }
        for (p, y) in chars.iter_mut().zip(lengths(node, "y", h)) {
            p.y = p.y.or(Some(y));
        }
        for (p, dx) in chars.iter_mut().zip(lengths(node, "dx", w)) {
            p.dx += dx;
        }
        for (p, dy) in chars.iter_mut().zip(lengths(node, "dy", h)) {
            p.dy += dy;
        }
    }

    /// Shape a run; returns it with the room of the spaces in front and its whole advance.
    fn set(&mut self, node: Node<'_, '_>, text: &str) -> (ShapedLine, f32, f32) {
        let spacing = |name: &str| {
            inherited(node, name)
                .and_then(|v| {
                    crate::shapes::length(v, 0.0).or_else(|| {
                        Some(v.strip_suffix("em")?.parse::<f32>().ok()? * font_size(node))
                    })
                })
                .unwrap_or(0.0)
        };
        let family = inherited(node, "font-family").unwrap_or("sans-serif");
        let style = TextStyle {
            family,
            size: font_size(node),
            weight: match inherited(node, "font-weight") {
                Some("bold" | "bolder") => 700.0,
                Some(v) => v.parse().unwrap_or(400.0),
                None => 400.0,
            },
            italic: inherited(node, "font-style").is_some_and(|v| v != "normal"),
            letter_spacing: spacing("letter-spacing"),
            word_spacing: spacing("word-spacing"),
            rtl: inherited(node, "direction") == Some("rtl"),
            tabular: inherited(node, "font-variant-numeric").is_some_and(|v| v.contains("tabular")),
            extra: Extra {
                settings: inherited(node, "font-variation-settings").unwrap_or(""),
                ..Extra::default()
            },
        };
        let core = text.trim_matches(' ');
        let line = (self.shape)(core, &style);
        if core.len() == text.len() {
            let advance = line.advance;
            return (line, 0.0, advance);
        }
        let space = (self.shape)(" ", &style).advance;
        let in_front = text.len() - text.trim_start_matches(' ').len();
        let around = (text.len() - core.len()) as f32 * space;
        let advance = line.advance + around;
        (line, in_front as f32 * space, advance)
    }

    /// Write the shapes of a `<text>`.
    fn text(&mut self, text: Node<'_, '_>, out: &mut String) {
        let mut chars = Vec::new();
        self.collect(text, &mut chars);
        while chars.last().is_some_and(|p| p.c == ' ') {
            chars.pop();
        }
        let mut runs: Vec<Run<'_, '_>> = Vec::new();
        let (mut x, mut y) = (0.0, 0.0);
        // The runs since the last position, which are anchored together.
        let (mut first, mut from) = (0, 0.0);
        let mut k = 0;
        while k < chars.len() {
            let start = &chars[k];
            let node = start.node;
            if start.x.is_some() || start.y.is_some() {
                anchor(&mut runs[first..], x - from);
                (x, y) = (start.x.unwrap_or(x), start.y.unwrap_or(y));
                (first, from) = (runs.len(), x);
            }
            x += start.dx;
            y += start.dy;
            let same = |p: &&Placed<'_, '_>| {
                p.node == node && p.x.is_none() && p.y.is_none() && p.dx == 0.0 && p.dy == 0.0
            };
            let more = chars[k + 1..].iter().take_while(same).count();
            let word: String = chars[k..=k + more].iter().map(|p| p.c).collect();
            let (line, in_front, advance) = self.set(node, &word);
            runs.push(Run {
                node,
                y: y + baseline(node, &line),
                line,
                x: x + in_front,
                size: font_size(node),
            });
            x += advance;
            k += more + 1;
        }
        anchor(&mut runs[first..], x - from);
        open(text, out);
        for run in &runs {
            let around: Vec<Node<'_, '_>> =
                run.node.ancestors().take_while(|n| *n != text).collect();
            for n in around.iter().rev() {
                open(*n, out);
            }
            self.glyphs(run, out);
            for _ in &around {
                out.push_str("</g>");
            }
        }
        out.push_str("</g>");
    }

    fn glyphs(&mut self, run: &Run<'_, '_>, out: &mut String) {
        for r in &run.line.runs {
            if let Some(pictures) = crate::effects::bitmap_glyphs(r) {
                for (image, [x, y, w, h]) in pictures {
                    let Some((bytes, _)) = image.encoded() else {
                        continue;
                    };
                    let name = format!("glyph-{}", image.id);
                    let (x, y) = (run.x + x, run.y + y);
                    let _ = write!(
                        out,
                        "<image href=\"{name}\" x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\"/>"
                    );
                    self.images.insert(name, bytes.to_vec());
                }
            } else if let Some(path) = run_path(&mut self.glyphs, r) {
                out.push_str("<path d=\"");
                write_path(&path, run.x, run.y, run.size, out);
                out.push('"');
                if r.embolden > 0.0 && inherited(run.node, "stroke").is_none_or(|s| s == "none") {
                    let fill = inherited(run.node, "fill").unwrap_or("black");
                    let _ = write!(
                        out,
                        " stroke=\"{}\" stroke-width=\"{}\"",
                        escaped(fill),
                        r.embolden
                    );
                }
                out.push_str("/>");
            }
        }
    }
}

/// Move runs that begin at their anchor and are `width` wide together.
fn anchor(runs: &mut [Run<'_, '_>], width: f32) {
    let Some(node) = runs.first().map(|r| r.node) else {
        return;
    };
    let rtl = inherited(node, "direction") == Some("rtl");
    let by = match inherited(node, "text-anchor") {
        Some("middle") => width / 2.0,
        Some("end") if !rtl => width,
        Some("end") => 0.0,
        _ if rtl => width,
        _ => 0.0,
    };
    for r in runs {
        r.x -= by;
    }
}

/// How far below its position the alphabetic baseline of a run is.
fn baseline(node: Node<'_, '_>, line: &ShapedLine) -> f32 {
    let (ascent, descent) = (line.ascent, line.descent);
    let v = own(node, "alignment-baseline").or_else(|| inherited(node, "dominant-baseline"));
    match v {
        Some("middle") => line.x_height / 2.0,
        Some("central") => (ascent - descent) / 2.0,
        Some("hanging") => ascent * 0.8,
        Some("mathematical") => ascent / 2.0,
        Some("text-before-edge" | "before-edge" | "text-top") => ascent,
        Some("ideographic" | "text-after-edge" | "after-edge" | "text-bottom") => -descent,
        _ => 0.0,
    }
}

fn escaped(v: &str) -> String {
    v.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

/// Start a group that styles its contents like `node`.
fn open(node: Node<'_, '_>, out: &mut String) {
    out.push_str("<g");
    for a in node.attributes().filter(|a| a.namespace().is_none() && !USED.contains(&a.name())) {
        let _ = write!(out, " {}=\"{}\"", a.name(), escaped(a.value()));
    }
    out.push('>');
}

fn write_path(path: &Path, dx: f32, dy: f32, size: f32, out: &mut String) {
    use tiny_skia::PathSegment as S;
    // A thousandth of the font size or less.
    let digits = if size >= 10.0 { 2 } else if size >= 1.0 { 3 } else { 6 };
    for segment in path.segments() {
        let (letter, points): (char, &[tiny_skia::Point]) = match &segment {
            S::MoveTo(p) => ('M', &[*p]),
            S::LineTo(p) => ('L', &[*p]),
            S::QuadTo(a, p) => ('Q', &[*a, *p]),
            S::CubicTo(a, b, p) => ('C', &[*a, *b, *p]),
            S::Close => ('Z', &[]),
        };
        out.push(letter);
        for p in points {
            let _ = write!(out, "{:.digits$} {:.digits$} ", p.x + dx, p.y + dy);
        }
    }
}
