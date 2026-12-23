//! Absolutely positioned boxes (CSS 2 §10.3.7, §10.6.4). They are placed after the flow layout,
//! outer ones first, so their containing block and static position are final.

use super::boxstyle::{Align, Alignment, Display, LenPct, Position};
use super::engine::{Engine, Gap, Geo, Lu, Origin};
use super::sizing::{Avail, Cb};

/// Static position in one axis: a coordinate and what of the margin box lies there.
type Static = (Lu, Edge);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Start,
    End,
    /// Centred in this much room after the coordinate.
    Centre(Lu),
}

/// One axis of an absolutely positioned box, in its containing block's padding box.
struct Axis {
    size: Lu,
    start: Option<Lu>,
    end: Option<Lu>,
    /// Margins; `None` is `auto`.
    before: Option<Lu>,
    after: Option<Lu>,
    fixed: Static,
    align: Alignment,
    rtl: bool,
}

impl Axis {
    /// Room for the box's border box.
    fn room(&self) -> Lu {
        let margins = self.before.unwrap_or(0) + self.after.unwrap_or(0);
        let taken = match (self.start, self.end) {
            (None, None) => match self.fixed.1 {
                Edge::Start => self.fixed.0,
                Edge::End => self.size - self.fixed.0,
                Edge::Centre(_) => 0,
            },
            (s, e) => s.unwrap_or(0) + e.unwrap_or(0),
        };
        self.size - taken - margins
    }

    /// Whether `auto` sizes fill the room.
    fn stretches(&self) -> bool {
        self.start.is_some() && self.end.is_some() && self.align.to.is_stretch_or_auto()
    }

    /// Border-box offset of a box of `len`.
    fn offset(&self, len: Lu) -> Lu {
        let (before, after) = (self.before.unwrap_or(0), self.after.unwrap_or(0));
        match (self.start, self.end) {
            (None, None) => match self.fixed.1 {
                Edge::Start => self.fixed.0 + before,
                Edge::End => self.fixed.0 - len - after,
                Edge::Centre(room) => self.fixed.0 + (room - len - before - after) / 2 + before,
            },
            (Some(s), None) => s + before,
            (None, Some(e)) => self.size - e - after - len,
            (Some(s), Some(e)) => {
                let free = self.size - s - e - len - before - after;
                match (self.before, self.after) {
                    (None, None) if free >= 0 => s + free / 2,
                    (None, None) => if self.rtl { s + free } else { s },
                    (None, Some(_)) => s + free,
                    (Some(b), None) => s + b,
                    _ => {
                        let shift = match self.align.to {
                            Align::Center => free / 2,
                            Align::End | Align::SelfEnd | Align::FlexEnd => free,
                            Align::Right if !self.rtl => free,
                            Align::Left if self.rtl => 0,
                            _ if self.rtl => free,
                            _ => 0,
                        };
                        let shift = if self.align.safe { shift.max(0) } else { shift };
                        s + before + shift
                    }
                }
            }
        }
    }
}

impl Align {
    fn is_stretch_or_auto(self) -> bool {
        matches!(self, Self::Auto | Self::Normal | Self::Stretch)
    }
}

impl Engine<'_> {
    /// Position every absolutely positioned box inside `root`.
    pub(super) fn place_abs_under(&mut self, root: usize) {
        for c in self.abs.clone() {
            if root == 0 || self.is_inside(c, root) {
                self.place_abs(c);
            }
        }
    }

    fn is_inside(&self, i: usize, root: usize) -> bool {
        let mut cur = self.up[i];
        while let Some(p) = cur {
            if p == root {
                return true;
            }
            cur = self.up[p];
        }
        false
    }

    /// The box whose padding box positions `c`; `None` is the viewport.
    fn containing_block(&self, c: usize) -> Option<usize> {
        let fixed = self.bs[c].position == Position::Fixed;
        let mut cur = self.up[c];
        while let Some(p) = cur {
            if self.has_box(p) && if fixed { self.bs[p].contains_fixed } else { self.bs[p].contains_abs } {
                return Some(p);
            }
            cur = self.up[p];
        }
        None
    }

    fn place_abs(&mut self, c: usize) {
        let cb = self.containing_block(c);
        if let Some(cb) = cb {
            self.size_inline_block(cb);
        }
        let origin = cb.map_or((0, 0), |cb| {
            let (x, y) = self.page_pos(cb);
            (x + self.bs[cb].border.left, y + self.bs[cb].border.top)
        });
        let (pw, ph) = match cb {
            Some(cb) => {
                let b = self.bs[cb].border;
                (self.geo[cb].w - b.h(), self.geo[cb].h - b.v())
            }
            None => (super::engine::lu(self.vp.width), super::engine::lu(self.vp.height)),
        };
        let (sx, sy) = self.static_position(c);
        if self.up[c].is_some_and(|p| self.has_box(p) && self.bs[p].flow.is_vertical()) {
            self.note_gap(c, Gap::WritingMode);
        }
        let b = &self.bs[c];
        let b_inset = b.inset;
        let margin = b.margin;
        let of = |v: Option<LenPct>, base: Lu| v.map(|v| v.of(base));
        let rtl = cb.is_some_and(|cb| self.bs[cb].rtl);
        let (align_self, justify_self) = (b.align_self, b.justify_self);
        let hor = Axis {
            size: pw,
            start: of(b_inset.left, pw),
            end: of(b_inset.right, pw),
            before: of(margin.left, pw),
            after: of(margin.right, pw),
            fixed: (sx.0 - origin.0, sx.1),
            align: justify_self,
            rtl,
        };
        let ver = Axis {
            size: ph,
            start: of(b_inset.top, ph),
            end: of(b_inset.bottom, ph),
            before: of(margin.top, pw),
            after: of(margin.bottom, pw),
            fixed: (sy.0 - origin.1, sy.1),
            align: align_self,
            rtl: false,
        };
        let cbx = Cb { w: pw, h: Some(ph) };
        let replaced = self.is_replaced_box(c);
        let spec_w = self.specified_width(c, cbx);
        let spec_h = self.specified_height(c, cbx);
        let h = match spec_h {
            Some(h) => Some(h),
            None if ver.stretches() && !replaced && !self.bs[c].display.is_table() => {
                // With a ratio and a width, the height follows the width.
                let by_width = self.bs[c].ratio.is_some() && (spec_w.is_some() || hor.stretches());
                (!by_width).then(|| self.clamp_h(c, ver.room(), cbx))
            }
            None => None,
        };
        let w = match spec_w {
            Some(w) => Some(w),
            None if replaced => None,
            None => match h.and_then(|h| self.width_from_ratio(c, h, cbx)).filter(|_| !hor.stretches()) {
                Some(w) => Some(self.clamp_w(c, w, cbx)),
                None if hor.stretches() && !self.bs[c].display.is_table() => Some(self.clamp_w(c, hor.room(), cbx)),
                None => Some(self.fit_content(c, hor.room().max(0), cbx)),
            },
        };
        let laid = self.layout(c, Avail { cb_w: pw, cb_h: Some(ph), w, h, shrink: true, ..Avail::default() });
        let (x, y) = (hor.offset(laid.w), ver.offset(laid.h));
        let g = &mut self.geo[c];
        if let Some(cb) = cb {
            (g.x, g.y, g.origin) = (x, y, Origin::Padding(cb));
        } else {
            // The viewport is where the document starts.
            (g.x, g.y, g.origin) = (x, y, Origin::Padding(0));
        }
    }

    /// Give an inline box that is a containing block the geometry of its fragments.
    fn size_inline_block(&mut self, cb: usize) {
        if self.bs[cb].display != Display::Inline || self.is_replaced_box(cb) {
            return;
        }
        let Some(r) = self.inline_rects.get(&cb) else { return };
        let (Some(first), Some(last)) = (r.rects.first(), r.rects.last()) else { return };
        let at = |v: f64| (v * 64.0).round() as Lu;
        let geo = Geo { x: at(first.0), y: at(first.1), w: at(last.0 + last.2 - first.0).max(0), h: at(last.1 + last.3 - first.1).max(0), origin: Origin::Border(r.ifc_root) };
        self.geo[cb] = geo;
    }

    /// Where `c` would be in the flow, in document coordinates.
    fn static_position(&self, c: usize) -> (Static, Static) {
        let Some(p) = self.up[c].filter(|&p| self.has_box(p)) else { return ((0, Edge::Start), (0, Edge::Start)) };
        let ps = &self.bs[p];
        if !(ps.display.is_flex() || ps.display.is_grid()) {
            let Some(at) = self.static_pos.get(&c) else { return ((0, Edge::Start), (0, Edge::Start)) };
            let (px, py) = self.page_pos(at.of);
            return ((px + at.x, if at.right { Edge::End } else { Edge::Start }), (py + at.y, Edge::Start));
        }
        // Alone in its container's content box, aligned as an item.
        let (px, py) = self.page_pos(p);
        let frame = ps.frame(self.geo[p].w);
        let (cw, ch) = (self.geo[p].w - frame.h(), self.geo[p].h - frame.v());
        let own = &self.bs[c];
        let align = own.align_self.or(ps.align_items).to;
        let (mut row, mut col) = if ps.display.is_flex() { (ps.justify_content.to, align) } else { (own.justify_self.or(ps.justify_items).to, align) };
        let mut flip = (ps.rtl, false);
        if ps.display.is_flex() {
            let d = ps.flex_direction;
            if d.column {
                (row, col) = (col, row);
                flip.1 = d.reverse;
            } else {
                flip.0 ^= d.reverse;
            }
        }
        let at = |to: Align, start: Lu, room: Lu, flip: bool| -> Static {
            match to {
                Align::Center | Align::Around | Align::Evenly => (start, Edge::Centre(room)),
                Align::End | Align::FlexEnd | Align::SelfEnd | Align::LastBaseline if !flip => (start + room, Edge::End),
                Align::Right => (start + room, Edge::End),
                Align::Left | Align::End | Align::FlexEnd | Align::SelfEnd | Align::LastBaseline => (start, Edge::Start),
                _ if flip => (start + room, Edge::End),
                _ => (start, Edge::Start),
            }
        };
        (at(row, px + frame.left, cw, flip.0), at(col, py + frame.top, ch, flip.1))
    }
}
