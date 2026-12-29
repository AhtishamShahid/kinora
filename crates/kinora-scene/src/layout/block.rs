//! Block flow (CSS 2 §9.4.1, §8.3.1): boxes under each other with collapsing margins, next to
//! floats (§9.5).

use super::boxstyle::{Display, Float};
use super::engine::{Engine, Lu, LU_MAX, StaticPos};
use super::sizing::{Avail, Cb, Contents, Inner, Laid, Strut};

/// Margin box of a placed float, in the coordinates of its formatting context's root.
#[derive(Debug, Clone, Copy)]
struct Placed {
    left: bool,
    x0: Lu,
    x1: Lu,
    y0: Lu,
    y1: Lu,
}

/// The floats of a block formatting context.
#[derive(Debug, Clone, Default)]
pub struct FloatContext {
    /// Border box origin of the box being laid out, from the root's border box.
    pub origin: (Lu, Lu),
    placed: Vec<Placed>,
}

impl FloatContext {
    pub fn is_empty(&self) -> bool {
        self.placed.is_empty()
    }

    /// Free space between `x0` and `x1` over the rows `y..y + h`.
    pub fn band(&self, y: Lu, h: Lu, x0: Lu, x1: Lu) -> (Lu, Lu) {
        let (mut l, mut r) = (x0, x1);
        for f in self.placed.iter().filter(|f| f.y0 < y + h.max(1) && f.y1 > y) {
            if f.left {
                l = l.max(f.x1);
            } else {
                r = r.min(f.x0);
            }
        }
        (l, r)
    }

    /// The next position below `y` where some float ends.
    pub fn next_edge(&self, y: Lu) -> Option<Lu> {
        self.placed.iter().map(|f| f.y1).filter(|&b| b > y).min()
    }

    /// Position below the floats that `clear` names.
    fn cleared(&self, clear: (bool, bool)) -> Option<Lu> {
        self.placed.iter().filter(|f| if f.left { clear.0 } else { clear.1 }).map(|f| f.y1).max()
    }

    /// Bottom of the lowest float.
    pub fn bottom(&self) -> Lu {
        self.placed.iter().map(|f| f.y1).max().unwrap_or(0)
    }

    /// Place a margin box of `w`×`h` at `y` or below; returns its corner.
    fn add(&mut self, left: bool, w: Lu, h: Lu, y: Lu, x0: Lu, x1: Lu) -> (Lu, Lu) {
        // Not above an earlier float.
        let mut y = self.placed.iter().map(|f| f.y0).max().map_or(y, |top| top.max(y));
        let (mut l, mut r) = self.band(y, h, x0, x1);
        while l + w > r {
            let Some(next) = self.next_edge(y) else { break };
            y = next;
            (l, r) = self.band(y, h, x0, x1);
        }
        let x = if left { l } else { r - w };
        self.placed.push(Placed { left, x0: x, x1: x + w, y0: y, y1: y + h });
        (x, y)
    }
}

/// The content box children are placed in: its origin in the border box, and its size.
#[derive(Debug, Clone, Copy)]
struct Room {
    x: Lu,
    y: Lu,
    cb: Cb,
}

/// Where `<center>` and `align` attributes put blocks narrower than their container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockAlign {
    Start,
    Left,
    Center,
    Right,
}

impl Engine<'_> {
    pub(super) fn layout_blocks(&mut self, i: usize, inner: &Inner) -> Contents {
        let Inner { w, h, origin, open, .. } = *inner;
        let room = Room { x: origin.0, y: origin.1, cb: Cb { w, h } };
        let rtl = self.bs[i].rtl;
        let blocks = self.styles[i].as_ref().map_or(BlockAlign::Start, |s| match s.get("text-align") {
            "-webkit-center" => BlockAlign::Center,
            "-webkit-right" => BlockAlign::Right,
            "-webkit-left" => BlockAlign::Left,
            _ => BlockAlign::Start,
        });
        let mut out = Contents::default();
        // Bottom of the last box, and the margins after it.
        let mut y: Lu = 0;
        let mut strut = Strut::default();
        // Only margins so far, which leave through the top of the box.
        let mut at_top = open.0;
        for c in self.kids[i].clone() {
            if !self.has_box(c) {
                continue;
            }
            let at = if at_top { 0 } else { y + strut.sum() };
            if self.bs[c].is_abs() {
                self.static_pos.insert(c, StaticPos { of: i, x: origin.0 + if rtl { w } else { 0 }, y: origin.1 + at, right: rtl });
                continue;
            }
            if self.bs[c].is_floating() {
                self.layout_float(c, room.x, room.y + at, room.cb);
                continue;
            }
            let margin = self.bs[c].margin_px(w);
            strut.add(margin.top);
            // Where the child goes if its own first margins are what they look like.
            let mut lead = strut;
            self.leading_margins(c, w, &mut lead);
            let mut top = if at_top { 0 } else { y + lead.sum() };
            // Clearance puts the box right below the floats.
            let cleared = self.bfc.as_ref().and_then(|b| b.cleared(self.bs[c].clear).map(|v| v - b.origin.1 - origin.1));
            let clearance = cleared.is_some_and(|v| v > if at_top { lead.sum() } else { top });
            if let Some(v) = cleared.filter(|_| clearance) {
                at_top = false;
                top = v;
            }
            let mut laid = self.layout_block_child(c, room, top, blocks, rtl);
            let mut through = strut;
            through.merge(laid.1.top);
            if clearance {
                y = top;
                through = Strut::default();
            } else {
                let actual = if at_top { 0 } else { y + through.sum() };
                if actual != top && self.bfc.is_some() && !laid.1.through {
                    laid = self.layout_block_child(c, room, actual, blocks, rtl);
                }
                top = actual;
            }
            let (x, box_) = laid;
            top = top.max(if self.bfc.is_some() { x.1 } else { -LU_MAX });
            if box_.through {
                strut = through;
                strut.merge(box_.bottom);
                strut.add(margin.bottom);
                let at = if at_top { 0 } else { y + through.sum() };
                self.place(c, origin.0 + x.0, origin.1 + at, room.cb);
                continue;
            }
            if at_top {
                out.top = through;
                at_top = false;
            }
            self.place(c, origin.0 + x.0, origin.1 + top, room.cb);
            if let Some(b) = box_.first {
                out.first = out.first.or(Some(origin.1 + top + b));
            }
            if let Some(b) = box_.last {
                out.last = Some(origin.1 + top + b);
            }
            y = top + box_.h;
            strut = box_.bottom;
            strut.add(margin.bottom);
        }
        if at_top {
            out.top = strut;
            out.bottom = strut;
            out.through = true;
        } else if open.1 {
            out.h = y;
            out.bottom = strut;
        } else {
            out.h = (y + strut.sum()).max(0);
        }
        out
    }

    /// Lay out one in-flow block at `top`; returns its offset (below `top` if floats push it
    /// down) and result.
    fn layout_block_child(&mut self, c: usize, room: Room, top: Lu, blocks: BlockAlign, rtl: bool) -> ((Lu, Lu), Laid) {
        let cb = room.cb;
        let margin = self.bs[c].margin_px(cb.w);
        let av = Avail { cb_w: cb.w, cb_h: cb.h, ..Avail::default() };
        let own_context = self.is_bfc_root(c) || self.is_replaced_box(c);
        let Some(outer) = self.bfc.as_ref().map(|b| b.origin).filter(|_| self.bfc.as_ref().is_some_and(|b| !b.is_empty()) || !own_context) else {
            let laid = self.layout(c, av);
            return ((self.block_x(c, laid.w, cb, blocks, rtl), top), laid);
        };
        let (x0, x1) = (outer.0 + room.x, outer.0 + room.x + cb.w);
        if !own_context {
            // Its lines go around the floats: it needs to know where it is.
            let x = if self.bs[c].margin.left.is_none() || rtl { 0 } else { margin.left };
            self.set_float_origin((x0 + x, outer.1 + room.y + top));
            let laid = self.layout(c, av);
            self.set_float_origin(outer);
            return ((self.block_x(c, laid.w, cb, blocks, rtl), top), laid);
        }
        // Beside the floats, or below them where that is too narrow.
        let mut y = outer.1 + room.y + top;
        let auto = self.bs[c].width.is_auto() && !self.is_replaced_box(c) && !self.bs[c].display.is_table();
        loop {
            let (l, r) = self.bfc.as_ref().map_or((x0, x1), |b| b.band(y, 1, x0, x1));
            let (l, r) = (l.max(x0 + margin.left), r.min(x1 - margin.right));
            let w = auto.then(|| self.clamp_w(c, (r - l).max(0), cb));
            let laid = self.layout(c, Avail { w, ..av });
            let band = self.bfc.as_ref().map_or((x0, x1), |b| b.band(y, laid.h, x0, x1));
            let next = self.bfc.as_ref().and_then(|b| b.next_edge(y));
            let fits = laid.w <= r - l && band.0 <= l && band.1 >= r.min(l + laid.w);
            match next {
                Some(next) if !fits => y = next,
                _ => {
                    let x = if l > x0 + margin.left || r < x1 - margin.right {
                        if rtl { r - laid.w - x0 } else { l - x0 }
                    } else {
                        self.block_x(c, laid.w, cb, blocks, rtl)
                    };
                    return ((x, y - outer.1 - room.y), laid);
                }
            }
        }
    }

    pub(super) fn set_float_origin(&mut self, origin: (Lu, Lu)) {
        if let Some(b) = self.bfc.as_mut() {
            b.origin = origin;
        }
    }

    /// Margins of `c`'s first descendants that collapse with its own top margin.
    fn leading_margins(&self, c: usize, cb_w: Lu, strut: &mut Strut) {
        if self.bfc.is_none() {
            return;
        }
        let mut cur = c;
        while !self.is_bfc_root(cur) && !self.is_replaced_box(cur) && self.bs[cur].frame(cb_w).top == 0 && !self.has_inline_content(cur) {
            let Some(first) = self.kids[cur].iter().copied().find(|&k| self.has_box(k) && self.bs[k].in_flow()) else { break };
            strut.add(self.bs[first].margin_px(cb_w).top);
            cur = first;
        }
    }

    /// Horizontal offset of a block's border box in the content box (CSS 2 §10.3.3).
    fn block_x(&self, c: usize, w: Lu, cb: Cb, blocks: BlockAlign, rtl: bool) -> Lu {
        let b = &self.bs[c];
        let m = b.margin_px(cb.w);
        let free = cb.w - w - m.h();
        match (b.margin.left, b.margin.right) {
            (None, None) if free > 0 => free / 2,
            (None, Some(_)) if free > 0 => free,
            (Some(_), None) if free > 0 => m.left,
            (Some(_), Some(_)) if free > 0 && blocks != BlockAlign::Start => m.left + match blocks {
                BlockAlign::Center => free / 2,
                BlockAlign::Right => free,
                _ => 0,
            },
            _ if rtl => cb.w - w - m.right,
            _ => m.left,
        }
    }

    /// Lay out and place a float whose top may not be above `y`; `x` and `y` are the content
    /// box's left edge and the position in the border box of its parent.
    pub(super) fn layout_float(&mut self, c: usize, x: Lu, y: Lu, cb: Cb) {
        let laid = self.layout(c, Avail { cb_w: cb.w, cb_h: cb.h, shrink: true, ..Avail::default() });
        let m = self.bs[c].margin_px(cb.w);
        let left = self.bs[c].float == Float::Left;
        let clear = self.bs[c].clear;
        let Some(b) = self.bfc.as_mut() else { return };
        let (ox, oy) = b.origin;
        let top = b.cleared(clear).map_or(oy + y, |v| v.max(oy + y));
        let (fx, fy) = b.add(left, laid.w + m.h(), laid.h + m.v(), top, ox + x, ox + x + cb.w);
        self.place(c, fx - ox + m.left, fy - oy + m.top, cb);
    }

    /// (min-content, max-content) widths of the blocks and floats in `i`.
    pub(super) fn block_widths(&mut self, i: usize) -> (Lu, Lu) {
        let (mut mn, mut mx) = (0, 0);
        // Floats beside each other, and blocks beside floats.
        let mut floats = 0;
        for c in self.kids[i].clone() {
            if !self.has_box(c) || self.bs[c].is_abs() {
                continue;
            }
            let (cmn, cmx) = self.outer_widths(c);
            mn = mn.max(cmn);
            if self.bs[c].float == Float::None {
                let beside = if self.is_bfc_root(c) || self.bs[c].display == Display::Table { floats } else { 0 };
                mx = mx.max(cmx + beside);
                floats = 0;
            } else {
                if self.bs[c].clear != (false, false) {
                    floats = 0;
                }
                floats += cmx;
                mx = mx.max(floats);
            }
        }
        (mn, mx)
    }
}
