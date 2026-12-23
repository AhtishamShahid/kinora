//! Shape geometry rendered as SVG (custom geometry, gradient fills and the
//! preset shapes the converter draws as pictures), and picture clip paths.

use std::fmt::Write as _;

use super::color::{self, Rgba};
use super::num::{js, round2};
use super::shape::{FillKind, Frame, Stroke};
use super::xml::Node;
use super::{Converter, SlideCtx};

/// Generated SVG plus how it extends the shape frame (half a stroke on each side).
pub struct Svg {
    pub text: String,
    /// Added to x and y of the element.
    pub offset: f64,
    /// Added to width and height of the element.
    pub grow: f64,
}

/// Presets drawn as SVG pictures (everything else is a rectangle polygon).
#[must_use]
pub fn is_svg_preset(p: &str) -> bool {
    matches!(p, "triangle" | "star16" | "round2SameRect" | "teardrop" | "homePlate" | "chevron" | "arc" | "flowChartManualInput")
}

fn r2(v: f64) -> String {
    js(round2(v))
}

fn preset_path(p: &str, w: f64, h: f64) -> Option<String> {
    let s = |v: f64| js(v);
    Some(match p {
        "triangle" => format!("M {} 0 L {} {} L 0 {} Z", s(w / 2.0), s(w), s(h), s(h)),
        "chevron" => {
            let a = w.min(h) * 0.5;
            format!("M 0 0 L {} 0 L {} {} L {} {} L 0 {} L {} {} Z", s(w - a), s(w), s(h / 2.0), s(w - a), s(h), s(h), s(a), s(h / 2.0))
        }
        "homePlate" => {
            let x = w * 0.72;
            format!("M 0 0 L {} 0 L {} {} L {} {} L 0 {} Z", s(x), s(w), s(h / 2.0), s(x), s(h), s(h))
        }
        "flowChartManualInput" => format!("M {} 0 L {} 0 L {} {} L 0 {} Z", s(w * 0.18), s(w), s(w * 0.82), s(h), s(h)),
        "arc" => format!("M {} {} A {} {} 0 1 1 {} {}", s(w), s(h / 2.0), s(w / 2.0), s(h / 2.0), s(w), s(h / 2.0)),
        "teardrop" => format!(
            "M {} 0 C {} {} {} {} {} {} C {} {} {} {} {} {} C {} {} {} {} {} {} C {} {} {} {} {} {} C {} {} {} {} {} {} Z",
            s(w),
            s(w * 0.94),
            s(h * 0.28),
            s(w),
            s(h * 0.42),
            s(w),
            s(h * 0.55),
            s(w),
            s(h * 0.85),
            s(w * 0.78),
            s(h),
            s(w / 2.0),
            s(h),
            s(w * 0.22),
            s(h),
            s(0.0),
            s(h * 0.85),
            s(0.0),
            s(h * 0.55),
            s(0.0),
            s(h * 0.25),
            s(w * 0.22),
            s(0.0),
            s(w / 2.0),
            s(0.0),
            s(w * 0.68),
            s(0.0),
            s(w * 0.84),
            s(h * 0.08),
            s(w),
            s(0.0),
        ),
        "round2SameRect" => {
            let r = round2(w.min(h) * 16667.0 / 100_000.0);
            format!(
                "M {} 0 H {} A {} {} 0 0 1 {} {} V {} L {} {} H 0 L 0 {} V {} A {} {} 0 0 1 {} 0 Z",
                js(r),
                r2(w - r),
                js(r),
                js(r),
                r2(w),
                js(r),
                r2(h),
                r2(w),
                r2(h),
                r2(h),
                js(r),
                js(r),
                js(r),
                js(r)
            )
        }
        "star16" => {
            let (cx, cy) = (w / 2.0, h / 2.0);
            let mut d = String::new();
            for k in 0..32 {
                let a = (-90.0 + f64::from(k) * 11.25).to_radians();
                let (rx, ry) = if k % 2 == 0 { (cx, cy) } else { (cx * 0.75, cy * 0.75) };
                let cmd = if k == 0 { "M" } else { "L" };
                let _ = write!(d, "{cmd} {} {} ", r2(cx + rx * a.cos()), r2(cy + ry * a.sin()));
            }
            d.push('Z');
            d
        }
        _ => return None,
    })
}

fn custom_paths(cust: &Node, w: f64, h: f64) -> Vec<String> {
    let mut out = Vec::new();
    let Some(list) = cust.child("a:pathLst") else { return out };
    for path in list.children_named("a:path") {
        let pw = path.attr_f64("w").filter(|v| *v != 0.0).unwrap_or(1.0);
        let ph = path.attr_f64("h").filter(|v| *v != 0.0).unwrap_or(1.0);
        let (kx, ky) = (w / pw, h / ph);
        let pt = |n: &Node| -> String {
            let x = n.attr_f64("x").unwrap_or(0.0) * kx;
            let y = n.attr_f64("y").unwrap_or(0.0) * ky;
            format!("{} {}", js(x), js(y))
        };
        let mut d: Vec<String> = Vec::new();
        for seg in &path.children {
            let pts: Vec<&Node> = seg.children_named("a:pt").collect();
            match seg.name.as_str() {
                "a:moveTo" => {
                    if let Some(p) = pts.first() {
                        d.push(format!("M {}", pt(p)));
                    }
                }
                "a:lnTo" => {
                    if let Some(p) = pts.first() {
                        d.push(format!("L {}", pt(p)));
                    }
                }
                "a:cubicBezTo" if pts.len() == 3 => d.push(format!("C {} {} {}", pt(pts[0]), pt(pts[1]), pt(pts[2]))),
                "a:quadBezTo" if pts.len() == 2 => d.push(format!("Q {} {}", pt(pts[0]), pt(pts[1]))),
                "a:close" => d.push("Z".into()),
                _ => {}
            }
        }
        out.push(d.join(" "));
    }
    out
}

fn gradient_def(g: &Node, id: &str, ctx: &SlideCtx<'_>) -> Option<String> {
    let stops = g.child("a:gsLst")?;
    let mut st = String::new();
    for gs in stops.children_named("a:gs") {
        let c = color::color_child(gs).and_then(|c| color::resolve(c, ctx.color_ctx()))?;
        let off = gs.attr_f64("pos").unwrap_or(0.0) / 1000.0;
        let _ = write!(st, "<stop offset=\"{}%\" stop-color=\"{}\"", js(round2(off)), c.hex);
        if c.alpha < 1.0 {
            let _ = write!(st, " stop-opacity=\"{}\"", js(round2(c.alpha)));
        }
        st.push_str("/>");
    }
    if let Some(path) = g.child("a:path")
        && path.attr("path") == Some("circle")
    {
        return Some(format!(
            "<radialGradient id=\"{id}\" gradientUnits=\"objectBoundingBox\" cx=\"50%\" cy=\"50%\" r=\"50%\" fx=\"50%\" fy=\"50%\">{st}</radialGradient>"
        ));
    }
    let ang = g.child("a:lin").and_then(|l| l.attr_f64("ang")).unwrap_or(0.0) / 60000.0;
    let r = ang.to_radians();
    let (dx, dy) = (r.cos() * 50.0, r.sin() * 50.0);
    Some(format!(
        "<linearGradient id=\"{id}\" x1=\"{}%\" y1=\"{}%\" x2=\"{}%\" y2=\"{}%\">{st}</linearGradient>",
        r2(50.0 - dx),
        r2(50.0 - dy),
        r2(50.0 + dx),
        r2(50.0 + dy)
    ))
}

fn paint(fill: &FillKind<'_>, grad_id: &str) -> (String, Option<f64>) {
    match fill {
        FillKind::Solid(c) => (c.hex.clone(), (c.alpha < 1.0).then_some(c.alpha)),
        FillKind::Gradient(_) => (format!("url(#{grad_id})"), None),
        _ => ("none".into(), None),
    }
}

/// SVG for a shape with custom geometry, a gradient fill or an SVG preset.
#[allow(clippy::too_many_arguments)]
pub fn shape_svg(
    _conv: &Converter<'_>,
    f: &Frame,
    prst: Option<&str>,
    cust: Option<&Node>,
    _av: Option<&Node>,
    fill: &FillKind<'_>,
    stroke: Option<&Stroke>,
    shape_id: &str,
    ctx: &SlideCtx<'_>,
) -> Option<Svg> {
    let (w, h) = (f.emu.2 / 9525.0, f.emu.3 / 9525.0);
    let sw = stroke.map_or(0.0, |s| s.width);
    let grad_id = format!("gradient-{shape_id}");
    let mut defs = String::new();
    if let FillKind::Gradient(g) = fill {
        defs = gradient_def(g, &grad_id, ctx)?;
    }
    let (fill_s, fill_op) = paint(fill, &grad_id);
    let stroke_attrs = match stroke.and_then(|s| s.color.as_ref().map(|c| (c, s))) {
        Some((c, s)) => stroke_attr(c, s),
        None => "stroke=\"none\" stroke-width=\"0\"".to_owned(),
    };
    let fill_attr = match fill_op {
        Some(o) => format!("fill=\"{fill_s}\" fill-opacity=\"{}\"", js(round2(o))),
        None => format!("fill=\"{fill_s}\""),
    };
    let body = if let Some(c) = cust {
        custom_paths(c, w, h).iter().fold(String::new(), |mut s, d| {
            let _ = write!(s, "<path d=\"{d}\" {fill_attr} {stroke_attrs}/>");
            s
        })
    } else if let Some(d) = prst.and_then(|p| preset_path(p, w, h)) {
        format!("<path d=\"{d}\" {fill_attr} {stroke_attrs}/>")
    } else {
        format!("<rect width=\"{}\" height=\"{}\" {fill_attr} {stroke_attrs}/>", js(w), js(h))
    };
    let (vw, vh) = (w + sw, h + sw);
    let text = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"{} {} {} {}\" preserveAspectRatio=\"none\"><defs>{defs}</defs>{body}</svg>",
        js(vw),
        js(vh),
        js(-sw / 2.0),
        js(-sw / 2.0),
        js(vw),
        js(vh)
    );
    Some(Svg { text, offset: -sw / 2.0, grow: sw })
}

fn stroke_attr(c: &Rgba, st: &super::shape::Stroke) -> String {
    let mut s = format!("stroke=\"{}\" stroke-width=\"{}\"", c.hex, js(st.width));
    if c.alpha < 1.0 {
        let _ = write!(s, " stroke-opacity=\"{}\"", js(round2(c.alpha)));
    }
    if let Some(cap) = st.cap {
        let _ = write!(s, " stroke-linecap=\"{cap}\"");
    }
    if let Some(join) = st.join {
        let _ = write!(s, " stroke-linejoin=\"{join}\"");
    }
    s
}

/// Gradient slide background.
pub fn background_svg(conv: &Converter<'_>, g: &Node, ctx: &SlideCtx<'_>) -> Option<String> {
    let (w, h) = (conv.slide_w_px, conv.slide_h_px);
    let defs = gradient_def(g, "gradient-shape", ctx)?;
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" preserveAspectRatio=\"none\"><defs>{defs}</defs><rect width=\"{w}\" height=\"{h}\" fill=\"url(#gradient-shape)\" stroke=\"none\" stroke-width=\"0\"/></svg>",
        w = js(w),
        h = js(h)
    ))
}

/// CSS clip path for a picture with a preset geometry.
#[must_use]
/// CSS clip path in output (scaled) pixels.
pub fn clip_path(prst: &str, av: Option<&Node>, f: &Frame, scale: f64) -> Option<String> {
    let (w, h) = (f.w, f.h);
    let r2 = |v: f64| r2(super::num::round2(super::num::round2(v) * scale));
    match prst {
        "ellipse" => {
            let (rx, ry) = (w / 2.0, h / 2.0);
            Some(format!(
                "path('M {} {} A {} {} 0 1 1 0 {} A {} {} 0 1 1 {} {} Z')",
                r2(w),
                r2(ry),
                r2(rx),
                r2(ry),
                r2(ry),
                r2(rx),
                r2(ry),
                r2(w),
                r2(ry)
            ))
        }
        "roundRect" => {
            let adj = av.and_then(|a| a.children.iter().find(|g| g.attr("name") == Some("adj"))).and_then(|g| g.attr("fmla")).and_then(|v| v.strip_prefix("val ")).and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(16667.0);
            let r = w.min(h) * adj / 100_000.0;
            Some(format!(
                "path('M {r} 0 H {wr} A {r} {r} 0 0 1 {w} {r} V {hr} A {r} {r} 0 0 1 {wr} {h} H {r} A {r} {r} 0 0 1 0 {hr} V {r} A {r} {r} 0 0 1 {r} 0 Z')",
                r = r2(r),
                wr = r2(w - r),
                w = r2(w),
                hr = r2(h - r),
                h = r2(h)
            ))
        }
        _ => None,
    }
}
