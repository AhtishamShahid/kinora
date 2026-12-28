//! Multi-column layout (css-multicol-1). The contents are laid out as one strip of a column's
//! width, which is then cut between lines and unbreakable boxes and moved into the columns.

use super::boxstyle::{Display, Edges};
use super::engine::{Engine, Gap, Lu, LU_MAX, lu, to_px};
use super::sizing::{Contents, Inner};

/// Lines a paragraph keeps together at its start and end (`orphans`, `widows`).
const KEEP: usize = 2;
/// Columns of empty space made at most.
const MOST_COLUMNS: usize = 100;
/// Tries to find the balanced height; each adds a line or box to some column.
const TRIES: usize = 200;

/// Something that stays in one column.
#[derive(Debug, Clone, Copy)]
struct Atom {
    /// The box, or the paragraph the lines are in.
    el: usize,
    /// Lines of the paragraph; empty for a box.
    lines: (usize, usize),
    /// Extent in the strip.
    top: Lu,
    bottom: Lu,
    column: usize,
    /// The last column it reaches: empty boxes are cut anywhere.
    last: usize,
    /// It ends with the last line of the paragraph.
    ends: bool,
}

/// Column count, column width and gap for a content box `w` wide.
fn geometry(e: &Engine<'_>, i: usize, w: Lu) -> (Lu, Lu, Lu) {
    let b = &e.bs[i];
    let gap = b.column_gap.map_or_else(|| lu(e.styles[i].as_ref().map_or(16.0, |s| s.font_size)), |g| g.of(w)).max(0);
    let (count, width) = b.columns.unwrap_or((Some(1), None));
    let count = count.map_or(LU_MAX, Lu::from);
    let fits = width.map_or(LU_MAX, |v| ((w + gap) / (lu(v).max(64) + gap).max(1)).max(1));
    let n = count.min(fits).max(1);
    (n, ((w - gap * (n - 1)) / n).max(0), gap)
}

pub fn intrinsic(e: &mut Engine<'_>, i: usize, mn: Lu, mx: Lu) -> (Lu, Lu) {
    let Some((count, width)) = e.bs[i].columns else { return (mn, mx) };
    let (_, _, gap) = geometry(e, i, 0);
    let n = Lu::from(count.unwrap_or(1));
    let gaps = gap * (n - 1);
    match width.map(lu) {
        Some(w) => (mn.min(w), mx.max(w) * n + gaps),
        None => (mn * n + gaps, mx * n + gaps),
    }
}

pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner) -> Contents {
    let (n, width, gap) = geometry(e, i, inner.w);
    // Boxes inside may still have the geometry of an earlier cut.
    e.forget_geometry(i);
    let outer = e.line_extents.replace(std::collections::HashMap::new());
    let strip = Inner { w: width, h: None, min_h: 0, max_h: LU_MAX, origin: inner.origin, open: (false, false) };
    let mut out = e.flow_contents(i, &strip);
    let mut atoms = Vec::new();
    if e.has_inline_content(i) {
        paragraph(e, i, 0, &mut atoms);
    } else {
        collect(e, i, 0, 0, &mut atoms);
    }
    unsupported(e, i, &atoms);
    let origin = inner.origin;
    let top = origin.1;
    for a in &mut atoms {
        a.top -= top;
        a.bottom -= top;
    }
    let limit = inner.h.unwrap_or(inner.max_h);
    let balance = e.styles[i].as_ref().is_none_or(|s| s.get("column-fill") != "auto") || limit == LU_MAX;
    let mut height = if balance {
        let total = out.h;
        let tallest = atoms.iter().filter(|a| !cuttable(e, a)).map(|a| a.bottom - a.top).max().unwrap_or(0);
        tallest.max((total + n - 1) / n).min(limit)
    } else {
        limit
    };
    let mut starts = Vec::new();
    let cuts: Vec<bool> = atoms.iter().map(|a| cuttable(e, a)).collect();
    for _ in 0..TRIES {
        let shortage = fill(&mut atoms, &cuts, height, &mut starts);
        match shortage {
            Some(more) if balance && starts.len() > usize::try_from(n).unwrap_or(1) && height < limit => height = (height + more).min(limit),
            _ => break,
        }
    }
    let rtl = e.bs[i].rtl;
    let column_x = |k: usize| {
        let k = Lu::try_from(k).unwrap_or(0);
        let k = if rtl { n - 1 - k } else { k };
        k.saturating_mul(width + gap)
    };
    if starts.len() > 1 || rtl {
        move_boxes(e, i, &atoms, &starts, &column_x, height, inner.origin);
    }
    e.line_extents = outer;
    let ruled = e.styles[i].as_ref().is_some_and(|s| !matches!(s.get("column-rule-style"), "none" | "hidden"));
    if ruled {
        let used = starts.len().min(usize::try_from(n).unwrap_or(1));
        let middle = |k: usize| if rtl { column_x(k - 1) - gap / 2 } else { column_x(k) - gap / 2 };
        let rules = (1..used).map(|k| (origin.0 + middle(k), origin.1, height)).collect();
        e.column_rules.insert(i, rules);
    }
    out.h = height;
    if starts.len() > 1 {
        out.last = None;
    }
    out.w = None;
    out
}

/// Put the atoms into columns of `height`; returns the least that would have let one more fit.
fn fill(atoms: &mut [Atom], cuts: &[bool], height: Lu, starts: &mut Vec<Lu>) -> Option<Lu> {
    starts.clear();
    let mut shortage: Option<Lu> = None;
    for (k, &cut) in cuts.iter().enumerate().take(atoms.len()) {
        let widow = widow(&atoms[..=k], starts.len());
        let a = &mut atoms[k];
        let start = match starts.last() {
            None => {
                starts.push(0);
                0
            }
            Some(&s) => s,
        };
        if cut && height > 0 {
            a.column = starts.len() - 1;
            let mut start = start;
            while a.bottom - start > height && starts.len() < MOST_COLUMNS {
                start += height;
                starts.push(start);
                if a.top >= start {
                    a.column = starts.len() - 1;
                }
            }
            a.last = starts.len() - 1;
            continue;
        }
        if a.bottom - start > height && a.top > start {
            let more = a.bottom - start - height;
            shortage = Some(shortage.map_or(more, |s| s.min(more)));
            starts.push(a.top);
            // A last line takes the one before it along.
            if widow {
                let before = &mut atoms[k - 1];
                if let Some(start) = starts.last_mut() {
                    *start = before.top;
                }
                before.column = starts.len() - 1;
                before.last = before.column;
            }
        }
        let a = &mut atoms[k];
        a.column = starts.len() - 1;
        a.last = a.column;
    }
    shortage
}

/// Whether the last of `atoms` is the last line of a paragraph, with enough others in the column
/// (`used` so far) to take one along.
fn widow(atoms: &[Atom], used: usize) -> bool {
    let Some((last, before)) = atoms.split_last() else { return false };
    let beside = before
        .iter()
        .rev()
        .take_while(|a| a.el == last.el && a.column + 1 == used)
        .map(|a| a.lines.1 - a.lines.0);
    last.ends && last.lines.0 > 0 && beside.take(KEEP + 1).sum::<usize>() > KEEP
}

/// An empty box, which may be cut anywhere.
fn cuttable(e: &Engine<'_>, a: &Atom) -> bool {
    a.lines == (0, 0) && breakable(e, a.el)
}

/// The lines of paragraph `el`, whose border box starts at `y`.
fn paragraph(e: &Engine<'_>, el: usize, y: Lu, out: &mut Vec<Atom>) {
    let Some(lines) = e.line_extents.as_ref().and_then(|m| m.get(&el)) else { return };
    let n = lines.len();
    let mut k = 0;
    while k < n {
        let end = if k == 0 { KEEP.min(n) } else { k + 1 };
        out.push(Atom { el, lines: (k, end), top: y + lines[k].0, bottom: y + lines[end - 1].1, column: 0, last: 0, ends: end == n });
        k = end;
    }
}

/// Atoms of the blocks in `i`, whose border box starts at `y`.
fn collect(e: &Engine<'_>, i: usize, y: Lu, depth: usize, out: &mut Vec<Atom>) {
    for &c in &e.kids[i] {
        if !e.has_box(c) || !e.bs[c].in_flow() {
            continue;
        }
        let (top, h) = (y + e.geo[c].y, e.geo[c].h);
        let before = out.len();
        if depth < 64 && breakable(e, c) {
            if e.has_inline_content(c) {
                paragraph(e, c, top, out);
            } else {
                collect(e, c, top, depth + 1, out);
            }
        }
        if out.len() == before {
            out.push(Atom { el: c, lines: (0, 0), top, bottom: top + h, column: 0, last: 0, ends: false });
        } else {
            // Border and padding stay with the first and last thing inside.
            out[before].top = out[before].top.min(top);
            if let Some(last) = out.last_mut() {
                last.bottom = last.bottom.max(top + h);
            }
        }
    }
}

fn breakable(e: &Engine<'_>, c: usize) -> bool {
    let b = &e.bs[c];
    !e.is_replaced_box(c)
        && matches!(b.display, Display::Block | Display::ListItem)
        && !b.scrolls
        && b.columns.is_none()
        && e.styles[c].as_ref().is_some_and(|s| !s.get("break-inside").starts_with("avoid"))
}

/// Raise a gap for what is cut in ways this does not reproduce.
fn unsupported(e: &mut Engine<'_>, i: usize, atoms: &[Atom]) {
    let mut odd = e.float_roots.contains(&i);
    for c in e.box_descendants(i) {
        if e.has_box(c) {
            odd |= e.bs[c].is_abs() || e.styles[c].as_ref().is_some_and(|s| s.get("column-span") == "all");
        }
    }
    // Chromium also cuts between flex lines, grid rows and table rows.
    odd |= atoms.iter().any(|a| a.lines == (0, 0) && !e.is_replaced_box(a.el) && !matches!(e.bs[a.el].display, Display::Block | Display::ListItem)
        && e.styles[a.el].as_ref().is_some_and(|s| !s.get("break-inside").starts_with("avoid")));
    if odd {
        e.note_gap(i, Gap::Columns);
    }
}

/// Union of the pieces of a box, in the content box of the multi-column container.
#[derive(Debug, Clone, Copy)]
struct Union {
    x0: Lu,
    y0: Lu,
    x1: Lu,
    y1: Lu,
    columns: (usize, usize),
}

fn move_boxes(e: &mut Engine<'_>, i: usize, atoms: &[Atom], starts: &[Lu], column_x: &dyn Fn(usize) -> Lu, height: Lu, origin: (Lu, Lu)) {
    // Where every box with atoms inside goes.
    let mut boxes: Vec<(usize, Union)> = Vec::new();
    let mut strip: std::collections::HashMap<usize, (Lu, Lu)> = std::collections::HashMap::from([(i, (0, 0))]);
    for c in e.box_descendants(i) {
        if e.has_box(c)
            && let Some(p) = e.up[c]
            && let Some(&(px, py)) = strip.get(&p)
        {
            strip.insert(c, (px + e.geo[c].x, py + e.geo[c].y));
        }
    }
    let mut index: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for a in atoms {
        for column in a.column..=a.last {
        let mut cur = Some(a.el);
        while let Some(c) = cur.filter(|&c| c != i) {
            let Some(&(x, y)) = strip.get(&c) else { break };
            let (x, y) = (x - origin.0, y - origin.1);
            let g = e.geo[c];
            let start = starts[column];
            let next = starts.get(column + 1).copied();
            // Up to the column's end where the box goes on in the next one.
            let y0 = (y - start).max(0);
            let y1 = if next.is_some_and(|n| y + g.h > n) { height } else { y + g.h - start };
            let u = Union { x0: x + column_x(column), y0, x1: x + column_x(column) + g.w, y1, columns: (column, column) };
            if let Some(&k) = index.get(&c) {
                let o = &mut boxes[k].1;
                *o = Union { x0: o.x0.min(u.x0), y0: o.y0.min(u.y0), x1: o.x1.max(u.x1), y1: o.y1.max(u.y1), columns: (o.columns.0.min(column), o.columns.1.max(column)) };
            } else {
                index.insert(c, boxes.len());
                boxes.push((c, u));
            }
            cur = e.up[c];
        }
        }
    }
    let mut at: std::collections::HashMap<usize, (Lu, Lu)> = std::collections::HashMap::from([(i, (0, 0))]);
    // Outer boxes first, so that offsets from the parent come out right.
    for c in e.box_descendants(i) {
        let Some(u) = index.get(&c).map(|&k| boxes[k].1) else { continue };
        let Some(&(px, py)) = e.up[c].and_then(|p| at.get(&p)) else { continue };
        let (x, y) = (origin.0 + u.x0, origin.1 + u.y0);
        at.insert(c, (x, y));
        let g = &mut e.geo[c];
        (g.x, g.y, g.w, g.h) = (x - px, y - py, u.x1 - u.x0, u.y1 - u.y0);
        // One rectangle cannot stand for the pieces when they are painted.
        let painted = e.bs[c].border != Edges::default() || e.styles[c].as_ref().is_some_and(|s| s.get("background-image") != "none" || !matches!(s.get("background-color"), "transparent" | "rgba(0, 0, 0, 0)"));
        if u.columns.0 != u.columns.1 && painted {
            e.note_gap(c, Gap::Columns);
        }
    }
    move_lines(e, atoms, &strip, &at, starts, column_x);
}

/// Move the text of the paragraphs, which is positioned from their (moved) border boxes.
fn move_lines(
    e: &mut Engine<'_>,
    atoms: &[Atom],
    strip: &std::collections::HashMap<usize, (Lu, Lu)>,
    at: &std::collections::HashMap<usize, (Lu, Lu)>,
    starts: &[Lu],
    column_x: &dyn Fn(usize) -> Lu,
) {
    let mut first = 0;
    while first < atoms.len() {
        let root = atoms[first].el;
        let end = first + atoms[first..].iter().take_while(|a| a.el == root).count();
        let group = &atoms[first..end];
        first = end;
        let (Some(&from), Some(&to)) = (strip.get(&root), at.get(&root)) else { continue };
        let Some(lines) = e.line_extents.as_ref().and_then(|m| m.get(&root)).cloned() else { continue };
        if group.iter().all(|a| a.lines == (0, 0)) {
            continue;
        }
        let shift = |line: usize| -> (f64, f64) {
            let column = group.iter().find(|a| (a.lines.0..a.lines.1).contains(&line)).map_or(0, |a| a.column);
            (to_px(from.0 - to.0 + column_x(column)), to_px(from.1 - to.1 - starts[column]))
        };
        let line_of = |middle: f64| lines.iter().position(|l| middle < to_px(l.1)).unwrap_or(lines.len().saturating_sub(1));
        let nodes: Vec<usize> = e.frag_root.iter().filter(|(_, r)| **r == root).map(|(n, _)| *n).collect();
        for n in nodes {
            for f in e.frags.get_mut(&n).into_iter().flatten() {
                let (dx, dy) = shift(line_of(f.y + f.h / 2.0));
                f.x += dx;
                f.y += dy;
            }
            for r in e.char_boxes.get_mut(&n).into_iter().flatten().filter_map(|c| c.1.as_mut()) {
                let (dx, dy) = shift(line_of(r[1] + r[3] / 2.0));
                r[0] += dx;
                r[1] += dy;
            }
        }
        for r in e.inline_rects.values_mut().filter(|r| r.ifc_root == root) {
            for f in &mut r.rects {
                let (dx, dy) = shift(line_of(f.1 + f.3 / 2.0));
                f.0 += dx;
                f.1 += dy;
            }
        }
        let inside: Vec<usize> = e.box_descendants(root).into_iter().filter(|&c| e.geo[c].origin == super::engine::Origin::Border(root)).collect();
        for c in inside {
            let g = &mut e.geo[c];
            let (dx, dy) = shift(line_of(to_px(g.y + g.h / 2)));
            g.x += lu(dx as f32);
            g.y += lu(dy as f32);
        }
    }
}
