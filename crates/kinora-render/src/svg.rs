//! SVG drawing: `usvg` parses and normalises the markup (CSS, `use`, units, gradients in
//! user space); this module walks the tree onto a [`Canvas`]. usvg is built without fonts, so
//! `<text>` has to be made shapes before ([`crate::svgtext`]).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use crate::image::{Decoded, decode};
use crate::paint::{
    Canvas, Color, FillRule, Image, LineCap, LineJoin, Paint, Path, PathBuilder, Spread, Stop,
    StrokeStyle, Transform,
};

/// Parse SVG markup. When `size` is given, the root's `width`/`height` are replaced by it
/// (the box the SVG is laid out in), so `viewBox` and `preserveAspectRatio` map into that box.
/// `images` are the pictures it links to, by reference; others are not looked for.
#[must_use]
pub fn parse<S: std::hash::BuildHasher + Sync>(
    markup: &str,
    size: Option<(f32, f32)>,
    images: &HashMap<String, Vec<u8>, S>,
) -> Option<usvg::Tree> {
    if too_deep(markup) {
        return None;
    }
    let text = match size {
        Some((w, h)) => set_root_size(markup, w, h),
        None => markup.to_owned(),
    };
    let opt = usvg::Options::default();
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_string: Box::new(|href, _, _| image_kind(images.get(href)?)),
            ..usvg::ImageHrefResolver::default()
        },
    };
    usvg::Tree::from_str(&text, &opt, &resolvers).ok()
}

/// Elements in elements that are drawn: reading, converting and drawing a picture each take stack for
/// every level.
const MAX_DEPTH: usize = 100;

/// Whether the elements of `markup` are nested too deep to be read.
pub(crate) fn too_deep(markup: &str) -> bool {
    let mut depth = 0usize;
    let mut rest = markup;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        // Text in these is no markup.
        if let Some(end) = [("!--", "-->"), ("![CDATA[", "]]>")].iter().find_map(|(from, to)| rest.starts_with(from).then_some(to)) {
            rest = rest.find(end).map_or("", |at| &rest[at..]);
            continue;
        }
        if rest.starts_with('/') {
            depth = depth.saturating_sub(1);
            continue;
        }
        if !rest.starts_with(['!', '?']) {
            let mut quote = None;
            let end = rest.find(|c| match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                    false
                }
                None => {
                    if matches!(c, '"' | '\'') {
                        quote = Some(c);
                    }
                    c == '>'
                }
            });
            let Some(end) = end else { return false };
            if !rest[..end].ends_with('/') {
                depth += 1;
                if depth > MAX_DEPTH {
                    return true;
                }
            }
            rest = &rest[end..];
        }
    }
    false
}

fn image_kind(bytes: &[u8]) -> Option<usvg::ImageKind> {
    let kind = match bytes {
        [0x89, b'P', b'N', b'G', ..] => usvg::ImageKind::PNG,
        [0xff, 0xd8, ..] => usvg::ImageKind::JPEG,
        [b'G', b'I', b'F', ..] => usvg::ImageKind::GIF,
        [b'R', b'I', b'F', b'F', ..] => usvg::ImageKind::WEBP,
        _ => return None,
    };
    Some(kind(Arc::new(bytes.to_vec())))
}

fn set_root_size(markup: &str, w: f32, h: f32) -> String {
    let Some(start) = markup.find("<svg") else {
        return markup.to_owned();
    };
    let Some(end_rel) = markup[start..].find('>') else {
        return markup.to_owned();
    };
    let end = start + end_rel;
    let tag = &markup[start..end];
    let mut out_tag = String::with_capacity(tag.len() + 40);
    // Drop existing width/height attributes (outside quotes).
    let bytes = tag.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &tag[i..];
        let is_attr = |name: &str| {
            rest.starts_with(name)
                && i > 0
                && bytes[i - 1].is_ascii_whitespace()
                && rest[name.len()..].trim_start().starts_with('=')
        };
        if is_attr("width") || is_attr("height") {
            let eq = rest.find('=').unwrap_or(0);
            let after = rest[eq + 1..].trim_start();
            let skip_ws = rest[eq + 1..].len() - after.len();
            let q = after.chars().next().unwrap_or('"');
            if q == '"' || q == '\'' {
                if let Some(close) = after[1..].find(q) {
                    i += eq + 1 + skip_ws + 1 + close + 1;
                    continue;
                }
            } else {
                let len = after
                    .find(|c: char| c.is_whitespace() || c == '/')
                    .unwrap_or(after.len());
                i += eq + 1 + skip_ws + len;
                continue;
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        out_tag.push(c);
        i += c.len_utf8();
    }
    let self_closing = out_tag.ends_with('/');
    if self_closing {
        out_tag.pop();
    }
    let mut out = String::with_capacity(markup.len() + 40);
    out.push_str(&markup[..start]);
    out.push_str(&out_tag);
    let _ = write!(out, " width=\"{w}\" height=\"{h}\"");
    if self_closing {
        out.push('/');
    }
    out.push_str(&markup[end..]);
    out
}

/// Draw a tree with its origin at `(0, 0)`, scaled from `tree.size()` to `(w, h)`.
/// `recolor` replaces every paint with one colour (CSS `mask-image` icons painted with the
/// element's background).
pub fn draw(canvas: &mut dyn Canvas, tree: &usvg::Tree, w: f32, h: f32, recolor: Option<Color>) {
    let size = tree.size();
    let (sx, sy) = (w / size.width(), h / size.height());
    if !sx.is_finite() || !sy.is_finite() {
        return;
    }
    canvas.push_transform(Transform::from_scale(sx, sy));
    draw_group(canvas, tree.root(), recolor, true);
    canvas.pop();
}

fn draw_group(canvas: &mut dyn Canvas, g: &usvg::Group, recolor: Option<Color>, root: bool) {
    let mut pushes = 0;
    if !root {
        let t = g.transform();
        if !t.is_identity() {
            canvas.push_transform(t);
            pushes += 1;
        }
    }
    let mut clip = g.clip_path();
    while let Some(cp) = clip {
        let Some((path, rule)) = clip_path(cp) else {
            // A clip without a shape leaves nothing.
            for _ in 0..pushes {
                canvas.pop();
            }
            return;
        };
        canvas.push_clip(&path, rule);
        pushes += 1;
        clip = cp.clip_path();
    }
    let op = g.opacity().get();
    if op < 1.0 {
        canvas.push_opacity(op);
        pushes += 1;
    }
    let blend = g.blend_mode().to_string();
    if blend != "normal" {
        canvas.push_blend(&blend);
        pushes += 1;
    }
    if g.mask().is_none() && g.filters().is_empty() {
        draw_children(canvas, g, recolor);
    } else {
        crate::svgeffects::draw_filtered(canvas, g, recolor);
    }
    for _ in 0..pushes {
        canvas.pop();
    }
}

pub(crate) fn draw_children(canvas: &mut dyn Canvas, g: &usvg::Group, recolor: Option<Color>) {
    for node in g.children() {
        match node {
            usvg::Node::Group(c) => draw_group(canvas, c, recolor, false),
            usvg::Node::Path(p) => draw_path(canvas, p, recolor),
            usvg::Node::Image(i) => draw_image(canvas, i, recolor),
            usvg::Node::Text(_) => {}
        }
    }
}

fn clip_path(cp: &usvg::ClipPath) -> Option<(Path, FillRule)> {
    let mut pb = PathBuilder::new();
    let mut even_odd = false;
    collect_paths(cp.root(), cp.transform(), &mut pb, &mut even_odd);
    let rule = if even_odd { FillRule::EvenOdd } else { FillRule::Winding };
    Some((pb.finish()?, rule))
}

fn collect_paths(g: &usvg::Group, t: Transform, pb: &mut PathBuilder, even_odd: &mut bool) {
    for node in g.children() {
        match node {
            usvg::Node::Group(c) => collect_paths(c, t.pre_concat(c.transform()), pb, even_odd),
            usvg::Node::Path(p) => {
                *even_odd |= p.fill().is_some_and(|f| f.rule() == usvg::FillRule::EvenOdd);
                if let Some(path) = p.data().clone().transform(t) {
                    pb.push_path(&path);
                }
            }
            _ => {}
        }
    }
}

fn color(c: usvg::Color, opacity: f32) -> Color {
    Color {
        r: c.red,
        g: c.green,
        b: c.blue,
        a: opacity,
    }
}

fn spread(s: usvg::SpreadMethod) -> Spread {
    match s {
        usvg::SpreadMethod::Pad => Spread::Pad,
        usvg::SpreadMethod::Reflect => Spread::Reflect,
        usvg::SpreadMethod::Repeat => Spread::Repeat,
    }
}

fn stops(s: &[usvg::Stop], opacity: f32) -> Vec<Stop> {
    s.iter()
        .map(|s| Stop {
            offset: s.offset().get(),
            color: color(s.color(), s.opacity().get() * opacity),
        })
        .collect()
}

fn paint(p: &usvg::Paint, opacity: f32, recolor: Option<Color>) -> Paint {
    if let Some(c) = recolor {
        return Paint::Solid(c.with_alpha(opacity));
    }
    match p {
        usvg::Paint::Color(c) => Paint::Solid(color(*c, opacity)),
        usvg::Paint::LinearGradient(lg) => Paint::Linear {
            x1: lg.x1(),
            y1: lg.y1(),
            x2: lg.x2(),
            y2: lg.y2(),
            stops: stops(lg.stops(), opacity),
            spread: spread(lg.spread_method()),
            transform: lg.transform(),
        },
        usvg::Paint::RadialGradient(rg) => Paint::Radial {
            fx: rg.fx(),
            fy: rg.fy(),
            cx: rg.cx(),
            cy: rg.cy(),
            r: rg.r().get(),
            stops: stops(rg.stops(), opacity),
            spread: spread(rg.spread_method()),
            transform: rg.transform(),
        },
        // Drawn by `svgeffects`.
        usvg::Paint::Pattern(_) => Paint::Solid(Color::TRANSPARENT),
    }
}

fn draw_path(canvas: &mut dyn Canvas, p: &usvg::Path, recolor: Option<Color>) {
    if !p.is_visible() {
        return;
    }
    let data = p.data();
    let fill = |canvas: &mut dyn Canvas| {
        if let Some(f) = p.fill() {
            let rule = match f.rule() {
                usvg::FillRule::NonZero => FillRule::Winding,
                usvg::FillRule::EvenOdd => FillRule::EvenOdd,
            };
            match f.paint() {
                usvg::Paint::Pattern(pattern) if recolor.is_none() => {
                    crate::svgeffects::fill_pattern(canvas, data, rule, pattern, f.opacity().get());
                }
                other => canvas.fill_path(data, &paint(other, f.opacity().get(), recolor), rule),
            }
        }
    };
    let stroke = |canvas: &mut dyn Canvas| {
        if let Some(s) = p.stroke() {
            let style = StrokeStyle {
                width: s.width().get(),
                cap: match s.linecap() {
                    usvg::LineCap::Butt => LineCap::Butt,
                    usvg::LineCap::Round => LineCap::Round,
                    usvg::LineCap::Square => LineCap::Square,
                },
                join: match s.linejoin() {
                    usvg::LineJoin::Round => LineJoin::Round,
                    usvg::LineJoin::Bevel => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                },
                miter_limit: s.miterlimit().get(),
                dash: s.dasharray().map(|d| (d.to_vec(), s.dashoffset())),
            };
            match s.paint() {
                usvg::Paint::Pattern(pattern) if recolor.is_none() => {
                    if let Some(outline) = crate::svgeffects::outline(data, &style) {
                        let rule = FillRule::Winding;
                        crate::svgeffects::fill_pattern(canvas, &outline, rule, pattern, s.opacity().get());
                    }
                }
                other => {
                    let paint = paint(other, s.opacity().get(), recolor);
                    let ts = p.abs_transform();
                    let fixed = p.id().starts_with(crate::svgtext::FIXED_STROKE);
                    match (ts.invert(), data.clone().transform(ts)) {
                        (Some(back), Some(outer)) if fixed => {
                            canvas.push_transform(back);
                            canvas.stroke_path(&outer, &crate::scene::transform_paint(&paint, ts), &style);
                            canvas.pop();
                        }
                        _ => canvas.stroke_path(data, &paint, &style),
                    }
                }
            }
        }
    };
    match p.paint_order() {
        usvg::PaintOrder::FillAndStroke => {
            fill(canvas);
            stroke(canvas);
        }
        usvg::PaintOrder::StrokeAndFill => {
            stroke(canvas);
            fill(canvas);
        }
    }
}

fn draw_image(canvas: &mut dyn Canvas, img: &usvg::Image, recolor: Option<Color>) {
    if !img.is_visible() {
        return;
    }
    let size = img.size();
    match img.kind() {
        usvg::ImageKind::SVG(tree) => draw(canvas, tree, size.width(), size.height(), recolor),
        usvg::ImageKind::PNG(b)
        | usvg::ImageKind::JPEG(b)
        | usvg::ImageKind::GIF(b)
        | usvg::ImageKind::WEBP(b) => {
            if let Some(Decoded::Raster(image)) = decode(Arc::unwrap_or_clone(b.clone())) {
                draw_raster(canvas, &image, size.width(), size.height());
            }
        }
    }
}

fn draw_raster(canvas: &mut dyn Canvas, image: &Image, w: f32, h: f32) {
    canvas.draw_image(image, w, h);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_size_replaced() {
        let s = set_root_size(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height='24' viewBox="0 0 24 24"><path/></svg>"#,
            48.0,
            30.0,
        );
        assert_eq!(
            s,
            r#"<svg xmlns="http://www.w3.org/2000/svg"   viewBox="0 0 24 24" width="48" height="30"><path/></svg>"#
        );
        let t = parse(&s, None, &HashMap::new()).expect("tree");
        assert!((t.size().width() - 48.0).abs() < 1e-3);
    }
}
