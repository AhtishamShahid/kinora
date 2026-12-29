//! Vertical writing modes. Boxes are laid out along the lines and across them as if the text
//! were horizontal; this turns the finished geometry to where it is on the page.

use super::boxstyle::Flow;
use super::dom::NodeData;
use super::engine::{Engine, Gap, Lu, Origin, to_px};

/// How a vertical flow maps to the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// Lines run down, from right to left.
    RightLeft,
    /// Lines run down, from left to right.
    LeftRight,
    /// Lines run up, from left to right.
    Up,
}

/// `(x, y, w, h)` along and across the lines of a box of `size` on the page, on the page.
fn turned<T: Copy + std::ops::Sub<Output = T>>((x, y, w, h): (T, T, T, T), turn: Turn, size: (T, T)) -> (T, T, T, T) {
    match turn {
        Turn::RightLeft => (size.0 - y - h, x, h, w),
        Turn::LeftRight => (y, x, h, w),
        Turn::Up => (y, size.1 - x - w, h, w),
    }
}

/// Characters that stand upright in vertical text; they advance by the font's vertical metrics,
/// which text layout does not read.
fn upright(c: char) -> bool {
    matches!(u32::from(c), 0x1100..=0x11ff | 0x2e80..=0xa4cf | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x1f000..=0x3ffff)
}

/// Turn the geometry of everything in vertical flows. Runs once, after the last layout.
pub fn turn(e: &mut Engine<'_>, root: usize) {
    // From the outside in: a box's own size is on the page before its children need it.
    for i in std::iter::once(root).chain(e.box_descendants(root)) {
        if !e.has_box(i) || !e.bs[i].flow.is_vertical() && !e.bs[i].outer.is_vertical() {
            continue;
        }
        if !e.bs[i].flow.is_vertical() {
            // Horizontal boxes in vertical text are not turned back.
            e.note_gap(i, Gap::WritingMode);
            continue;
        }
        let Some(style) = e.styles[i].as_ref() else { continue };
        let turn = match (style.get("writing-mode"), e.bs[i].flow) {
            ("sideways-lr", _) => Turn::Up,
            (_, Flow::VerticalRl) => Turn::RightLeft,
            _ => Turn::LeftRight,
        };
        let sideways = style.get("writing-mode").starts_with("sideways") || style.get("text-orientation") == "sideways";
        if style.get("text-orientation") == "upright" || !matches!(e.bs[i].display, super::boxstyle::Display::Block | super::boxstyle::Display::FlowRoot | super::boxstyle::Display::InlineBlock | super::boxstyle::Display::Inline | super::boxstyle::Display::ListItem) && !e.bs[i].display.is_flex() && !e.bs[i].display.is_grid() {
            e.note_gap(i, Gap::WritingMode);
        }
        let size = (e.geo[i].w, e.geo[i].h);
        let page = (to_px(size.0), to_px(size.1));
        for c in e.kids[i].clone() {
            if matches!(e.dom.nodes.get(c).map(|n| &n.data), Some(NodeData::Text(t)) if !sideways && t.chars().any(upright)) {
                e.note_gap(i, Gap::WritingMode);
            }
            if e.has_box(c) && matches!(e.geo[c].origin, Origin::Parent) {
                turn_box(e, c, turn, size);
            }
        }
        let texts: Vec<usize> = e.frag_root.iter().filter(|(_, r)| **r == i).map(|(n, _)| *n).collect();
        for n in texts {
            for f in e.frags.get_mut(&n).into_iter().flatten() {
                (f.x, f.y, f.w, f.h) = turned((f.x, f.y, f.w, f.h), turn, page);
            }
            for r in e.char_boxes.get_mut(&n).into_iter().flatten().filter_map(|c| c.1.as_mut()) {
                let (x, y, w, h) = turned((r[0], r[1], r[2], r[3]), turn, page);
                *r = [x, y, w, h];
            }
        }
        for rects in e.inline_rects.values_mut().filter(|r| r.ifc_root == i) {
            for r in &mut rects.rects {
                *r = turned(*r, turn, page);
            }
        }
        // Atomic inlines in it.
        for c in e.box_descendants(i) {
            if matches!(e.geo[c].origin, Origin::Border(b) if b == i) {
                turn_box(e, c, turn, size);
            }
        }
    }
}

fn turn_box(e: &mut Engine<'_>, c: usize, turn: Turn, size: (Lu, Lu)) {
    let g = e.geo[c];
    // The size of a box in its own, other direction is already the page's.
    let (w, h) = if e.bs[c].orthogonal() { (g.h, g.w) } else { (g.w, g.h) };
    let (x, y, w, h) = turned((g.x, g.y, w, h), turn, size);
    let g = &mut e.geo[c];
    (g.x, g.y, g.w, g.h) = (x, y, w, h);
}
