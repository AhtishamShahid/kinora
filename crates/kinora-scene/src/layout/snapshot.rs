//! Emits the `BoxSnapshot` (crates/kinora-export/src/snapshot.rs) from the laid-out
//! document, with the same values `assets/snapshot.js` reads from Chromium.

use std::collections::{BTreeMap, HashMap};

use kinora_export::snapshot::{
    Child, Content, Node, Pseudo, Rect, STYLE_PROPERTIES, Size, SlideSnapshot, TextLine, TextNode,
};
use serde_json::{Map, Value};

use super::css::{split_top, split_ws};
use super::dom::NodeData;
use super::boxes::Role;
use super::engine::{Engine, Origin, SKIP_TAGS, to_px};
use super::font::is_generic;
use super::style::{Style, color_value, fmt_num, fmt_px, is_modern, len_pct, parse_px};

/// What Chromium's snapshot leaves out and the painter can use, with the defaults that are not
/// written either.
const EXTRA_PROPERTIES: &[(&str, &str)] = &[
    ("outline-offset", "0px"),
    ("-webkit-text-stroke-color", ""),
    ("font-optical-sizing", "auto"),
    ("font-variation-settings", "normal"),
    ("font-feature-settings", "normal"),
    ("font-variant-caps", "normal"),
    ("text-decoration-thickness", "auto"),
    ("text-underline-offset", "auto"),
    ("text-decoration-skip-ink", "auto"),
    ("paint-order", "normal"),
    ("isolation", "auto"),
    ("text-orientation", "mixed"),
    ("border-collapse", "separate"),
    ("border-image-source", "none"),
    ("background-origin", "padding-box"),
    ("will-change", "auto"),
    ("contain", "none"),
    ("column-rule-style", "none"),
    ("column-rule-width", "3px"),
    ("column-rule-color", ""),
];

/// 2D affine `[a, b, c, d, e, f]` (CSS `matrix()` order).
pub type Affine = [f64; 6];

const IDENTITY: Affine = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn mul(p: &Affine, q: &Affine) -> Affine {
    [
        p[0] * q[0] + p[2] * q[1],
        p[1] * q[0] + p[3] * q[1],
        p[0] * q[2] + p[2] * q[3],
        p[1] * q[2] + p[3] * q[3],
        p[0] * q[4] + p[2] * q[5] + p[4],
        p[1] * q[4] + p[3] * q[5] + p[5],
    ]
}

fn apply(m: &Affine, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn angle(s: &str) -> Option<f64> {
    let s = s.trim();
    let (n, unit) = s
        .find(|c: char| c.is_ascii_alphabetic())
        .map_or((s, "deg"), |p| (&s[..p], &s[p..]));
    let n: f64 = n.trim().parse().ok()?;
    Some(match unit {
        "rad" => n,
        "turn" => n * std::f64::consts::TAU,
        "grad" => n * std::f64::consts::PI / 200.0,
        _ => n.to_radians(),
    })
}

fn length_in(s: &str, basis: f64) -> f64 {
    match len_pct(s.trim()) {
        Some((px, pct)) => f64::from(px) + f64::from(pct) / 100.0 * basis,
        None => s.trim().parse::<f64>().unwrap_or(0.0),
    }
}

/// sin/cos with exact values at multiples of 90° (as Chromium's rotation matrices).
fn snap_sincos(a: f64) -> (f64, f64) {
    let q = a / std::f64::consts::FRAC_PI_2;
    if (q - q.round()).abs() < 1e-12 {
        return match (q.round() as i64).rem_euclid(4) {
            0 => (0.0, 1.0),
            1 => (1.0, 0.0),
            2 => (0.0, -1.0),
            _ => (-1.0, 0.0),
        };
    }
    a.sin_cos()
}

/// Parse a computed `transform` list into a matrix for a box of `w`×`h`.
#[must_use]
pub fn parse_transform(v: &str, w: f64, h: f64) -> Option<Affine> {
    let v = v.trim();
    if v == "none" || v.is_empty() {
        return None;
    }
    let mut m = IDENTITY;
    let mut rest = v;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let close = rest[open..].find(')')? + open;
        let args: Vec<&str> = rest[open + 1..close].split(',').flat_map(|a| a.split_whitespace()).collect();
        let num = |i: usize| -> f64 { args.get(i).and_then(|a| a.parse().ok()).unwrap_or(0.0) };
        let f: Affine = match name.as_str() {
            "matrix" => [num(0), num(1), num(2), num(3), num(4), num(5)],
            "translate" => [1.0, 0.0, 0.0, 1.0, length_in(args.first().copied().unwrap_or("0"), w), length_in(args.get(1).copied().unwrap_or("0"), h)],
            "translatex" => [1.0, 0.0, 0.0, 1.0, length_in(args.first().copied().unwrap_or("0"), w), 0.0],
            "translatey" => [1.0, 0.0, 0.0, 1.0, 0.0, length_in(args.first().copied().unwrap_or("0"), h)],
            "scale" => {
                let sx = num(0);
                let sy = if args.len() > 1 { num(1) } else { sx };
                [sx, 0.0, 0.0, sy, 0.0, 0.0]
            }
            "scalex" => [num(0), 0.0, 0.0, 1.0, 0.0, 0.0],
            "scaley" => [1.0, 0.0, 0.0, num(0), 0.0, 0.0],
            "rotate" | "rotatez" => {
                let a = angle(args.first().copied().unwrap_or("0"))?;
                let (sin, cos) = snap_sincos(a);
                [cos, sin, -sin, cos, 0.0, 0.0]
            }
            "skew" => {
                let ax = angle(args.first().copied().unwrap_or("0"))?;
                let ay = args.get(1).and_then(|a| angle(a)).unwrap_or(0.0);
                [1.0, ay.tan(), ax.tan(), 1.0, 0.0, 0.0]
            }
            "skewx" => [1.0, 0.0, angle(args.first().copied().unwrap_or("0"))?.tan(), 1.0, 0.0, 0.0],
            "skewy" => [1.0, angle(args.first().copied().unwrap_or("0"))?.tan(), 0.0, 1.0, 0.0, 0.0],
            _ if name.contains(' ') || name.starts_with(|c: char| !c.is_ascii_alphabetic()) => return None,
            _ => IDENTITY,
        };
        m = mul(&m, &f);
        rest = &rest[close + 1..];
    }
    // Anything else in between makes the whole value invalid.
    rest.trim().is_empty().then_some(m)
}

pub fn origin(s: &Style, w: f64, h: f64) -> (f64, f64) {
    let v = s.get("transform-origin");
    let toks = split_ws(v);
    let kw = |t: &str, horiz: bool| -> Option<f64> {
        Some(match t {
            "left" if horiz => 0.0,
            "right" if horiz => 1.0,
            "top" if !horiz => 0.0,
            "bottom" if !horiz => 1.0,
            "center" => 0.5,
            _ => return None,
        })
    };
    let mut ox = w / 2.0;
    let mut oy = h / 2.0;
    match toks.as_slice() {
        [one] => {
            if let Some(f) = kw(one, true) {
                ox = f * w;
            } else if let Some(f) = kw(one, false) {
                oy = f * h;
            } else {
                ox = length_in(one, w);
            }
        }
        [a, b, ..] => {
            let (a, b) = if kw(a, false).is_some() && !matches!(*a, "center") || kw(b, true).is_some() && !matches!(*b, "center") { (*b, *a) } else { (*a, *b) };
            ox = kw(a, true).map_or_else(|| length_in(a, w), |f| f * w);
            oy = kw(b, false).map_or_else(|| length_in(b, h), |f| f * h);
        }
        [] => {}
    }
    (ox, oy)
}

/// The element's own transform (individual properties then `transform`) as an affine in its
/// local border-box coordinates (origin applied).
pub fn own_transform(s: &Style, w: f64, h: f64) -> Option<Affine> {
    let mut m = None::<Affine>;
    let tr = s.get("translate");
    if tr != "none" {
        let a: Vec<&str> = split_ws(tr);
        let t = [1.0, 0.0, 0.0, 1.0, length_in(a.first().copied().unwrap_or("0"), w), length_in(a.get(1).copied().unwrap_or("0"), h)];
        m = Some(t);
    }
    let rot = s.get("rotate");
    if rot != "none" {
        let a = split_ws(rot);
        if let Some(r) = a.last().and_then(|x| angle(x)) {
            let (sin, cos) = snap_sincos(r);
            let t = [cos, sin, -sin, cos, 0.0, 0.0];
            m = Some(m.map_or(t, |p| mul(&p, &t)));
        }
    }
    let sc = s.get("scale");
    if sc != "none" {
        let a: Vec<f64> = split_ws(sc).iter().map(|x| x.strip_suffix('%').map_or_else(|| x.parse().unwrap_or(1.0), |p| p.parse::<f64>().unwrap_or(100.0) / 100.0)).collect();
        let t = [a.first().copied().unwrap_or(1.0), 0.0, 0.0, a.get(1).copied().unwrap_or_else(|| a.first().copied().unwrap_or(1.0)), 0.0, 0.0];
        m = Some(m.map_or(t, |p| mul(&p, &t)));
    }
    if let Some(t) = parse_transform(s.get("transform"), w, h) {
        m = Some(m.map_or(t, |p| mul(&p, &t)));
    }
    let m = m?;
    let (ox, oy) = origin(s, w, h);
    Some(mul(&mul(&[1.0, 0.0, 0.0, 1.0, ox, oy], &m), &[1.0, 0.0, 0.0, 1.0, -ox, -oy]))
}

/// Computed `transform` as `getComputedStyle` serialises it.
fn transform_string(s: &Style, w: f64, h: f64) -> String {
    match parse_transform(s.get("transform"), w, h) {
        None => "none".to_owned(),
        Some(m) => format!(
            "matrix({}, {}, {}, {}, {}, {})",
            fmt_num(m[0]),
            fmt_num(m[1]),
            fmt_num(m[2]),
            fmt_num(m[3]),
            fmt_num(m[4]),
            fmt_num(m[5])
        ),
    }
}

pub struct Emitter<'a, 'r> {
    pub e: &'a mut Engine<'r>,
    /// Absolute (document) untransformed border-box origin of each element, in px.
    abs: Vec<(f64, f64)>,
    /// Accumulated transform mapping an element's document coordinates to the screen,
    /// including the element's own transform.
    acc: Vec<Affine>,
}

impl<'a, 'r> Emitter<'a, 'r> {
    pub fn new(e: &'a mut Engine<'r>) -> Self {
        let n = e.dom.nodes.len();
        let mut em = Emitter { e, abs: vec![(0.0, 0.0); n], acc: vec![IDENTITY; n] };
        em.compute_positions();
        em
    }

    fn compute_positions(&mut self) {
        let order = self.e.box_descendants(0);
        for i in order {
            if self.e.dom.element(i).is_none() || self.e.styles[i].is_none() {
                continue;
            }
            let parent = self.e.up[i].filter(|&p| self.e.dom.element(p).is_some());
            let g = self.e.geo[i];
            // Transforms of the boxes between a box and its containing block move it too.
            let parent_acc = parent.map_or(IDENTITY, |p| self.acc[p]);
            let base = match g.origin {
                Origin::Parent => parent.map_or((0.0, 0.0), |p| self.abs[p]),
                Origin::Border(b) => self.abs[b],
                Origin::Padding(b) => {
                    let border = self.e.border(b);
                    (self.abs[b].0 + to_px(border.left), self.abs[b].1 + to_px(border.top))
                }
            };
            let pos = if self.inline_like(i) {
                // Inline boxes: position from their fragments.
                self.e.inline_rects.get(&i).and_then(|r| {
                    let root = r.ifc_root;
                    r.rects.first().map(|f| (self.abs[root].0 + f.0, self.abs[root].1 + f.1))
                }).unwrap_or(base)
            } else {
                (base.0 + to_px(g.x), base.1 + to_px(g.y))
            };
            self.abs[i] = pos;
            let w = to_px(g.w);
            let h = to_px(g.h);
            let s = self.e.styles[i].as_ref().expect("style");
            let transformable = !self.inline_like(i);
            let own = own_transform(s, w, h).filter(|_| transformable).map(|t| mul(&mul(&[1.0, 0.0, 0.0, 1.0, pos.0, pos.1], &t), &[1.0, 0.0, 0.0, 1.0, -pos.0, -pos.1]));
            self.acc[i] = match own {
                Some(t) => mul(&parent_acc, &t),
                None => parent_acc,
            };
        }
    }

    fn inline_like(&self, i: usize) -> bool {
        self.e.styles[i].as_ref().is_some_and(|s| s.display() == "inline")
            && !self.e.block_inlines.contains(&i)
            && !self.e.dom.element(i).is_some_and(|el| super::engine::is_replaced(&el.tag))
    }

    fn aabb(x: f64, y: f64, w: f64, h: f64, m: &Affine) -> (f64, f64, f64, f64) {
        let pts = [apply(m, x, y), apply(m, x + w, y), apply(m, x, y + h), apply(m, x + w, y + h)];
        let x0 = pts.iter().map(|p| p.0).fold(f64::MAX, f64::min);
        let x1 = pts.iter().map(|p| p.0).fold(f64::MIN, f64::max);
        let y0 = pts.iter().map(|p| p.1).fold(f64::MAX, f64::min);
        let y1 = pts.iter().map(|p| p.1).fold(f64::MIN, f64::max);
        (x0, y0, x1 - x0, y1 - y0)
    }

    /// Untransformed union of an inline box's fragments (`offsetWidth`/`offsetHeight`).
    fn inline_size(&self, i: usize) -> (f64, f64) {
        let Some(r) = self.e.inline_rects.get(&i) else { return (0.0, 0.0) };
        let x0 = r.rects.iter().map(|f| f.0).fold(f64::MAX, f64::min);
        let x1 = r.rects.iter().map(|f| f.0 + f.2).fold(f64::MIN, f64::max);
        let y0 = r.rects.iter().map(|f| f.1).fold(f64::MAX, f64::min);
        let y1 = r.rects.iter().map(|f| f.1 + f.3).fold(f64::MIN, f64::max);
        if r.rects.is_empty() { (0.0, 0.0) } else { (x1 - x0, y1 - y0) }
    }

    /// Width of the containing block percentages of `i` resolve against.
    fn cb_width(&self, i: usize) -> f64 {
        if let Origin::Padding(cb) = self.e.geo[i].origin {
            return to_px(self.e.geo[cb].w - self.e.border(cb).h());
        }
        let Some(p) = self.e.up[i].filter(|&p| self.e.dom.element(p).is_some()) else { return f64::from(self.e.vp.width) };
        let pw = self.e.geo[p].w;
        to_px(pw - self.e.bs[p].frame(pw).h())
    }

    fn rect_of(&self, i: usize) -> (f64, f64, f64, f64) {
        if self.inline_like(i) {
            if let Some(r) = self.e.inline_rects.get(&i) {
                let root = r.ifc_root;
                let m = self.acc[root];
                let mut out: Option<(f64, f64, f64, f64)> = None;
                for f in &r.rects {
                    let b = Self::aabb(self.abs[root].0 + f.0, self.abs[root].1 + f.1, f.2, f.3, &m);
                    // As `getBoundingClientRect`: of the boxes with an area, else the first one.
                    let empty = |r: (f64, f64, f64, f64)| r.2 <= 0.0 || r.3 <= 0.0;
                    out = Some(match out {
                        None => b,
                        Some(a) if empty(b) => a,
                        Some(a) if empty(a) => b,
                        Some(a) => {
                            let x0 = a.0.min(b.0);
                            let y0 = a.1.min(b.1);
                            (x0, y0, (a.0 + a.2).max(b.0 + b.2) - x0, (a.1 + a.3).max(b.1 + b.3) - y0)
                        }
                    });
                }
                if let Some(o) = out {
                    return o;
                }
            }
            return (self.abs[i].0, self.abs[i].1, 0.0, 0.0);
        }
        let g = self.e.geo[i];
        // The empty line before a block in an inline counts if the block has no area.
        if self.e.block_inlines.contains(&i) && (g.w <= 0 || g.h <= 0) {
            return (self.abs[i].0, self.abs[i].1, 0.0, 0.0);
        }
        Self::aabb(self.abs[i].0, self.abs[i].1, to_px(g.w), to_px(g.h), &self.acc[i])
    }

    /// Snapshot every slide (children of `#presentation-slides-wrapper`, else of `body`).
    pub fn slides(&mut self) -> Vec<(usize, SlideSnapshot)> {
        let wrapper = self.e.dom.find(|el| el.attr("id") == Some("presentation-slides-wrapper"));
        let parent = wrapper.or_else(|| self.e.dom.find(|el| el.tag == "body")).unwrap_or(0);
        let roots: Vec<usize> = self
            .e
            .dom
            .element_children(parent)
            .filter(|&c| !SKIP_TAGS.contains(&self.e.dom.element(c).map_or("", |x| x.tag.as_str())))
            .collect();
        roots.into_iter().map(|r| (r, self.slide(r))).collect()
    }

    fn slide(&mut self, root: usize) -> SlideSnapshot {
        let r = self.rect_of(root);
        let mut nodes = Vec::new();
        self.visit(root, None, (r.0, r.1), &mut nodes);
        let el = self.e.dom.element(root).expect("root");
        let note = el.attr("data-speaker-note").map(str::to_owned).or_else(|| {
            self.e.dom.descendants(root).into_iter().find_map(|d| self.e.dom.element(d).and_then(|x| x.attr("data-speaker-note")).map(str::to_owned))
        });
        SlideSnapshot { width: r.2, height: r.3, note, nodes }
    }

    fn style_map(&self, i: usize, s: &Style, w: f64, h: f64) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (name, def) in STYLE_PROPERTIES.iter().chain(EXTRA_PROPERTIES) {
            let v = self.resolved(i, s, name, w, h);
            if v != *def {
                out.insert((*name).to_owned(), v);
            }
        }
        out
    }

    fn resolved(&self, i: usize, s: &Style, name: &str, w: f64, h: f64) -> String {
        if name.starts_with("padding-") || name.starts_with("margin-") {
            let v = s.get(name);
            if let Some((px, pct)) = len_pct(v)
                && pct != 0.0
            {
                // Percentages resolve in LayoutUnits (truncated to 1/64 px).
                let px = f64::from(px) + f64::from(pct) / 100.0 * self.cb_width(i);
                return fmt_px(to_px(super::engine::lu(px as f32)) as f32);
            }
        }
        match name {
            "transform" => transform_string(s, w, h),
            "font-family" => s.resolved(name),
            "font-size" | "word-spacing" | "text-indent" | "-webkit-text-stroke-width"
            | "outline-width" | "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width"
            | "border-top-left-radius" | "border-top-right-radius" | "border-bottom-right-radius" | "border-bottom-left-radius"
            | "margin-top" | "margin-right" | "margin-bottom" | "margin-left" | "padding-top" | "padding-right"
            | "padding-bottom" | "padding-left" => {
                let v = s.get(name);
                match parse_px(v) {
                    Some(px) => fmt_px(px),
                    None => v.to_owned(),
                }
            }
            "background-image" | "mask-image" | "-webkit-mask-image" | "list-style-image" | "border-image-source" => serialize_images(s.get(name), self.e.base.as_ref()),
            "letter-spacing" => {
                let v = s.get(name);
                match parse_px(v) {
                    Some(0.0) => "normal".to_owned(),
                    Some(px) => fmt_px(px),
                    None => v.to_owned(),
                }
            }
            "align-items" | "justify-content" | "justify-items" | "align-self" | "align-content" | "justify-self" => {
                // Chromium serialises the flex-relative keywords this way.
                match s.get(name) {
                    "flex-start" => "flow-start".to_owned(),
                    "flex-end" => "flow-end".to_owned(),
                    v => v.to_owned(),
                }
            }
            "display" if s.get("-webkit-line-clamp") != "none" && s.get("-webkit-box-orient") == "vertical" => match s.get(name) {
                "-webkit-box" => "flow-root".to_owned(),
                "-webkit-inline-box" => "inline-block".to_owned(),
                v => v.to_owned(),
            },
            // Only written with what they colour.
            "-webkit-text-stroke-color" if parse_px(s.get("-webkit-text-stroke-width")).is_none_or(|w| w <= 0.0) => String::new(),
            "column-rule-color" if s.get("column-rule-style") == "none" => String::new(),
            _ => s.resolved(name),
        }
    }

    fn visit(&mut self, i: usize, parent: Option<usize>, o: (f64, f64), nodes: &mut Vec<Node>) -> Option<usize> {
        let el = self.e.dom.element(i)?.clone();
        if SKIP_TAGS.contains(&el.tag.as_str()) {
            return None;
        }
        let s = self.e.styles[i].clone()?;
        if s.display() == "none" {
            return None;
        }
        let (x, y, w, h) = self.rect_of(i);
        let g = self.e.geo[i];
        let m = self.acc[i];
        let linear = [m[0], m[1], m[2], m[3]];
        let identity = (linear[0] - 1.0).abs() < 1e-9 && linear[1].abs() < 1e-9 && linear[2].abs() < 1e-9 && (linear[3] - 1.0).abs() < 1e-9;
        let (bw, bh) = if self.inline_like(i) { self.inline_size(i) } else { (to_px(g.w), to_px(g.h)) };
        let mut node = Node {
            tag: el.tag.clone(),
            parent,
            rect: Rect { x: x - o.0, y: y - o.1, w, h },
            size: if identity { Size { w, h } } else if el.tag == "br" { Size { w: 0.0, h: 0.0 } } else { Size { w: bw, h: bh } },
            matrix: (!identity).then_some(linear),
            ..Node::default()
        };
        for (k, v) in &el.attrs {
            let keep = k == "id" || k == "class" || k == "alt" || k.starts_with("data-");
            if keep && !v.is_empty() {
                node.attrs.insert(k.clone(), v.clone());
            }
        }
        node.style = self.style_map(i, &s, bw, bh);
        if let Some(rules) = self.e.column_rules.get(&i).filter(|r| !r.is_empty()) {
            let v: Vec<String> = rules.iter().map(|&(x, y, h)| format!("{} {} {}", to_px(x), to_px(y), to_px(h))).collect();
            node.style.insert(kinora_export::snapshot::COLUMN_RULES.to_owned(), v.join(", "));
        }
        let edges = ["border-left-width", "border-right-width", "border-top-width", "border-bottom-width"];
        if identity && self.inline_like(i) && ["background-color", "background-image"].iter().chain(&edges).any(|p| node.style.contains_key(*p)) {
            node.fragments = self.fragments_of(i, o);
        }
        node.math = super::math::marks(self.e, i);
        let index = nodes.len();
        nodes.push(node);
        let mut pseudo = Vec::new();
        for (which, role, ps) in [("before", Role::Before, self.e.before[i].clone()), ("after", Role::After, self.e.after[i].clone())] {
            if let Some(ps) = ps {
                let content = ps.get("content").to_owned();
                let id = self.e.made_by.get(&(i, role)).copied().filter(|&id| self.e.has_box(id));
                let mut p = Pseudo { which: which.to_owned(), content, style: self.style_map(i, &ps, 0.0, 0.0), ..Pseudo::default() };
                if let Some(id) = id {
                    self.locate(&mut p, id, o);
                }
                pseudo.push(p);
            }
        }
        let has_pseudo = !pseudo.is_empty();
        if s.display() == "list-item"
            && let Some(content) = self.e.marker_label(i)
        {
            let look = self.e.marker.get(&i).unwrap_or(&s);
            let style = self.style_map(i, look, 0.0, 0.0);
            pseudo.push(Pseudo { which: "marker".to_owned(), content, style, ..Pseudo::default() });
        }
        nodes[index].pseudo = pseudo;
        match el.tag.as_str() {
            "img" => {
                let raw = el.attr("src").unwrap_or("").to_owned();
                let src = if raw.is_empty() { raw.clone() } else { super::engine::abs_url(self.e.base.as_ref(), &raw) };
                let n = self.e.natural_size(&raw);
                if n.is_none() && !src.is_empty() {
                    self.e.note_gap(i, super::engine::Gap::ImageSize);
                }
                if super::svg::unknown_picture(&raw) {
                    self.e.note_gap(i, super::engine::Gap::Effect);
                }
                let (nw, nh) = n.unwrap_or((0, 0));
                nodes[index].content = Some(Content::Image { src, natural_width: f64::from(nw), natural_height: f64::from(nh) });
                return Some(index);
            }
            "svg" => {
                let markup = super::svg::markup(self.e, i);
                nodes[index].content = Some(Content::Svg { markup });
                return Some(index);
            }
            "canvas" => {
                let ran = self.e.charts.get(&i).cloned();
                let live = ran.is_some();
                let chart = ran.or_else(|| super::chart::snapshot(&el));
                if chart.is_some() && !live {
                    self.e.note_gap(i, super::engine::Gap::Chart);
                }
                nodes[index].content = Some(Content::Canvas { chart, data_url: None });
                return Some(index);
            }
            "video" | "iframe" | "object" | "embed" => {
                let src = el.attr("poster").or_else(|| el.attr("src")).or_else(|| el.attr("data")).unwrap_or("").to_owned();
                nodes[index].content = Some(Content::Embed { src });
                return Some(index);
            }
            _ => {}
        }
        let mut children = Vec::new();
        let mut has_text = false;
        for c in self.e.dom.nodes[i].children.clone() {
            match &self.e.dom.nodes[c].data {
                NodeData::Text(t) => {
                    if t.is_empty() {
                        continue;
                    }
                    let lines = self.text_lines(c, t, i);
                    if !lines.is_empty() {
                        children.push(Child::Text(TextNode { text: t.clone(), lines }));
                        has_text = true;
                    }
                }
                NodeData::Element(_) => {
                    if let Some(k) = self.visit(c, Some(index), o, nodes) {
                        children.push(Child::Element(k));
                    }
                }
                NodeData::Document => {}
            }
        }
        if has_text || has_pseudo || !children.is_empty() {
            nodes[index].font = self.used_family(&s);
        }
        nodes[index].children = children;
        if let Some(v) = super::clamp::style(self.e, i, &nodes[index].children) {
            nodes[index].style.insert(kinora_export::snapshot::LINE_CLAMP.to_owned(), v);
        }
        Some(index)
    }

    /// The fragments of an inline box, if there are several.
    fn fragments_of(&self, i: usize, o: (f64, f64)) -> Vec<Rect> {
        let Some(r) = self.e.inline_rects.get(&i).filter(|r| r.rects.len() > 1) else { return Vec::new() };
        let (x, y) = self.abs[r.ifc_root];
        r.rects.iter().map(|f| Rect { x: x + f.0 - o.0, y: y + f.1 - o.1, w: f.2, h: f.3 }).collect()
    }

    /// Fill in where the generated box `id` is.
    fn locate(&self, p: &mut Pseudo, id: usize, o: (f64, f64)) {
        let Some(s) = &self.e.styles[id] else { return };
        let (x, y, w, h) = self.rect_of(id);
        let g = self.e.geo[id];
        let m = self.acc[id];
        let turned = (m[0] - 1.0).abs() > 1e-9 || m[1].abs() > 1e-9 || m[2].abs() > 1e-9 || (m[3] - 1.0).abs() > 1e-9;
        let (bw, bh) = if self.inline_like(id) { self.inline_size(id) } else { (to_px(g.w), to_px(g.h)) };
        p.style = self.style_map(id, s, bw, bh);
        p.rect = Some(Rect { x: x - o.0, y: y - o.1, w, h });
        p.size = Some(if turned { Size { w: bw, h: bh } } else { Size { w, h } });
        p.matrix = turned.then_some([m[0], m[1], m[2], m[3]]);
        for &t in &self.e.kids[id] {
            if let NodeData::Text(text) = &self.e.dom.nodes[t].data {
                p.lines.extend(self.text_lines(t, text, id));
            }
        }
    }

    /// `snapshot.js` `textLines`: the node's fragments (AABBs) of non-zero width are its
    /// lines; with several, each character goes to the line containing its box centre.
    fn text_lines(&self, node: usize, data: &str, parent: usize) -> Vec<TextLine> {
        let m = self.acc[parent];
        let origin = self.slide_origin_of(parent);
        // The node's own fragments, after those of its `::first-letter`.
        let letter = self.e.letter_of.get(&node).map(|l| l.0);
        let mut all: Vec<(f64, f64, f64, f64)> = Vec::new();
        let mut boxes: HashMap<usize, Option<(f64, f64, f64, f64)>> = HashMap::new();
        for n in letter.into_iter().chain([node]) {
            let (Some(frags), Some(&root)) = (self.e.frags.get(&n), self.e.frag_root.get(&n)) else { continue };
            let (rx, ry) = self.abs[root];
            let boxed = |x: f64, y: f64, w: f64, h: f64| Self::aabb(rx + x, ry + y, w, h, &m);
            all.extend(frags.iter().map(|f| boxed(f.x, f.y, f.w, f.h)));
            boxes.extend(self.e.char_boxes.get(&n).into_iter().flatten().map(|(at, b)| (*at, b.map(|b| boxed(b[0], b[1], b[2], b[3])))));
        }
        if !all.iter().any(|r| r.2 > 0.0 || r.3 > 0.0) {
            return Vec::new();
        }
        let lines: Vec<(f64, f64, f64, f64)> = all.into_iter().filter(|r| r.2 > 0.0).collect();
        let out = |r: &(f64, f64, f64, f64), text: String| TextLine { text, rect: Rect { x: r.0 - origin.0, y: r.1 - origin.1, w: r.2, h: r.3 } };
        match lines.len() {
            0 => return Vec::new(),
            1 => return vec![out(&lines[0], data.to_owned())],
            _ => {}
        }
        let mut texts = vec![String::new(); lines.len()];
        let mut cur = 0;
        for (bi, ch) in data.char_indices() {
            if let Some(Some(r)) = boxes.get(&bi)
                && (r.2 > 0.0 || r.3 > 0.0) {
                    let cx = r.0 + r.2 / 2.0;
                    let cy = r.1 + r.3 / 2.0;
                    for (k, l) in lines.iter().enumerate().skip(cur) {
                        if cy >= l.1 - 0.01 && cy <= l.1 + l.3 + 0.01 && cx >= l.0 - 0.51 && cx <= l.0 + l.2 + 0.51 {
                            cur = k;
                            break;
                        }
                    }
                }
            texts[cur].push(ch);
        }
        lines.iter().zip(texts).map(|(r, t)| out(r, t)).collect()
    }

    fn slide_origin_of(&self, i: usize) -> (f64, f64) {
        // Walk to the slide root (child of the wrapper / body).
        let mut cur = i;
        while let Some(p) = self.e.dom.nodes[cur].parent {
            let pe = self.e.dom.element(p);
            if pe.is_none_or(|el| el.attr("id") == Some("presentation-slides-wrapper") || el.tag == "body") {
                break;
            }
            cur = p;
        }
        let r = self.rect_of(cur);
        (r.0, r.1)
    }

    fn used_family(&mut self, s: &Style) -> Option<String> {
        let weight = s.font_weight();
        let italic = s.italic();
        for fam in s.families() {
            if is_generic(&fam) {
                return Some(fam.to_ascii_lowercase());
            }
            if self.e.fonts.available(&fam, weight, italic) {
                return Some(fam);
            }
        }
        None
    }
}

/// `url("...")` and gradients as Chromium serialises computed images.
fn serialize_images(v: &str, base: Option<&url::Url>) -> String {
    if v == "none" {
        return v.to_owned();
    }
    split_top(v, b',')
        .iter()
        .map(|layer| {
            let l = layer.trim();
            if let Some(u) = super::css::css_url(l) {
                format!("url(\"{}\")", super::engine::abs_url(base, &u))
            } else if l.contains("gradient(") {
                serialize_gradient(l)
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A gradient as Chromium serialises it: older colours as `rgb()`, corners named horizontal side
/// first, and `in oklab` left out where the stops' colours imply it.
fn serialize_gradient(g: &str) -> String {
    let Some(open) = g.find('(') else { return g.to_owned() };
    let name = &g[..open];
    let inner = &g[open + 1..];
    let inner = inner.strip_suffix(')').unwrap_or(inner);
    let mut modern = false;
    let mut parts: Vec<String> = split_top(inner, b',')
        .iter()
        .map(|p| {
            split_ws(p.trim())
                .iter()
                .map(|t| {
                    let c = color_value(t);
                    modern |= c.as_deref().is_some_and(is_modern);
                    c.unwrap_or_else(|| (*t).to_owned())
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    if let Some(first) = parts.first_mut().filter(|p| p.contains(" in ") || p.starts_with("in ") || p.starts_with("to ")) {
        let (line, space) = match first.split_once("in ") {
            Some((line, space)) => (line.trim(), space.trim()),
            None => (first.as_str(), ""),
        };
        let line = match line {
            "to top left" => "to left top",
            "to top right" => "to right top",
            "to bottom left" => "to left bottom",
            "to bottom right" => "to right bottom",
            "to bottom" => "",
            other => other,
        };
        let space = if space.is_empty() || (modern && space == "oklab") { String::new() } else { format!("in {space}") };
        *first = [line, &space].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    }
    parts.retain(|p| !p.is_empty());
    format!("{name}({})", parts.join(", "))
}

/// A JSON number as JS `String(n)` prints it.
#[must_use]
pub fn js_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e21 {
        return format!("{}", v as i64);
    }
    format!("{v}")
}

/// Chart snapshot helpers shared with [`super::chart`].
pub(crate) fn plain(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| !k.starts_with('_') && !k.starts_with('$')).map(|(k, v)| (k.clone(), plain(v))).filter(|(_, v)| !v.is_null()).collect::<Map<_, _>>()),
        Value::Array(a) => Value::Array(a.iter().map(plain).collect()),
        other => other.clone(),
    }
}
