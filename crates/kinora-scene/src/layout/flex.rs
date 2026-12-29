//! Flex layout (css-flexbox-1 §9), with Blink's rounding.

use super::boxstyle::{Align, Alignment, Edges, Length};
use super::engine::{Engine, Lu, LU_MAX};
use super::sizing::{Avail, Cb, Contents, Inner, Laid};

struct Item {
    el: usize,
    base: Lu,
    /// Hypothetical main size: the base within its limits.
    hypo: Lu,
    /// Padding and border on the main axis, which do not shrink.
    frame: Lu,
    min: Lu,
    max: Lu,
    grow: f32,
    shrink: f32,
    main: Lu,
    cross: Lu,
    laid: Laid,
    margin: Edges,
    /// `auto` margins: top, right, bottom, left.
    auto: [bool; 4],
    align: Alignment,
    /// Cross size comes from the line.
    stretch: bool,
    frozen: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Line {
    from: usize,
    to: usize,
    cross: Lu,
    /// Largest distance from the margin edge to the baseline above / below it, of the items
    /// aligned on their baselines.
    ascent: Option<Lu>,
    last_descent: Option<Lu>,
}

/// Axes and sizes of the container.
struct Flex {
    row: bool,
    single_line: bool,
    cw: Lu,
    ch: Option<Lu>,
    main_gap: Lu,
    cross_gap: Lu,
}

impl Flex {
    fn main_margins(&self, it: &Item) -> Lu {
        if self.row { it.margin.h() } else { it.margin.v() }
    }
    fn cross_margins(&self, it: &Item) -> Lu {
        if self.row { it.margin.v() } else { it.margin.h() }
    }
    fn cb(&self) -> Cb {
        Cb { w: self.cw, h: self.ch }
    }
    fn avail(&self, w: Option<Lu>, h: Option<Lu>) -> Avail {
        Avail { cb_w: self.cw, cb_h: self.ch, w, h, ..Avail::default() }
    }
}

/// In-flow children in `order` order.
pub fn items(e: &Engine<'_>, i: usize) -> Vec<usize> {
    let mut out: Vec<usize> = e.kids[i].iter().copied().filter(|&c| e.has_box(c) && !e.bs[c].is_abs()).collect();
    out.sort_by_key(|&c| e.bs[c].order);
    out
}

pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner) -> Contents {
    let b = &e.bs[i];
    let (dir, wrap, wrap_reverse, rtl) = (b.flex_direction, b.flex_wrap, b.wrap_reverse, b.rtl);
    let (align_items, align_content, justify) = (b.align_items, b.align_content, b.justify_content);
    let row = !dir.column;
    let (cw, ch) = (inner.w, inner.h);
    let single_line = !wrap;
    let (col_gap, row_gap) = b.gaps(cw, ch);
    let f = Flex {
        row,
        single_line,
        cw,
        ch,
        main_gap: if row { col_gap } else { row_gap },
        cross_gap: if row { row_gap } else { col_gap },
    };
    let mut its: Vec<Item> = items(e, i).into_iter().map(|c| item(e, c, &f, align_items, single_line)).collect();
    // A column container may have limits on a height that is not definite.
    let limit = if row { None } else { (inner.max_h < LU_MAX).then_some(inner.max_h) };
    let mut lines = break_lines(&its, &f, wrap, if row { Some(cw) } else { ch.or(limit) });
    let main_size = if row {
        cw
    } else {
        ch.unwrap_or_else(|| {
            let content = lines.iter().map(|l| outer_main(&its[l.from..l.to], &f)).max().unwrap_or(0);
            content.min(inner.max_h).max(inner.min_h)
        })
    };
    for l in &lines {
        flex_line(&mut its[l.from..l.to], &f, main_size);
    }
    // Hypothetical cross sizes.
    for it in &mut its {
        cross_size(e, it, &f);
    }
    for l in &mut lines {
        measure_line(l, &its[l.from..l.to], &f);
    }
    let cross_size_of = |lines: &[Line]| lines.iter().map(|l| l.cross).sum::<Lu>() + f.cross_gap * (lines.len() as Lu - 1).max(0);
    let container_cross = if row {
        ch.unwrap_or_else(|| cross_size_of(&lines).min(inner.max_h).max(inner.min_h))
    } else {
        cw
    };
    let mut cross_start = 0;
    let mut cross_between = 0;
    if single_line {
        if let Some(l) = lines.first_mut() {
            l.cross = container_cross;
        }
    } else if !lines.is_empty() {
        let free = container_cross - cross_size_of(&lines);
        let n = lines.len() as Lu;
        if align_content.to.is_stretch() {
            if free > 0 {
                for (k, l) in lines.iter_mut().enumerate() {
                    l.cross += share(free, n, k as Lu);
                }
            }
        } else {
            (cross_start, cross_between) = distribute(align_content, free, n, false, false);
        }
    }
    // Final sizes: stretch to the line.
    for l in &lines {
        for it in &mut its[l.from..l.to] {
            finish_item(e, it, &f, l.cross);
        }
    }
    // Positions.
    let flip_main = if row { rtl ^ dir.reverse } else { dir.reverse };
    let flip_cross = if row { wrap_reverse } else { rtl ^ wrap_reverse };
    let mut out = Contents { h: if row { container_cross } else { main_size }, ..Contents::default() };
    let mut cross_pos = cross_start;
    let last = lines.len().saturating_sub(1);
    for (li, l) in lines.iter().enumerate() {
        let line = &its[l.from..l.to];
        let free = main_size - outer_main(line, &f);
        let autos: Lu = line.iter().map(|it| if row { Lu::from(it.auto[1]) + Lu::from(it.auto[3]) } else { Lu::from(it.auto[0]) + Lu::from(it.auto[2]) }).sum();
        let (mut pos, between) = if autos > 0 && free > 0 { (0, 0) } else { distribute(justify, free, line.len() as Lu, dir.reverse, row && rtl) };
        let auto_share = if autos > 0 && free > 0 { free / autos } else { 0 };
        let mut baseline = None;
        for (k, it) in line.iter().enumerate() {
            // Margins at the start and end of each axis.
            let (hor, ver) = ((it.margin.left, it.margin.right, it.auto[3], it.auto[1]), (it.margin.top, it.margin.bottom, it.auto[0], it.auto[2]));
            let (mut ms, mut cs) = if row { (hor, ver) } else { (ver, hor) };
            if flip_main {
                ms = (ms.1, ms.0, ms.3, ms.2);
            }
            if flip_cross {
                cs = (cs.1, cs.0, cs.3, cs.2);
            }
            pos += ms.0 + if ms.2 { auto_share } else { 0 };
            let main_off = pos;
            pos += it.main + ms.1 + if ms.3 { auto_share } else { 0 } + f.main_gap + between;
            let cross_off = cs.0 + cross_offset(it, l, &f, cs, flip_cross);
            let main_at = if flip_main { main_size - main_off - it.main } else { main_off };
            let cross_at = cross_pos + cross_off;
            let cross_at = if flip_cross { container_cross - cross_at - it.cross } else { cross_at };
            let (x, y) = if row { (main_at, cross_at) } else { (cross_at, main_at) };
            e.place(it.el, inner.origin.0 + x, inner.origin.1 + y, f.cb());
            // Baselines of the container.
            let own_first = inner.origin.1 + y + it.laid.first.unwrap_or(it.laid.h);
            let own_last = inner.origin.1 + y + it.laid.last.unwrap_or(it.laid.h);
            let takes_part = row && it.align.to == Align::Baseline;
            if li == 0 && (k == 0 || takes_part && baseline.is_none()) {
                out.first = Some(own_first);
            }
            if takes_part {
                baseline = Some(());
            }
            if li == last && (!row || k == 0) {
                out.last = Some(own_last);
            }
        }
        cross_pos += l.cross + f.cross_gap + cross_between;
    }
    out
}

/// The `k`th of `n` equal shares of `free`.
fn share(free: Lu, n: Lu, k: Lu) -> Lu {
    free / n + Lu::from(k < free % n)
}

/// Outer main size of a line with its gaps.
fn outer_main(line: &[Item], f: &Flex) -> Lu {
    line.iter().map(|it| it.main + f.main_margins(it)).sum::<Lu>() + f.main_gap * (line.len() as Lu - 1).max(0)
}

/// Offset of the first of `n` items and extra space between them (`justify-content`,
/// `align-content`), from the main-start side.
fn distribute(to: Alignment, free: Lu, n: Lu, reverse: bool, rtl: bool) -> (Lu, Lu) {
    let left_at_end = reverse ^ rtl;
    let start = match to.to {
        Align::Center => free / 2,
        Align::FlexEnd => free,
        Align::Start | Align::SelfStart if reverse => free,
        Align::End | Align::SelfEnd if !reverse => free,
        Align::Left if left_at_end => free,
        Align::Right if !left_at_end => free,
        Align::Between if n > 1 && free > 0 => return (0, free / (n - 1)),
        Align::Around if n > 0 && free > 0 => return (free / (2 * n), free / n),
        Align::Evenly if free > 0 => return (free / (n + 1), free / (n + 1)),
        _ => 0,
    };
    (if to.safe { start.max(0) } else { start }, 0)
}

/// Base size and limits of an item (§9.2 step 3).
fn item(e: &mut Engine<'_>, c: usize, f: &Flex, align_items: Alignment, single_line: bool) -> Item {
    let cb = f.cb();
    let b = &e.bs[c];
    let margin = b.margin_px(f.cw);
    let m = &b.margin;
    let auto = [m.top.is_none(), m.right.is_none(), m.bottom.is_none(), m.left.is_none()];
    let align = b.align_self.or(align_items);
    let cross_len = if f.row { b.height } else { b.width };
    let cross_auto = cross_len.is_auto() || f.row && f.ch.is_none() && cross_len.resolve(None).is_none();
    let auto_margin = if f.row { auto[0] || auto[2] } else { auto[1] || auto[3] };
    let stretch = align.to.is_stretch() && cross_auto && !auto_margin;
    let (grow, shrink) = (b.flex_grow, b.flex_shrink);
    let scrolls = b.scrolls;
    let main_len = if f.row { b.width } else { b.height };
    let (min_len, max_len) = if f.row { (b.min_width, b.max_width) } else { (b.min_height, b.max_height) };
    let basis = b.flex_basis;
    let replaced = e.is_replaced_box(c);
    let has_ratio = replaced || b.ratio.is_some();
    let frame = e.bs[c].frame(f.cw);
    let floor = if f.row { frame.h() } else { frame.v() };
    let main_value = |e: &mut Engine<'_>, v: Length| {
        if f.row { e.width_value(c, v, cb) } else { v.resolve(f.ch).map(|v| e.border_box(c, v, false, f.cw)) }
    };
    let specified = main_value(e, main_len);
    let wanted = match basis {
        None => None,
        Some(Length::Auto) => specified,
        Some(v) => main_value(e, v),
    };
    // A stretched item in a single line of definite height has a definite height.
    let cross_h = (stretch && single_line).then(|| f.ch.map(|h| e.clamp_h(c, h - margin.v(), cb))).flatten();
    let content = |e: &mut Engine<'_>| -> Lu {
        if f.row {
            if has_ratio {
                let h = e.specified_height(c, cb).or(cross_h);
                if replaced {
                    return e.measure(c, Avail { h, auto_w: true, ..f.avail(None, None) }).w;
                }
                if let Some(w) = h.and_then(|h| e.width_from_ratio(c, h, cb)) {
                    return w;
                }
            }
            e.content_widths(c).1
        } else {
            let w = column_width(e, c, f, stretch && single_line);
            e.measure(c, Avail { auto_h: true, ..f.avail(Some(w), None) }).h
        }
    };
    let base = wanted.unwrap_or_else(|| content(e)).max(floor);
    let max = main_value(e, max_len).unwrap_or(LU_MAX);
    let min = match main_value(e, min_len) {
        Some(v) => v,
        None if scrolls => 0,
        None => {
            // Automatic minimum size (§4.5).
            let smallest = if f.row && !has_ratio { e.content_widths(c).0 } else { content(e) };
            smallest.min(specified.unwrap_or(LU_MAX)).min(max)
        }
    }
    .max(floor);
    let hypo = base.min(max).max(min);
    Item { el: c, base, hypo, frame: floor, min, max, grow, shrink, main: hypo, cross: 0, laid: Laid::default(), margin, auto, align, stretch, frozen: false }
}

/// Width of a column container's item.
fn column_width(e: &mut Engine<'_>, c: usize, f: &Flex, stretch: bool) -> Lu {
    let cb = f.cb();
    if let Some(w) = e.specified_width(c, cb) {
        return w;
    }
    let room = (f.cw - e.bs[c].margin_px(f.cw).h()).max(0);
    if e.is_replaced_box(c) && !stretch {
        return e.measure(c, f.avail(None, None)).w;
    }
    if stretch { e.clamp_w(c, room, cb) } else { e.fit_content(c, room, cb) }
}

fn break_lines(its: &[Item], f: &Flex, wrap: bool, room: Option<Lu>) -> Vec<Line> {
    let mut lines = Vec::new();
    let (mut from, mut used) = (0, 0);
    for (k, it) in its.iter().enumerate() {
        let size = it.hypo + f.main_margins(it);
        if wrap && k > from && room.is_some_and(|m| used + f.main_gap + size > m) {
            lines.push(Line { from, to: k, ..Line::default() });
            (from, used) = (k, 0);
        }
        used += size + if k > from { f.main_gap } else { 0 };
    }
    if from < its.len() {
        lines.push(Line { from, to: its.len(), ..Line::default() });
    }
    lines
}

/// Resolve the flexible lengths of a line (§9.7).
fn flex_line(line: &mut [Item], f: &Flex, room: Lu) {
    let gaps = f.main_gap * (line.len() as Lu - 1).max(0);
    let sum: Lu = line.iter().map(|it| it.hypo + f.main_margins(it)).sum::<Lu>() + gaps;
    let growing = sum < room;
    for it in line.iter_mut() {
        it.frozen = if growing { it.grow == 0.0 || it.base > it.hypo } else { it.shrink == 0.0 || it.base < it.hypo };
        it.main = if it.frozen { it.hypo } else { it.base };
    }
    let free_space = |line: &[Item]| room - gaps - line.iter().map(|it| (if it.frozen { it.main } else { it.base }) + f.main_margins(it)).sum::<Lu>();
    let initial = free_space(line);
    // Every round freezes an item.
    for _ in 0..=line.len() {
        if line.iter().all(|it| it.frozen) {
            break;
        }
        let mut free = free_space(line);
        let factors: f64 = line.iter().filter(|it| !it.frozen).map(|it| f64::from(if growing { it.grow } else { it.shrink })).sum();
        if factors < 1.0 {
            let part = ((initial as f64) * factors) as Lu;
            if part.abs() < free.abs() {
                free = part;
            }
        }
        let weight = |it: &Item| if growing { f64::from(it.grow) } else { f64::from(it.shrink) * ((it.base - it.frame) as f64) };
        let total: f64 = line.iter().filter(|it| !it.frozen).map(weight).sum();
        let mut violation: i64 = 0;
        for it in line.iter_mut().filter(|it| !it.frozen) {
            let share = if total > 0.0 { ((free as f64) * weight(it) / total) as Lu } else { 0 };
            it.main = it.base + share;
            violation += it.main.min(it.max).max(it.min) - it.main;
        }
        for it in line.iter_mut().filter(|it| !it.frozen) {
            let clamped = it.main.min(it.max).max(it.min);
            let v = clamped - it.main;
            if violation == 0 || violation > 0 && v > 0 || violation < 0 && v < 0 {
                it.main = clamped;
                it.frozen = true;
            }
        }
    }
}

/// Lay out an item at its main size to learn its cross size.
fn cross_size(e: &mut Engine<'_>, it: &mut Item, f: &Flex) {
    if f.row {
        let h = e.specified_height(it.el, f.cb());
        it.laid = e.measure(it.el, f.avail(Some(it.main), h));
        it.cross = it.laid.h;
    } else {
        let w = if e.is_replaced_box(it.el) && !it.stretch && e.bs[it.el].width.is_auto() {
            e.measure(it.el, f.avail(None, Some(it.main))).w
        } else {
            column_width(e, it.el, f, it.stretch && f.single_line)
        };
        it.cross = w;
    }
}

/// Cross size of a line (§9.4 step 8).
fn measure_line(l: &mut Line, line: &[Item], f: &Flex) {
    let mut around: Option<(Lu, Lu)> = None;
    let mut around_last: Option<(Lu, Lu)> = None;
    for it in line {
        let outer = it.cross + f.cross_margins(it);
        let (group, baseline) = match it.align.to {
            Align::Baseline if f.row => (&mut around, it.laid.first),
            Align::LastBaseline if f.row => (&mut around_last, it.laid.last),
            _ => {
                l.cross = l.cross.max(outer);
                continue;
            }
        };
        let above = baseline.unwrap_or(it.cross) + it.margin.top;
        let g = group.get_or_insert((-LU_MAX, -LU_MAX));
        *g = (g.0.max(above), g.1.max(outer - above));
    }
    for (above, below) in [around, around_last].into_iter().flatten() {
        l.cross = l.cross.max(above + below);
    }
    l.ascent = around.map(|a| a.0);
    l.last_descent = around_last.map(|a| a.1);
}

fn finish_item(e: &mut Engine<'_>, it: &mut Item, f: &Flex, line_cross: Lu) {
    let cb = f.cb();
    if f.row {
        let h = if it.stretch {
            Some(e.clamp_h(it.el, (line_cross - it.margin.v()).max(0), cb))
        } else {
            e.specified_height(it.el, cb)
        };
        it.laid = e.layout(it.el, f.avail(Some(it.main), h));
        it.cross = it.laid.h;
    } else {
        if it.stretch {
            it.cross = e.clamp_w(it.el, (line_cross - it.margin.h()).max(0), cb);
        }
        // Percentages inside need a definite height of the container or the item.
        let soft_h = f.ch.is_none() && e.bs[it.el].height.resolve(None).is_none();
        it.laid = e.layout(it.el, Avail { soft_h, ..f.avail(Some(it.cross), Some(it.main)) });
        it.main = it.main.max(if e.bs[it.el].display.is_table() { it.laid.h } else { 0 });
    }
}

/// Offset of an item's margin box in its line, from cross-start. `cs` holds the margins and
/// `auto` flags at cross-start and cross-end.
fn cross_offset(it: &Item, l: &Line, f: &Flex, cs: (Lu, Lu, bool, bool), flipped: bool) -> Lu {
    let free = l.cross - it.cross - cs.0 - cs.1;
    match (cs.2, cs.3) {
        (true, true) => return (free / 2).max(0),
        (true, false) => return free.max(0),
        (false, true) => return 0,
        _ => {}
    }
    let off = match it.align.to {
        Align::Center => free / 2,
        Align::FlexEnd => free,
        Align::End | Align::SelfEnd | Align::Right if !flipped => free,
        Align::Start | Align::SelfStart | Align::Left if flipped => free,
        Align::Baseline if f.row => {
            let above = it.laid.first.unwrap_or(it.cross) + it.margin.top;
            let off = l.ascent.unwrap_or(above) - above;
            if flipped { free - off } else { off }
        }
        Align::LastBaseline if f.row => {
            let below = it.cross - it.laid.last.unwrap_or(it.cross) + it.margin.bottom;
            let off = free - (l.last_descent.unwrap_or(below) - below);
            if flipped { free - off } else { off }
        }
        _ => 0,
    };
    if it.align.safe { off.max(0) } else { off }
}

/// (min-content, max-content) widths of the content box.
pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    let b = &e.bs[i];
    let row = !b.flex_direction.column;
    let wrap = b.flex_wrap;
    let gap = b.gaps(0, None).0;
    let (mut mn, mut mx) = (0, 0);
    let kids = items(e, i);
    let gaps = if row { gap * (kids.len() as Lu - 1).max(0) } else { 0 };
    for c in kids {
        let (cmn, cmx) = e.outer_widths(c);
        if row {
            mx += cmx;
            mn = if wrap { mn.max(cmn) } else { mn + cmn };
        } else {
            mn = mn.max(cmn);
            mx = mx.max(cmx);
        }
    }
    (if row && !wrap { mn + gaps } else { mn }, mx + gaps)
}
