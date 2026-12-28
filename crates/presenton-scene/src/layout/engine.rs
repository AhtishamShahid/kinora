//! State of one layout run: the document, computed styles, the box tree ([`super::boxes`]) and
//! the geometry layout writes. Sizing and the layout modes are in their own modules.
//! Geometry is kept in Chromium's `LayoutUnit` (1/64 px) with its truncating float conversion.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::block::FloatContext;
use super::boxes::Role;
use super::boxstyle::{BoxStyle, Display, Edges, Flow};
use super::css::{Cascade, PseudoElement, RuleIndex, Stylesheet, Viewport, index_sheet};
use super::dom::{Dom, Namespace, NodeData};
use super::font::{FontDb, Resources};
use super::sizing::Cache;
use super::style::{FontUnits, Style, StyleInput, compute};

/// A `LayoutUnit` raw value (1/64 px). Chromium's are 32 bits wide and saturate; here lengths
/// are cut to that range as they come in, and there is room for any sum of them.
pub type Lu = i64;

/// No limit; leaves room to add to it.
pub const LU_MAX: Lu = 1 << 56;

/// Whole units within the range of lengths; NaN is 0.
fn units(v: f32) -> Lu {
    v.clamp(-1.0e9, 1.0e9) as Lu
}

/// `LayoutUnit(float)`: truncation toward zero.
#[must_use]
pub fn lu(px: f32) -> Lu {
    units(px * 64.0)
}

/// `LayoutUnit::FromFloatRound`.
#[must_use]
pub fn lu_round(px: f32) -> Lu {
    units((px * 64.0).round())
}

/// `LayoutUnit::FromFloatCeil`.
#[must_use]
pub fn lu_ceil(px: f32) -> Lu {
    units((px * 64.0).ceil())
}

#[must_use]
pub fn to_px(v: Lu) -> f64 {
    v as f64 / 64.0
}

/// What a box's offset is relative to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Origin {
    /// The border box of the parent in the box tree.
    #[default]
    Parent,
    /// The border box of this box (atomic inlines: the root of the inline formatting context).
    Border(usize),
    /// The padding box of the containing block.
    Padding(usize),
}

/// Geometry of one element's border box (untransformed).
#[derive(Debug, Clone, Copy, Default)]
pub struct Geo {
    pub x: Lu,
    pub y: Lu,
    pub w: Lu,
    pub h: Lu,
    pub origin: Origin,
}

/// Static position of an absolutely positioned box, from the border box of `of`.
#[derive(Debug, Clone, Copy)]
pub struct StaticPos {
    pub of: usize,
    pub x: Lu,
    pub y: Lu,
    /// `x` is the box's right edge (right-to-left).
    pub right: bool,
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
    /// LaTeX without its markup, or a formula with something [`super::math`] does not lay out.
    Math,
    /// Grid features not laid out: `subgrid`, named lines, `masonry`.
    GridPlacement,
    /// Block-level boxes inside inline ones, next to text.
    AtomicInline,
    /// Smart (free-form HTML) slide: marks the kind, nothing is missing.
    Smart,
    /// Smart slide whose scripts could not be reproduced outside a browser.
    SmartScript,
    /// Smart slide left empty because it takes far more work than a slide should.
    TooLarge,
    /// Images whose natural size could not be read.
    ImageSize,
    /// Charts: resolved Chart.js scales/element styles are not reproduced.
    Chart,
    /// Vertical text with upright characters or boxes laid out horizontally in it.
    WritingMode,
    /// `content` with counters or pictures.
    GeneratedContent,
    /// Fragmentation cases of `column-count` / `column-width` that are not laid out.
    Columns,
    /// Form controls: drawn by the browser itself.
    FormControl,
    /// `display` values without a layout here (`ruby`, …).
    Display,
    /// Text features not reproduced: `text-wrap: pretty`, `hyphens: auto`, `initial-letter`, ….
    TextFeature,
    /// `backdrop-filter`: laid out, but painted without it.
    Backdrop,
    /// A shape, filter or picture around the box that the painter does not know.
    Effect,
}

pub struct Engine<'r> {
    pub dom: Dom,
    pub styles: Vec<Option<Style>>,
    /// What CSS declares for SVG elements that `styles` leaves out.
    pub svg_css: HashMap<usize, Vec<(String, String)>>,
    pub before: Vec<Option<Style>>,
    pub after: Vec<Option<Style>>,
    /// `::first-letter` styles by block container.
    pub first_letter: HashMap<usize, Style>,
    /// `::marker` styles by list item.
    pub marker: HashMap<usize, Style>,
    /// Text nodes whose first letter has its own box: the box's text node and its bytes.
    pub letter_of: HashMap<usize, (usize, usize)>,
    /// Box tree: what layout walks instead of the document (see [`super::boxes`]).
    pub kids: Vec<Vec<usize>>,
    pub up: Vec<Option<usize>>,
    pub role: Vec<Role>,
    /// Layout styles of the boxes, valid where `styles` is set.
    pub bs: Vec<BoxStyle>,
    /// Absolutely positioned boxes, outer ones first.
    pub abs: Vec<usize>,
    /// Static positions of absolutely positioned boxes among blocks and lines.
    pub static_pos: HashMap<usize, StaticPos>,
    /// Inline boxes laid out as blocks because they contain some.
    pub block_inlines: HashSet<usize>,
    /// Boxes of `::before` and `::after` by element.
    pub made_by: HashMap<(usize, Role), usize>,
    /// Block formatting context roots with floats inside.
    pub float_roots: HashSet<usize>,
    pub geo: Vec<Geo>,
    /// Bars and stretched glyphs of formulas, by element.
    pub math_marks: HashMap<usize, super::math::Marks>,
    /// Text node → line fragments.
    pub frags: HashMap<usize, Vec<Frag>>,
    /// Text node → per-character boxes `(byte offset, [x, y, w, h])` in IFC-root
    /// coordinates (`None`: no box), for `snapshot.js`'s character-to-line assignment.
    pub char_boxes: HashMap<usize, Vec<(usize, Option<[f64; 4]>)>>,
    /// Text node → IFC root.
    pub frag_root: HashMap<usize, usize>,
    /// Text node → what `line-clamp` leaves of it.
    pub clamped: HashMap<usize, super::clamp::Clamped>,
    pub inline_rects: HashMap<usize, InlineRects>,
    /// Multi-column box → lines between its columns: middle, top and height in its border box.
    pub column_rules: HashMap<usize, Vec<(Lu, Lu, Lu)>>,
    pub fonts: FontDb<'r>,
    pub lcx: parley::LayoutContext<u32>,
    font_units: RefCell<FontUnits>,
    pub vp: Viewport,
    /// Extra inline declarations per element (CSSOM `element.style.x = ...` writes).
    pub overrides: HashMap<usize, Vec<(String, String)>>,
    pub gaps: HashMap<usize, Vec<Gap>>,
    /// Charts of Smart slides by canvas element.
    pub charts: HashMap<usize, presenton_export::snapshot::ChartSnapshot>,
    /// Box layouts still allowed.
    pub budget: u32,
    sheets: Vec<Stylesheet>,
    pub natural: HashMap<String, Option<(u32, u32)>>,
    pub res: &'r dyn Resources,
    /// Sizes and layouts already computed, by box.
    pub(super) cache: Vec<Cache>,
    /// Floats of the block formatting context being laid out, if it has any.
    pub(super) bfc: Option<FloatContext>,
    /// Horizontal extent (left, right) of each IFC root's line boxes, hanging white space
    /// excluded, relative to the root's border box.
    pub scroll_w: HashMap<usize, (Lu, Lu)>,
    /// Line boxes (top, bottom) by IFC root, recorded while a multi-column box is laid out.
    pub(super) line_extents: Option<HashMap<usize, Vec<(Lu, Lu)>>>,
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

const UA_CSS: &str = include_str!("ua.css");

/// Elements the snapshot skips.
pub const SKIP_TAGS: &[&str] = &["script", "style", "link", "meta", "template", "noscript", "title", "head"];

pub fn is_replaced(tag: &str) -> bool {
    matches!(tag, "img" | "svg" | "canvas" | "video" | "iframe" | "object" | "embed")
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
            svg_css: HashMap::new(),
            before: vec![None; n],
            after: vec![None; n],
            first_letter: HashMap::new(),
            marker: HashMap::new(),
            letter_of: HashMap::new(),
            kids: Vec::new(),
            up: Vec::new(),
            role: Vec::new(),
            bs: vec![BoxStyle::default(); n],
            abs: Vec::new(),
            static_pos: HashMap::new(),
            block_inlines: HashSet::new(),
            made_by: HashMap::new(),
            float_roots: HashSet::new(),
            geo: vec![Geo::default(); n],
            math_marks: HashMap::new(),
            frags: HashMap::new(),
            char_boxes: HashMap::new(),
            frag_root: HashMap::new(),
            clamped: HashMap::new(),
            inline_rects: HashMap::new(),
            column_rules: HashMap::new(),
            fonts,
            lcx: parley::LayoutContext::new(),
            font_units: RefCell::default(),
            vp,
            overrides: HashMap::new(),
            gaps: HashMap::new(),
            charts: HashMap::new(),
            budget: u32::MAX,
            sheets,
            natural: HashMap::new(),
            res,
            cache: vec![Cache::default(); n],
            bfc: None,
            scroll_w: HashMap::new(),
            line_extents: None,
            rule_index: Vec::new(),
            match_memo: None,
            text_cache: HashMap::new(),
            host: (None, None),
            base,
        };
        engine.host = (host_index, host_css);
        engine.restyle(0);
        engine.build_boxes();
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

    fn compute_one(&mut self, cascade: &Cascade<'_>, i: usize) {
        let parent = self.dom.nodes[i].parent;
        let parent_style = parent.and_then(|p| self.styles[p].as_ref()).cloned();
        let style = self.element_style(cascade, i, parent_style.as_ref());
        self.finish_style(i, style);
    }

    /// Style of a generated box, from the box or element it belongs to (its `up`).
    pub(super) fn style_generated(&mut self, i: usize) {
        let Some(from) = self.up[i] else { return };
        let own = match self.role[i] {
            Role::Before => self.before[from].clone(),
            Role::After => self.after[from].clone(),
            Role::Marker => self.dom.nodes[i].parent.and_then(|li| self.marker.get(&li)).cloned(),
            Role::FirstLetter(block) => self.first_letter.get(&block).cloned(),
            _ => None,
        };
        let initial = Style::initial();
        let mut s = own.unwrap_or_else(|| Style::anonymous(self.styles[from].as_ref().unwrap_or(&initial)));
        match self.role[i] {
            Role::Anonymous(display) => s.set("display", display.to_owned()),
            Role::Marker => {
                // The user agent's `::marker` rule.
                for (name, value) in [("unicode-bidi", "isolate"), ("font-variant-numeric", "tabular-nums"), ("text-transform", "none"), ("white-space", "pre")] {
                    s.set(name, value.to_owned());
                }
            }
            _ => {}
        }
        self.finish_style(i, Some(s));
    }

    /// Store a computed style after blockification, with its layout part.
    fn finish_style(&mut self, i: usize, style: Option<Style>) {
        let Some(mut s) = style else {
            self.styles[i] = None;
            return;
        };
        let parent = self.dom.nodes[i].parent;
        let mut container = parent;
        while let Some(p) = container
            && self.styles[p].as_ref().is_some_and(|s| s.display() == "contents")
        {
            container = self.dom.nodes[p].parent;
        }
        let math_cell = |p: usize| self.dom.element(p).is_some_and(|e| e.ns == Namespace::MathMl && e.tag == "mtd");
        let blockify = container.is_some_and(math_cell)
            || container.and_then(|p| self.styles[p].as_ref()).is_some_and(|p| matches!(p.display(), "flex" | "inline-flex" | "grid" | "inline-grid" | "math" | "inline math" | "block math"))
            || matches!(s.get("position"), "absolute" | "fixed")
            || s.get("float") != "none"
            || parent.is_some_and(|p| matches!(self.dom.nodes[p].data, NodeData::Document));
        let anonymous = matches!(self.role.get(i), Some(Role::Anonymous(_)));
        let was_inline = Display::parse(s.display()).is_inline_level();
        if blockify && !anonymous {
            s.set("display", Display::blockified(s.display()).to_owned());
        }
        let outer = parent.and_then(|p| self.styles[p].as_ref()).map_or(Flow::Horizontal, Flow::of);
        self.bs[i] = BoxStyle { was_inline, ..BoxStyle::new(&s, outer) };
        if self.block_inlines.contains(&i) {
            self.bs[i].display = Display::Block;
        }
        self.styles[i] = Some(s);
    }

    /// Computed style of an element; `None` without a box.
    fn element_style(&mut self, cascade: &Cascade<'_>, i: usize, parent_style: Option<&Style>) -> Option<Style> {
        self.dom.element(i)?;
        let parent = self.dom.nodes[i].parent;
        if parent.is_some_and(|p| self.dom.element(p).is_some()) && parent_style.is_none() {
            // Inside a display:none subtree (or skipped): no box.
            return None;
        }
        let extra = self.overrides.get(&i).map(|o| o.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(";"));
        let units = std::mem::take(&mut self.font_units);
        let input = StyleInput { cascade, dom: &self.dom, vp: (self.vp.width, self.vp.height), units: &units };
        let mut s = compute(&input, i, parent_style, None, extra.as_deref());
        // The element's own font, and its parent's for the size of scripts.
        for _ in 0..2 {
            let Some(key) = units.borrow_mut().missing.take() else { break };
            let measured = super::text::font_units(&mut self.fonts, &mut self.lcx, &key);
            units.borrow_mut().known.insert(key, measured);
            let input = StyleInput { cascade, dom: &self.dom, vp: (self.vp.width, self.vp.height), units: &units };
            s = compute(&input, i, parent_style, None, extra.as_deref());
        }
        self.svg_css.remove(&i);
        if let (Some(s), Some(el)) = (&s, self.dom.element(i).filter(|el| el.ns == Namespace::Svg)) {
            let input = StyleInput { cascade, dom: &self.dom, vp: (self.vp.width, self.vp.height), units: &units };
            let declared = super::svg::declared(&input, i, el, s);
            if !declared.is_empty() {
                self.svg_css.insert(i, declared);
            }
        }
        let s = self.with_pseudos(cascade, i, s, &units);
        self.font_units = units;
        s
    }

    /// Compute the styles of `i`'s pseudo-elements beside its own.
    fn with_pseudos(&mut self, cascade: &Cascade<'_>, i: usize, s: Option<Style>, units: &RefCell<FontUnits>) -> Option<Style> {
        let s = s?;
        let input = StyleInput { cascade, dom: &self.dom, vp: (self.vp.width, self.vp.height), units };
        if s.display() == "none" {
            return None;
        }
        let pseudo = |which| compute(&input, i, Some(&s), Some(which), None).filter(|p| !matches!(p.get("content"), "none" | "normal"));
        self.before[i] = pseudo(PseudoElement::Before);
        self.after[i] = pseudo(PseudoElement::After);
        let rare = |which| if cascade.names_pseudo(which) { compute(&input, i, Some(&s), Some(which), None) } else { None };
        let (letter, marker, line) = (rare(PseudoElement::FirstLetter), rare(PseudoElement::Marker), rare(PseudoElement::FirstLine));
        for (map, style) in [(&mut self.first_letter, letter), (&mut self.marker, marker)] {
            match style {
                Some(style) => drop(map.insert(i, style)),
                None => drop(map.remove(&i)),
            }
        }
        if line.is_some() {
            self.note_gap(i, Gap::TextFeature);
        }
        let control = self.dom.element(i).is_some_and(|el| match el.tag.as_str() {
            "input" | "select" | "textarea" | "progress" | "meter" => true,
            "fieldset" => self.dom.element_children(i).any(|c| self.dom.element(c).is_some_and(|l| l.tag == "legend")),
            _ => false,
        });
        if control {
            self.note_gap(i, Gap::FormControl);
        }
        if s.unsupported {
            self.note_gap(i, Gap::Display);
        }
        if !super::effects::paintable(&s) {
            self.note_gap(i, Gap::Effect);
        }
        if !matches!(s.get("backdrop-filter"), "" | "none") {
            self.note_gap(i, Gap::Backdrop);
        }
        Some(s)
    }

    /// Recompute the styles of `root`'s subtree (after `overrides` changed).
    pub fn restyle(&mut self, root: usize) {
        self.invalidate(root);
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
                if self.dom.element(i).is_some() {
                    self.compute_one(&cascade, i);
                }
            }
            self.match_memo = cascade.memo.map(std::cell::RefCell::into_inner);
        }
        self.sheets = sheets;
        for i in self.generated_under(root) {
            self.style_generated(i);
        }
    }

    /// Drop cached layouts and shaping of boxes that contain or are inside `root`.
    fn invalidate(&mut self, root: usize) {
        let mut cur = Some(root);
        while let Some(c) = cur {
            self.text_cache.remove(&c);
            self.cache[c] = Cache::default();
            cur = self.up.get(c).copied().unwrap_or(self.dom.nodes[c].parent);
        }
        for d in self.box_descendants(root) {
            self.text_cache.remove(&d);
            self.cache[d] = Cache::default();
        }
    }

    /// Drop all cached layouts and shaping (e.g. after more fonts became available).
    pub fn clear_caches(&mut self) {
        self.text_cache.clear();
        self.cache.fill(Cache::default());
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
    // Geometry

    pub fn border(&self, i: usize) -> Edges {
        if self.styles[i].is_some() { self.bs[i].border } else { Edges::default() }
    }

    /// Position of a box's border box in the document (untransformed).
    pub fn page_pos(&self, i: usize) -> (Lu, Lu) {
        let (mut x, mut y) = (0, 0);
        let mut cur = Some(i);
        while let Some(c) = cur {
            let g = self.geo[c];
            x += g.x;
            y += g.y;
            cur = match g.origin {
                Origin::Parent => self.up[c],
                Origin::Border(b) => Some(b),
                Origin::Padding(b) => {
                    x += self.bs[b].border.left;
                    y += self.bs[b].border.top;
                    Some(b)
                }
            };
        }
        (x, y)
    }

    /// Natural size of an image (CSS px).
    pub fn natural_size(&mut self, src: &str) -> Option<(u32, u32)> {
        if let Some(v) = self.natural.get(src) {
            return *v;
        }
        let v = self.res.fetch(&abs_url(self.base.as_ref(), src)).and_then(|b| super::image::image_size(&b));
        self.natural.insert(src.to_owned(), v);
        v
    }
}
