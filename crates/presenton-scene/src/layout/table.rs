//! Tables: the automatic and the fixed layout algorithm (css-tables-3 §3), as Blink rounds them.
//! [`super::boxes`] has completed the markup, so a table holds captions, columns, row groups and
//! rows, rows hold cells.

use super::boxstyle::{Display, Edges, Length};
use super::engine::{Engine, Lu, lu, to_px};
use super::sizing::{Avail, Cb, Laid};

/// More columns or rows than any slide has; `colspan` is limited to it as in HTML.
const MAX_SPAN: usize = 1000;

#[derive(Debug, Clone, Copy)]
struct Cell {
    el: usize,
    row: usize,
    col: usize,
    cols: usize,
    rows: usize,
}

#[derive(Debug, Clone, Copy)]
struct Row {
    el: usize,
    /// Row group, unless the row is directly in the table.
    group: Option<usize>,
}

/// The grid of a table: header rows first, footer rows last.
#[derive(Debug, Default)]
struct Grid {
    captions: Vec<usize>,
    rows: Vec<Row>,
    cells: Vec<Cell>,
    /// (element, first column, number of columns); groups before their columns.
    col_els: Vec<(usize, usize, usize)>,
    cols: usize,
    /// Horizontal and vertical `border-spacing`.
    spacing: (Lu, Lu),
    collapse: bool,
    /// Border and padding of the grid box.
    frame: Edges,
}

/// What a column asks for.
#[derive(Debug, Clone, Copy, Default)]
struct Column {
    min: Lu,
    max: Lu,
    percent: Option<f32>,
    /// A cell or `<col>` has a fixed width.
    fixed: bool,
    /// What a percentage of the fixed algorithm leaves out: padding and border.
    extra: Lu,
}

fn span_attr(e: &Engine<'_>, el: usize, name: &str) -> Option<usize> {
    e.dom.element(el)?.attr(name)?.trim().parse::<usize>().ok()
}

fn grid(e: &mut Engine<'_>, i: usize) -> Grid {
    let mut g = Grid::default();
    let (mut head, mut body, mut foot) = (Vec::new(), Vec::new(), Vec::new());
    for c in e.kids[i].clone() {
        if !e.has_box(c) || !e.bs[c].in_flow() {
            continue;
        }
        match e.bs[c].display {
            Display::Caption => g.captions.push(c),
            Display::Column => {
                let n = span_attr(e, c, "span").unwrap_or(1).clamp(1, MAX_SPAN);
                g.col_els.push((c, g.cols, n));
                g.cols += n;
            }
            Display::ColumnGroup => {
                let own = g.col_els.len();
                let start = g.cols;
                g.col_els.push((c, start, 0));
                for k in e.kids[c].clone() {
                    if e.has_box(k) && e.bs[k].display == Display::Column {
                        let n = span_attr(e, k, "span").unwrap_or(1).clamp(1, MAX_SPAN);
                        g.col_els.push((k, g.cols, n));
                        g.cols += n;
                    }
                }
                if g.cols == start {
                    g.cols += span_attr(e, c, "span").unwrap_or(1).clamp(1, MAX_SPAN);
                }
                g.col_els[own].2 = g.cols - start;
            }
            Display::Row => body.push(Row { el: c, group: None }),
            Display::RowGroup => {
                let display = e.styles[c].as_ref().map_or("", |s| s.display()).to_owned();
                let list = match display.as_str() {
                    "table-header-group" if head.is_empty() => &mut head,
                    "table-footer-group" if foot.is_empty() => &mut foot,
                    _ => &mut body,
                };
                list.extend(e.kids[c].iter().filter(|&&r| e.has_box(r) && e.bs[r].display == Display::Row).map(|&r| Row { el: r, group: Some(c) }));
            }
            _ => {}
        }
    }
    g.cols = g.cols.min(MAX_SPAN);
    g.rows = head.into_iter().chain(body).chain(foot).collect();
    // Cells go to the first free column; row spans end with their row group.
    let mut busy: Vec<usize> = Vec::new();
    for r in 0..g.rows.len() {
        let row = g.rows[r];
        if r > 0 && g.rows[r - 1].group != row.group {
            busy.clear();
        }
        let left = g.rows[r..].iter().take_while(|x| x.group == row.group).count();
        let mut col = 0;
        for c in e.kids[row.el].clone() {
            if !e.has_box(c) || e.bs[c].display != Display::Cell {
                continue;
            }
            while busy.get(col).is_some_and(|&until| until > r) {
                col += 1;
            }
            if col >= MAX_SPAN {
                break;
            }
            let cols = span_attr(e, c, "colspan").unwrap_or(1).clamp(1, MAX_SPAN).min(MAX_SPAN - col);
            let rows = match span_attr(e, c, "rowspan") {
                Some(0) => left,
                n => n.unwrap_or(1).min(left),
            };
            if busy.len() < col + cols {
                busy.resize(col + cols, 0);
            }
            busy[col..col + cols].fill(r + rows);
            g.cells.push(Cell { el: c, row: r, col, cols, rows });
            col += cols;
        }
        g.cols = g.cols.max(busy.len());
    }
    // Columns that only spanning cells reach count as well.
    let Some(s) = e.styles[i].clone() else { return g };
    g.collapse = s.get("border-collapse") == "collapse";
    if g.collapse {
        collapse_borders(e, i, &mut g);
    } else {
        let mut gaps = s.get("border-spacing").split_whitespace().map(|v| lu(super::style::parse_px(v).unwrap_or(0.0).max(0.0)));
        let x = gaps.next().unwrap_or(0);
        g.spacing = (x, gaps.next().unwrap_or(x));
        g.frame = e.bs[i].frame(0);
    }
    g
}

/// Collapsed borders (CSS 2 §17.6.2): neighbours share the wider one, and each cell gets half.
fn collapse_borders(e: &mut Engine<'_>, i: usize, g: &mut Grid) {
    let width = |e: &Engine<'_>, el: usize, side: &str| -> Lu {
        let Some(s) = &e.styles[el] else { return 0 };
        if s.get(&format!("border-{side}-style")) == "hidden" {
            return -1;
        }
        lu(s.px(&format!("border-{side}-width")).unwrap_or(0.0))
    };
    let (nr, nc) = (g.rows.len(), g.cols);
    // Horizontal edges by row line and column; vertical ones by column line and row.
    let mut hor = vec![0; (nr + 1) * nc];
    let mut ver = vec![0; (nc + 1) * nr];
    e.budget = e.budget.saturating_sub(u32::try_from((nr + 1) * (nc + 1) / 64).unwrap_or(u32::MAX));
    let wins = |edge: &mut Lu, w: Lu| {
        if *edge >= 0 {
            *edge = if w < 0 { w } else { (*edge).max(w) };
        }
    };
    let rtl = e.bs[i].rtl;
    let (start, end) = if rtl { ("right", "left") } else { ("left", "right") };
    // (element, rows, columns)
    let mut parts: Vec<(usize, std::ops::Range<usize>, std::ops::Range<usize>)> = vec![(i, 0..nr, 0..nc)];
    parts.extend(g.col_els.iter().map(|&(el, c, n)| (el, 0..nr, c.min(nc)..(c + n).min(nc))));
    let mut r = 0;
    while r < nr {
        let group = g.rows[r].group;
        let n = g.rows[r..].iter().take_while(|x| x.group == group).count();
        if let Some(el) = group {
            parts.push((el, r..r + n, 0..nc));
        }
        r += n;
    }
    parts.extend(g.rows.iter().enumerate().map(|(r, row)| (row.el, r..r + 1, 0..nc)));
    parts.extend(g.cells.iter().map(|c| (c.el, c.row..c.row + c.rows, c.col..c.col + c.cols)));
    for (el, rows, cols) in parts {
        if rows.is_empty() || cols.is_empty() {
            continue;
        }
        let (t, b, l, r) = (width(e, el, "top"), width(e, el, "bottom"), width(e, el, start), width(e, el, end));
        for c in cols.clone() {
            wins(&mut hor[rows.start * nc + c], t);
            wins(&mut hor[rows.end * nc + c], b);
        }
        for r_ in rows {
            wins(&mut ver[cols.start * nr + r_], l);
            wins(&mut ver[cols.end * nr + r_], r);
        }
    }
    let half = |v: Lu| v.max(0) / 2;
    for c in &g.cells {
        let across = |line: usize| (c.col..c.col + c.cols).map(|k| hor[line * nc + k]).max().unwrap_or(0);
        let down = |line: usize| (c.row..c.row + c.rows).map(|k| ver[line * nr + k]).max().unwrap_or(0);
        let (s, t) = (half(down(c.col)), half(down(c.col + c.cols)));
        let (left, right) = if rtl { (t, s) } else { (s, t) };
        e.bs[c.el].border = Edges { top: half(across(c.row)), right, bottom: half(across(c.row + c.rows)), left };
    }
    let row_edge = |line: usize| (0..nc).map(|k| hor[line * nc + k]).max().unwrap_or(0);
    let col_edge = |line: usize| (0..nr).map(|k| ver[line * nr + k]).max().unwrap_or(0);
    let own = |side: &str| width(e, i, side);
    let (s, t) = if nr == 0 || nc == 0 { (own(start), own(end)) } else { (col_edge(0), col_edge(nc)) };
    let (top, bottom) = if nr == 0 || nc == 0 { (own("top"), own("bottom")) } else { (row_edge(0), row_edge(nr)) };
    let (left, right) = if rtl { (t, s) } else { (s, t) };
    g.frame = Edges { top: half(top), right: half(right), bottom: half(bottom), left: half(left) };
}

fn is_fixed(e: &Engine<'_>, i: usize) -> bool {
    !e.bs[i].width.is_auto() && e.styles[i].as_ref().is_some_and(|s| s.get("table-layout") == "fixed")
}

/// Column constraints from the cells and `<col>`s.
fn columns(e: &mut Engine<'_>, i: usize, g: &Grid) -> Vec<Column> {
    let fixed_layout = is_fixed(e, i);
    let mut cols = vec![Column::default(); g.cols];
    for &(el, start, n) in &g.col_els {
        if e.bs[el].display != Display::Column {
            continue;
        }
        for c in cols.iter_mut().skip(start).take(n) {
            if let Length::Len(l) = e.bs[el].width {
                if l.pct == 0.0 {
                    let w = lu(l.px).max(0);
                    (c.max, c.fixed) = (w, true);
                    if fixed_layout {
                        c.min = w;
                    }
                } else {
                    c.percent = Some(l.pct);
                }
            }
        }
    }
    let mut spanning = Vec::new();
    for c in &g.cells {
        if fixed_layout && c.row > 0 {
            continue;
        }
        let mut ask = cell_ask(e, c.el, fixed_layout);
        if fixed_layout && ask.percent.is_some() && !e.bs[c.el].border_box {
            ask.min = e.bs[c.el].frame(0).h();
        }
        if c.cols > 1 {
            spanning.push((*c, ask));
            continue;
        }
        let col = &mut cols[c.col];
        if fixed_layout && (col.fixed || col.percent.is_some()) {
            continue;
        }
        col.min = col.min.max(ask.min);
        col.max = if ask.fixed && !col.fixed { ask.max.max(col.min) } else if col.fixed && !ask.fixed { col.max } else { col.max.max(ask.max) };
        col.fixed |= ask.fixed;
        if let Some(p) = ask.percent {
            col.extra = if fixed_layout { ask.min } else { 0 };
            col.percent = Some(col.percent.map_or(p, |q| q.max(p)));
        }
    }
    for c in &mut cols {
        c.max = c.max.max(c.min);
    }
    spanning.sort_by_key(|(c, _)| c.cols);
    for (c, ask) in spanning {
        let range = c.col..(c.col + c.cols).min(cols.len());
        spread(&mut cols[range], ask, g.spacing.0, fixed_layout);
    }
    // Percentages add up to at most 100.
    let mut left = 100.0f32;
    for c in &mut cols {
        if let Some(p) = &mut c.percent {
            *p = p.clamp(0.0, left);
            left -= *p;
        }
    }
    cols
}

fn cell_ask(e: &mut Engine<'_>, el: usize, fixed_layout: bool) -> Column {
    let (mn, mx) = if fixed_layout { (0, 0) } else { e.content_widths(el) };
    let limit = |e: &Engine<'_>, v: Length| if let Length::Len(l) = v { (l.pct == 0.0).then(|| e.border_box(el, lu(l.px), true, 0)) } else { None };
    let b = &e.bs[el];
    let (width, min, max) = (b.width, b.min_width, b.max_width);
    let mut out = Column { min: mn, max: mx, ..Column::default() };
    if let Length::Len(l) = width {
        if l.pct == 0.0 {
            let w = e.border_box(el, lu(l.px), true, 0);
            (out.max, out.fixed) = (w.max(mn), true);
            if fixed_layout {
                out.min = w;
            }
        } else if l.pct > 0.0 {
            out.percent = Some(l.pct);
        }
    }
    if let Some(v) = limit(e, max) {
        out.max = out.max.min(v).max(out.min);
    }
    if let Some(v) = limit(e, min) {
        out.min = out.min.max(v);
        out.max = out.max.max(out.min);
    }
    out
}

/// Divide what a spanning cell needs beyond its columns among them.
fn spread(cols: &mut [Column], ask: Column, gap: Lu, fixed_layout: bool) {
    let gaps = gap * (cols.len() as Lu - 1);
    if fixed_layout {
        let share = |v: Lu| (v - gaps).max(0) / cols.len() as Lu;
        let (w, pct) = (share(ask.max), ask.percent.map(|p| p / cols.len() as f32));
        for c in cols.iter_mut().filter(|c| !c.fixed && c.percent.is_none()) {
            c.percent = pct;
            if ask.fixed {
                (c.min, c.max, c.fixed) = (w, w, true);
            }
        }
        return;
    }
    if let Some(p) = ask.percent {
        let have: f32 = cols.iter().filter_map(|c| c.percent).sum();
        let rest: Vec<usize> = (0..cols.len()).filter(|&k| cols[k].percent.is_none()).collect();
        let total: f32 = rest.iter().map(|&k| cols[k].max as f32).sum();
        for &k in rest.iter().filter(|_| p > have) {
            let part = if total > 0.0 { cols[k].max as f32 / total } else { 1.0 / rest.len() as f32 };
            cols[k].percent = Some((p - have) * part);
        }
    }
    let grow = |cols: &mut [Column], want: Lu, get: fn(&Column) -> Lu, set: fn(&mut Column, Lu)| {
        let extra = want - gaps - cols.iter().map(get).sum::<Lu>();
        if extra <= 0 {
            return;
        }
        // Columns without a width first, by their maximum widths.
        let auto = |c: &Column| !c.fixed && c.percent.is_none();
        let some_auto = cols.iter().any(auto);
        let takes: Vec<usize> = (0..cols.len()).filter(|&k| !some_auto || auto(&cols[k])).collect();
        let total: f64 = takes.iter().map(|&k| (cols[k].max) as f64).sum();
        let mut left = extra;
        for (n, &k) in takes.iter().enumerate() {
            let part = if n + 1 == takes.len() {
                left
            } else if total > 0.0 {
                ((extra as f64) * ((cols[k].max) as f64) / total) as Lu
            } else {
                extra / takes.len() as Lu
            };
            left -= part;
            let v = get(&cols[k]) + part;
            set(&mut cols[k], v);
        }
    };
    grow(cols, ask.min, |c| c.min, |c, v| c.min = v);
    grow(cols, ask.max, |c| c.max, |c, v| c.max = v);
    for c in cols {
        c.max = c.max.max(c.min);
    }
}

/// Widths of the columns for a grid of `target` without spacing.
fn assign(cols: &[Column], target: Lu, fixed_layout: bool) -> Vec<Lu> {
    let part = |c: &Column| c.percent.map(|p| (lu(p / 100.0 * to_px(target) as f32) + c.extra).max(c.min));
    if fixed_layout {
        return assign_fixed(cols, target, part);
    }
    // Four guesses, each at least as wide as the one before; the result is between two.
    let min: Vec<Lu> = cols.iter().map(|c| c.min).collect();
    let percent: Vec<Lu> = cols.iter().map(|c| part(c).unwrap_or(c.min)).collect();
    let specified: Vec<Lu> = cols.iter().zip(&percent).map(|(c, p)| if c.fixed && c.percent.is_none() { c.max } else { *p }).collect();
    let max: Vec<Lu> = cols.iter().map(|c| part(c).unwrap_or(c.max)).collect();
    let sum = |v: &[Lu]| v.iter().sum::<Lu>();
    if target <= sum(&min) {
        return min;
    }
    for (low, high) in [(&min, &percent), (&percent, &specified), (&specified, &max)] {
        let (a, b) = (sum(low), sum(high));
        if target < b {
            let steps: Vec<f64> = low.iter().zip(high).map(|(l, h)| (h - l) as f64).collect();
            return add_shares(low.clone(), target - a, &steps);
        }
    }
    // More than everything asks for: `auto` columns take it, else fixed, else percentages.
    let by = |pick: &dyn Fn(&Column) -> bool, weight: &dyn Fn(&Column) -> f64| -> Vec<f64> { cols.iter().map(|c| if pick(c) { weight(c) } else { 0.0 }).collect() };
    let auto = |c: &Column| c.percent.is_none() && !c.fixed;
    let extra = target - sum(&max);
    for w in [
        by(&auto, &|c| c.max as f64),
        by(&auto, &|_| 1.0),
        by(&|c| c.percent.is_none() && c.fixed, &|c| c.max as f64),
        by(&|c| c.percent.is_some(), &|c| f64::from(c.percent.unwrap_or(0.0))),
    ] {
        if w.iter().sum::<f64>() > 0.0 {
            return add_shares(max, extra, &w);
        }
    }
    let ones = vec![1.0; cols.len()];
    add_shares(max, extra, &ones)
}

fn assign_fixed(cols: &[Column], target: Lu, part: impl Fn(&Column) -> Option<Lu>) -> Vec<Lu> {
    let out: Vec<Lu> = cols.iter().map(|c| part(c).unwrap_or(if c.fixed { c.max } else { 0 })).collect();
    let extra = target - out.iter().sum::<Lu>();
    if extra <= 0 {
        return out;
    }
    let auto: Vec<f64> = cols.iter().map(|c| f64::from(u8::from(!c.fixed && c.percent.is_none()))).collect();
    if auto.iter().sum::<f64>() > 0.0 {
        return add_shares(out, extra, &auto);
    }
    let weights: Vec<f64> = out.iter().map(|&w| w as f64).collect();
    add_shares(out, extra, &weights)
}

/// Add `extra` to `sizes` by `weights`; what rounding leaves goes to the last.
fn add_shares(mut sizes: Vec<Lu>, extra: Lu, weights: &[f64]) -> Vec<Lu> {
    let total: f64 = weights.iter().sum();
    let mut left = extra;
    let mut last = None;
    for (k, w) in weights.iter().enumerate().filter(|(_, w)| **w > 0.0) {
        let v = ((extra as f64) * w / total) as Lu;
        sizes[k] += v;
        left -= v;
        last = Some(k);
    }
    if let Some(k) = last {
        sizes[k] += left;
    }
    sizes
}

/// Spacing beside and between the columns.
fn gaps(g: &Grid) -> Lu {
    if g.cols == 0 { 0 } else { g.spacing.0 * (g.cols as Lu + 1) }
}

/// Widest the percentages in `cols` let the table become.
fn max_width(cols: &[Column]) -> Lu {
    let sum: Lu = cols.iter().map(|c| c.max).sum();
    let percent: f32 = cols.iter().filter_map(|c| c.percent).sum();
    if percent <= 0.0 {
        return sum;
    }
    let rest: Lu = cols.iter().filter(|c| c.percent.is_none()).map(|c| c.max).sum();
    let mut out = cols.iter().filter_map(|c| c.percent.filter(|p| *p > 0.0).map(|p| ((c.max as f64) * 100.0 / f64::from(p)) as Lu)).max().unwrap_or(0);
    if rest > 0 {
        out = out.max(if percent < 100.0 { ((rest as f64) * 100.0 / f64::from(100.0 - percent)) as Lu } else { lu(1.0e6) });
    }
    out.max(sum)
}

/// (min-content, max-content) border-box widths.
pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    let g = grid(e, i);
    let cols = columns(e, i, &g);
    let extra = gaps(&g) + g.frame.h();
    let mut min = cols.iter().map(|c| c.min).sum::<Lu>() + extra;
    for &c in &g.captions {
        min = min.max(e.outer_widths(c).0);
    }
    // Fixed columns share whatever part of the container the table gets.
    let fills = is_fixed(e, i) && matches!(e.bs[i].width, Length::Len(l) if l.pct != 0.0);
    let max = if fills { lu(1.0e6) } else { max_width(&cols) + extra };
    (min, max.max(min))
}

/// How a cell's contents sit in the row.
#[derive(Debug, Clone, Copy, PartialEq)]
enum VerticalAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
}

struct Measured {
    laid: Laid,
    /// Height of its contents with the frame.
    content: Lu,
    baseline: Lu,
    align: VerticalAlign,
}

/// Lay out table `i`, `w` wide unless its contents need more; `h` is a minimum.
pub fn layout(e: &mut Engine<'_>, i: usize, w: Lu, h: Option<Lu>, cb: Cb) -> Laid {
    let g = grid(e, i);
    let cols = columns(e, i, &g);
    let mut min = cols.iter().map(|c| c.min).sum::<Lu>() + gaps(&g) + g.frame.h();
    for &c in &g.captions {
        min = min.max(e.outer_widths(c).0);
    }
    let w = w.max(min);
    let widths = assign(&cols, (w - gaps(&g) - g.frame.h()).max(0), is_fixed(e, i));
    let x_of = |k: usize| g.frame.left + g.spacing.0 * (k as Lu + 1) + widths[..k].iter().sum::<Lu>();
    let width_of = |c: &Cell| widths[c.col..c.col + c.cols].iter().sum::<Lu>() + g.spacing.0 * (c.cols as Lu - 1);
    // Captions above.
    let mut y = 0;
    let bottom = |e: &Engine<'_>, c: usize| e.styles[c].as_ref().is_some_and(|s| s.get("caption-side") == "bottom");
    let caption = |e: &mut Engine<'_>, c: usize, y: Lu| -> Lu {
        let m = e.bs[c].margin_px(w);
        let l = e.layout(c, Avail { cb_w: w, ..Avail::default() });
        e.place(c, m.left, y + m.top, Cb { w, h: None });
        y + l.h + m.v()
    };
    for &c in &g.captions {
        if !bottom(e, c) {
            y = caption(e, c, y);
        }
    }
    let grid_top = y;
    // Row heights.
    let measured: Vec<Measured> = g.cells.iter().map(|c| measure_cell(e, c, width_of(c), cb)).collect();
    let mut heights = vec![0; g.rows.len()];
    let mut baselines: Vec<Option<Lu>> = vec![None; g.rows.len()];
    let mut below = vec![0; g.rows.len()];
    for (c, m) in g.cells.iter().zip(&measured) {
        if m.align == VerticalAlign::Baseline {
            baselines[c.row] = Some(baselines[c.row].unwrap_or(0).max(m.baseline));
            if c.rows == 1 {
                below[c.row] = below[c.row].max(m.laid.h - m.baseline);
            }
        }
    }
    let mut specified = vec![false; g.rows.len()];
    for (r, row) in g.rows.iter().enumerate() {
        heights[r] = baselines[r].map_or(0, |b| b + below[r]);
        if let Some(v) = e.bs[row.el].height.resolve(None) {
            heights[r] = heights[r].max(v);
            specified[r] = v > 0;
        }
    }
    for (c, m) in g.cells.iter().zip(&measured).filter(|(c, _)| c.rows == 1) {
        heights[c.row] = heights[c.row].max(m.laid.h);
        specified[c.row] |= e.bs[c.el].height.resolve(None).is_some();
    }
    let mut spanning: Vec<(&Cell, Lu)> = g.cells.iter().zip(&measured).filter(|(c, _)| c.rows > 1).map(|(c, m)| (c, m.laid.h)).collect();
    spanning.sort_by_key(|(c, _)| c.rows);
    for (c, need) in spanning {
        let range = c.row..c.row + c.rows;
        let extra = need - heights[range.clone()].iter().sum::<Lu>() - g.spacing.1 * (c.rows as Lu - 1);
        grow_rows(&mut heights[range.clone()], &specified[range], extra);
    }
    let v_gaps = if g.rows.is_empty() || g.cols == 0 { 0 } else { g.spacing.1 * (g.rows.len() as Lu + 1) };
    let content = heights.iter().sum::<Lu>() + v_gaps + g.frame.v();
    let want = e.clamp_h(i, h.unwrap_or(0), cb) - grid_top;
    // Extra height goes to the body, if there is one.
    grow_rows(&mut heights, &specified, want - content);
    let grid_h = content.max(want);
    // Positions.
    let mut tops = Vec::with_capacity(heights.len());
    let mut top = grid_top + g.frame.top + g.spacing.1;
    for v in &heights {
        tops.push(top);
        top += v + g.spacing.1;
    }
    let row_x = g.frame.left + g.spacing.0;
    let row_w = (w - g.frame.h() - 2 * g.spacing.0).max(0);
    let none = Cb { w, h: None };
    let mut placed_group = None;
    for (r, row) in g.rows.iter().enumerate() {
        let (mut x, mut y) = (row_x, tops[r]);
        if let Some(group) = row.group {
            if placed_group != Some(group) {
                placed_group = Some(group);
                let last = r + g.rows[r..].iter().take_while(|x| x.group == row.group).count() - 1;
                e.place(group, row_x, tops[r], none);
                (e.geo[group].w, e.geo[group].h) = (row_w, tops[last] + heights[last] - tops[r]);
            }
            // From the group's corner, without what `position: relative` adds.
            let first = g.rows.iter().position(|x| x.group == row.group).unwrap_or(r);
            (x, y) = (0, tops[r] - tops[first]);
        }
        e.place(row.el, x, y, none);
        (e.geo[row.el].w, e.geo[row.el].h) = (row_w, heights[r]);
    }
    let rtl = e.bs[i].rtl;
    let definite = h.is_some();
    for (c, m) in g.cells.iter().zip(&measured) {
        let last = c.row + c.rows - 1;
        let height = tops[last] + heights[last] - tops[c.row];
        let shift = |content: Lu| match m.align {
            VerticalAlign::Baseline => (baselines[c.row].unwrap_or(0) - m.baseline).max(0),
            VerticalAlign::Top => 0,
            VerticalAlign::Middle => (height - content).max(0) / 2,
            VerticalAlign::Bottom => (height - content).max(0),
        };
        let cw = width_of(c);
        let soft_h = !definite && !specified[c.row];
        let av = Avail { cb_w: cw, w: Some(cw), h: Some(height), soft_h, ..Avail::default() };
        let mut at = shift(m.content);
        if !soft_h {
            // Percentage heights inside resolve now.
            at = shift(e.layout(c.el, av).content.max(m.content));
        }
        e.layout(c.el, Avail { shift: at, ..av });
        let x = x_of(c.col) - row_x;
        let x = if rtl { row_w - x - cw } else { x };
        e.place(c.el, x, 0, none);
    }
    for &(el, start, n) in &g.col_els {
        if start + n > widths.len() || n == 0 {
            continue;
        }
        let span = widths[start..start + n].iter().sum::<Lu>() + g.spacing.0 * (n as Lu - 1);
        let mut x = x_of(start);
        if e.up[el] != Some(i) {
            x -= g.col_els.iter().filter(|c| e.up[el] == Some(c.0)).map(|c| x_of(c.1)).next().unwrap_or(0);
        }
        let y = if e.up[el] == Some(i) { grid_top + g.frame.top + g.spacing.1 } else { 0 };
        e.place(el, x, y, none);
        (e.geo[el].w, e.geo[el].h) = (span, (grid_h - g.frame.v() - 2 * g.spacing.1).max(0));
    }
    y = grid_top + grid_h;
    for &c in &g.captions {
        if bottom(e, c) {
            y = caption(e, c, y);
        }
    }
    // Without a baseline in the first row, the bottom of its cells' contents.
    let edge = g.cells.iter().filter(|c| c.row == 0).map(|c| e.bs[c.el].frame(w).bottom).min().unwrap_or(0);
    let first = tops.first().map(|t| t + baselines[0].unwrap_or(heights[0] - edge));
    let first = super::math::table_baseline(e, i, y).or(first);
    Laid { w, h: y, first, last: first, ..Laid::default() }
}

fn measure_cell(e: &mut Engine<'_>, c: &Cell, w: Lu, cb: Cb) -> Measured {
    let mut laid = e.measure(c.el, Avail { cb_w: w, w: Some(w), auto_h: true, ..Avail::default() });
    let frame = e.bs[c.el].frame(w);
    let align = match e.styles[c.el].as_ref().map_or("baseline", |s| s.get("vertical-align")) {
        "top" => VerticalAlign::Top,
        "middle" => VerticalAlign::Middle,
        "bottom" => VerticalAlign::Bottom,
        _ => VerticalAlign::Baseline,
    };
    let content = laid.h;
    let baseline = laid.first.unwrap_or(laid.h - frame.bottom);
    // `height` of a cell is a minimum.
    if let Some(v) = e.bs[c.el].height.resolve(None) {
        let v = e.border_box(c.el, v, false, cb.w);
        laid.h = laid.h.max(v);
    }
    Measured { laid, content, baseline, align }
}

/// Add `extra` to rows by their heights, sparing those with a height of their own.
fn grow_rows(heights: &mut [Lu], specified: &[bool], extra: Lu) {
    if extra <= 0 || heights.is_empty() {
        return;
    }
    let free = heights.iter().zip(specified).any(|(h, s)| !s && *h > 0);
    let weights: Vec<f64> = heights.iter().zip(specified).map(|(h, s)| if free && *s { 0.0 } else { (*h) as f64 }).collect();
    let weights = if weights.iter().sum::<f64>() > 0.0 { weights } else { vec![1.0; heights.len()] };
    let grown = add_shares(heights.to_vec(), extra, &weights);
    heights.copy_from_slice(&grown);
}
