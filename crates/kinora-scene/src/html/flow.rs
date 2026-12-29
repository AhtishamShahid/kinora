//! Port of `components/slide-editor/layout/flowLayout.ts` and `wrappedFlexLayout.ts`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::js;
use super::render::MAX_LINES;
use super::text::{
    TextMeasure, display_text, measure_no_wrap_text_width, raw_font, raw_text_content, split_lines,
};
use super::util::{Rec, arr, as_rec, raw_str, rnum};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlowBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy)]
struct Padding {
    top: f64,
    right: f64,
    bottom: f64,
    left: f64,
}

pub struct LaidOut<'a> {
    pub child: &'a Rec,
    pub box_: Option<FlowBox>,
    pub layout_managed: bool,
}

/// `FlowLayoutDeps`.
pub trait FlowDeps {
    fn element_box(&self, element: &Rec) -> FlowBox;
    fn element_size(&self, element: &Rec, fallback: Option<Size>) -> Size;
    fn is_manual_positioned(&self, element: &Rec) -> bool;
    fn measure(&self) -> TextMeasure<'_>;
}

const TEXT_AVERAGE_CHAR_EM: f64 = 0.5;
const DECORATIVE_LINE_LENGTH: f64 = 80.0;
const DECORATIVE_LINE_THICKNESS: f64 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flex,
    Grid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Row,
    Column,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dim {
    Width,
    Height,
}

fn flow_kind(element: &Rec) -> Option<Kind> {
    match raw_str(element.get("type")) {
        Some("flex" | "list-view") => Some(Kind::Flex),
        Some("grid" | "grid-view") => Some(Kind::Grid),
        _ => None,
    }
}

fn layout_str<'a>(child: &'a Rec, key: &str) -> Option<&'a str> {
    raw_str(as_rec(child.get("layout")).and_then(|l| l.get(key)))
}

fn align_self(child: &Rec) -> Option<&str> {
    layout_str(child, "align_self").or_else(|| layout_str(child, "alignSelf"))
}

fn layout_number(child: &Rec, keys: &[&str]) -> Option<f64> {
    let layout = as_rec(child.get("layout"));
    keys.iter()
        .find_map(|k| rnum(layout.and_then(|l| l.get(*k))))
}

fn read_optional_size(value: Option<&Value>) -> Option<Size> {
    let record = as_rec(value);
    let width = rnum(record.and_then(|r| r.get("width")))?;
    let height = rnum(record.and_then(|r| r.get("height")))?;
    Some(Size {
        width: js::max(1.0, width),
        height: js::max(1.0, height),
    })
}

fn dim_of(s: Size, d: Dim) -> f64 {
    match d {
        Dim::Width => s.width,
        Dim::Height => s.height,
    }
}

fn read_padding(value: Option<&Value>) -> Padding {
    if let Some(Value::Number(n)) = value {
        let v = n.as_f64().unwrap_or(f64::NAN);
        return Padding {
            top: v,
            right: v,
            bottom: v,
            left: v,
        };
    }
    let r = as_rec(value);
    let g = |k: &str| rnum(r.and_then(|r| r.get(k)));
    let x = g("x").or_else(|| g("horizontal"));
    let y = g("y").or_else(|| g("vertical"));
    Padding {
        top: g("top").or(y).unwrap_or(0.0),
        right: g("right").or(x).unwrap_or(0.0),
        bottom: g("bottom").or(y).unwrap_or(0.0),
        left: g("left").or(x).unwrap_or(0.0),
    }
}

fn clamp_layout_size(size: f64, child: &Rec, dim: Dim, fallback: f64) -> f64 {
    let value = if size.is_finite() && size > 0.0 {
        size
    } else {
        fallback
    };
    let (min, max) = match dim {
        Dim::Width => (
            layout_number(child, &["minWidth", "min_width"]),
            layout_number(child, &["maxWidth", "max_width"]),
        ),
        Dim::Height => (
            layout_number(child, &["minHeight", "min_height"]),
            layout_number(child, &["maxHeight", "max_height"]),
        ),
    };
    js::min(
        max.unwrap_or(f64::INFINITY),
        js::max(min.unwrap_or(1.0), value),
    )
}

fn alignment_offset(alignment: Option<&str>, available: f64, used: f64) -> f64 {
    let free = js::max(0.0, available - used);
    match alignment {
        Some("center") => free / 2.0,
        Some("right" | "bottom" | "end" | "flex-end") => free,
        _ => 0.0,
    }
}

fn is_frameless_decorative_shape(child: &Rec) -> bool {
    if read_optional_size(child.get("size")).is_some() || as_rec(child.get("position")).is_some() {
        return false;
    }
    if raw_str(child.get("type")) != Some("vector")
        || raw_str(child.get("shape")) == Some("ellipse")
    {
        return false;
    }
    arr(child.get("points")).len() == 2 && child.get("closed") != Some(&Value::Bool(true))
}

fn estimate_text_height(text: &str, size: f64, line_height: f64, width: f64) -> f64 {
    let lh = size * line_height;
    let avg = js::max(1.0, size * TEXT_AVERAGE_CHAR_EM);
    let per_line = js::max(1.0, (width / avg).floor());
    #[allow(clippy::cast_precision_loss)]
    let lines: f64 = split_lines(text)
        .iter()
        .map(|l| js::max(1.0, (js::len16(l) as f64 / per_line).ceil()))
        .sum();
    js::max(lh, lines * lh)
}

fn intrinsic_text_main_size(child: &Rec, dir: Dir, cross: f64, deps: &dyn FlowDeps) -> f64 {
    let font = raw_font(child);
    let text = display_text(&raw_text_content(child));
    if dir == Dir::Row {
        return js::max(
            1.0,
            js::max(
                font.size,
                measure_no_wrap_text_width(&text, &font, deps.measure()),
            ),
        );
    }
    let explicit = read_optional_size(child.get("size")).map(|s| s.width);
    let width = js::max(1.0, explicit.unwrap_or(cross));
    js::max(
        1.0,
        estimate_text_height(&text, font.size, font.line_height, width),
    )
}

fn flex_basis(child: &Rec, dir: Dir, cross: f64, deps: &dyn FlowDeps) -> f64 {
    let dim = if dir == Dir::Row {
        Dim::Width
    } else {
        Dim::Height
    };
    let explicit = layout_number(child, &["basis"])
        .or_else(|| read_optional_size(child.get("size")).map(|s| dim_of(s, dim)));
    if let Some(e) = explicit
        && e > 0.0
    {
        return clamp_layout_size(e, child, dim, 1.0);
    }
    if is_frameless_decorative_shape(child) {
        return DECORATIVE_LINE_THICKNESS;
    }
    if raw_str(child.get("type")) == Some("text") {
        return clamp_layout_size(
            intrinsic_text_main_size(child, dir, cross, deps),
            child,
            dim,
            1.0,
        );
    }
    let size = dim_of(deps.element_size(child, None), dim);
    if size > 1.0 {
        clamp_layout_size(size, child, dim, 1.0)
    } else {
        0.0
    }
}

fn child_cross_size(
    child: &Rec,
    dir: Dir,
    cross: f64,
    align_items: &str,
    deps: &dyn FlowDeps,
) -> f64 {
    let dim = if dir == Dir::Row {
        Dim::Height
    } else {
        Dim::Width
    };
    if is_frameless_decorative_shape(child) {
        return clamp_layout_size(js::min(cross, DECORATIVE_LINE_LENGTH), child, dim, 1.0);
    }
    if align_items == "stretch" && align_self(child).is_none() {
        return cross;
    }
    let explicit = read_optional_size(child.get("size")).map(|s| dim_of(s, dim));
    let fallback = if dir == Dir::Row {
        Size {
            width: 1.0,
            height: cross,
        }
    } else {
        Size {
            width: cross,
            height: 1.0,
        }
    };
    let inferred = dim_of(deps.element_size(child, Some(fallback)), dim);
    clamp_layout_size(explicit.unwrap_or(inferred), child, dim, cross)
}

/// Cells taken in a grid before spans are ignored.
const MAX_OCCUPIED: usize = 200_000;

#[derive(Clone, Copy)]
struct Placement {
    col: usize,
    row: usize,
    column_span: usize,
    row_span: usize,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn place_grid_children(
    children: &[&Rec],
    columns: usize,
    declared_rows: Option<f64>,
) -> Vec<Placement> {
    let mut occupied: HashSet<(usize, usize)> = HashSet::new();
    let mut placements = Vec::new();
    let default_rows = (children.len() as f64 / columns as f64).ceil();
    let mut row_limit = js::max(1.0, declared_rows.unwrap_or(default_rows));
    for child in children {
        let column_span = js::min(
            columns as f64,
            js::max(
                1.0,
                layout_number(child, &["columnSpan", "column_span"])
                    .unwrap_or(1.0)
                    .floor(),
            ),
        ) as usize;
        let row_span = js::max(
            1.0,
            layout_number(child, &["rowSpan", "row_span"])
                .unwrap_or(1.0)
                .floor(),
        );
        let row_span_n = row_span.min(MAX_LINES) as usize;
        // Many large spans are taken for single cells.
        let (column_span, row_span_n) = if occupied.len() > MAX_OCCUPIED { (1, 1) } else { (column_span, row_span_n) };
        let (mut pr, mut pc) = (0, 0);
        loop {
            let mut placed = false;
            let mut row = 0usize;
            while (row as f64) < row_limit && !placed {
                let mut col = 0;
                while col + column_span <= columns {
                    if (row..row + row_span_n)
                        .all(|r| (col..col + column_span).all(|c| !occupied.contains(&(r, c))))
                    {
                        placed = true;
                        pr = row;
                        pc = col;
                        break;
                    }
                    col += 1;
                }
                row += 1;
            }
            if placed {
                break;
            }
            row_limit += 1.0;
        }
        for r in pr..pr + row_span_n {
            for c in pc..pc + column_span {
                occupied.insert((r, c));
            }
        }
        placements.push(Placement {
            col: pc,
            row: pr,
            column_span,
            row_span: row_span_n,
        });
    }
    placements
}

/// `layoutFlowChildren`.
pub fn layout_flow_children<'a>(
    parent: &Rec,
    children: &[&'a Rec],
    parent_box: FlowBox,
    deps: &dyn FlowDeps,
) -> Vec<LaidOut<'a>> {
    match flow_kind(parent) {
        Some(Kind::Grid) => layout_grid_children(parent, children, parent_box, deps),
        Some(Kind::Flex) => layout_flex_children(parent, children, parent_box, deps),
        None => children
            .iter()
            .map(|c| LaidOut {
                child: c,
                box_: None,
                layout_managed: false,
            })
            .collect(),
    }
}

fn gap_of(parent: &Rec, primary: [&str; 2]) -> Option<f64> {
    rnum(parent.get(primary[0])).or_else(|| rnum(parent.get(primary[1])))
}

#[allow(clippy::too_many_lines)]
fn layout_flex_children<'a>(
    parent: &Rec,
    children: &[&'a Rec],
    parent_box: FlowBox,
    deps: &dyn FlowDeps,
) -> Vec<LaidOut<'a>> {
    if children.is_empty() {
        return Vec::new();
    }
    let padding = read_padding(parent.get("padding"));
    let dir = if raw_str(parent.get("direction")) == Some("row") {
        Dir::Row
    } else {
        Dir::Column
    };
    let is_column = dir == Dir::Column;
    let main_gap = if is_column {
        gap_of(parent, ["row_gap", "rowGap"])
    } else {
        gap_of(parent, ["column_gap", "columnGap"])
    }
    .or_else(|| rnum(parent.get("gap")))
    .unwrap_or(0.0);
    let align = raw_str(parent.get("align_items"))
        .or_else(|| raw_str(parent.get("alignItems")))
        .unwrap_or("stretch");
    let justify = raw_str(parent.get("justify_content"))
        .or_else(|| raw_str(parent.get("justifyContent")))
        .unwrap_or("flex-start");
    let available_w = js::max(1.0, parent_box.width - padding.left - padding.right);
    let available_h = js::max(1.0, parent_box.height - padding.top - padding.bottom);
    let available_main = if is_column { available_h } else { available_w };
    let available_cross = if is_column { available_w } else { available_h };

    if parent.get("wrap") == Some(&Value::Bool(true)) {
        let cross_gap = if is_column {
            gap_of(parent, ["column_gap", "columnGap"])
        } else {
            gap_of(parent, ["row_gap", "rowGap"])
        }
        .or_else(|| rnum(parent.get("gap")))
        .unwrap_or(0.0);
        return layout_wrapped(&Wrapped {
            align,
            available_cross,
            available_main,
            children,
            cross_gap,
            dir,
            justify,
            main_gap,
            padding,
            deps,
        });
    }

    let bases: Vec<f64> = children
        .iter()
        .map(|c| {
            if deps.is_manual_positioned(c) {
                let b = deps.element_box(c);
                if is_column { b.height } else { b.width }
            } else {
                flex_basis(c, dir, available_cross, deps)
            }
        })
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let n = children.len() as f64;
    let gap_total = main_gap * js::max(0.0, n - 1.0);
    let free = js::max(1.0, available_main - gap_total)
        - bases.iter().fold(0.0, |s, b| s + js::max(0.0, *b));
    let mut main_sizes: Vec<f64> = bases.iter().map(|b| js::max(0.0, *b)).collect();
    let grows: Vec<f64> = children
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if deps.is_manual_positioned(c) {
                0.0
            } else {
                layout_number(c, &["grow"]).unwrap_or(if bases[i] > 0.0 { 0.0 } else { 1.0 })
            }
        })
        .collect();
    let grow_total = grows.iter().fold(0.0, |s, g| s + g);
    if free > 0.0 && grow_total > 0.0 {
        for (i, s) in main_sizes.iter_mut().enumerate() {
            *s += (free * grows[i]) / grow_total;
        }
    } else if free > 0.0 && justify == "stretch" {
        #[allow(clippy::cast_precision_loss)]
        let flexible = js::max(
            1.0,
            children
                .iter()
                .filter(|c| !deps.is_manual_positioned(c))
                .count() as f64,
        );
        for (i, s) in main_sizes.iter_mut().enumerate() {
            if !deps.is_manual_positioned(children[i]) {
                *s += free / flexible;
            }
        }
    }
    let used_main = main_sizes.iter().fold(0.0, |s, x| s + x) + main_gap * js::max(0.0, n - 1.0);
    let mut cursor = alignment_offset(Some(justify), available_main, used_main);
    children
        .iter()
        .enumerate()
        .map(|(i, child)| {
            let raw = deps.element_box(child);
            if deps.is_manual_positioned(child) {
                cursor += (if is_column { raw.height } else { raw.width }) + main_gap;
                return LaidOut {
                    child,
                    box_: Some(raw),
                    layout_managed: false,
                };
            }
            let main = clamp_layout_size(
                main_sizes[i],
                child,
                if is_column { Dim::Height } else { Dim::Width },
                1.0,
            );
            let cross = child_cross_size(child, dir, available_cross, align, deps);
            let offset = alignment_offset(
                Some(align_self(child).unwrap_or(align)),
                available_cross,
                cross,
            );
            let b = if is_column {
                FlowBox {
                    x: padding.left + offset,
                    y: padding.top + cursor,
                    width: cross,
                    height: main,
                }
            } else {
                FlowBox {
                    x: padding.left + cursor,
                    y: padding.top + offset,
                    width: main,
                    height: cross,
                }
            };
            cursor += main + main_gap;
            LaidOut {
                child,
                box_: Some(b),
                layout_managed: true,
            }
        })
        .collect()
}

struct Wrapped<'a, 'b> {
    align: &'b str,
    available_cross: f64,
    available_main: f64,
    children: &'b [&'a Rec],
    cross_gap: f64,
    dir: Dir,
    justify: &'b str,
    main_gap: f64,
    padding: Padding,
    deps: &'b dyn FlowDeps,
}

#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
fn layout_wrapped<'a>(o: &Wrapped<'a, '_>) -> Vec<LaidOut<'a>> {
    let is_column = o.dir == Dir::Column;
    let deps = o.deps;
    let mut lines: Vec<Vec<(f64, usize)>> = Vec::new();
    let mut manual: HashMap<usize, FlowBox> = HashMap::new();
    for (index, child) in o.children.iter().enumerate() {
        if deps.is_manual_positioned(child) {
            manual.insert(index, deps.element_box(child));
            continue;
        }
        let basis = js::max(0.0, flex_basis(child, o.dir, o.available_cross, deps));
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        let line = lines.last().expect("line");
        let used = line.iter().fold(0.0, |s, e| s + e.0) + o.main_gap * line.len() as f64;
        if !line.is_empty() && used + basis > o.available_main {
            lines.push(Vec::new());
        }
        lines.last_mut().expect("line").push((basis, index));
    }
    let unmanaged = |index: usize, child: &'a Rec| LaidOut {
        child,
        box_: Some(
            manual
                .get(&index)
                .copied()
                .unwrap_or_else(|| deps.element_box(child)),
        ),
        layout_managed: false,
    };
    if lines.is_empty() {
        return o
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| unmanaged(i, c))
            .collect();
    }
    let natural: Vec<f64> = lines
        .iter()
        .map(|line| {
            js::max_of(std::iter::once(1.0).chain(line.iter().map(|&(_, i)| {
                let child = o.children[i];
                child_cross_size(
                    child,
                    o.dir,
                    o.available_cross,
                    align_self(child).unwrap_or(o.align),
                    deps,
                )
            })))
        })
        .collect();
    let nlines = lines.len() as f64;
    let cross_gap_total = o.cross_gap * js::max(0.0, nlines - 1.0);
    let used_natural = natural.iter().fold(0.0, |s, x| s + x) + cross_gap_total;
    let extra = js::max(0.0, o.available_cross - used_natural);
    let line_crosses: Vec<f64> = natural.iter().map(|c| c + extra / nlines).collect();
    let mut laid: HashMap<usize, FlowBox> = HashMap::new();
    let mut cross_cursor = 0.0;
    for (ln, line) in lines.iter().enumerate() {
        let line_cross = line_crosses[ln];
        let gap_total = o.main_gap * js::max(0.0, line.len() as f64 - 1.0);
        let free = o.available_main - gap_total - line.iter().fold(0.0, |s, e| s + e.0);
        let mut main_sizes: Vec<f64> = line.iter().map(|e| e.0).collect();
        let grows: Vec<f64> = line
            .iter()
            .map(|&(b, i)| {
                layout_number(o.children[i], &["grow"]).unwrap_or(if b > 0.0 { 0.0 } else { 1.0 })
            })
            .collect();
        let grow_total = grows.iter().fold(0.0, |s, g| s + g);
        if free > 0.0 && grow_total > 0.0 {
            for (k, s) in main_sizes.iter_mut().enumerate() {
                *s += (free * grows[k]) / grow_total;
            }
        } else if free > 0.0 && o.justify == "stretch" {
            for s in &mut main_sizes {
                *s += free / line.len() as f64;
            }
        }
        let used_main = main_sizes.iter().fold(0.0, |s, x| s + x) + gap_total;
        let mut main_cursor = alignment_offset(Some(o.justify), o.available_main, used_main);
        for (k, &(_, i)) in line.iter().enumerate() {
            let child = o.children[i];
            let main = clamp_layout_size(
                main_sizes[k],
                child,
                if is_column { Dim::Height } else { Dim::Width },
                1.0,
            );
            let item_alignment = align_self(child).unwrap_or(o.align);
            let cross = child_cross_size(child, o.dir, line_cross, item_alignment, deps);
            let offset = alignment_offset(Some(item_alignment), line_cross, cross);
            let b = if is_column {
                FlowBox {
                    x: o.padding.left + cross_cursor + offset,
                    y: o.padding.top + main_cursor,
                    width: cross,
                    height: main,
                }
            } else {
                FlowBox {
                    x: o.padding.left + main_cursor,
                    y: o.padding.top + cross_cursor + offset,
                    width: main,
                    height: cross,
                }
            };
            laid.insert(i, b);
            main_cursor += main + o.main_gap;
        }
        cross_cursor += line_cross + o.cross_gap;
    }
    o.children
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if manual.contains_key(&i) {
                unmanaged(i, c)
            } else if let Some(b) = laid.get(&i) {
                LaidOut {
                    child: c,
                    box_: Some(*b),
                    layout_managed: true,
                }
            } else {
                unmanaged(i, c)
            }
        })
        .collect()
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn grid_counts(parent: &Rec, children: &[&Rec]) -> (usize, Option<f64>, Vec<Placement>, f64) {
    let explicit_columns = arr(parent.get("columns"));
    let explicit_rows = arr(parent.get("rows"));
    let column_count = rnum(parent.get("columns")).unwrap_or(if explicit_columns.is_empty() {
        1.0
    } else {
        explicit_columns.len() as f64
    });
    let columns = js::max(1.0, column_count.floor()).min(MAX_LINES) as usize;
    let declared_rows = rnum(parent.get("rows")).or(if explicit_rows.is_empty() {
        None
    } else {
        Some(explicit_rows.len() as f64)
    });
    let declared_rows = declared_rows.map(|r| r.min(MAX_LINES));
    let placements = place_grid_children(children, columns, declared_rows);
    let rows = js::max_of(
        std::iter::once(declared_rows.unwrap_or(1.0))
            .chain(placements.iter().map(|p| (p.row + p.row_span) as f64)),
    );
    (columns, declared_rows, placements, rows)
}

#[allow(clippy::cast_precision_loss)]
fn layout_grid_children<'a>(
    parent: &Rec,
    children: &[&'a Rec],
    parent_box: FlowBox,
    deps: &dyn FlowDeps,
) -> Vec<LaidOut<'a>> {
    let padding = read_padding(parent.get("padding"));
    let gap = rnum(parent.get("gap")).unwrap_or(0.0);
    let column_gap = gap_of(parent, ["column_gap", "columnGap"]).unwrap_or(gap);
    let row_gap = gap_of(parent, ["row_gap", "rowGap"]).unwrap_or(gap);
    let (columns, declared_rows, placements, row_count) = grid_counts(parent, children);
    let row_sizing = js::max(1.0, declared_rows.unwrap_or(row_count).floor());
    let available_w = js::max(1.0, parent_box.width - padding.left - padding.right);
    let available_h = js::max(1.0, parent_box.height - padding.top - padding.bottom);
    let cols = columns as f64;
    let cell_w = js::max(1.0, (available_w - column_gap * (cols - 1.0)) / cols);
    let cell_h = js::max(
        1.0,
        (available_h - row_gap * js::max(0.0, row_sizing - 1.0)) / row_sizing,
    );
    children
        .iter()
        .enumerate()
        .map(|(index, child)| {
            let raw = deps.element_box(child);
            if deps.is_manual_positioned(child) {
                return LaidOut {
                    child,
                    box_: Some(raw),
                    layout_managed: false,
                };
            }
            let p = placements[index];
            let ax = padding.left + p.col as f64 * (cell_w + column_gap);
            let ay = padding.top + p.row as f64 * (cell_h + row_gap);
            let aw = cell_w * p.column_span as f64 + column_gap * (p.column_span as f64 - 1.0);
            let ah = cell_h * p.row_span as f64 + row_gap * (p.row_span as f64 - 1.0);
            let own = align_self(child);
            let justify = own
                .or_else(|| raw_str(parent.get("justify_items")))
                .or_else(|| raw_str(parent.get("justifyItems")))
                .unwrap_or("stretch");
            let align = own
                .or_else(|| raw_str(parent.get("align_items")))
                .or_else(|| raw_str(parent.get("alignItems")))
                .unwrap_or("stretch");
            let width = if justify == "stretch" {
                aw
            } else {
                clamp_layout_size(raw.width, child, Dim::Width, aw)
            };
            let height = if align == "stretch" {
                ah
            } else {
                clamp_layout_size(raw.height, child, Dim::Height, ah)
            };
            LaidOut {
                child,
                box_: Some(FlowBox {
                    x: ax + alignment_offset(Some(justify), aw, width),
                    y: ay + alignment_offset(Some(align), ah, height),
                    width,
                    height,
                }),
                layout_managed: true,
            }
        })
        .collect()
}

/// `intrinsicFlowSize`.
pub fn intrinsic_flow_size(parent: &Rec, children: &[&Rec], deps: &dyn FlowDeps) -> Size {
    match flow_kind(parent) {
        Some(Kind::Flex) => intrinsic_flex_size(parent, children, deps),
        Some(Kind::Grid) => intrinsic_grid_size(parent, children, deps),
        None => Size {
            width: 1.0,
            height: 1.0,
        },
    }
}

fn intrinsic_child_size(child: &Rec, deps: &dyn FlowDeps) -> Size {
    if deps.is_manual_positioned(child) {
        let b = deps.element_box(child);
        return Size {
            width: js::max(1.0, b.width),
            height: js::max(1.0, b.height),
        };
    }
    deps.element_size(child, None)
}

fn empty_padding_size(p: Padding) -> Size {
    Size {
        width: js::max(1.0, p.left + p.right),
        height: js::max(1.0, p.top + p.bottom),
    }
}

fn intrinsic_flex_size(parent: &Rec, children: &[&Rec], deps: &dyn FlowDeps) -> Size {
    let padding = read_padding(parent.get("padding"));
    if children.is_empty() {
        return empty_padding_size(padding);
    }
    let is_column = raw_str(parent.get("direction")) != Some("row");
    let main_gap = if is_column {
        gap_of(parent, ["row_gap", "rowGap"])
    } else {
        gap_of(parent, ["column_gap", "columnGap"])
    }
    .or_else(|| rnum(parent.get("gap")))
    .unwrap_or(0.0);
    let mut main = 0.0;
    let mut cross = 0.0;
    for child in children {
        let s = intrinsic_child_size(child, deps);
        main += if is_column { s.height } else { s.width };
        cross = js::max(cross, if is_column { s.width } else { s.height });
    }
    #[allow(clippy::cast_precision_loss)]
    let n = children.len() as f64;
    main += main_gap * js::max(0.0, n - 1.0);
    Size {
        width: js::max(
            1.0,
            padding.left + padding.right + if is_column { cross } else { main },
        ),
        height: js::max(
            1.0,
            padding.top + padding.bottom + if is_column { main } else { cross },
        ),
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn intrinsic_grid_size(parent: &Rec, children: &[&Rec], deps: &dyn FlowDeps) -> Size {
    let padding = read_padding(parent.get("padding"));
    if children.is_empty() {
        return empty_padding_size(padding);
    }
    let gap = rnum(parent.get("gap")).unwrap_or(0.0);
    let column_gap = gap_of(parent, ["column_gap", "columnGap"]).unwrap_or(gap);
    let row_gap = gap_of(parent, ["row_gap", "rowGap"]).unwrap_or(gap);
    let (columns, _, placements, rows) = grid_counts(parent, children);
    let mut widths = vec![1.0f64; columns];
    // `Array.from({ length: rows })`; writes past the end leave holes, and
    // `Math.max(undefined, x)` is NaN.
    let mut heights: Vec<Option<f64>> = vec![Some(1.0); rows as usize];
    for (i, child) in children.iter().enumerate() {
        let Some(p) = placements.get(i) else { continue };
        let s = intrinsic_child_size(child, deps);
        let ws = (s.width - column_gap * js::max(0.0, p.column_span as f64 - 1.0))
            / p.column_span as f64;
        let hs = (s.height - row_gap * js::max(0.0, p.row_span as f64 - 1.0)) / p.row_span as f64;
        for w in &mut widths[p.col..p.col + p.column_span] {
            *w = js::max(*w, ws);
        }
        for row in p.row..p.row + p.row_span {
            if row >= heights.len() {
                heights.resize(row + 1, None);
                heights[row] = Some(f64::NAN);
            } else {
                heights[row] = Some(js::max(heights[row].unwrap_or(f64::NAN), hs));
            }
        }
    }
    Size {
        width: js::max(
            1.0,
            padding.left
                + padding.right
                + widths.iter().fold(0.0, |s, w| s + js::max(1.0, *w))
                + column_gap * js::max(0.0, columns as f64 - 1.0),
        ),
        height: js::max(
            1.0,
            padding.top
                + padding.bottom
                + heights
                    .iter()
                    .flatten()
                    .fold(0.0, |s, h| s + js::max(1.0, *h))
                + row_gap * js::max(0.0, rows - 1.0),
        ),
    }
}
