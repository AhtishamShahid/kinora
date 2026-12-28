//! Sizes of boxes: resolving `width`, `height` and their limits, intrinsic sizes, replaced
//! elements, and the entry point [`Engine::layout`], which remembers what it computed.
//!
//! Containers ask for the size of a child several times under different constraints before they
//! lay it out for good. A box keeps the results of the last few constraints, and geometry of the
//! latest one; without that the work would double at every nesting level.

use super::boxstyle::{Align, BoxStyle, Display, Edges, Length};
use super::engine::{Engine, Lu, LU_MAX, is_replaced, lu, to_px};
use super::math::Stretch;

/// Layout constraints passed to a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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
    /// `h` came out of the content: percentages inside do not resolve against it.
    pub soft_h: bool,
    /// Size the box by its contents (and natural size), whatever `width` / `height` say.
    pub auto_w: bool,
    pub auto_h: bool,
    /// Extra space above the contents (`vertical-align` of table cells).
    pub shift: Lu,
    /// What a stretchy operator in a formula has to cover.
    pub stretch: Stretch,
}

/// The content box a layout mode fills.
#[derive(Debug, Clone, Copy)]
pub struct Inner {
    pub w: Lu,
    /// Definite height.
    pub h: Option<Lu>,
    /// Limits of an indefinite height.
    pub min_h: Lu,
    pub max_h: Lu,
    /// Corner of the content box in the border box.
    pub origin: (Lu, Lu),
    /// Margins at the top / bottom of the contents collapse with the box's own.
    pub open: (bool, bool),
}

/// Margins that collapse together: the largest positive and the most negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Strut {
    pub pos: Lu,
    pub neg: Lu,
}

impl Strut {
    pub fn add(&mut self, m: Lu) {
        self.pos = self.pos.max(m);
        self.neg = self.neg.min(m);
    }
    pub fn merge(&mut self, o: Self) {
        self.pos = self.pos.max(o.pos);
        self.neg = self.neg.min(o.neg);
    }
    pub fn sum(self) -> Lu {
        self.pos + self.neg
    }
}

/// Result of laying out a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Laid {
    /// Border-box size.
    pub w: Lu,
    pub h: Lu,
    /// First and last baseline from the top border edge.
    pub first: Option<Lu>,
    pub last: Option<Lu>,
    /// Margins of its contents that collapse with its own top / bottom margin.
    pub top: Strut,
    pub bottom: Strut,
    /// Top and bottom margin touch: an empty box.
    pub through: bool,
    /// Height of the contents with the frame, whatever the box's own height is.
    pub content: Lu,
}

/// Contents of a box, measured from its content box.
#[derive(Debug, Clone, Copy, Default)]
pub struct Contents {
    pub h: Lu,
    /// Baselines from the top **border** edge.
    pub first: Option<Lu>,
    pub last: Option<Lu>,
    pub top: Strut,
    pub bottom: Strut,
    pub through: bool,
    /// Width the contents ask for (tables).
    pub w: Option<Lu>,
}

/// What [`Engine::layout`] and [`Engine::intrinsic_widths`] remember about one box.
#[derive(Debug, Clone, Default)]
pub struct Cache {
    /// Constraints the geometry of the box's subtree currently belongs to.
    current: Option<(Avail, Laid)>,
    sizes: Vec<(Avail, Laid)>,
    intrinsic: Option<(Lu, Lu)>,
}

/// Remembered sizes per box: more than the constraints one container tries.
const SIZES: usize = 8;

/// The box a percentage or keyword size is resolved in.
#[derive(Debug, Clone, Copy)]
pub struct Cb {
    pub w: Lu,
    pub h: Option<Lu>,
}

impl Engine<'_> {
    /// Lay out the tree from `i` including its absolutely positioned boxes.
    pub fn layout_tree(&mut self, i: usize, av: Avail) -> Laid {
        let laid = self.layout(i, av);
        self.place_abs_under(i);
        laid
    }

    /// Lay out box `i`; its subtree's geometry is the one for `av` afterwards. The caller places
    /// the box itself.
    pub fn layout(&mut self, i: usize, av: Avail) -> Laid {
        if self.independent(i)
            && let Some((key, laid)) = self.cache[i].current
            && key == av
        {
            return laid;
        }
        self.run(i, av)
    }

    /// The size `i` would have under `av`. Leaves the geometry of the subtree in any state.
    pub fn measure(&mut self, i: usize, av: Avail) -> Laid {
        if self.independent(i)
            && let Some((_, laid)) = self.cache[i].sizes.iter().find(|(key, _)| *key == av)
        {
            return *laid;
        }
        self.run(i, av)
    }

    /// Lay out the boxes in `i` again even for constraints they have been laid out for.
    pub(super) fn forget_geometry(&mut self, i: usize) {
        for d in self.box_descendants(i) {
            self.cache[d].current = None;
        }
    }

    /// No floats around `i` that its contents would have to avoid.
    fn independent(&self, i: usize) -> bool {
        self.bfc.is_none() || self.is_bfc_root(i)
    }

    fn run(&mut self, i: usize, av: Avail) -> Laid {
        if self.budget == 0 || !self.has_box(i) {
            return Laid::default();
        }
        self.budget -= 1;
        // Geometry of everything around is no longer the cached one.
        let mut cur = Some(i);
        while let Some(c) = cur {
            if self.cache[c].current.take().is_none() && c != i {
                break;
            }
            cur = self.up[c];
        }
        // A new formatting context hides the floats around it.
        let outer = if self.is_bfc_root(i) { Some(self.bfc.take()) } else { None };
        if outer.is_some() && self.float_roots.contains(&i) {
            self.bfc = Some(super::block::FloatContext::default());
        }
        let laid = if self.bs[i].orthogonal() { self.layout_orthogonal(i, av) } else { self.layout_box(i, av) };
        if let Some(outer) = outer {
            self.bfc = outer;
        }
        if self.budget > 0 && self.independent(i) {
            let cache = &mut self.cache[i];
            cache.current = Some((av, laid));
            if cache.sizes.len() >= SIZES {
                cache.sizes.remove(0);
            }
            cache.sizes.push((av, laid));
        }
        laid
    }

    fn layout_box(&mut self, i: usize, av: Avail) -> Laid {
        let cb = Cb { w: av.cb_w, h: av.cb_h };
        let replaced = self.is_replaced_box(i);
        let (frame, display) = {
            let b = &self.bs[i];
            (b.frame(av.cb_w), b.display)
        };
        if replaced {
            let (w, h) = self.replaced_size(i, av);
            self.geo[i].w = w;
            self.geo[i].h = h;
            return Laid { w, h, ..Laid::default() };
        }
        let spec_h = av.h.or_else(|| if av.auto_h { None } else { self.specified_height(i, cb) });
        let mut w = av.w.unwrap_or_else(|| self.used_width(i, cb, av.shrink, spec_h));
        let mut spec_h = spec_h;
        // `aspect-ratio` gives the height, unless the contents need more.
        let mut ratio_floor = false;
        if spec_h.is_none()
            && let Some(h) = self.height_from_ratio(i, w, cb)
        {
            spec_h = Some(self.clamp_h(i, h, cb));
            ratio_floor = !self.bs[i].clips.1 && self.bs[i].min_height.is_auto();
        }
        let content_h = spec_h.map(|h| (h - frame.v()).max(0));
        let inside_h = if av.soft_h || ratio_floor { None } else { content_h };
        // `width` and `height` limits a table applies itself.
        if display.is_table() {
            let laid = super::table::layout(self, i, w, spec_h, cb);
            self.geo[i].w = laid.w;
            self.geo[i].h = laid.h;
            return laid;
        }
        let content_w = (w - frame.h()).max(0);
        let bfc = self.is_bfc_root(i);
        let open_top = !bfc && frame.top == 0;
        let open_bottom = !bfc && frame.bottom == 0 && spec_h.is_none();
        let (min_h, max_h) = if av.auto_h { (0, LU_MAX) } else { self.height_limits(i, cb) };
        let inner = Inner {
            w: content_w,
            h: inside_h,
            // A height that is known but not definite.
            min_h: content_h.unwrap_or(min_h),
            max_h: content_h.filter(|_| !ratio_floor).unwrap_or(max_h),
            origin: (frame.left, frame.top + av.shift),
            open: (open_top, open_bottom),
        };
        let mut c = if display.is_math() { super::math::layout(self, i, &inner, av.stretch) } else { self.contents(i, &inner) };
        if bfc && let Some(b) = &self.bfc {
            c.h = c.h.max(b.bottom() - frame.top);
        }
        let auto_h = c.h + frame.v();
        let h = match spec_h {
            Some(h) if ratio_floor => h.max(auto_h),
            Some(h) => h,
            None if av.auto_h => auto_h,
            None => self.clamp_h(i, auto_h, cb),
        };
        if let Some(cw) = c.w {
            w = cw + frame.h();
        }
        self.geo[i].w = w;
        self.geo[i].h = h;
        let through = c.through && open_top && frame.bottom == 0 && h == 0;
        // A last margin that does not reach the bottom edge stays inside.
        let bottom = if open_bottom && h == auto_h { c.bottom } else { Strut::default() };
        Laid { w, h, first: c.first, last: c.last, top: if open_top { c.top } else { Strut::default() }, bottom, through, content: auto_h }
    }

    /// Lay out the contents of `i` in its content box.
    fn contents(&mut self, i: usize, inner: &Inner) -> Contents {
        let b = &self.bs[i];
        let display = b.display;
        if display.is_flex() {
            return super::flex::layout(self, i, inner);
        }
        if display.is_grid() {
            return super::grid::layout(self, i, inner);
        }
        if b.columns.is_some() && display.is_block_container() {
            return super::columns::layout(self, i, inner);
        }
        self.flow_contents(i, inner)
    }

    /// Lines or blocks.
    pub(super) fn flow_contents(&mut self, i: usize, inner: &Inner) -> Contents {
        let c = self.flow_at(i, inner);
        // `align-content` of a block container; buttons centre their contents.
        let mut to = self.bs[i].align_content;
        if to.to == Align::Normal && self.dom.element(i).is_some_and(|e| e.tag == "button") {
            to.to = Align::Center;
        }
        let free = inner.h.unwrap_or(inner.min_h) - c.h;
        let shift = match to.to {
            Align::Center | Align::Around | Align::Evenly => free / 2,
            Align::End | Align::FlexEnd => free,
            _ => 0,
        };
        let shift = if to.safe || inner.h.is_none() { shift.max(0) } else { shift };
        if shift == 0 {
            return c;
        }
        if let Some(b) = self.bfc.as_mut() {
            *b = super::block::FloatContext::default();
        }
        let moved = Inner { origin: (inner.origin.0, inner.origin.1 + shift), ..*inner };
        Contents { h: c.h, ..self.flow_at(i, &moved) }
    }

    fn flow_at(&mut self, i: usize, inner: &Inner) -> Contents {
        if self.has_inline_content(i) {
            super::text::layout_ifc(self, i, inner)
        } else {
            self.layout_blocks(i, inner)
        }
    }

    /// Limits of the content box height.
    fn height_limits(&self, i: usize, cb: Cb) -> (Lu, Lu) {
        let b = &self.bs[i];
        let frame = b.frame(cb.w).v();
        let limit = |v: Length| v.resolve(cb.h).map(|v| self.border_box(i, v, false, cb.w) - frame);
        (limit(b.min_height).unwrap_or(0), limit(b.max_height).unwrap_or(LU_MAX))
    }

    pub fn is_replaced_box(&self, i: usize) -> bool {
        self.dom.element(i).is_some_and(|e| is_replaced(&e.tag))
    }

    // ---------------------------------------------------------------------------------------
    // Widths and heights

    /// A specified size as a border-box size.
    pub fn border_box(&self, i: usize, v: Lu, horizontal: bool, cb_w: Lu) -> Lu {
        let b = &self.bs[i];
        let frame = b.frame(cb_w);
        let edges = if horizontal { frame.h() } else { frame.v() };
        if b.border_box { v.max(edges) } else { v.max(0) + edges }
    }

    /// The border-box width of a `width`-like property; `None` for `auto`.
    pub fn width_value(&mut self, i: usize, v: Length, cb: Cb) -> Option<Lu> {
        Some(match v {
            Length::Auto => return None,
            Length::Len(l) => self.border_box(i, l.of(cb.w), true, cb.w),
            Length::Clamp(..) => self.border_box(i, v.resolve(Some(cb.w)).unwrap_or(0), true, cb.w),
            Length::MinContent => self.content_widths(i).0,
            Length::MaxContent => self.content_widths(i).1,
            Length::FitContent => {
                let (mn, mx) = self.content_widths(i);
                mx.min((cb.w - self.bs[i].margin_px(cb.w).h()).max(mn))
            }
            Length::Stretch => (cb.w - self.bs[i].margin_px(cb.w).h()).max(0),
        })
    }

    pub fn clamp_w(&mut self, i: usize, w: Lu, cb: Cb) -> Lu {
        let (min, max) = (self.bs[i].min_width, self.bs[i].max_width);
        let mut w = w;
        if let Some(mx) = self.width_value(i, max, cb) {
            w = w.min(mx);
        }
        if let Some(mn) = self.width_value(i, min, cb) {
            w = w.max(mn);
        }
        w.max(self.bs[i].frame(cb.w).h())
    }

    pub fn clamp_h(&self, i: usize, h: Lu, cb: Cb) -> Lu {
        let b = &self.bs[i];
        let limit = |v: Length| v.resolve(cb.h).map(|v| self.border_box(i, v, false, cb.w));
        let mut h = h;
        if let Some(mx) = limit(b.max_height) {
            h = h.min(mx);
        }
        if let Some(mn) = limit(b.min_height) {
            h = h.max(mn);
        }
        h.max(b.frame(cb.w).v())
    }

    /// `height` as a clamped border-box height; `None` when it depends on the contents.
    pub fn specified_height(&self, i: usize, cb: Cb) -> Option<Lu> {
        let v = match self.bs[i].height {
            Length::Stretch => cb.h.map(|h| (h - self.bs[i].margin_px(cb.w).v()).max(0)),
            v => v.resolve(cb.h).map(|v| self.border_box(i, v, false, cb.w)),
        }?;
        Some(self.clamp_h(i, v, cb))
    }

    /// `width` as a clamped border-box width.
    pub fn specified_width(&mut self, i: usize, cb: Cb) -> Option<Lu> {
        let w = self.width_value(i, self.bs[i].width, cb)?;
        Some(self.clamp_w(i, w, cb))
    }

    /// Used border-box width of a non-replaced box its container has not sized.
    fn used_width(&mut self, i: usize, cb: Cb, shrink: bool, spec_h: Option<Lu>) -> Lu {
        if let Some(w) = self.specified_width(i, cb) {
            return w;
        }
        if let Some(w) = spec_h.and_then(|h| self.width_from_ratio(i, h, cb)) {
            return self.clamp_w(i, w, cb);
        }
        let b = &self.bs[i];
        let avail = (cb.w - b.margin_px(cb.w).h()).max(0);
        let button = self.dom.element(i).is_some_and(|e| e.tag == "button");
        // In a cell of a matrix.
        let shrink = shrink || b.display == Display::BlockMath && self.up[i].is_some_and(|p| self.bs[p].display == Display::Cell);
        if shrink || button || b.display.is_table() || (b.display.is_inline_level() && b.display != Display::Inline) {
            return self.fit_content(i, avail, cb);
        }
        self.clamp_w(i, avail, cb)
    }

    /// `fit-content`: the contents' width, within `avail` where they can wrap.
    pub fn fit_content(&mut self, i: usize, avail: Lu, cb: Cb) -> Lu {
        let (mn, mx) = self.intrinsic_widths(i);
        self.clamp_w(i, mx.min(avail.max(mn)), cb)
    }

    /// `aspect-ratio` applies to the border box with `box-sizing: border-box`.
    fn ratio_frame(&self, i: usize, cb_w: Lu) -> (Lu, Lu) {
        let b = &self.bs[i];
        let frame = b.frame(cb_w);
        if b.border_box && !b.ratio.is_some_and(|r| r.1) { (0, 0) } else { (frame.h(), frame.v()) }
    }

    pub fn height_from_ratio(&self, i: usize, w: Lu, cb: Cb) -> Option<Lu> {
        let (ratio, _) = self.bs[i].ratio?;
        let (fw, fh) = self.ratio_frame(i, cb.w);
        Some((((w - fw) as f64) / f64::from(ratio)) as Lu + fh)
    }

    pub fn width_from_ratio(&self, i: usize, h: Lu, cb: Cb) -> Option<Lu> {
        let (ratio, _) = self.bs[i].ratio?;
        let (fw, fh) = self.ratio_frame(i, cb.w);
        Some((((h - fh) as f64) * f64::from(ratio)) as Lu + fw)
    }

    // ---------------------------------------------------------------------------------------
    // Replaced elements

    /// Natural width, height and ratio of a replaced element, in the axes of its container.
    fn natural(&mut self, i: usize) -> (Option<Lu>, Option<Lu>, Option<f64>) {
        let Some(e) = self.dom.element(i) else { return (None, None, None) };
        let (w, h, ratio) = match e.tag.as_str() {
            "img" => {
                let src = e.attr("src").unwrap_or("").to_owned();
                match self.natural_size(&src) {
                    Some((w, h)) => (Some(lu(w as f32)), Some(lu(h as f32)), (w > 0 && h > 0).then(|| f64::from(w) / f64::from(h))),
                    None => (Some(0), Some(0), None),
                }
            }
            "canvas" => {
                let dim = |a: &str, d: f32| e.attr(a).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v >= 0.0).unwrap_or(d);
                let (w, h) = (dim("width", 300.0), dim("height", 150.0));
                (Some(lu(w)), Some(lu(h)), (w > 0.0 && h > 0.0).then(|| f64::from(w) / f64::from(h)))
            }
            "svg" => {
                let vb: Vec<f64> = e
                    .attr("viewBox")
                    .or_else(|| e.attr("viewbox"))
                    .map(|v| v.split([' ', ',', '\n', '\t']).filter_map(|t| t.parse().ok()).collect())
                    .unwrap_or_default();
                let ratio = if let [_, _, w, h] = vb[..] { (w > 0.0 && h > 0.0).then(|| w / h) } else { None };
                (None, None, ratio)
            }
            _ => (None, None, None),
        };
        if self.bs[i].outer.is_vertical() { (h, w, ratio.map(|r| 1.0 / r)) } else { (w, h, ratio) }
    }

    /// Border-box size of a replaced element (CSS 2 §10.3.2, §10.6.2 and the limits of §10.4).
    fn replaced_size(&mut self, i: usize, av: Avail) -> (Lu, Lu) {
        let cb = Cb { w: av.cb_w, h: av.cb_h };
        let (nw, nh, natural_ratio) = self.natural(i);
        let frame = self.bs[i].frame(av.cb_w);
        let ratio = match self.bs[i].ratio {
            Some((r, false)) => Some(f64::from(r)),
            Some((r, true)) => natural_ratio.or(Some(f64::from(r))),
            None => natural_ratio,
        };
        let inner = |w: Lu, h: Lu| ((w - frame.h()).max(0), (h - frame.v()).max(0));
        let by_ratio_h = |w: Lu| ratio.map(|r| ((((w - frame.h()).max(0)) as f64) / r) as Lu + frame.v());
        let by_ratio_w = |h: Lu| ratio.map(|r| ((((h - frame.v()).max(0)) as f64) * r) as Lu + frame.h());
        let spec_w = av.w.or_else(|| if av.auto_w { None } else { self.specified_width(i, cb) });
        let spec_h = av.h.or_else(|| if av.auto_h { None } else { self.specified_height(i, cb) });
        let (default_w, default_h) = (lu(300.0), lu(150.0));
        match (spec_w, spec_h) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => {
                let h = by_ratio_h(w).unwrap_or(nh.unwrap_or(default_h) + frame.v());
                (w, self.clamp_h(i, h, cb))
            }
            (None, Some(h)) => {
                let w = by_ratio_w(h).unwrap_or(nw.unwrap_or(default_w) + frame.h());
                (self.clamp_w(i, w, cb), h)
            }
            (None, None) => {
                let w0 = match (nw, nh, ratio) {
                    (Some(w), ..) => w + frame.h(),
                    // Only a ratio: as wide as there is room.
                    (None, None, Some(_)) => (cb.w - self.bs[i].margin_px(cb.w).h()).max(0),
                    _ => default_w + frame.h(),
                };
                let h0 = nh.map(|h| h + frame.v()).filter(|_| self.bs[i].ratio.is_none_or(|r| r.1));
                let h0 = h0.or_else(|| by_ratio_h(w0)).unwrap_or(default_h + frame.v());
                let w = self.clamp_w(i, w0, cb);
                let h = self.clamp_h(i, h0, cb);
                if ratio.is_none() || (w == w0 && h == h0) {
                    return (w, h);
                }
                // Keep the ratio while honouring the limits.
                let ((iw, ih), (iw0, ih0)) = (inner(w, h), inner(w0, h0));
                if iw0 == 0 || ih0 == 0 {
                    return (w, h);
                }
                let (sw, sh) = ((iw as f64) / (iw0 as f64), (ih as f64) / (ih0 as f64));
                let width_leads = if sw < 1.0 && sh < 1.0 { sw <= sh } else if sw > 1.0 && sh > 1.0 { sw >= sh } else { w != w0 };
                if width_leads {
                    (w, self.clamp_h(i, by_ratio_h(w).unwrap_or(h), cb))
                } else {
                    (self.clamp_w(i, by_ratio_w(h).unwrap_or(w), cb), h)
                }
            }
        }
    }

    // ---------------------------------------------------------------------------------------
    // Intrinsic widths

    /// (min-content, max-content) contribution of `i`: border-box widths under its own `width`
    /// and limits, percentages counting as `auto`.
    pub fn intrinsic_widths(&mut self, i: usize) -> (Lu, Lu) {
        let b = &self.bs[i];
        let fixed = |v: Length| if let Length::Len(l) = v { (l.pct == 0.0).then(|| lu(l.px)) } else { None };
        let (width, min, max) = (b.width, b.min_width, b.max_width);
        let (mut mn, mut mx) = match width {
            Length::Len(_) if fixed(width).is_some() => {
                let w = self.border_box(i, fixed(width).unwrap_or(0), true, 0);
                (w, w)
            }
            Length::MinContent => {
                let c = self.content_widths(i);
                (c.0, c.0)
            }
            Length::MaxContent => {
                let c = self.content_widths(i);
                (c.1, c.1)
            }
            _ => {
                let c = self.content_widths(i);
                // Replaced elements with a percentage width can shrink to nothing.
                let percent = matches!(width, Length::Len(_)) || matches!(max, Length::Len(l) if l.pct != 0.0);
                if percent && self.is_replaced_box(i) { (b_frame(&self.bs[i]).h(), c.1) } else { c }
            }
        };
        if let Some(l) = fixed(max) {
            let l = self.border_box(i, l, true, 0);
            (mn, mx) = (mn.min(l), mx.min(l));
        }
        let low = match min {
            Length::MinContent => Some(self.content_widths(i).0),
            Length::MaxContent | Length::FitContent => Some(self.content_widths(i).1),
            _ => fixed(min).map(|l| self.border_box(i, l, true, 0)),
        };
        if let Some(l) = low {
            (mn, mx) = (mn.max(l), mx.max(l));
        }
        (mn, mx)
    }

    /// (min-content, max-content) border-box widths of `i`'s contents, ignoring `width`.
    pub fn content_widths(&mut self, i: usize) -> (Lu, Lu) {
        if let Some(v) = self.cache[i].intrinsic {
            return v;
        }
        if self.budget == 0 || !self.has_box(i) {
            return (0, 0);
        }
        self.budget -= 1;
        let v = self.compute_content_widths(i);
        if self.budget > 0 {
            self.cache[i].intrinsic = Some(v);
        }
        v
    }

    fn compute_content_widths(&mut self, i: usize) -> (Lu, Lu) {
        let frame = b_frame(&self.bs[i]);
        let no_cb = Cb { w: 0, h: None };
        if self.is_replaced_box(i) {
            let h = self.specified_height(i, no_cb);
            let (nw, nh, ratio) = self.natural(i);
            let ratio = match self.bs[i].ratio {
                Some((r, false)) => Some(f64::from(r)),
                Some((r, true)) => ratio.or(Some(f64::from(r))),
                None => ratio,
            };
            let w = match (h, ratio) {
                (Some(h), Some(r)) => ((((h - frame.v()).max(0)) as f64) * r) as Lu,
                _ if nw.is_none() && nh.is_none() && ratio.is_some() => 0,
                _ => nw.unwrap_or(lu(300.0)),
            } + frame.h();
            return (w, w);
        }
        if self.bs[i].orthogonal() {
            let laid = self.measure(i, Avail { cb_w: 0, ..Avail::default() });
            return (laid.w, laid.w);
        }
        // A definite height and `aspect-ratio` decide.
        if self.bs[i].ratio.is_some()
            && let Some(w) = self.specified_height(i, no_cb).and_then(|h| self.width_from_ratio(i, h, no_cb))
        {
            return (w, w);
        }
        let display = self.bs[i].display;
        let (mn, mx) = if display.is_table() {
            return super::table::intrinsic(self, i);
        } else if display.is_flex() {
            super::flex::intrinsic(self, i)
        } else if display.is_grid() {
            super::grid::intrinsic(self, i)
        } else if display.is_math() {
            super::math::intrinsic(self, i)
        } else {
            let (mn, mx) = if self.has_inline_content(i) { super::text::ifc_intrinsic(self, i) } else { self.block_widths(i) };
            super::columns::intrinsic(self, i, mn, mx)
        };
        (mn + frame.h(), mx + frame.h())
    }

    /// Outer intrinsic widths: with margins.
    pub fn outer_widths(&mut self, i: usize) -> (Lu, Lu) {
        let (mn, mx) = self.intrinsic_widths(i);
        let m = self.bs[i].margin_px(0).h();
        ((mn + m).max(0), (mx + m).max(0))
    }

    // ---------------------------------------------------------------------------------------
    // Orthogonal flows

    /// A box whose writing mode is across its container's: its contents are laid out in their
    /// own axes and its size turned back.
    fn layout_orthogonal(&mut self, i: usize, av: Avail) -> Laid {
        let cb = Cb { w: av.cb_w, h: av.cb_h };
        let frame = self.bs[i].frame(av.cb_w);
        // The container's vertical extent is the line length inside.
        let inner_frame = Edges { top: frame.right, right: frame.bottom, bottom: frame.left, left: frame.top };
        let inner_frame = match self.bs[i].flow {
            super::boxstyle::Flow::VerticalLr => Edges { top: frame.left, bottom: frame.right, ..inner_frame },
            _ => inner_frame,
        };
        let spec_h = av.h.or_else(|| self.specified_height(i, cb));
        let h = spec_h.unwrap_or_else(|| {
            let (mn, mx) = self.inner_widths(i);
            let room = av.cb_h.unwrap_or_else(|| lu(self.vp.height)) - self.bs[i].margin_px(av.cb_w).v() - frame.v();
            let line = mx.min(room.max(mn));
            self.clamp_h(i, line + frame.v(), cb)
        });
        let spec_w = av.w.or_else(|| self.specified_width_orthogonal(i, cb));
        let line = (h - frame.v()).max(0);
        let block = spec_w.map(|w| (w - frame.h()).max(0));
        let inner = Inner {
            w: line,
            h: block,
            min_h: 0,
            max_h: LU_MAX,
            origin: (inner_frame.left, inner_frame.top),
            open: (false, false),
        };
        let c = self.contents(i, &inner);
        let w = spec_w.unwrap_or(c.h + frame.h());
        self.geo[i].w = w;
        self.geo[i].h = h;
        Laid { w, h, ..Laid::default() }
    }

    fn specified_width_orthogonal(&self, i: usize, cb: Cb) -> Option<Lu> {
        let w = self.bs[i].width.resolve(Some(cb.w))?;
        Some(self.border_box(i, w, true, cb.w))
    }

    /// Intrinsic line lengths of `i`'s contents in its own flow.
    fn inner_widths(&mut self, i: usize) -> (Lu, Lu) {
        let display = self.bs[i].display;
        if display.is_flex() {
            super::flex::intrinsic(self, i)
        } else if display.is_grid() {
            super::grid::intrinsic(self, i)
        } else if self.has_inline_content(i) {
            super::text::ifc_intrinsic(self, i)
        } else {
            self.block_widths(i)
        }
    }

    /// Place `c`'s border box at `(x, y)` from its parent's border box, moved by `position:
    /// relative`. `cb` is the content box percentages refer to.
    pub fn place(&mut self, c: usize, x: Lu, y: Lu, cb: Cb) {
        let (dx, dy) = self.relative_offset(c, cb);
        let g = &mut self.geo[c];
        g.x = x + dx;
        g.y = y + dy;
        g.origin = super::engine::Origin::Parent;
    }

    pub fn relative_offset(&self, c: usize, cb: Cb) -> (Lu, Lu) {
        let b = &self.bs[c];
        if b.position != super::boxstyle::Position::Relative {
            return (0, 0);
        }
        let side = |v: Option<super::boxstyle::LenPct>, base: Option<Lu>| v.and_then(|v| v.resolve(base));
        let (l, r) = (side(b.inset.left, Some(cb.w)), side(b.inset.right, Some(cb.w)));
        let rtl = self.up[c].filter(|&p| self.has_box(p)).map_or(b.rtl, |p| self.bs[p].rtl);
        let dx = if rtl { r.map(|r| -r).or(l) } else { l.or(r.map(|r| -r)) };
        let dy = side(b.inset.top, cb.h).or_else(|| side(b.inset.bottom, cb.h).map(|b| -b));
        (dx.unwrap_or(0), dy.unwrap_or(0))
    }
}

fn b_frame(b: &BoxStyle) -> Edges {
    b.frame(0)
}

/// Pixel value for messages and tests.
#[allow(dead_code)]
pub fn px(v: Lu) -> f64 {
    to_px(v)
}
