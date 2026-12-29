//! Text bodies: `text` and `text-list` elements.

use serde_json::{Map, Value, json};

use super::color;
use super::num::{j2, round2};
use super::shape::{Frame, rot_value};
use super::xml::Node;
use super::{Converter, SlideCtx, StyleSource, ph_of, put};

/// Find the placeholder on a layout/master matching a slide placeholder.
pub fn match_placeholder<'s>(src: &'s StyleSource, ph: &Node, is_master: bool) -> Option<&'s Node> {
    // Layouts: by index, else by type. Masters: by an explicit type first.
    let phs = src.placeholders();
    let ty = ph.attr("type").unwrap_or("body");
    let by_type = || phs.iter().copied().find(|s| ph_of(s).map(|p| p.attr("type").unwrap_or("body")) == Some(ty));
    let by_idx = || ph.attr("idx").and_then(|idx| phs.iter().copied().find(|s| ph_of(s).and_then(|p| p.attr("idx")) == Some(idx)));
    if is_master && ph.attr("type").is_some() { by_type().or_else(by_idx) } else { by_idx().or_else(by_type) }
}

/// Where a text body's inherited properties come from.
struct Sources<'a> {
    own: &'a Node,
    /// Layout and master placeholder shapes (most specific first).
    inherited: Vec<&'a Node>,
    /// Master `p:txStyles` child (`p:titleStyle` / `p:bodyStyle` / `p:otherStyle`).
    master_style: Option<&'a Node>,
    placeholder: bool,
}

impl<'a> Sources<'a> {
    fn new(sp: &'a Node, ctx: &'a SlideCtx<'a>) -> Self {
        let ph = ph_of(sp);
        let mut inherited = Vec::new();
        if let Some(ph) = ph {
            for (s, is_master) in [(ctx.layout, false), (Some(ctx.master), true)] {
                let Some(s) = s else { continue };
                if let Some(m) = match_placeholder(s, ph, is_master) {
                    inherited.push(m);
                }
            }
        }
        let is_txbox = sp.at(&["p:nvSpPr", "p:cNvSpPr"]).and_then(|n| n.attr_bool("txBox")).unwrap_or(false);
        let styles = ctx.master.root.child("p:txStyles");
        let master_style = if !ctx.is_slide {
            None
        } else if let Some(ph) = ph {
            match ph.attr("type").unwrap_or("body") {
                "title" | "ctrTitle" => styles.and_then(|s| s.child("p:titleStyle")),
                "body" | "subTitle" | "obj" | "pic" | "tbl" | "chart" | "dgm" | "media" | "clipArt" => styles.and_then(|s| s.child("p:bodyStyle")),
                _ => styles.and_then(|s| s.child("p:otherStyle")),
            }
        } else if is_txbox {
            None
        } else {
            styles.and_then(|s| s.child("p:otherStyle"))
        };
        Self { own: sp, inherited, master_style, placeholder: ph.is_some() }
    }

    fn body_pr_attr(&self, name: &str) -> Option<&'a str> {
        std::iter::once(self.own).chain(self.inherited.iter().copied()).find_map(|s| s.at(&["p:txBody", "a:bodyPr"]).and_then(|b| b.attr(name)))
    }

    /// Level paragraph properties, most specific first.
    fn levels(&self, level: usize) -> Vec<&'a Node> {
        let key = format!("a:lvl{level}pPr");
        let mut out = Vec::new();
        for s in std::iter::once(self.own).chain(self.inherited.iter().copied()) {
            if let Some(l) = s.at(&["p:txBody", "a:lstStyle"]).and_then(|l| l.child(&key)) {
                out.push(l);
            }
        }
        if let Some(l) = self.master_style.and_then(|m| m.child(&key)) {
            out.push(l);
        }
        out
    }
}

/// Resolved paragraph-level settings.
struct Para<'a> {
    ppr: Option<&'a Node>,
    levels: Vec<&'a Node>,
    styled: bool,
}

impl<'a> Para<'a> {
    fn attr(&self, name: &str) -> Option<&'a str> {
        self.ppr.and_then(|p| p.attr(name)).or_else(|| self.levels.iter().find_map(|l| l.attr(name)))
    }

    fn child(&self, name: &str) -> Option<&'a Node> {
        self.ppr.and_then(|p| p.child(name)).or_else(|| self.levels.iter().find_map(|l| l.child(name)))
    }

    /// First of several alternative children (e.g. bullet kinds) from the most specific source.
    fn first_of(&self, names: &[&str]) -> Option<&'a Node> {
        let pick = |n: &'a Node| n.children.iter().find(|c| names.contains(&c.name.as_str()));
        self.ppr.and_then(pick).or_else(|| self.levels.iter().find_map(|l| pick(l)))
    }

    fn def_rpr_attr(&self, name: &str) -> Option<&'a str> {
        self.levels.iter().find_map(|l| l.child("a:defRPr").and_then(|d| d.attr(name)))
    }

    fn def_rpr_child(&self, name: &str) -> Option<&'a Node> {
        self.levels.iter().find_map(|l| l.child("a:defRPr").and_then(|d| d.child(name)))
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Run {
    text: String,
    font: Option<Map<String, Value>>,
}

const FILLS: &[&str] = &["a:solidFill", "a:gradFill", "a:noFill", "a:pattFill", "a:blipFill"];

fn resolve_typeface(face: &str, ctx: &SlideCtx<'_>) -> Option<String> {
    match face {
        "+mn-lt" | "+mn-ea" | "+mn-cs" => ctx.theme.minor_latin.clone(),
        "+mj-lt" | "+mj-ea" | "+mj-cs" => ctx.theme.major_latin.clone(),
        "" => None,
        f => Some(f.to_owned()),
    }
}

/// Font object for a run in a styled paragraph.
fn run_font(conv: &mut Converter<'_>, rpr: Option<&Node>, para: &Para<'_>, srcs: &Sources<'_>, ctx: &SlideCtx<'_>, theme_family: bool) -> Map<String, Value> {
    // `theme_family` is false for line breaks: own properties only.
    let get = |name: &str| rpr.and_then(|r| r.attr(name)).or_else(|| para.def_rpr_attr(name));
    let mut m = Map::new();
    let size_px = get("sz").and_then(|v| v.parse::<f64>().ok()).map(|sz| sz / 100.0 * 4.0 / 3.0);
    if let Some(s) = size_px {
        put(&mut m, "size", super::num::json(s));
    }
    let latin = rpr.and_then(|r| r.child("a:latin")).or_else(|| para.def_rpr_child("a:latin"));
    let mut family = latin.and_then(|l| l.attr("typeface")).and_then(|f| resolve_typeface(f, ctx));
    if family.is_none() && ctx.is_slide && theme_family {
        family.clone_from(&ctx.theme.minor_latin);
    }
    if let Some(f) = &family {
        // Break fonts are not listed among the document's fonts.
        if theme_family {
            conv.note_font(f);
        }
        put(&mut m, "family", f.clone());
    }
    let fill = rpr.and_then(|r| r.children.iter().find(|c| FILLS.contains(&c.name.as_str()))).or_else(|| para.levels.iter().find_map(|l| l.child("a:defRPr").and_then(|d| d.children.iter().find(|c| FILLS.contains(&c.name.as_str())))));
    if let Some(fill) = fill {
        let c = match fill.name.as_str() {
            "a:solidFill" => color::color_child(fill).and_then(|c| color::resolve(c, ctx.color_ctx())),
            "a:gradFill" => fill.child("a:gsLst").and_then(|l| l.child("a:gs")).and_then(color::color_child).and_then(|c| color::resolve(c, ctx.color_ctx())),
            _ => None,
        };
        if let Some(c) = c {
            put(&mut m, "color", c.hex.clone());
            if c.alpha < 1.0 {
                put(&mut m, "opacity", j2(c.alpha));
            }
        }
    }
    put(&mut m, "bold", get("b").is_some_and(|v| v == "1" || v == "true"));
    if let Some(i) = get("i") {
        put(&mut m, "italic", i == "1" || i == "true");
    }
    if get("u").is_some_and(|u| u != "none") {
        put(&mut m, "underline", true);
    }
    if let Some(ln) = para.child("a:lnSpc") {
        if let Some(p) = ln.child("a:spcPct").and_then(|p| p.attr_f64("val")) {
            put(&mut m, "line_height", j2(p / 100_000.0 * 1.2));
        } else if let Some(p) = ln.child("a:spcPts").and_then(|p| p.attr_f64("val"))
            && let Some(s) = size_px
            && s > 0.0
        {
            put(&mut m, "line_height", j2(p / 100.0 * 4.0 / 3.0 / s));
        }
    }
    if let Some(spc) = rpr.and_then(|r| r.attr_f64("spc")) {
        put(&mut m, "letter_spacing", j2(spc / 100.0 * 4.0 / 3.0));
    }
    let _ = srcs;
    m
}

#[derive(Debug, Clone, PartialEq)]
enum Bullet {
    None,
    Char(String),
    Num(String, i64),
}

/// Numbers start at 1 to 32767 (`ST_TextBulletStartAtNum`).
fn bullet_of(para: &Para<'_>) -> Bullet {
    match para.first_of(&["a:buNone", "a:buChar", "a:buAutoNum", "a:buBlip"]) {
        Some(n) if n.name == "a:buChar" => Bullet::Char(n.attr("char").unwrap_or("•").to_owned()),
        Some(n) if n.name == "a:buAutoNum" => Bullet::Num(n.attr("type").unwrap_or("arabicPeriod").to_owned(), n.attr_i64("startAt").unwrap_or(1).clamp(1, 32767)),
        _ => Bullet::None,
    }
}

fn roman(mut n: i64) -> String {
    let table = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    let mut s = String::new();
    for (v, r) in table {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

fn alpha(n: i64) -> String {
    let mut n = n;
    let mut s = Vec::new();
    while n > 0 {
        n -= 1;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        s.push(char::from(b'a' + (n % 26) as u8));
        n /= 26;
    }
    s.iter().rev().collect()
}

fn literal_marker(b: &Bullet, n: i64) -> Option<String> {
    match b {
        Bullet::None => None,
        Bullet::Char(c) => Some(format!("{c} ")),
        Bullet::Num(scheme, _) => {
            let label = if scheme.starts_with("alpha") {
                alpha((n - 1).rem_euclid(26) + 1)
            } else if scheme.starts_with("roman") {
                roman(n)
            } else {
                n.to_string()
            };
            Some(format!("{label}. "))
        }
    }
}

fn is_list_number(scheme: &str) -> bool {
    scheme.starts_with("arabic")
}

fn push_run(runs: &mut Vec<Run>, r: Run) {
    if let Some(last) = runs.last_mut()
        && last.font == r.font
    {
        last.text.push_str(&r.text);
        return;
    }
    runs.push(r);
}

fn runs_json(runs: &[Run]) -> Vec<Value> {
    runs.iter()
        .map(|r| {
            let mut m = Map::new();
            put(&mut m, "text", r.text.clone());
            if let Some(f) = &r.font {
                put(&mut m, "font", Value::Object(f.clone()));
            }
            Value::Object(m)
        })
        .collect()
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

struct ParaOut {
    runs: Vec<Run>,
    bullet: Bullet,
    align: Option<String>,
    font_px: Option<f64>,
    mar_l: f64,
    indent: f64,
    /// Space before/after in unscaled pixels (`a:spcPts` only).
    before: f64,
    after: f64,
}

/// The text element of a shape (or `None` when it has no text).
pub fn text_element(conv: &mut Converter<'_>, sp: &Node, f: &Frame, ctx: &SlideCtx<'_>) -> Option<Value> {
    let body = sp.child("p:txBody")?;
    let srcs = Sources::new(sp, ctx);
    let paragraphs: Vec<&Node> = body.children_named("a:p").collect();
    let mut paras: Vec<ParaOut> = Vec::new();
    let mut any_text = false;
    for (i, p) in paragraphs.iter().enumerate() {
        let ppr = p.child("a:pPr");
        let lvl = ppr.and_then(|n| n.attr_i64("lvl")).unwrap_or(0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let level = if srcs.placeholder { i + 1 } else { lvl as usize + 1 };
        let level = level.clamp(1, 9);
        let styled = ppr.is_some() || p.children.iter().any(|c| (c.name == "a:r" || c.name == "a:fld") && c.child("a:rPr").is_some_and(|r| !r.is_empty()));
        let para = Para { ppr, levels: if styled { srcs.levels(level) } else { Vec::new() }, styled };
        let mut runs = Vec::new();
        let mut font_px = None;
        for c in &p.children {
            match c.name.as_str() {
                "a:r" | "a:fld" => {
                    let text = c.child("a:t").map(|t| t.text.clone()).unwrap_or_default();
                    if text.is_empty() {
                        continue;
                    }
                    any_text = true;
                    let font = para.styled.then(|| run_font(conv, c.child("a:rPr"), &para, &srcs, ctx, true));
                    if font_px.is_none() {
                        font_px = font.as_ref().and_then(|m| m.get("size")).and_then(Value::as_f64);
                    }
                    push_run(&mut runs, Run { text, font });
                }
                "a:br" => {
                    // A break's font comes from its own properties only.
                    let own = Para { ppr: None, levels: Vec::new(), styled: true };
                    let font = para.styled.then(|| run_font(conv, c.child("a:rPr"), &own, &srcs, ctx, false));
                    push_run(&mut runs, Run { text: "\n".into(), font });
                }
                _ => {}
            }
        }
        let align = if para.styled { para.attr("algn").map(str::to_owned) } else { ppr.and_then(|n| n.attr("algn")).map(str::to_owned) };
        let bullet = if para.styled { bullet_of(&para) } else { Bullet::None };
        let mar_l = para.attr("marL").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        let indent = para.attr("indent").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        let spacing = |tag: &str| para.child(tag).and_then(|n| n.child("a:spcPts")).and_then(|n| n.attr_f64("val")).map_or(0.0, |v| v / 100.0 * 4.0 / 3.0);
        let (before, after) = (spacing("a:spcBef"), spacing("a:spcAft"));
        paras.push(ParaOut { runs, bullet, align, font_px, mar_l, indent, before, after });
    }
    if !any_text {
        return None;
    }
    // Insets move the box.
    let inset = |k: &str| srcs.body_pr_attr(k).and_then(|v| v.parse::<f64>().ok()).map_or(0.0, |v| v / 9525.0);
    let (l, t, r, b) = (inset("lIns"), inset("tIns"), inset("rIns"), inset("bIns"));
    let auto_fit = body.at(&["a:bodyPr", "a:spAutoFit"]).is_some();
    let (l, t, r, b) = if auto_fit { (0.0, 0.0, 0.0, 0.0) } else { (l, t, r, b) };
    // A rotated box keeps its frame and reports explicit insets as padding.
    let explicit = ["lIns", "tIns", "rIns", "bIns"].iter().any(|k| srcs.body_pr_attr(k).is_some());
    let padding = (f.rot != 0.0 && explicit && !auto_fit).then(|| json!({"left": j2(l), "right": j2(r), "top": j2(t), "bottom": j2(b)}));
    let (l, t, r, b) = if padding.is_some() { (0.0, 0.0, 0.0, 0.0) } else { (l, t, r, b) };
    // With insets the box is rounded before scaling; without, the frame is exact.
    let (bx, by, bw, bh) = if l != 0.0 || t != 0.0 || r != 0.0 || b != 0.0 {
        (round2(f.x + l), round2(f.y + t), round2(f.w - l - r), round2(f.h - t - b))
    } else {
        (f.x, f.y, f.w, f.h)
    };
    let anchor = srcs.body_pr_attr("anchor");
    let frame_pos = json!({"x": super::num::json(bx), "y": super::num::json(by)});
    let frame_size = json!({"width": super::num::json(bw), "height": super::num::json(bh)});
    let name = super::shape::name_of(sp);
    // Collapsed spacing between consecutive paragraphs.
    let gaps: Vec<f64> = paras.windows(2).map(|w| w[0].after.max(w[1].before)).collect();
    #[allow(clippy::cast_precision_loss)]
    let mean_gap = if gaps.is_empty() { 0.0 } else { gaps.iter().sum::<f64>() / gaps.len() as f64 };
    let top_anchored = matches!(anchor, None | Some("t"));

    // A list when every paragraph has the same representable marker.
    let first = paras.first().map_or(Bullet::None, |p| p.bullet.clone());
    let list_marker = match &first {
        Bullet::Char(_) => Some("bullet"),
        Bullet::Num(s, _) if is_list_number(s) => Some("number"),
        _ => None,
    };
    if let Some(marker) = list_marker
        && top_anchored
        && paras.iter().all(|p| p.bullet == first)
    {
        let items: Vec<Vec<Run>> = paras.iter().map(|p| p.runs.clone()).collect();
        let font = items.iter().flatten().find_map(|r| r.font.clone()).unwrap_or_else(bold_only);
        let font_px = paras.first().and_then(|p| p.font_px).unwrap_or(0.0);
        let mar_l = conv.px(paras.first().map_or(0.0, |p| p.mar_l));
        let indent = conv.px(paras.first().map_or(0.0, |p| p.indent));
        let marker_w = if marker == "number" { font_px * 1.1 } else { font_px * 0.35 };
        let lens: Vec<usize> = items.iter().map(|i| i.iter().map(|r| utf16_len(&r.text)).sum()).collect();
        let mut m = Map::new();
        put(&mut m, "type", "text-list");
        put(&mut m, "decorative", true);
        put(&mut m, "name", name);
        put(&mut m, "position", frame_pos);
        put(&mut m, "size", frame_size);
        if f.rot != 0.0 {
            put(&mut m, "rotation", rot_value(f.rot));
        }
        if let Some(p) = &padding {
            put(&mut m, "padding", p.clone());
        }
        put(&mut m, "font", Value::Object(font));
        put(&mut m, "marker", marker);
        // The marker starts at the first-line indent; the gap is the hanging
        // indent less an estimate of the marker width.
        put(&mut m, "marker_offset", j2((mar_l + indent).max(0.0)));
        put(&mut m, "gap", j2(mean_gap));
        put(&mut m, "marker_gap", j2((indent.abs() - marker_w).max(0.0)));
        put(&mut m, "items", items.iter().map(|i| Value::Array(runs_json(i))).collect::<Vec<_>>());
        put(&mut m, "min_items", items.len());
        put(&mut m, "max_items", items.len());
        put(&mut m, "min_item_length", lens.iter().copied().min().unwrap_or(0));
        put(&mut m, "max_item_length", lens.iter().copied().max().unwrap_or(0));
        return Some(Value::Object(m));
    }

    // Evenly spaced top-anchored paragraphs: a column of paragraph texts.
    let flex = top_anchored
        && gaps.first().is_some_and(|g| *g > 0.0)
        && gaps.iter().all(|g| *g == gaps[0])
        && paras.iter().all(|p| p.bullet == Bullet::None && !p.runs.is_empty());
    if flex {
        let child_padding = (f.rot != 0.0).then(|| padding.clone().unwrap_or_else(|| json!({"left": j2(l), "right": j2(r), "top": j2(t), "bottom": j2(b)})));
        let mut m = Map::new();
        put(&mut m, "type", "flex");
        put(&mut m, "name", name.clone());
        put(&mut m, "position", frame_pos);
        put(&mut m, "size", frame_size);
        if f.rot != 0.0 {
            put(&mut m, "rotation", rot_value(f.rot));
        }
        put(&mut m, "direction", "column");
        put(&mut m, "align_items", "stretch");
        put(&mut m, "justify_content", "flex-start");
        put(&mut m, "gap", j2(gaps[0]));
        let children: Vec<Value> = paras
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut c = Map::new();
                put(&mut c, "type", "text");
                put(&mut c, "decorative", true);
                put(&mut c, "name", format!("{name} paragraph {}", i + 1));
                text_body(&mut c, f, child_padding.as_ref(), std::slice::from_ref(p), anchor);
                Value::Object(c)
            })
            .collect();
        let count = children.len();
        put(&mut m, "children", children);
        put(&mut m, "min_children", count);
        put(&mut m, "max_children", count);
        return Some(Value::Object(m));
    }

    let mut m = Map::new();
    put(&mut m, "type", "text");
    put(&mut m, "decorative", true);
    put(&mut m, "name", name);
    put(&mut m, "position", frame_pos);
    put(&mut m, "size", frame_size);
    text_body(&mut m, f, padding.as_ref(), &paras, anchor);
    Some(Value::Object(m))
}

/// Rotation, padding, font, alignment, runs and lengths of a text element:
/// paragraphs joined with newlines, list markers as literal text.
fn text_body(m: &mut Map<String, Value>, f: &Frame, padding: Option<&Value>, paras: &[ParaOut], anchor: Option<&str>) {
    let mut runs: Vec<Run> = Vec::new();
    // One counter for all numbered paragraphs, whatever their scheme.
    let mut counter: Option<i64> = None;
    let n = paras.len();
    for (i, p) in paras.iter().enumerate() {
        let mut pr = p.runs.clone();
        let number = if let Bullet::Num(_, start) = &p.bullet {
            let v = counter.map_or(*start, |c| c + 1);
            counter = Some(v);
            v
        } else {
            0
        };
        if let Some(prefix) = literal_marker(&p.bullet, number)
            && let Some(first) = pr.first_mut()
        {
            first.text.insert_str(0, &prefix);
        }
        if i + 1 < n {
            match pr.last_mut() {
                Some(last) => last.text.push('\n'),
                None => match runs.last_mut() {
                    Some(last) => last.text.push('\n'),
                    None => pr.push(Run { text: "\n".into(), font: None }),
                },
            }
        }
        for r in pr {
            push_run(&mut runs, r);
        }
    }
    let text: String = runs.iter().map(|r| r.text.as_str()).collect();
    let len = utf16_len(&text);
    let font = runs.iter().find_map(|r| r.font.clone()).unwrap_or_else(bold_only);
    if f.rot != 0.0 {
        put(m, "rotation", rot_value(f.rot));
    }
    if let Some(p) = padding {
        put(m, "padding", p.clone());
    }
    put(m, "font", Value::Object(font));
    let mut align = Map::new();
    let h = match paras.first().and_then(|p| p.align.as_deref()) {
        Some("ctr") => "center",
        Some("r") => "right",
        Some("just" | "justLow" | "dist" | "thaiDist") => "justify",
        _ => "left",
    };
    put(&mut align, "horizontal", h);
    if let Some(a) = anchor {
        put(
            &mut align,
            "vertical",
            match a {
                "ctr" => "middle",
                "b" => "bottom",
                _ => "top",
            },
        );
    }
    put(m, "alignment", Value::Object(align));
    put(m, "runs", runs_json(&runs));
    put(m, "min_length", len / 2);
    put(m, "max_length", len);
}

fn bold_only() -> Map<String, Value> {
    let mut m = Map::new();
    put(&mut m, "bold", false);
    m
}
