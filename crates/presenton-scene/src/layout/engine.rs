//! Box layout for the deck document: computed styles for every element, then block flow,
//! absolute positioning, the flex and grid subset the Template V2 renderer emits, and inline
//! formatting (in [`super::text`]). Geometry is kept in Chromium's `LayoutUnit` (1/64 px)
//! with its truncating float conversion.

use std::collections::HashMap;

use super::css::{Cascade, PseudoElement, RuleIndex, Stylesheet, Viewport, index_sheet};
use std::sync::Arc;
use super::dom::{Dom, NodeData};
use super::font::{FontDb, Resources};
use super::style::{Style, StyleInput, compute, len_pct};

/// A `LayoutUnit` raw value (1/64 px).
pub type Lu = i32;

/// `LayoutUnit(float)`: truncation toward zero.
#[must_use]
pub fn lu(px: f32) -> Lu {
    let v = px * 64.0;
    if v.is_nan() {
        0
    } else {
        v.clamp(-1.0e9, 1.0e9) as i32
    }
}

/// `LayoutUnit::FromFloatRound`.
#[must_use]
pub fn lu_round(px: f32) -> Lu {
    (px * 64.0).round() as i32
}

/// `LayoutUnit::FromFloatCeil`.
#[must_use]
pub fn lu_ceil(px: f32) -> Lu {
    (px * 64.0).ceil() as i32
}

#[must_use]
pub fn to_px(v: Lu) -> f64 {
    f64::from(v) / 64.0
}

/// Geometry of one element's border box (untransformed).
#[derive(Debug, Clone, Copy, Default)]
pub struct Geo {
    /// Offset from the parent's border box, or from the containing block's padding box
    /// when `abs_cb` is set.
    pub x: Lu,
    pub y: Lu,
    pub w: Lu,
    pub h: Lu,
    pub abs_cb: Option<usize>,
    pub laid: bool,
}

/// One line fragment of a text node, relative to the IFC root's border box.
#[derive(Debug, Clone)]
pub struct Frag {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Per inline element: its content-area fragments (relative to the IFC root).
#[derive(Debug, Clone, Default)]
pub struct InlineRects {
    pub ifc_root: usize,
    pub rects: Vec<(f64, f64, f64, f64)>,
}

/// Things native layout does not cover (the exporter routes such slides to the browser).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Gap {
    /// LaTeX runs (KaTeX output is produced in the page by script).
    Math,
    /// A `font-family` whose `@font-face` source could not be loaded.
    MissingFont,
    /// `position: absolute` without `left`/`top` (static position approximated).
    StaticPosition,
    /// `float`.
    Float,
    /// Grid features beyond explicit tracks + auto placement.
    GridPlacement,
    /// Inline-level atomic boxes inside text.
    AtomicInline,
    /// Smart (HTML) slide: needs the browser.
    Smart,
    /// Smart slide whose scripts could not be reproduced outside a browser.
    SmartScript,
    /// Images whose natural size could not be read.
    ImageSize,
    /// Charts: resolved Chart.js scales/element styles are not reproduced.
    Chart,
    /// `display: table` and its parts.
    Table,
    /// Writing modes other than horizontal-tb.
    WritingMode,
    /// `text-align: justify` (parley's justification is used).
    Justify,
}

pub struct Engine<'r> {
    pub dom: Dom,
    pub styles: Vec<Option<Style>>,
    pub before: Vec<Option<Style>>,
    pub after: Vec<Option<Style>>,
    pub geo: Vec<Geo>,
    /// Text node → line fragments.
    pub frags: HashMap<usize, Vec<Frag>>,
    /// Text node → per-character boxes `(byte offset, [x, y, w, h])` in IFC-root
    /// coordinates (`None`: no box), for `snapshot.js`'s character-to-line assignment.
    pub char_boxes: HashMap<usize, Vec<(usize, Option<[f64; 4]>)>>,
    /// Text node → IFC root.
    pub frag_root: HashMap<usize, usize>,
    pub inline_rects: HashMap<usize, InlineRects>,
    pub fonts: FontDb<'r>,
    pub lcx: parley::LayoutContext<u32>,
    pub vp: Viewport,
    /// Extra inline declarations per element (CSSOM `element.style.x = ...` writes).
    pub overrides: HashMap<usize, Vec<(String, String)>>,
    pub gaps: HashMap<usize, Vec<Gap>>,
    /// Charts of Smart slides by canvas element.
    pub charts: HashMap<usize, presenton_export::snapshot::ChartSnapshot>,
    /// Box layouts still allowed. Nested flex and grid containers measure their contents again
    /// at every level, so a few dozen of them would take years.
    pub budget: u32,
    sheets: Vec<Stylesheet>,
    pub natural: HashMap<String, Option<(u32, u32)>>,
    pub res: &'r dyn Resources,
    /// Pending absolutely positioned elements per containing block.
    pending_abs: HashMap<usize, Vec<usize>>,
    /// IFC root → widest line (scrollable overflow width of the inline content).
    /// Horizontal extent (left, right) of each IFC root's line boxes, hanging white space
    /// excluded, relative to the root's border box.
    pub scroll_w: HashMap<usize, (Lu, Lu)>,
    /// Rule indices of the cascade's sheets, built on the first restyle.
    rule_index: Vec<Arc<RuleIndex>>,
    /// Selector-match memo used by [`Engine::restyle`] while enabled (see
    /// [`Engine::memoize_matching`]).
    match_memo: Option<super::css::MatchMemo>,
    /// Shaped paragraphs by IFC root; dropped by [`Engine::restyle`] for touched roots.
    pub(crate) text_cache: HashMap<usize, super::text::Built>,
    /// Index of the host sheet in `sheets` and the shared parsed host CSS.
    host: (Option<usize>, Option<&'static Stylesheet>),
    /// Document URL (relative URLs resolve against it).
    pub base: Option<url::Url>,
}

/// Resolve `u` against the document URL (as `img.src` / computed `url()` values report it).
#[must_use]
pub fn abs_url(base: Option<&url::Url>, u: &str) -> String {
    let t = u.trim();
    if t.is_empty() || t.starts_with("data:") {
        return t.to_owned();
    }
    match base {
        Some(b) => b.join(t).map_or_else(|_| t.to_owned(), |x| x.to_string()),
        None => t.to_owned(),
    }
}

/// Tag of the anonymous block boxes wrapped around text runs in flex and grid containers.
pub const ANON_TAG: &str = "presenton-anon";

const UA_CSS: &str = "html,address,blockquote,body,dd,div,dl,dt,fieldset,form,frame,frameset,h1,h2,h3,h4,h5,h6,noframes,ol,p,ul,center,dir,hr,menu,pre,header,footer,main,nav,section,article,aside,figure,figcaption,legend,details,summary{display:block}\
head,link,meta,script,style,title,template,noscript,area,base,basefont,datalist,param,rp{display:none}\
[hidden]{display:none}\
body{margin:8px}\
p,blockquote,figure,dl{margin-top:1em;margin-bottom:1em}\
h1{font-size:2em;margin-top:.67em;margin-bottom:.67em;font-weight:bold}\
h2{font-size:1.5em;margin-top:.83em;margin-bottom:.83em;font-weight:bold}\
h3{font-size:1.17em;margin-top:1em;margin-bottom:1em;font-weight:bold}\
li{display:list-item;text-align:match-parent}\
ul,menu,dir{list-style-type:disc;margin-top:1em;margin-bottom:1em;padding-left:40px}\
ol{list-style-type:decimal;margin-top:1em;margin-bottom:1em;padding-left:40px}\
b,strong{font-weight:bolder}\
i,em,cite,var,dfn,address{font-style:italic}\
u,ins{text-decoration:underline}\
s,strike,del{text-decoration:line-through}\
img,video,canvas,iframe,embed,object{overflow:clip}\
svg:not(:root){overflow:hidden}\
table{display:table}tr{display:table-row}td,th{display:table-cell}";

/// Elements the snapshot skips.
pub const SKIP_TAGS: &[&str] = &["script", "style", "link", "meta", "template", "noscript", "title", "head"];

pub fn is_replaced(tag: &str) -> bool {
    matches!(tag, "img" | "svg" | "canvas" | "video" | "iframe" | "object" | "embed")
}

/// Layout constraints passed to a box.
#[derive(Debug, Clone, Copy)]
pub struct Avail {
    /// Containing block width (for percentages and `auto` widths of block boxes).
    pub cb_w: Lu,
    /// Definite containing block height, if any.
    pub cb_h: Option<Lu>,
    /// Forced border-box width / height (flex/grid/abspos sizing).
    pub w: Option<Lu>,
    pub h: Option<Lu>,
    /// Shrink-to-fit width when no width is specified (abspos, inline-block).
    pub shrink: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Edges {
    pub top: Lu,
    pub right: Lu,
    pub bottom: Lu,
    pub left: Lu,
}

impl Edges {
    fn h(&self) -> Lu {
        self.left + self.right
    }
    fn v(&self) -> Lu {
        self.top + self.bottom
    }
}

impl<'r> Engine<'r> {
    /// Parse styles from the document's `<style>` elements and compute every element's style.
    pub fn new(dom: Dom, res: &'r dyn Resources, vp: Viewport, host_css: Option<&'static Stylesheet>, base: &str) -> Self {
        let base = url::Url::parse(base).ok();
        let n = dom.nodes.len();
        let mut sheets = vec![Stylesheet::parse(UA_CSS, vp)];
        let mut author_css = Vec::new();
        for i in dom.descendants(0) {
            if let Some(e) = dom.element(i)
                && e.tag == "style"
                && e.attr("type").is_none_or(|t| t == "text/css")
            {
                let host = e.attr("data-presenton-host-css").is_some() && host_css.is_some();
                author_css.push((dom.own_text(i), host));
            }
        }
        let mut host_index = None;
        for (css, host) in author_css {
            if host {
                host_index = Some(sheets.len());
                sheets.push(Stylesheet::default());
            } else {
                sheets.push(Stylesheet::parse(&css, vp));
            }
        }
        let mut fonts = FontDb::new(res);
        let all_faces: Vec<super::css::FontFace> = sheets
            .iter()
            .enumerate()
            .flat_map(|(i, s)| {
                if Some(i) == host_index {
                    host_css.map_or(&[][..], |h| &h.font_faces[..]).to_vec()
                } else {
                    s.font_faces.clone()
                }
            })
            .collect();
        for f in &all_faces {
            let mut f = f.clone();
            for src in &mut f.src {
                *src = abs_url(base.as_ref(), src);
            }
            fonts.add_font_face(&f);
        }
        let mut engine = Engine {
            dom,
            styles: vec![None; n],
            before: vec![None; n],
            after: vec![None; n],
            geo: vec![Geo::default(); n],
            frags: HashMap::new(),
            char_boxes: HashMap::new(),
            frag_root: HashMap::new(),
            inline_rects: HashMap::new(),
            fonts,
            lcx: parley::LayoutContext::new(),
            vp,
            overrides: HashMap::new(),
            gaps: HashMap::new(),
            charts: HashMap::new(),
            budget: u32::MAX,
            sheets,
            natural: HashMap::new(),
            res,
            pending_abs: HashMap::new(),
            scroll_w: HashMap::new(),
            rule_index: Vec::new(),
            match_memo: None,
            text_cache: HashMap::new(),
            host: (None, None),
            base,
        };
        engine.compute_styles_from(0, host_index, host_css);
        engine.wrap_anonymous_items();
        engine
    }

    /// The cascade of `sheets`, reusing (or filling) the per-sheet rule indices in `idx`.
    fn cascade<'s>(sheets: &'s [Stylesheet], host_index: Option<usize>, host: Option<&'s Stylesheet>, idx: &mut Vec<Arc<RuleIndex>>) -> Cascade<'s> {
        let mut c = Cascade::default();
        let mut k = 0;
        for (i, s) in sheets.iter().enumerate() {
            let sheet = if Some(i) == host_index {
                match host {
                    Some(h) => h,
                    None => continue,
                }
            } else {
                s
            };
            if idx.len() <= k {
                idx.push(Arc::new(index_sheet(sheet)));
            }
            c.push_indexed(sheet, i == 0, Arc::clone(&idx[k]));
            k += 1;
        }
        c
    }

    fn compute_styles_from(&mut self, root: usize, host_index: Option<usize>, host: Option<&'static Stylesheet>) {
        self.host = (host_index, host);
        self.restyle(root);
    }

    fn compute_one(&mut self, cascade: &Cascade<'_>, i: usize) {
        let Some(el) = self.dom.element(i) else {
            return;
        };
        let parent = self.dom.nodes[i].parent;
        let parent_style = parent.and_then(|p| self.styles[p].as_ref());
        if parent.is_some_and(|p| self.dom.element(p).is_some()) && parent_style.is_none() {
            // Inside a display:none subtree (or skipped): no box.
            self.styles[i] = None;
            return;
        }
        let tag = el.tag.clone();
        let extra = self.overrides.get(&i).map(|o| {
            o.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(";")
        });
        let input = StyleInput {
            cascade,
            dom: &self.dom,
            vp: (self.vp.width, self.vp.height),
        };
        let Some(mut s) = compute(&input, i, parent_style, None, extra.as_deref()) else {
            return;
        };
        // SVG presentation: width/height attributes act as presentational hints.
        if tag == "svg" || tag == "img" || tag == "canvas" {
            for dim in ["width", "height"] {
                let inline_has = el.attr("style").is_some_and(|st| st.split(';').any(|d| d.split(':').next().is_some_and(|k| k.trim() == dim)));
                if !inline_has && s.get(dim) == "auto"
                    && let Some(v) = el.attr(dim)
                {
                    let v = v.trim();
                    let val = if v.ends_with('%') {
                        Some(v.to_owned())
                    } else {
                        v.trim_end_matches("px").parse::<f32>().ok().map(|n| format!("{n}px"))
                    };
                    if let Some(val) = val {
                        s.set(dim, val);
                    }
                }
            }
        }
        // Blockification.
        let parent_display = parent_style.map_or("block", Style::display).to_owned();
        let position = s.get("position").to_owned();
        let blockify = matches!(parent_display.as_str(), "flex" | "inline-flex" | "grid" | "inline-grid")
            || position == "absolute"
            || position == "fixed"
            || s.get("float") != "none"
            || parent.is_some_and(|p| matches!(self.dom.nodes[p].data, NodeData::Document));
        if blockify {
            let d = match s.display() {
                "inline" | "inline-block" | "contents" if s.display() != "contents" => "block".to_owned(),
                "inline-flex" => "flex".to_owned(),
                "inline-grid" => "grid".to_owned(),
                "inline-table" => "table".to_owned(),
                d => d.to_owned(),
            };
            s.set("display", d);
        }
        if s.display() == "none" || SKIP_TAGS.contains(&tag.as_str()) && s.display() == "none" {
            self.styles[i] = if s.display() == "none" { None } else { Some(s) };
            return;
        }
        let before = compute(&input, i, Some(&s), Some(PseudoElement::Before), None);
        let after = compute(&input, i, Some(&s), Some(PseudoElement::After), None);
        self.before[i] = before.filter(|p| !matches!(p.get("content"), "none" | "normal"));
        self.after[i] = after.filter(|p| !matches!(p.get("content"), "none" | "normal"));
        if s.display().starts_with("table") || s.display() == "inline-table" {
            self.note_gap(i, Gap::Table);
        }
        if !matches!(s.get("writing-mode"), "" | "horizontal-tb") {
            self.note_gap(i, Gap::WritingMode);
        }
        self.styles[i] = Some(s);
    }

    /// Recompute the styles of `root`'s subtree (after `overrides` changed).
    pub fn restyle(&mut self, root: usize) {
        self.invalidate_text(root);
        let (hi, h) = self.host;
        let sheets = std::mem::take(&mut self.sheets);
        {
            let mut idx = std::mem::take(&mut self.rule_index);
            let cascade = Self::cascade(&sheets, hi, h, &mut idx);
            self.rule_index = idx;
            let mut cascade = cascade;
            cascade.memo = self.match_memo.take().map(std::cell::RefCell::new);
            let mut order = vec![root];
            order.extend(self.dom.descendants(root));
            for i in order {
                self.compute_one(&cascade, i);
            }
            self.match_memo = cascade.memo.map(std::cell::RefCell::into_inner);
        }
        self.sheets = sheets;
    }

    /// Drop cached shaping for IFCs that contain or are inside `root`.
    pub fn invalidate_text(&mut self, root: usize) {
        if self.text_cache.is_empty() {
            return;
        }
        let mut cur = Some(root);
        while let Some(c) = cur {
            self.text_cache.remove(&c);
            cur = self.dom.nodes[c].parent;
        }
        for d in self.dom.descendants(root) {
            self.text_cache.remove(&d);
        }
    }

    /// Drop all cached shaping (e.g. after more fonts became available).
    pub fn clear_text_cache(&mut self) {
        self.text_cache.clear();
    }

    /// Memoise selector matching across restyles (`on`), or drop the memo. Only for phases
    /// that change overrides but neither the DOM structure nor attributes selectors read.
    pub fn memoize_matching(&mut self, on: bool) {
        self.match_memo = on.then(HashMap::new);
    }

    pub fn set_override(&mut self, el: usize, prop: &str, value: Option<String>) {
        let list = self.overrides.entry(el).or_default();
        list.retain(|(k, _)| k != prop);
        if let Some(v) = value {
            list.push((prop.to_owned(), v));
        }
    }

    pub fn style(&self, i: usize) -> Option<&Style> {
        self.styles[i].as_ref()
    }

    pub fn note_gap(&mut self, el: usize, gap: Gap) {
        let v = self.gaps.entry(el).or_default();
        if !v.contains(&gap) {
            v.push(gap);
        }
    }

    // ---------------------------------------------------------------------------------------
    // Box helpers

    fn edge(s: &Style, prop: &str, cb_w: Lu) -> Lu {
        match s.len_pct(prop) {
            Some((px, pct)) => lu(px) + lu(pct / 100.0 * to_px(cb_w) as f32),
            None => 0,
        }
    }

    pub fn padding(&self, i: usize, cb_w: Lu) -> Edges {
        let Some(s) = self.style(i) else { return Edges::default() };
        Edges {
            top: Self::edge(s, "padding-top", cb_w),
            right: Self::edge(s, "padding-right", cb_w),
            bottom: Self::edge(s, "padding-bottom", cb_w),
            left: Self::edge(s, "padding-left", cb_w),
        }
    }

    pub fn border(&self, i: usize) -> Edges {
        let Some(s) = self.style(i) else { return Edges::default() };
        let b = |p: &str| lu(s.px(p).unwrap_or(0.0));
        Edges {
            top: b("border-top-width"),
            right: b("border-right-width"),
            bottom: b("border-bottom-width"),
            left: b("border-left-width"),
        }
    }

    pub fn margin(&self, i: usize, cb_w: Lu) -> (Edges, [bool; 4]) {
        let Some(s) = self.style(i) else { return (Edges::default(), [false; 4]) };
        let auto = |p: &str| s.get(p) == "auto";
        (
            Edges {
                top: Self::edge(s, "margin-top", cb_w),
                right: Self::edge(s, "margin-right", cb_w),
                bottom: Self::edge(s, "margin-bottom", cb_w),
                left: Self::edge(s, "margin-left", cb_w),
            },
            [auto("margin-top"), auto("margin-right"), auto("margin-bottom"), auto("margin-left")],
        )
    }

    /// A specified size (`width`/`height`/`min-*`/`max-*`) resolved against `base`.
    pub fn size_prop(&self, i: usize, prop: &str, base: Option<Lu>) -> Option<Lu> {
        let s = self.style(i)?;
        let (px, pct) = s.len_pct(prop)?;
        if pct != 0.0 {
            let b = base?;
            return Some(lu(px) + lu(pct / 100.0 * to_px(b) as f32));
        }
        Some(lu(px))
    }

    fn border_box_sizing(&self, i: usize) -> bool {
        self.style(i).is_some_and(|s| s.get("box-sizing") == "border-box")
    }

    /// Convert a specified size to a border-box size.
    fn to_border_box(&self, i: usize, v: Lu, horizontal: bool, cb_w: Lu) -> Lu {
        if self.border_box_sizing(i) {
            return v;
        }
        let p = self.padding(i, cb_w);
        let b = self.border(i);
        if horizontal { v + p.h() + b.h() } else { v + p.v() + b.v() }
    }

    fn clamp_w(&self, i: usize, w: Lu, cb_w: Lu) -> Lu {
        let pb = self.min_pb(i, true, cb_w);
        let mut w = w;
        if let Some(mx) = self.size_prop(i, "max-width", Some(cb_w)) {
            w = w.min(self.to_border_box(i, mx, true, cb_w));
        }
        if let Some(mn) = self.size_prop(i, "min-width", Some(cb_w)) {
            w = w.max(self.to_border_box(i, mn, true, cb_w));
        }
        w.max(pb)
    }

    fn clamp_h(&self, i: usize, h: Lu, cb_w: Lu, cb_h: Option<Lu>) -> Lu {
        let pb = self.min_pb(i, false, cb_w);
        let mut h = h;
        if let Some(mx) = self.size_prop(i, "max-height", cb_h) {
            h = h.min(self.to_border_box(i, mx, false, cb_w));
        }
        if let Some(mn) = self.size_prop(i, "min-height", cb_h) {
            h = h.max(self.to_border_box(i, mn, false, cb_w));
        }
        h.max(pb)
    }

    fn min_pb(&self, i: usize, horizontal: bool, cb_w: Lu) -> Lu {
        let p = self.padding(i, cb_w);
        let b = self.border(i);
        if horizontal { p.h() + b.h() } else { p.v() + b.v() }
    }

    pub fn is_positioned(&self, i: usize) -> bool {
        self.style(i).is_some_and(|s| s.get("position") != "static" || s.get("transform") != "none")
    }

    fn is_abs(&self, i: usize) -> bool {
        self.style(i).is_some_and(|s| matches!(s.get("position"), "absolute" | "fixed"))
    }

    /// In-flow box children and whether the box establishes an inline formatting context.
    pub fn box_children(&self, i: usize) -> Vec<usize> {
        self.dom.nodes[i]
            .children
            .iter()
            .copied()
            .filter(|&c| match &self.dom.nodes[c].data {
                NodeData::Element(e) => self.styles[c].is_some() && !SKIP_TAGS.contains(&e.tag.as_str()),
                NodeData::Text(_) => true,
                NodeData::Document => false,
            })
            .collect()
    }

    fn is_inline_level(&self, c: usize) -> bool {
        match &self.dom.nodes[c].data {
            NodeData::Text(_) => true,
            NodeData::Element(_) => self.style(c).is_some_and(|s| {
                !self.is_abs(c) && matches!(s.display(), "inline" | "inline-block" | "inline-flex" | "inline-grid" | "inline-table")
            }),
            NodeData::Document => false,
        }
    }

    /// Contiguous text runs directly inside flex and grid containers become anonymous
    /// block items (an [`ANON_TAG`] element, transparent to the snapshot).
    fn wrap_anonymous_items(&mut self) {
        let containers: Vec<usize> = (0..self.dom.nodes.len())
            .filter(|&i| self.style(i).is_some_and(|s| matches!(s.display(), "flex" | "inline-flex" | "grid" | "inline-grid")))
            .collect();
        for i in containers {
            let kids = self.dom.nodes[i].children.clone();
            if !kids.iter().any(|&c| matches!(self.dom.nodes[c].data, NodeData::Text(_)) && !self.whitespace_only(c, i)) {
                continue;
            }
            let mut out: Vec<usize> = Vec::new();
            let mut run: Vec<usize> = Vec::new();
            let flush = |this: &mut Self, run: &mut Vec<usize>, out: &mut Vec<usize>| {
                if run.is_empty() {
                    return;
                }
                if run.iter().all(|&c| this.whitespace_only(c, i)) {
                    out.append(run);
                    return;
                }
                let anon = this.dom.nodes.len();
                this.dom.nodes.push(super::dom::DomNode {
                    parent: Some(i),
                    children: std::mem::take(run),
                    data: NodeData::Element(super::dom::Element {
                        tag: ANON_TAG.into(),
                        attrs: vec![("style".into(), "display:block".into())],
                        svg: false,
                    }),
                });
                for &c in &this.dom.nodes[anon].children.clone() {
                    this.dom.nodes[c].parent = Some(anon);
                }
                this.styles.push(None);
                this.before.push(None);
                this.after.push(None);
                this.geo.push(Geo::default());
                out.push(anon);
            };
            for c in kids {
                if matches!(self.dom.nodes[c].data, NodeData::Text(_)) {
                    run.push(c);
                } else {
                    flush(self, &mut run, &mut out);
                    out.push(c);
                }
            }
            flush(self, &mut run, &mut out);
            self.dom.nodes[i].children = out;
        }
        self.restyle(0);
    }

    fn whitespace_only(&self, c: usize, parent: usize) -> bool {
        if let NodeData::Text(t) = &self.dom.nodes[c].data {
            let ws = self.style(parent).map_or("normal", |s| s.get("white-space"));
            let collapsible = matches!(ws, "normal" | "nowrap" | "pre-line");
            collapsible && t.chars().all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
        } else {
            false
        }
    }

    /// Whether `i`'s in-flow content is inline (establishes an IFC).
    pub fn has_inline_content(&self, i: usize) -> bool {
        let kids = self.box_children(i);
        kids.iter().any(|&c| self.is_inline_level(c) && !self.whitespace_only(c, i))
            && !kids.iter().any(|&c| !self.is_inline_level(c) && !self.is_abs(c))
    }

    // ---------------------------------------------------------------------------------------
    // Layout

    /// Lay out element `i`; returns its border-box size and stores it in `geo`.
    pub fn layout(&mut self, i: usize, av: Avail) -> (Lu, Lu) {
        if self.budget == 0 {
            return (0, 0);
        }
        self.budget -= 1;
        let Some(s) = self.style(i) else {
            return (0, 0);
        };
        let display = s.display().to_owned();
        let tag = self.dom.element(i).map(|e| e.tag.clone()).unwrap_or_default();
        let cb_w = av.cb_w;
        let pad = self.padding(i, cb_w);
        let bor = self.border(i);
        let (mar, _) = self.margin(i, cb_w);
        // Width.
        let w = if let Some(w) = av.w {
            w
        } else if let Some(sw) = self.size_prop(i, "width", Some(cb_w)) {
            self.clamp_w(i, self.to_border_box(i, sw, true, cb_w), cb_w)
        } else if is_replaced(&tag) {
            let (nw, nh) = self.replaced_natural(i);
            let h_spec = self.size_prop(i, "height", av.cb_h).map(|h| self.to_border_box(i, h, false, cb_w));
            let w0 = match h_spec {
                Some(h) if nh > 0 => (i64::from(h) * i64::from(nw) / i64::from(nh)) as Lu,
                _ => nw,
            };
            self.clamp_w(i, w0, cb_w)
        } else if av.shrink || matches!(display.as_str(), "inline-block" | "inline-flex" | "inline-grid") {
            let avail = cb_w - mar.h();
            let (mn, mx) = self.intrinsic_widths(i);
            self.clamp_w(i, mx.min(avail.max(mn)), cb_w)
        } else {
            self.clamp_w(i, (cb_w - mar.h()).max(0), cb_w)
        };
        let content_w = (w - pad.h() - bor.h()).max(0);
        let spec_h = av.h.or_else(|| {
            self.size_prop(i, "height", av.cb_h).map(|h| self.clamp_h(i, self.to_border_box(i, h, false, cb_w), cb_w, av.cb_h))
        });
        let content_h_def = spec_h.map(|h| (h - pad.v() - bor.v()).max(0));
        let origin = (bor.left + pad.left, bor.top + pad.top);
        let content_h = if is_replaced(&tag) {
            let (nw, nh) = self.replaced_natural(i);
            if spec_h.is_some() {
                0
            } else if nw > 0 {
                (i64::from(content_w) * i64::from(nh) / i64::from(nw)) as Lu
            } else {
                nh
            }
        } else {
            match display.as_str() {
                "flex" | "inline-flex" => self.layout_flex(i, content_w, content_h_def, origin, av.cb_h),
                "grid" | "inline-grid" => self.layout_grid(i, content_w, content_h_def, origin),
                _ => {
                    if self.has_inline_content(i) {
                        let h = super::text::layout_ifc(self, i, content_w, origin);
                        // Out-of-flow children.
                        for c in self.box_children(i) {
                            if self.is_abs(c) {
                                self.queue_abs(i, c);
                            }
                        }
                        h
                    } else {
                        self.layout_block_children(i, content_w, content_h_def, origin)
                    }
                }
            }
        };
        let h = match spec_h {
            Some(h) => h,
            None => self.clamp_h(i, content_h + pad.v() + bor.v(), cb_w, av.cb_h),
        };
        let g = &mut self.geo[i];
        g.w = w;
        g.h = h;
        g.laid = true;
        if self.is_positioned(i) || matches!(self.dom.nodes[i].parent.map(|p| &self.dom.nodes[p].data), Some(NodeData::Document)) {
            self.flush_abs(i);
        }
        (w, h)
    }

    fn queue_abs(&mut self, parent: usize, c: usize) {
        // Containing block: nearest positioned ancestor (or the root).
        let mut cb = parent;
        loop {
            if self.is_positioned(cb) {
                break;
            }
            match self.dom.nodes[cb].parent {
                Some(p) if self.dom.element(p).is_some() => cb = p,
                _ => break,
            }
        }
        self.pending_abs.entry(cb).or_default().push(c);
        // Static position: the parent's content origin (approximation).
        let pad = self.padding(parent, self.geo[parent].w);
        let bor = self.border(parent);
        self.geo[c].x = bor.left + pad.left;
        self.geo[c].y = bor.top + pad.top;
        self.geo[c].abs_cb = None;
    }

    fn flush_abs(&mut self, cb: usize) {
        let Some(list) = self.pending_abs.remove(&cb) else { return };
        let bor = self.border(cb);
        let pw = self.geo[cb].w - bor.h();
        let ph = self.geo[cb].h - bor.v();
        for c in list {
            self.layout_abs(c, cb, pw, ph);
        }
    }

    fn layout_abs(&mut self, c: usize, cb: usize, pw: Lu, ph: Lu) {
        let Some(s) = self.style(c) else { return };
        let off = |p: &str, base: Lu| -> Option<Lu> {
            let (px, pct) = s.len_pct(p)?;
            Some(lu(px) + lu(pct / 100.0 * to_px(base) as f32))
        };
        let left = off("left", pw);
        let right = off("right", pw);
        let top = off("top", ph);
        let bottom = off("bottom", ph);
        let (mar, _) = self.margin(c, pw);
        if left.is_none() && right.is_none() || top.is_none() && bottom.is_none() {
            self.note_gap(c, Gap::StaticPosition);
        }
        let spec_w = self.size_prop(c, "width", Some(pw)).map(|w| self.clamp_w(c, self.to_border_box(c, w, true, pw), pw));
        let w = match (spec_w, left, right) {
            (Some(w), ..) => Some(w),
            (None, Some(l), Some(r)) => Some(self.clamp_w(c, pw - l - r - mar.h(), pw)),
            _ => None,
        };
        let spec_h = self.size_prop(c, "height", Some(ph)).map(|h| self.clamp_h(c, self.to_border_box(c, h, false, pw), pw, Some(ph)));
        let h = match (spec_h, top, bottom) {
            (Some(h), ..) => Some(h),
            (None, Some(t), Some(b)) => Some(self.clamp_h(c, ph - t - b - mar.v(), pw, Some(ph))),
            _ => None,
        };
        let (w, h) = self.layout(c, Avail { cb_w: pw, cb_h: Some(ph), w, h, shrink: true });
        let x = match (left, right) {
            (Some(l), _) => l + mar.left,
            (None, Some(r)) => pw - r - mar.right - w,
            (None, None) => self.geo[c].x,
        };
        let y = match (top, bottom) {
            (Some(t), _) => t + mar.top,
            (None, Some(b)) => ph - b - mar.bottom - h,
            (None, None) => self.geo[c].y,
        };
        let g = &mut self.geo[c];
        g.x = x;
        g.y = y;
        g.abs_cb = Some(cb);
    }

    /// Block flow of block-level children (with anonymous blocks around inline runs).
    fn layout_block_children(&mut self, i: usize, content_w: Lu, content_h: Option<Lu>, origin: (Lu, Lu)) -> Lu {
        let mut y = 0;
        let mut prev_margin: Option<Lu> = None;
        for c in self.box_children(i) {
            if matches!(self.dom.nodes[c].data, NodeData::Text(_)) {
                if !self.whitespace_only(c, i) {
                    self.note_gap(i, Gap::AtomicInline);
                }
                continue;
            }
            if self.is_abs(c) {
                self.queue_abs(i, c);
                self.geo[c].y = origin.1 + y;
                continue;
            }
            if self.style(c).is_some_and(|s| s.get("float") != "none") {
                self.note_gap(c, Gap::Float);
            }
            let (mar, auto) = self.margin(c, content_w);
            let (w, h) = self.layout(c, Avail { cb_w: content_w, cb_h: content_h, w: None, h: None, shrink: false });
            // Margin collapsing between siblings.
            let top = match prev_margin {
                Some(pm) => collapse(pm, mar.top) - pm,
                None => mar.top,
            };
            let x = if auto[1] && auto[3] {
                (content_w - w) / 2
            } else if auto[3] {
                content_w - w - mar.right
            } else {
                mar.left
            };
            y += top;
            self.geo[c].x = origin.0 + x;
            self.geo[c].y = origin.1 + y;
            y += h + mar.bottom;
            prev_margin = Some(mar.bottom);
        }
        y
    }

    /// Replaced elements' natural size (CSS px → Lu); 300×150 when unknown.
    pub fn replaced_natural(&mut self, i: usize) -> (Lu, Lu) {
        let Some(e) = self.dom.element(i) else { return (0, 0) };
        match e.tag.as_str() {
            "img" => {
                let src = e.attr("src").unwrap_or("").to_owned();
                let n = self.natural_size(&src);
                n.map_or((0, 0), |(w, h)| (lu(w as f32), lu(h as f32)))
            }
            "canvas" => {
                let w = e.attr("width").and_then(|v| v.parse::<f32>().ok()).unwrap_or(300.0);
                let h = e.attr("height").and_then(|v| v.parse::<f32>().ok()).unwrap_or(150.0);
                (lu(w), lu(h))
            }
            _ => (lu(300.0), lu(150.0)),
        }
    }

    pub fn natural_size(&mut self, src: &str) -> Option<(u32, u32)> {
        if let Some(v) = self.natural.get(src) {
            return *v;
        }
        let v = self.res.fetch(&abs_url(self.base.as_ref(), src)).and_then(|b| super::image::image_size(&b));
        self.natural.insert(src.to_owned(), v);
        v
    }

    // ---------------------------------------------------------------------------------------
    // Intrinsic sizes (border-box widths): (min-content, max-content)

    pub fn intrinsic_widths(&mut self, i: usize) -> (Lu, Lu) {
        if self.budget == 0 {
            return (0, 0);
        }
        self.budget -= 1;
        let Some(s) = self.style(i) else { return (0, 0) };
        let display = s.display().to_owned();
        let pad = self.padding(i, 0);
        let bor = self.border(i);
        let pb = pad.h() + bor.h();
        if let Some(w) = self.size_prop(i, "width", None) {
            let w = self.to_border_box(i, w, true, 0);
            let w = self.clamp_w(i, w, 0);
            return (w, w);
        }
        let tag = self.dom.element(i).map(|e| e.tag.clone()).unwrap_or_default();
        if is_replaced(&tag) {
            let (nw, nh) = self.replaced_natural(i);
            let w = match self.size_prop(i, "height", None) {
                Some(h) if nh > 0 => (i64::from(self.to_border_box(i, h, false, 0)) * i64::from(nw) / i64::from(nh)) as Lu,
                _ => nw,
            };
            return (w, w);
        }
        let (mn, mx) = match display.as_str() {
            "flex" | "inline-flex" => {
                let row = s.get("flex-direction").starts_with("row");
                let gap = lu(s.px("column-gap").unwrap_or(0.0));
                let kids: Vec<usize> = self.dom.element_children(i).filter(|&c| self.style(c).is_some() && !self.is_abs(c)).collect();
                let mut mn = 0;
                let mut mx = 0;
                let n = kids.len() as Lu;
                for c in kids {
                    let (cmn, cmx) = self.intrinsic_widths(c);
                    let (m, _) = self.margin(c, 0);
                    if row {
                        mn += cmn + m.h();
                        mx += cmx + m.h();
                    } else {
                        mn = mn.max(cmn + m.h());
                        mx = mx.max(cmx + m.h());
                    }
                }
                if row && n > 1 {
                    mn += gap * (n - 1);
                    mx += gap * (n - 1);
                }
                (mn, mx)
            }
            "grid" | "inline-grid" => super::grid::intrinsic(self, i),
            _ => {
                if self.has_inline_content(i) {
                    super::text::ifc_intrinsic(self, i)
                } else {
                    let mut mn = 0;
                    let mut mx = 0;
                    for c in self.box_children(i) {
                        if matches!(self.dom.nodes[c].data, NodeData::Text(_)) || self.is_abs(c) {
                            continue;
                        }
                        let (cmn, cmx) = self.intrinsic_widths(c);
                        let (m, _) = self.margin(c, 0);
                        mn = mn.max(cmn + m.h());
                        mx = mx.max(cmx + m.h());
                    }
                    (mn, mx)
                }
            }
        };
        let mn = self.clamp_w(i, mn + pb, 0);
        let mx = self.clamp_w(i, mx + pb, 0);
        (mn, mx)
    }

    // ---------------------------------------------------------------------------------------
    // Flex

    #[allow(clippy::too_many_lines)]
    fn layout_flex(&mut self, i: usize, cw: Lu, ch: Option<Lu>, origin: (Lu, Lu), _outer_cb_h: Option<Lu>) -> Lu {
        let s = self.style(i).expect("style").clone();
        let dir = s.get("flex-direction").to_owned();
        let row = dir.starts_with("row");
        let reverse = dir.ends_with("reverse");
        let wrap = s.get("flex-wrap") != "nowrap";
        let main_gap = lu(if row { s.px("column-gap") } else { s.px("row-gap") }.unwrap_or(0.0));
        let cross_gap = lu(if row { s.px("row-gap") } else { s.px("column-gap") }.unwrap_or(0.0));
        let main_avail: Option<Lu> = if row { Some(cw) } else { ch };
        let mut items: Vec<usize> = Vec::new();
        for c in self.box_children(i) {
            match &self.dom.nodes[c].data {
                NodeData::Text(_) => {
                    if !self.whitespace_only(c, i) {
                        self.note_gap(i, Gap::AtomicInline);
                    }
                }
                _ => {
                    if self.is_abs(c) {
                        self.queue_abs(i, c);
                    } else {
                        items.push(c);
                    }
                }
            }
        }
        items.sort_by_key(|&c| self.style(c).and_then(|s| s.get("order").parse::<i32>().ok()).unwrap_or(0));
        struct Item {
            el: usize,
            base: Lu,
            hypo: Lu,
            min: Lu,
            max: Lu,
            grow: f32,
            shrink: f32,
            main: Lu,
            cross: Lu,
            mar: Edges,
            auto: [bool; 4],
            frozen: bool,
        }
        let mut its: Vec<Item> = Vec::new();
        for &c in &items {
            let cs = self.style(c).expect("style").clone();
            let (mar, auto) = self.margin(c, cw);
            let grow: f32 = cs.get("flex-grow").parse().unwrap_or(0.0);
            let shrink: f32 = cs.get("flex-shrink").parse().unwrap_or(1.0);
            let main_prop = if row { "width" } else { "height" };
            let basis = cs.get("flex-basis").to_owned();
            let basis_v = if basis == "auto" || basis == "content" {
                None
            } else {
                len_pct(&basis).and_then(|(px, pct)| {
                    if pct == 0.0 {
                        Some(lu(px))
                    } else {
                        main_avail.map(|m| lu(px) + lu(pct / 100.0 * to_px(m) as f32))
                    }
                })
            };
            let main_size_spec = self
                .size_prop(c, main_prop, if row { Some(cw) } else { ch })
                .map(|v| self.to_border_box(c, v, row, cw));
            let base = if let Some(b) = basis_v {
                self.to_border_box(c, b, row, cw)
            } else if let Some(m) = main_size_spec.filter(|_| basis == "auto") {
                m
            } else if row {
                self.intrinsic_widths(c).1
            } else {
                // Column: content height at the item's cross size.
                let w = self.flex_cross_width(c, cw, &s);
                self.layout(c, Avail { cb_w: cw, cb_h: ch, w: Some(w), h: None, shrink: false }).1
            };
            let (min, max) = if row {
                let mn = self.size_prop(c, "min-width", Some(cw)).map(|v| self.to_border_box(c, v, true, cw));
                let mn = match mn {
                    Some(v) => v,
                    None if cs.get("min-width") == "auto" && cs.get("overflow-x") == "visible" => {
                        let content_min = self.intrinsic_widths(c).0;
                        match main_size_spec {
                            Some(sz) => content_min.min(sz),
                            None => content_min,
                        }
                    }
                    None => 0,
                };
                let mx = self.size_prop(c, "max-width", Some(cw)).map_or(Lu::MAX, |v| self.to_border_box(c, v, true, cw));
                (mn.max(self.min_pb(c, true, cw)), mx)
            } else {
                let mn = self.size_prop(c, "min-height", ch).map(|v| self.to_border_box(c, v, false, cw));
                let mn = match mn {
                    Some(v) => v,
                    None if cs.get("min-height") == "auto" && cs.get("overflow-y") == "visible" => {
                        let w = self.flex_cross_width(c, cw, &s);
                        let content = self.layout(c, Avail { cb_w: cw, cb_h: None, w: Some(w), h: None, shrink: false }).1;
                        match main_size_spec {
                            Some(sz) => content.min(sz),
                            None => content,
                        }
                    }
                    None => 0,
                };
                let mx = self.size_prop(c, "max-height", ch).map_or(Lu::MAX, |v| self.to_border_box(c, v, false, cw));
                (mn.max(self.min_pb(c, false, cw)), mx)
            };
            let hypo = base.clamp(min, max.max(min));
            its.push(Item { el: c, base, hypo, min, max, grow, shrink, main: hypo, cross: 0, mar, auto, frozen: false });
        }
        // Lines.
        let main_margins = |it: &Item| if row { it.mar.h() } else { it.mar.v() };
        let mut lines: Vec<Vec<usize>> = Vec::new();
        {
            let mut cur: Vec<usize> = Vec::new();
            let mut used = 0;
            for (k, it) in its.iter().enumerate() {
                let sz = it.hypo + main_margins(it);
                if wrap && !cur.is_empty() && main_avail.is_some_and(|m| used + main_gap + sz > m) {
                    lines.push(std::mem::take(&mut cur));
                    used = 0;
                }
                if !cur.is_empty() {
                    used += main_gap;
                }
                used += sz;
                cur.push(k);
            }
            if !cur.is_empty() {
                lines.push(cur);
            }
        }
        // Resolve flexible lengths per line.
        for line in &lines {
            let Some(avail) = main_avail else {
                for &k in line {
                    its[k].main = its[k].hypo;
                }
                continue;
            };
            let gaps = main_gap * (line.len() as Lu - 1).max(0);
            let sum_hypo: Lu = line.iter().map(|&k| its[k].hypo + main_margins(&its[k])).sum::<Lu>() + gaps;
            let growing = sum_hypo < avail;
            for &k in line {
                let it = &mut its[k];
                it.frozen = if growing { it.grow == 0.0 || it.base > it.hypo } else { it.shrink == 0.0 || it.base < it.hypo };
                it.main = if it.frozen { it.hypo } else { it.base };
            }
            for _ in 0..=line.len() {
                if line.iter().all(|&k| its[k].frozen) {
                    break;
                }
                let used: Lu = line.iter().map(|&k| (if its[k].frozen { its[k].main } else { its[k].base }) + main_margins(&its[k])).sum::<Lu>() + gaps;
                let free = avail - used;
                let unfrozen: Vec<usize> = line.iter().copied().filter(|&k| !its[k].frozen).collect();
                if growing {
                    let total: f32 = unfrozen.iter().map(|&k| its[k].grow).sum();
                    let free = if total < 1.0 { (free as f32 * total) as Lu } else { free };
                    for &k in &unfrozen {
                        let share = if total > 0.0 { (f64::from(free) * f64::from(its[k].grow) / f64::from(total)) as Lu } else { 0 };
                        its[k].main = its[k].base + share;
                    }
                } else {
                    let total: f64 = unfrozen.iter().map(|&k| f64::from(its[k].shrink) * f64::from(its[k].base)).sum();
                    for &k in &unfrozen {
                        let scaled = f64::from(its[k].shrink) * f64::from(its[k].base);
                        let share = if total > 0.0 { (f64::from(free) * scaled / total) as Lu } else { 0 };
                        its[k].main = its[k].base + share;
                    }
                }
                // Clamp and freeze violators.
                let mut total_violation = 0;
                let mut viol: Vec<(usize, Lu)> = Vec::new();
                for &k in &unfrozen {
                    let clamped = its[k].main.clamp(its[k].min, its[k].max.max(its[k].min));
                    viol.push((k, clamped - its[k].main));
                    total_violation += clamped - its[k].main;
                }
                for (k, v) in viol {
                    let it = &mut its[k];
                    if total_violation == 0 || (total_violation > 0 && v > 0) || (total_violation < 0 && v < 0) {
                        it.main += v;
                        it.frozen = true;
                    }
                }
                if total_violation == 0 {
                    for &k in &unfrozen {
                        its[k].frozen = true;
                    }
                }
            }
        }
        // Cross sizes: lay out items at their main size.
        let align_items = s.get("align-items").to_owned();
        let mut line_cross: Vec<Lu> = Vec::new();
        for line in &lines {
            let mut maxc = 0;
            for &k in line {
                let c = its[k].el;
                let cs = self.style(c).expect("style").clone();
                let align = item_align(&cs, &align_items);
                let cross_spec = if row {
                    self.size_prop(c, "height", ch).map(|v| self.to_border_box(c, v, false, cw))
                } else {
                    self.size_prop(c, "width", Some(cw)).map(|v| self.to_border_box(c, v, true, cw))
                };
                let cross = if row {
                    let (_, h) = self.layout(c, Avail { cb_w: cw, cb_h: ch, w: Some(its[k].main), h: cross_spec, shrink: false });
                    h
                } else {
                    let w = match cross_spec {
                        Some(w) => w,
                        None if align == "stretch" => (cw - its[k].mar.h()).max(0),
                        None => {
                            let (mn, mx) = self.intrinsic_widths(c);
                            mx.min((cw - its[k].mar.h()).max(mn))
                        }
                    };
                    let w = self.clamp_w(c, w, cw);
                    self.layout(c, Avail { cb_w: cw, cb_h: ch, w: Some(w), h: Some(its[k].main), shrink: false });
                    w
                };
                its[k].cross = cross;
                let m = if row { its[k].mar.v() } else { its[k].mar.h() };
                maxc = maxc.max(cross + m);
            }
            line_cross.push(maxc);
        }
        let container_cross = if row { ch } else { Some(cw) };
        if lines.len() == 1
            && let Some(cc) = container_cross
        {
            line_cross[0] = cc;
        }
        // Stretch.
        for (li, line) in lines.iter().enumerate() {
            for &k in line {
                let c = its[k].el;
                let cs = self.style(c).expect("style").clone();
                let align = item_align(&cs, &align_items);
                let cross_auto = if row { cs.get("height") == "auto" } else { cs.get("width") == "auto" };
                let auto_margin = if row { its[k].auto[0] || its[k].auto[2] } else { its[k].auto[1] || its[k].auto[3] };
                if align == "stretch" && cross_auto && !auto_margin {
                    let m = if row { its[k].mar.v() } else { its[k].mar.h() };
                    let target = (line_cross[li] - m).max(0);
                    let target = if row { self.clamp_h(c, target, cw, ch) } else { self.clamp_w(c, target, cw) };
                    if target != its[k].cross {
                        its[k].cross = target;
                        if row {
                            self.layout(c, Avail { cb_w: cw, cb_h: ch, w: Some(its[k].main), h: Some(target), shrink: false });
                        } else {
                            self.layout(c, Avail { cb_w: cw, cb_h: ch, w: Some(target), h: Some(its[k].main), shrink: false });
                        }
                    } else if row {
                        self.layout(c, Avail { cb_w: cw, cb_h: ch, w: Some(its[k].main), h: Some(target), shrink: false });
                    }
                }
            }
        }
        // Main-axis positions.
        let justify = s.get("justify-content").to_owned();
        let main_size = main_avail.unwrap_or_else(|| {
            lines
                .iter()
                .map(|l| l.iter().map(|&k| its[k].main + main_margins(&its[k])).sum::<Lu>() + main_gap * (l.len() as Lu - 1).max(0))
                .max()
                .unwrap_or(0)
        });
        let mut cross_pos = 0;
        let total_cross: Lu = line_cross.iter().sum::<Lu>() + cross_gap * (line_cross.len() as Lu - 1).max(0);
        for (li, line) in lines.iter().enumerate() {
            let used: Lu = line.iter().map(|&k| its[k].main + main_margins(&its[k])).sum::<Lu>() + main_gap * (line.len() as Lu - 1).max(0);
            let free = main_size - used;
            let n = line.len() as Lu;
            let auto_count: Lu = line
                .iter()
                .map(|&k| {
                    let a = its[k].auto;
                    if row { Lu::from(a[1]) + Lu::from(a[3]) } else { Lu::from(a[0]) + Lu::from(a[2]) }
                })
                .sum();
            let (mut pos, between) = if auto_count > 0 && free > 0 {
                (0, 0)
            } else {
                match justify.as_str() {
                    "flex-end" | "end" | "right" => (free, 0),
                    "center" => (free / 2, 0),
                    "space-between" if n > 1 && free > 0 => (0, free / (n - 1)),
                    "space-around" if free > 0 => (free / (2 * n), free / n),
                    "space-evenly" if free > 0 => (free / (n + 1), free / (n + 1)),
                    "space-around" | "space-evenly" => (free / 2, 0),
                    _ => (0, 0),
                }
            };
            let auto_share = if auto_count > 0 && free > 0 { free / auto_count } else { 0 };
            let order: Vec<usize> = if reverse { line.iter().rev().copied().collect() } else { line.clone() };
            if reverse && auto_count == 0 {
                pos = match justify.as_str() {
                    "flex-end" | "end" => 0,
                    "center" => free / 2,
                    "flex-start" | "start" | "normal" => free,
                    _ => pos,
                };
            }
            for (idx, &k) in order.iter().enumerate() {
                let it = &its[k];
                let (m_start, m_end, a_start, a_end) = if row {
                    (it.mar.left, it.mar.right, it.auto[3], it.auto[1])
                } else {
                    (it.mar.top, it.mar.bottom, it.auto[0], it.auto[2])
                };
                if a_start {
                    pos += auto_share;
                }
                let main_off = pos + m_start;
                pos += m_start + it.main + m_end;
                if a_end {
                    pos += auto_share;
                }
                if idx + 1 < order.len() {
                    pos += main_gap + between;
                }
                // Cross offset.
                let c = it.el;
                let cs = self.style(c).expect("style").clone();
                let align = item_align(&cs, &align_items);
                let (cm_start, cm_end, ca_start, ca_end) = if row {
                    (it.mar.top, it.mar.bottom, it.auto[0], it.auto[2])
                } else {
                    (it.mar.left, it.mar.right, it.auto[3], it.auto[1])
                };
                let cfree = line_cross[li] - it.cross - cm_start - cm_end;
                let cross_off = if ca_start && ca_end {
                    cfree / 2
                } else if ca_start {
                    cfree
                } else if ca_end {
                    0
                } else {
                    match align.as_str() {
                        "flex-end" | "end" | "self-end" => cfree,
                        "center" => cfree / 2,
                        _ => 0,
                    }
                } + cm_start;
                let (x, y) = if row { (main_off, cross_pos + cross_off) } else { (cross_pos + cross_off, main_off) };
                self.geo[c].x = origin.0 + x;
                self.geo[c].y = origin.1 + y;
            }
            cross_pos += line_cross[li] + cross_gap;
        }
        if row { total_cross } else { main_size }
    }

    /// Width of a column-flex item before its height is known.
    fn flex_cross_width(&mut self, c: usize, cw: Lu, container: &Style) -> Lu {
        let cs = self.style(c).expect("style").clone();
        if let Some(w) = self.size_prop(c, "width", Some(cw)) {
            return self.clamp_w(c, self.to_border_box(c, w, true, cw), cw);
        }
        let (mar, _) = self.margin(c, cw);
        let align = item_align(&cs, container.get("align-items"));
        if align == "stretch" {
            return self.clamp_w(c, (cw - mar.h()).max(0), cw);
        }
        let (mn, mx) = self.intrinsic_widths(c);
        self.clamp_w(c, mx.min((cw - mar.h()).max(mn)), cw)
    }

    fn layout_grid(&mut self, i: usize, cw: Lu, ch: Option<Lu>, origin: (Lu, Lu)) -> Lu {
        super::grid::layout(self, i, cw, ch, origin)
    }
}

/// Resolved `align-self` against the container's `align-items`.
#[must_use]
pub fn item_align(item: &Style, align_items: &str) -> String {
    let a = item.get("align-self");
    let a = if a == "auto" { align_items } else { a };
    match a {
        "normal" | "stretch" => "stretch".to_owned(),
        "flex-start" | "start" | "self-start" | "baseline" | "first baseline" | "last baseline" => "flex-start".to_owned(),
        other => other.to_owned(),
    }
}

fn collapse(a: Lu, b: Lu) -> Lu {
    if a >= 0 && b >= 0 {
        a.max(b)
    } else if a < 0 && b < 0 {
        a.min(b)
    } else {
        a + b
    }
}
