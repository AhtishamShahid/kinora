//! Shapes: autoshapes, connectors, pictures, graphic frames and groups.

use serde_json::{Map, Value, json};

use super::color::{self, Rgba};
use super::num::{j2, json as jnum, round2};
use super::xml::Node;
use super::{Converter, SlideCtx, geom, ph_of, put, text};

/// A shape's frame in output pixels plus its transform flags.
#[derive(Debug, Clone, Copy, Default)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Degrees.
    pub rot: f64,
    pub flip_h: bool,
    pub flip_v: bool,
    /// EMU frame (unscaled) for code that needs it.
    pub emu: (f64, f64, f64, f64),
}

/// Maps child EMU coordinates of a group to slide EMU coordinates.
#[derive(Debug, Clone, Copy)]
pub struct Xform {
    pub ox: f64,
    pub oy: f64,
    pub sx: f64,
    pub sy: f64,
    pub chx: f64,
    pub chy: f64,
    /// Subtracted after mapping (rotated groups lay children out relative to the group).
    pub base_x: f64,
    pub base_y: f64,
}

impl Default for Xform {
    fn default() -> Self {
        Self { ox: 0.0, oy: 0.0, sx: 1.0, sy: 1.0, chx: 0.0, chy: 0.0, base_x: 0.0, base_y: 0.0 }
    }
}

impl Xform {
    fn map(&self, x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
        (self.ox + (x - self.chx) * self.sx - self.base_x, self.oy + (y - self.chy) * self.sy - self.base_y, w * self.sx, h * self.sy)
    }
}

/// `a:xfrm` (or `p:xfrm`) of a shape's properties.
pub fn xfrm_of(shape: &Node) -> Option<&Node> {
    match shape.name.as_str() {
        "p:graphicFrame" => shape.child("p:xfrm"),
        "p:grpSp" => shape.at(&["p:grpSpPr", "a:xfrm"]),
        _ => shape.at(&["p:spPr", "a:xfrm"]),
    }
}

pub fn read_xfrm(x: &Node) -> (f64, f64, f64, f64) {
    let off = x.child("a:off");
    let ext = x.child("a:ext");
    (
        off.and_then(|o| o.attr_f64("x")).unwrap_or(0.0),
        off.and_then(|o| o.attr_f64("y")).unwrap_or(0.0),
        ext.and_then(|o| o.attr_f64("cx")).unwrap_or(0.0),
        ext.and_then(|o| o.attr_f64("cy")).unwrap_or(0.0),
    )
}

pub fn frame(conv: &Converter<'_>, shape: &Node, xf: &Xform, inherited: Option<&Node>) -> Option<Frame> {
    let x = xfrm_of(shape).filter(|x| x.child("a:off").is_some() || x.child("a:ext").is_some()).or(inherited)?;
    let (ex, ey, ew, eh) = read_xfrm(x);
    let (ex, ey, ew, eh) = xf.map(ex, ey, ew, eh);
    Some(Frame {
        x: conv.px(ex),
        y: conv.px(ey),
        w: conv.px(ew),
        h: conv.px(eh),
        rot: x.attr_f64("rot").unwrap_or(0.0) / 60000.0,
        flip_h: x.attr_bool("flipH").unwrap_or(false),
        flip_v: x.attr_bool("flipV").unwrap_or(false),
        emu: (ex, ey, ew, eh),
    })
}

pub fn name_of(shape: &Node) -> String {
    shape.children.iter().find(|c| c.name.starts_with("p:nv")).and_then(|nv| nv.children.iter().find(|c| c.name == "p:cNvPr")).and_then(|c| c.attr("name")).unwrap_or_default().to_owned()
}

fn c_nv_pr(shape: &Node) -> Option<&Node> {
    shape.children.iter().find(|c| c.name.starts_with("p:nv")).and_then(|nv| nv.children.iter().find(|c| c.name == "p:cNvPr"))
}

pub fn is_hidden(shape: &Node) -> bool {
    c_nv_pr(shape).and_then(|c| c.attr_bool("hidden")).unwrap_or(false)
}

/// Position + size objects (exact; rounded when scaled).
pub fn pos(f: &Frame) -> Value {
    json!({"x": jnum(f.x), "y": jnum(f.y)})
}

pub fn size(f: &Frame) -> Value {
    json!({"width": jnum(f.w), "height": jnum(f.h)})
}

pub fn rot_value(r: f64) -> Value {
    jnum(round2(r))
}

/// Entry point: one top-level (or group child) shape.
pub fn convert(conv: &mut Converter<'_>, node: &Node, ctx: &SlideCtx<'_>, out: &mut Vec<Value>) {
    convert_in(conv, node, ctx, &Xform::default(), None, out);
}

fn convert_in(conv: &mut Converter<'_>, node: &Node, ctx: &SlideCtx<'_>, xf: &Xform, group_fill: Option<&Node>, out: &mut Vec<Value>) {
    if is_hidden(node) {
        return;
    }
    match node.name.as_str() {
        "p:sp" => autoshape(conv, node, ctx, xf, group_fill, out),
        "p:cxnSp" => connector(conv, node, ctx, xf, out),
        "p:pic" => picture(conv, node, ctx, xf, out),
        "p:graphicFrame" => graphic_frame(conv, node, ctx, xf, out),
        "p:grpSp" => group(conv, node, ctx, xf, out),
        "mc:AlternateContent" => {
            let choice = node.child("mc:Choice").or_else(|| node.child("mc:Fallback"));
            if let Some(c) = choice {
                for ch in &c.children {
                    convert_in(conv, ch, ctx, xf, group_fill, out);
                }
            }
        }
        _ => {}
    }
}

fn group(conv: &mut Converter<'_>, node: &Node, ctx: &SlideCtx<'_>, xf: &Xform, out: &mut Vec<Value>) {
    let Some(x) = node.at(&["p:grpSpPr", "a:xfrm"]) else {
        for c in &node.children {
            convert_in(conv, c, ctx, xf, None, out);
        }
        return;
    };
    let (ox, oy, ew, eh) = read_xfrm(x);
    let ch_off = x.child("a:chOff");
    let ch_ext = x.child("a:chExt");
    let chx = ch_off.and_then(|n| n.attr_f64("x")).unwrap_or(ox);
    let chy = ch_off.and_then(|n| n.attr_f64("y")).unwrap_or(oy);
    let chw = ch_ext.and_then(|n| n.attr_f64("cx")).unwrap_or(ew);
    let chh = ch_ext.and_then(|n| n.attr_f64("cy")).unwrap_or(eh);
    let (gx, gy, gw, gh) = xf.map(ox, oy, ew, eh);
    let sx = if chw == 0.0 { 1.0 } else { ew / chw * xf.sx };
    let sy = if chh == 0.0 { 1.0 } else { eh / chh * xf.sy };
    let rot = x.attr_f64("rot").unwrap_or(0.0) / 60000.0;
    let flip_h = x.attr_bool("flipH").unwrap_or(false);
    let flip_v = x.attr_bool("flipV").unwrap_or(false);
    let fill = node.child("p:grpSpPr").and_then(|p| p.children.iter().find(|c| FILL_NAMES.contains(&c.name.as_str())));
    if rot == 0.0 && !flip_h && !flip_v {
        let child_xf = Xform { ox: gx + xf.base_x, oy: gy + xf.base_y, sx, sy, chx, chy, base_x: xf.base_x, base_y: xf.base_y };
        for c in &node.children {
            convert_in(conv, c, ctx, &child_xf, fill, out);
        }
        return;
    }
    // Rotated or flipped: a container around a group with children relative to the group.
    let child_xf = Xform { ox: gx + xf.base_x, oy: gy + xf.base_y, sx, sy, chx, chy, base_x: gx + xf.base_x, base_y: gy + xf.base_y };
    let mut children = Vec::new();
    for c in &node.children {
        convert_in(conv, c, ctx, &child_xf, fill, &mut children);
    }
    let (gwp, ghp) = (conv.px(gw), conv.px(gh));
    let (gxp, gyp) = (conv.px(gx), conv.px(gy));
    // Bounding box of the children (rotation included), symmetric around the group centre.
    let (cx, cy) = (gwp / 2.0, ghp / 2.0);
    let mut half_w = cx;
    let mut half_h = cy;
    for c in &node.children {
        if let Some(f) = frame(conv, c, &child_xf, None) {
            let (bw, bh) = rotated_extent(f.w, f.h, f.rot);
            let (fcx, fcy) = (f.x + f.w / 2.0, f.y + f.h / 2.0);
            half_w = half_w.max((fcx - bw / 2.0 - cx).abs()).max((fcx + bw / 2.0 - cx).abs());
            half_h = half_h.max((fcy - bh / 2.0 - cy).abs()).max((fcy + bh / 2.0 - cy).abs());
        }
    }
    let mut m = Map::new();
    put(&mut m, "type", "container");
    put(&mut m, "position", json!({"x": j2(gxp + cx - half_w), "y": j2(gyp + cy - half_h)}));
    put(&mut m, "size", json!({"width": j2(half_w * 2.0), "height": j2(half_h * 2.0)}));
    if rot != 0.0 {
        put(&mut m, "rotation", rot_value(rot));
    }
    if flip_h {
        put(&mut m, "flip_h", true);
    }
    if flip_v {
        put(&mut m, "flip_v", true);
    }
    put(
        &mut m,
        "child",
        json!({
            "type": "group",
            "position": {"x": j2(half_w - cx), "y": j2(half_h - cy)},
            "size": {"width": j2(gwp), "height": j2(ghp)},
            "children": children,
            "name": name_of(node),
        }),
    );
    out.push(Value::Object(m));
}

fn rotated_extent(w: f64, h: f64, deg: f64) -> (f64, f64) {
    if deg == 0.0 {
        return (w, h);
    }
    let r = deg.to_radians();
    let (s, c) = (r.sin().abs(), r.cos().abs());
    (w * c + h * s, w * s + h * c)
}

pub const FILL_NAMES: &[&str] = &["a:noFill", "a:solidFill", "a:gradFill", "a:blipFill", "a:pattFill", "a:grpFill"];

/// The fill node of `p:spPr` (resolving `a:grpFill`), or the style's fill reference.
pub enum FillKind<'n> {
    None,
    Solid(Rgba),
    Gradient(&'n Node),
    Blip(&'n Node),
    Pattern,
    /// Unsupported colour inside a solid fill.
    Unresolved,
    Absent,
}

pub fn fill_of<'n>(sppr: Option<&'n Node>, style: Option<&'n Node>, group_fill: Option<&'n Node>, ctx: &SlideCtx<'_>) -> FillKind<'n> {
    let node = sppr.and_then(|p| p.children.iter().find(|c| FILL_NAMES.contains(&c.name.as_str())));
    let node = match node {
        Some(n) if n.name == "a:grpFill" => group_fill,
        other => other,
    };
    if let Some(n) = node {
        return fill_kind(n, ctx);
    }
    // Style reference: the reference colour (the theme's fill style is not consulted).
    if let Some(fr) = style.and_then(|s| s.child("a:fillRef"))
        && fr.attr_i64("idx").unwrap_or(0) > 0
        && let Some(c) = color::color_child(fr).and_then(|c| color::resolve(c, ctx.color_ctx()))
    {
        return FillKind::Solid(c);
    }
    FillKind::Absent
}

pub fn fill_kind<'n>(n: &'n Node, ctx: &SlideCtx<'_>) -> FillKind<'n> {
    match n.name.as_str() {
        "a:noFill" => FillKind::None,
        "a:solidFill" => color::color_child(n).and_then(|c| color::resolve(c, ctx.color_ctx())).map_or(FillKind::Unresolved, FillKind::Solid),
        "a:gradFill" => FillKind::Gradient(n),
        "a:blipFill" => FillKind::Blip(n),
        "a:pattFill" => FillKind::Pattern,
        _ => FillKind::Absent,
    }
}

pub fn color_value(c: &Rgba) -> Map<String, Value> {
    let mut m = Map::new();
    put(&mut m, "color", c.hex.clone());
    if c.alpha < 1.0 {
        put(&mut m, "opacity", j2(c.alpha));
    }
    m
}

/// Line properties.
pub struct Stroke {
    pub color: Option<Rgba>,
    pub width: f64,
    pub dash: Option<Vec<f64>>,
    pub join: Option<&'static str>,
    pub cap: Option<&'static str>,
    pub head: Option<Value>,
    pub tail: Option<Value>,
}

/// `a:ln` -> stroke (`None` when there is no visible line).
pub fn stroke_of(conv: &Converter<'_>, ln: Option<&Node>, ctx: &SlideCtx<'_>) -> Option<Stroke> {
    let ln = ln?;
    if ln.child("a:noFill").is_some() {
        return None;
    }
    let color = ln.child("a:solidFill").and_then(color::color_child).and_then(|c| color::resolve(c, ctx.color_ctx()));
    ln.child("a:solidFill")?;
    let width = conv.px(ln.attr_f64("w").unwrap_or(9525.0));
    let dash = ln.child("a:prstDash").and_then(|d| d.attr("val")).and_then(|v| dash_pattern(v, width));
    let join = if ln.child("a:round").is_some() {
        Some("round")
    } else if ln.child("a:bevel").is_some() {
        Some("bevel")
    } else if ln.child("a:miter").is_some() {
        Some("miter")
    } else {
        None
    };
    let cap = match ln.attr("cap") {
        Some("rnd") => Some("round"),
        Some("sq") => Some("square"),
        Some("flat") => Some("butt"),
        _ => None,
    };
    Some(Stroke { color, width, dash, join, cap, head: marker(ln.child("a:headEnd")), tail: marker(ln.child("a:tailEnd")) })
}

fn marker(n: Option<&Node>) -> Option<Value> {
    let n = n?;
    let t = n.attr("type")?;
    if t == "none" {
        return None;
    }
    let mut m = Map::new();
    put(&mut m, "type", t);
    if let Some(l) = n.attr("len") {
        put(&mut m, "length", l);
    }
    if let Some(w) = n.attr("w") {
        put(&mut m, "width", w);
    }
    Some(Value::Object(m))
}

fn dash_pattern(v: &str, w: f64) -> Option<Vec<f64>> {
    let units: &[f64] = match v {
        "dash" => &[6.0, 4.0],
        "dot" => &[1.0, 3.0],
        "dashDot" => &[6.0, 3.0, 1.0, 3.0],
        "lgDash" => &[10.0, 4.0],
        "lgDashDot" => &[10.0, 4.0, 1.0, 4.0],
        "lgDashDotDot" => &[10.0, 4.0, 1.0, 4.0, 1.0, 4.0],
        "sysDash" => &[4.0, 3.0],
        "sysDot" => &[0.0, 2.0],
        "sysDashDot" => &[4.0, 3.0, 1.0, 3.0],
        "sysDashDotDot" => &[4.0, 3.0, 1.0, 3.0, 1.0, 3.0],
        _ => return None,
    };
    Some(units.iter().map(|u| u * w).collect())
}

pub fn stroke_value(s: &Stroke) -> Value {
    let mut m = Map::new();
    if let Some(c) = &s.color {
        put(&mut m, "color", c.hex.clone());
    }
    put(&mut m, "width", j2(s.width));
    if let Some(c) = &s.color
        && c.alpha < 1.0
    {
        put(&mut m, "opacity", j2(c.alpha));
    }
    if let Some(d) = &s.dash {
        put(&mut m, "dash", d.iter().map(|v| j2(*v)).collect::<Vec<_>>());
    }
    if let Some(j) = s.join {
        put(&mut m, "line_join", j);
    }
    if let Some(h) = &s.head {
        put(&mut m, "start_marker", h.clone());
    }
    if let Some(t) = &s.tail {
        put(&mut m, "end_marker", t.clone());
    }
    Value::Object(m)
}

fn shadow_of(conv: &Converter<'_>, sppr: Option<&Node>, ctx: &SlideCtx<'_>) -> Option<Value> {
    let sh = sppr?.at(&["a:effectLst", "a:outerShdw"])?;
    let dist = conv.px(sh.attr_f64("dist").unwrap_or(0.0));
    let dir = (sh.attr_f64("dir").unwrap_or(0.0) / 60000.0).to_radians();
    let blur = conv.px(sh.attr_f64("blurRad").unwrap_or(0.0));
    let c = color::color_child(sh).and_then(|c| color::resolve(c, ctx.color_ctx()))?;
    let mut m = Map::new();
    put(&mut m, "offset_x", j2(dist * dir.cos()));
    put(&mut m, "offset_y", j2(dist * dir.sin()));
    put(&mut m, "blur", j2(blur));
    put(&mut m, "color", c.hex.clone());
    put(&mut m, "opacity", j2(c.alpha));
    Some(Value::Object(m))
}

fn rect_points(f: &Frame) -> Vec<Value> {
    vec![
        json!({"x": j2(f.x), "y": j2(f.y)}),
        json!({"x": j2(f.x + f.w), "y": j2(f.y)}),
        json!({"x": j2(f.x + f.w), "y": j2(f.y + f.h)}),
        json!({"x": j2(f.x), "y": j2(f.y + f.h)}),
    ]
}

fn ellipse_points(f: &Frame) -> Vec<Value> {
    let (cx, cy, rx, ry) = (f.x + f.w / 2.0, f.y + f.h / 2.0, f.w / 2.0, f.h / 2.0);
    (0..8)
        .map(|k| {
            let a = f64::from(k) * std::f64::consts::FRAC_PI_4;
            json!({"x": j2(cx + rx * a.cos()), "y": j2(cy + ry * a.sin())})
        })
        .collect()
}

fn transform_fields(m: &mut Map<String, Value>, f: &Frame) {
    if f.rot != 0.0 {
        put(m, "rotation", rot_value(f.rot));
    }
    if f.flip_h {
        put(m, "flip_h", true);
    }
    if f.flip_v {
        put(m, "flip_v", true);
    }
}

/// Inherited `a:xfrm` for a placeholder (layout, then master).
pub fn inherited_xfrm<'c>(node: &Node, ctx: &'c SlideCtx<'_>) -> Option<&'c Node> {
    let ph = ph_of(node)?;
    for (s, is_master) in [(ctx.layout, false), (Some(ctx.master), true)] {
        let Some(s) = s else { continue };
        if let Some(m) = text::match_placeholder(s, ph, is_master)
            && let Some(x) = m.at(&["p:spPr", "a:xfrm"])
            && x.child("a:off").is_some()
        {
            return Some(x);
        }
    }
    None
}

fn autoshape(conv: &mut Converter<'_>, node: &Node, ctx: &SlideCtx<'_>, xf: &Xform, group_fill: Option<&Node>, out: &mut Vec<Value>) {
    let inherited = inherited_xfrm(node, ctx);
    let Some(f) = frame(conv, node, xf, inherited) else { return };
    let sppr = node.child("p:spPr");
    let style = node.child("p:style");
    let name = name_of(node);
    let prst = sppr.and_then(|p| p.child("a:prstGeom")).and_then(|g| g.attr("prst"));
    let cust = sppr.and_then(|p| p.child("a:custGeom"));
    let fill = fill_of(sppr, style, group_fill, ctx);
    let ln = sppr.and_then(|p| p.child("a:ln"));
    // Lines are strokes only.
    if matches!(prst, Some("line" | "straightConnector1")) && cust.is_none() {
        let stroke = stroke_of(conv, ln, ctx);
        out.push(line_element(&f, &name, stroke.as_ref(), &["line"]));
        return;
    }
    if let FillKind::Blip(b) = &fill {
        if let Some(v) = blip_shape(conv, node, b, &f, &name, prst, ctx) {
            out.push(v);
        }
    } else if !matches!(fill, FillKind::Pattern) {
        let stroke = stroke_of(conv, ln, ctx);
        let has_fill = matches!(fill, FillKind::Solid(_) | FillKind::Gradient(_));
        if (has_fill || stroke.is_some())
            && let Some(v) = vector_or_svg(conv, node, &f, &name, prst, cust, &fill, stroke.as_ref(), sppr, ctx)
        {
            out.push(v);
        }
    }
    if let Some(t) = text::text_element(conv, node, &f, ctx) {
        out.push(t);
    }
}

#[allow(clippy::too_many_arguments)]
fn vector_or_svg(
    conv: &mut Converter<'_>,
    node: &Node,
    f: &Frame,
    name: &str,
    prst: Option<&str>,
    cust: Option<&Node>,
    fill: &FillKind<'_>,
    stroke: Option<&Stroke>,
    sppr: Option<&Node>,
    ctx: &SlideCtx<'_>,
) -> Option<Value> {
    let av = sppr.and_then(|p| p.at(&["a:prstGeom", "a:avLst"]));
    let svg_geom = cust.is_some() || matches!(fill, FillKind::Gradient(_)) || prst.is_some_and(geom::is_svg_preset);
    if svg_geom {
        let id = c_nv_pr(node).and_then(|c| c.attr("id")).unwrap_or_default().to_owned();
        let svg = geom::shape_svg(conv, f, prst, cust, av, fill, stroke, &id, ctx)?;
        return Some(svg_image(conv, name, f, &svg));
    }
    let mut m = Map::new();
    put(&mut m, "type", "vector");
    let is_ellipse = prst == Some("ellipse");
    put(&mut m, "shape", if is_ellipse { "ellipse" } else { "polygon" });
    put(&mut m, "points", if is_ellipse { ellipse_points(f) } else { rect_points(f) });
    put(&mut m, "closed", true);
    if is_ellipse {
        put(&mut m, "curve", json!({"type": "smooth", "tension": 1, "segments": 8}));
    }
    if prst == Some("roundRect")
        && let Some(adj) = av.and_then(|a| a.children.iter().find(|g| g.attr("name") == Some("adj"))).and_then(|g| g.attr("fmla")).and_then(|v| v.strip_prefix("val ")).and_then(|v| v.trim().parse::<f64>().ok())
    {
        let r = f.w.min(f.h) * adj / 100_000.0;
        let r = j2(r);
        put(&mut m, "corner_radii", vec![r.clone(), r.clone(), r.clone(), r]);
    }
    transform_fields(&mut m, f);
    if let FillKind::Solid(c) = fill {
        put(&mut m, "fill", Value::Object(color_value(c)));
    }
    if let Some(s) = stroke {
        put(&mut m, "stroke", stroke_value(s));
    }
    if let Some(sh) = shadow_of(conv, node.child("p:spPr"), ctx) {
        put(&mut m, "shadow", sh);
    }
    Some(Value::Object(m))
}

/// An image element for generated SVG content (shape geometry, gradients).
pub fn svg_image(conv: &mut Converter<'_>, name: &str, f: &Frame, svg: &geom::Svg) -> Value {
    let data = conv.store("images", name, "svg", svg.text.clone().into_bytes());
    let mut m = Map::new();
    put(&mut m, "type", "image");
    put(&mut m, "decorative", true);
    put(&mut m, "name", name);
    put(&mut m, "position", json!({"x": j2(f.x + svg.offset), "y": j2(f.y + svg.offset)}));
    put(&mut m, "size", json!({"width": j2(f.w + svg.grow), "height": j2(f.h + svg.grow)}));
    transform_fields(&mut m, f);
    put(&mut m, "data", data);
    put(&mut m, "fit", "fill");
    put(&mut m, "is_icon", false);
    Value::Object(m)
}

fn line_element(f: &Frame, name: &str, stroke: Option<&Stroke>, _kind: &[&str]) -> Value {
    let (x1, x2) = if f.flip_h { (f.x + f.w, f.x) } else { (f.x, f.x + f.w) };
    let (y1, y2) = if f.flip_v { (f.y + f.h, f.y) } else { (f.y, f.y + f.h) };
    let mut m = Map::new();
    put(&mut m, "type", "vector");
    put(&mut m, "name", name);
    put(&mut m, "points", vec![json!({"x": j2(x1), "y": j2(y1)}), json!({"x": j2(x2), "y": j2(y2)})]);
    put(&mut m, "closed", false);
    let s = stroke.map_or_else(|| json!({"color": "#000000", "width": 1}), stroke_value);
    put(&mut m, "stroke", s);
    Value::Object(m)
}

fn connector(conv: &mut Converter<'_>, node: &Node, ctx: &SlideCtx<'_>, xf: &Xform, out: &mut Vec<Value>) {
    let Some(f) = frame(conv, node, xf, None) else { return };
    let name = name_of(node);
    let sppr = node.child("p:spPr");
    let prst = sppr.and_then(|p| p.child("a:prstGeom")).and_then(|g| g.attr("prst")).unwrap_or("line");
    let stroke = stroke_of(conv, sppr.and_then(|p| p.child("a:ln")), ctx);
    let mut v = line_element(&f, &name, stroke.as_ref(), &[]);
    if prst.starts_with("bentConnector") {
        let (x1, x2) = if f.flip_h { (f.x + f.w, f.x) } else { (f.x, f.x + f.w) };
        let (y1, y2) = if f.flip_v { (f.y + f.h, f.y) } else { (f.y, f.y + f.h) };
        let mx = f64::midpoint(x1, x2);
        v["points"] = json!([{"x": j2(x1), "y": j2(y1)}, {"x": j2(mx), "y": j2(y1)}, {"x": j2(mx), "y": j2(y2)}, {"x": j2(x2), "y": j2(y2)}]);
    }
    out.push(v);
}

/// Picture element (`p:pic`).
fn picture(conv: &mut Converter<'_>, node: &Node, ctx: &SlideCtx<'_>, xf: &Xform, out: &mut Vec<Value>) {
    let inherited = inherited_xfrm(node, ctx);
    let Some(f) = frame(conv, node, xf, inherited) else { return };
    let Some(blip_fill) = node.child("p:blipFill") else { return };
    let name = name_of(node);
    let Some(data) = media(conv, blip_fill, &name, ctx) else { return };
    let mut m = Map::new();
    put(&mut m, "type", "image");
    put(&mut m, "position", pos(&f));
    put(&mut m, "size", size(&f));
    transform_fields(&mut m, &f);
    put(&mut m, "data", data);
    let src = blip_fill.child("a:srcRect").filter(|s| !s.attrs.is_empty());
    if let Some(s) = src {
        let g = |k: &str| s.attr_f64(k).unwrap_or(0.0) / 1000.0;
        let (l, t, r, b) = (g("l"), g("t"), g("r"), g("b"));
        put(&mut m, "fit", "cover");
        put(&mut m, "crop_rect", json!({"left": j2(l), "top": j2(t), "right": j2(r), "bottom": j2(b)}));
        put(&mut m, "focus_x", j2((l.max(0.0) + 100.0 - r) / 2.0));
        put(&mut m, "focus_y", j2((t.max(0.0) + 100.0 - b) / 2.0));
    } else {
        put(&mut m, "fit", "fill");
    }
    let prst = node.at(&["p:spPr", "a:prstGeom"]).and_then(|g| g.attr("prst"));
    let av = node.at(&["p:spPr", "a:prstGeom", "a:avLst"]);
    if let Some(cp) = prst.and_then(|p| geom::clip_path(p, av, &f, conv.scale)) {
        put(&mut m, "clip_path", cp);
    }
    if let Some(a) = blip_fill.at(&["a:blip", "a:alphaModFix"]) {
        put(&mut m, "opacity", j2(a.attr_f64("amt").unwrap_or(100_000.0) / 100_000.0));
    }
    put(&mut m, "decorative", true);
    put(&mut m, "name", name);
    put(&mut m, "is_icon", false);
    out.push(Value::Object(m));
}

/// Extract the media of a `blipFill`; returns the relative output path.
pub fn media(conv: &mut Converter<'_>, blip_fill: &Node, name: &str, ctx: &SlideCtx<'_>) -> Option<String> {
    let rid = blip_fill.child("a:blip").and_then(|b| b.attr("r:embed"))?;
    let rel = ctx.part.target(rid)?;
    if rel.external {
        return None;
    }
    let data = conv.pkg.get(&rel.target)?.to_vec();
    // Known picture extensions are kept (`jpeg` as `jpg`); anything else is named `.png`.
    let file = rel.target.rsplit('/').next().unwrap_or_default();
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let ext = match ext.as_str() {
        "jpg" | "jpeg" => "jpg",
        e @ ("png" | "gif" | "bmp" | "emf" | "wmf") => e,
        _ => "png",
    };
    Some(conv.store("images", name, ext, data))
}

fn blip_shape(conv: &mut Converter<'_>, _node: &Node, blip: &Node, f: &Frame, name: &str, prst: Option<&str>, ctx: &SlideCtx<'_>) -> Option<Value> {
    let data = media(conv, blip, name, ctx)?;
    let mut m = Map::new();
    put(&mut m, "type", "image");
    put(&mut m, "decorative", true);
    put(&mut m, "name", name);
    put(&mut m, "position", pos(f));
    put(&mut m, "size", size(f));
    transform_fields(&mut m, f);
    put(&mut m, "data", data);
    put(&mut m, "fit", "fill");
    if prst == Some("roundRect") {
        let r = j2(f.w.min(f.h) * 16667.0 / 100_000.0);
        put(&mut m, "border_radius", json!({"tl": r, "tr": r, "bl": r, "br": r}));
    }
    put(&mut m, "is_icon", false);
    Some(Value::Object(m))
}

fn graphic_frame(conv: &mut Converter<'_>, node: &Node, ctx: &SlideCtx<'_>, xf: &Xform, out: &mut Vec<Value>) {
    let Some(f) = frame(conv, node, xf, None) else { return };
    let Some(data) = node.at(&["a:graphic", "a:graphicData"]) else { return };
    let uri = data.attr("uri").unwrap_or_default();
    if let Some(tbl) = data.child("a:tbl") {
        if let Some(v) = super::table::table(conv, node, tbl, &f, ctx) {
            out.push(v);
        }
    } else if uri.ends_with("/chart")
        && let Some(v) = super::chart::chart(conv, node, data, &f, ctx)
    {
        out.push(v);
    }
}

/// Slide background (`p:bg`).
pub fn background(conv: &mut Converter<'_>, bg: &Node, ctx: &SlideCtx<'_>) -> Option<Value> {
    let pr = bg.child("p:bgPr")?;
    let f = Frame { x: 0.0, y: 0.0, w: conv.slide_w_px, h: conv.slide_h_px, ..Frame::default() };
    let fill = pr.children.iter().find(|c| FILL_NAMES.contains(&c.name.as_str()))?;
    match fill_kind(fill, ctx) {
        FillKind::Solid(c) => {
            let mut m = Map::new();
            put(&mut m, "type", "vector");
            put(&mut m, "shape", "polygon");
            put(&mut m, "points", rect_points(&f));
            put(&mut m, "closed", true);
            put(&mut m, "fill", Value::Object(color_value(&c)));
            Some(Value::Object(m))
        }
        FillKind::Gradient(g) => {
            let svg = geom::background_svg(conv, g, ctx)?;
            let data = conv.store("images", "background", "svg", svg.into_bytes());
            Some(bg_image(&f, data))
        }
        FillKind::Blip(b) => {
            let data = media(conv, b, "background", ctx)?;
            Some(bg_image(&f, data))
        }
        _ => None,
    }
}

fn bg_image(f: &Frame, data: String) -> Value {
    let mut m = Map::new();
    put(&mut m, "type", "image");
    put(&mut m, "decorative", true);
    put(&mut m, "name", "background");
    put(&mut m, "position", pos(f));
    put(&mut m, "size", size(f));
    put(&mut m, "data", data);
    put(&mut m, "fit", "fill");
    put(&mut m, "is_icon", false);
    Value::Object(m)
}
