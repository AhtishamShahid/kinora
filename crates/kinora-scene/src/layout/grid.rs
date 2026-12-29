//! Grid layout (css-grid-2): placement (§8), track sizing (§12) and alignment, with Blink's
//! rounding. `subgrid` and `masonry` raise a gap.

use std::collections::HashMap;

use super::boxstyle::{Align, Alignment, LenPct};
use super::css::{split_top, split_ws, unquote};
use super::engine::{Engine, Gap, Lu, LU_MAX};
use super::flex::items;
use super::sizing::{Avail, Cb, Contents, Inner, Laid};
use super::style::len_pct;

/// More tracks and higher line numbers than any slide has; hostile styles ask for billions.
const MAX_TRACKS: i32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Size {
    Len(LenPct),
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
    FitContent(LenPct),
}

#[derive(Debug, Clone, Copy)]
struct Track {
    min: Size,
    max: Size,
    /// An empty `auto-fit` track: no size and no gap.
    collapsed: bool,
}

const AUTO: Track = Track { min: Size::Auto, max: Size::Auto, collapsed: false };

/// The explicit tracks of an axis and the names of their lines (0 is before the first track).
#[derive(Debug, Default)]
struct Template {
    tracks: Vec<Track>,
    names: HashMap<String, Vec<i32>>,
    /// Tracks made by `repeat(auto-fit, …)`.
    fit: Option<(usize, usize)>,
}

fn parse_size(t: &str) -> Size {
    match t {
        "auto" => Size::Auto,
        "min-content" => Size::MinContent,
        "max-content" => Size::MaxContent,
        _ => {
            if let Some(f) = t.strip_suffix("fr").and_then(|n| n.trim().parse::<f32>().ok()) {
                return Size::Fr(if f.is_finite() { f.max(0.0) } else { 0.0 });
            }
            let len = |t: &str| len_pct(if t.parse::<f32>() == Ok(0.0) { "0px" } else { t }).map(|(px, pct)| LenPct { px, pct });
            if let Some(inner) = t.strip_prefix("fit-content(").and_then(|x| x.strip_suffix(')')) {
                return len(inner.trim()).map_or(Size::Auto, Size::FitContent);
            }
            len(t).map_or(Size::Auto, Size::Len)
        }
    }
}

fn parse_track(t: &str) -> Track {
    let (min, max) = match t.strip_prefix("minmax(").and_then(|x| x.strip_suffix(')')).map(|x| split_top(x, b',')) {
        Some(parts) => {
            let part = |k: usize| parts.get(k).map_or(Size::Auto, |p| parse_size(p.trim()));
            (part(0), part(1))
        }
        None => match parse_size(t) {
            s @ (Size::Fr(_) | Size::FitContent(_)) => (Size::Auto, s),
            s => (s, s),
        },
    };
    Track { min: if matches!(min, Size::Fr(_)) { Size::Auto } else { min }, max, collapsed: false }
}

impl Template {
    fn name(&mut self, name: &str, line: i32) {
        let lines = self.names.entry(name.to_owned()).or_default();
        if !lines.contains(&line) {
            lines.push(line);
        }
    }

    /// Parse a track list; `room` and `gap` decide how often an automatic repetition fits.
    /// Returns whether everything was understood.
    fn parse(&mut self, v: &str, room: Option<Lu>, gap: Lu) -> bool {
        if v == "none" {
            return true;
        }
        if v.starts_with("subgrid") || v.starts_with("masonry") {
            return false;
        }
        let tokens = split_ws(v);
        for (k, t) in tokens.iter().enumerate() {
            let line = self.tracks.len() as i32;
            if let Some(names) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
                for n in names.split_whitespace() {
                    self.name(n, line);
                }
            } else if let Some(inner) = t.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')) {
                let Some((n, list)) = inner.split_once(',') else { return false };
                let mut one = Self::default();
                if list.contains("repeat(") || !one.parse(list.trim(), None, 0) || one.tracks.is_empty() {
                    return false;
                }
                let n = n.trim();
                let auto = matches!(n, "auto-fill" | "auto-fit");
                let times = if auto {
                    let mut rest = Self::default();
                    for t in tokens.iter().skip(k + 1) {
                        rest.parse(t, None, 0);
                    }
                    let fixed: Vec<Track> = self.tracks.iter().chain(&rest.tracks).copied().collect();
                    auto_repeats(&one.tracks, &fixed, room, gap)
                } else {
                    let Ok(n) = n.parse::<i64>() else { return false };
                    n.max(0)
                };
                let start = self.tracks.len();
                for _ in 0..times {
                    if self.tracks.len() + one.tracks.len() > MAX_TRACKS as usize {
                        return false;
                    }
                    let at = self.tracks.len() as i32;
                    for (name, lines) in &one.names {
                        for l in lines {
                            self.name(name, at + l);
                        }
                    }
                    self.tracks.extend(&one.tracks);
                }
                if n == "auto-fit" {
                    self.fit = Some((start, self.tracks.len()));
                }
            } else if self.tracks.len() < MAX_TRACKS as usize {
                self.tracks.push(parse_track(t));
            }
        }
        true
    }

    /// The `nth` line called `name` (from the end if negative); lines past the explicit grid
    /// count as having every name.
    fn named_line(&self, name: &str, nth: i32) -> i32 {
        let mut lines = self.names.get(name).cloned().unwrap_or_default();
        lines.sort_unstable();
        let (len, n) = (lines.len() as i32, self.tracks.len() as i32);
        if nth > 0 {
            lines.get(nth as usize - 1).copied().unwrap_or(n + nth - len)
        } else {
            let at = len + nth;
            if at >= 0 { lines[at as usize] } else { at }
        }
    }
}

/// How often the tracks of an automatic repetition fit into `room`.
fn auto_repeats(one: &[Track], fixed: &[Track], room: Option<Lu>, gap: Lu) -> i64 {
    let Some(room) = room else { return 1 };
    let size = |t: &Track| -> Lu {
        let v = |s: Size| if let Size::Len(l) = s { Some(l.of(room)) } else { None };
        match (v(t.min), v(t.max)) {
            (Some(a), Some(b)) => a.max(b),
            (a, b) => b.or(a).unwrap_or(0),
        }
    };
    let used: i64 = fixed.iter().map(|t| size(t) + gap).sum();
    let each: i64 = one.iter().map(|t| size(t) + gap).sum();
    // The last track has no gap after it.
    ((room + gap - used) / each.max(64)).max(1)
}

/// A line of an item's placement.
#[derive(Debug, Clone, PartialEq)]
enum At {
    Auto,
    Line(i32),
    Span(i32),
}

fn parse_line(v: &str, t: &Template, start: bool) -> At {
    if v == "auto" || v.is_empty() {
        return At::Auto;
    }
    let (mut span, mut number, mut name) = (false, None, None);
    for w in v.split_whitespace() {
        if w == "span" {
            span = true;
        } else if let Ok(n) = w.parse::<i64>() {
            number = Some(n.clamp(-i64::from(MAX_TRACKS), i64::from(MAX_TRACKS)) as i32);
        } else {
            name = Some(w);
        }
    }
    if span {
        return At::Span(number.unwrap_or(1).max(1));
    }
    if let Some(name) = name {
        // An area's edge, else the first line of that name.
        if number.is_none() {
            let edge = format!("{name}-{}", if start { "start" } else { "end" });
            if t.names.contains_key(&edge) {
                return At::Line(t.named_line(&edge, 1));
            }
        }
        return At::Line(t.named_line(name, number.filter(|&n| n != 0).unwrap_or(1)));
    }
    match number {
        Some(n) if n > 0 => At::Line(n - 1),
        Some(n) if n < 0 => At::Line(t.tracks.len() as i32 + 1 + n),
        _ => At::Auto,
    }
}

/// Start line (if definite) and span of an item in one axis (§8.3.1).
fn range(start: &At, end: &At) -> (Option<i32>, i32) {
    let limit = |n: i32| n.clamp(1, MAX_TRACKS);
    match (start, end) {
        (At::Line(a), At::Line(b)) if a == b => (Some(*a), 1),
        (At::Line(a), At::Line(b)) => (Some(*a.min(b)), limit((a - b).abs())),
        (At::Line(a), At::Span(n)) => (Some(*a), limit(*n)),
        (At::Line(a), At::Auto) => (Some(*a), 1),
        (At::Span(n), At::Line(b)) => (Some(b - n), limit(*n)),
        (At::Auto, At::Line(b)) => (Some(b - 1), 1),
        (At::Span(n), _) | (At::Auto, At::Span(n)) => (None, limit(*n)),
        (At::Auto, At::Auto) => (None, 1),
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Area {
    el: usize,
    /// First column / row and how many.
    col: usize,
    cols: usize,
    row: usize,
    rows: usize,
}

/// The grid of a container: tracks of both axes with the items in them.
struct Grid {
    cols: Vec<Track>,
    rows: Vec<Track>,
    areas: Vec<Area>,
    col_gap: Lu,
    row_gap: Lu,
}

/// Cells taken by placed items; `major` is the row in row flow.
#[derive(Default)]
struct Cells {
    taken: HashMap<i32, Vec<(i32, i32)>>,
}

impl Cells {
    /// The end of an item in the way of `major..+n`, `minor..+m`.
    fn blocked(&self, major: i32, n: i32, minor: i32, m: i32) -> Option<i32> {
        (major..major + n)
            .filter_map(|r| self.taken.get(&r))
            .flatten()
            .filter(|(a, b)| *a < minor + m && *b > minor)
            .map(|r| r.1)
            .max()
    }

    fn take(&mut self, major: i32, n: i32, minor: i32, m: i32) {
        for r in major..major + n {
            self.taken.entry(r).or_default().push((minor, minor + m));
        }
    }
}

fn build(e: &mut Engine<'_>, i: usize, w: Option<Lu>, h: Option<Lu>) -> Grid {
    let (col_gap, row_gap) = e.bs[i].gaps(w.unwrap_or(0), h);
    let Some(s) = e.styles[i].clone() else {
        return Grid { cols: Vec::new(), rows: Vec::new(), areas: Vec::new(), col_gap, row_gap };
    };
    let (mut cols, mut rows) = (Template::default(), Template::default());
    let mut known = cols.parse(s.get("grid-template-columns"), w, col_gap);
    known &= rows.parse(s.get("grid-template-rows"), h, row_gap);
    template_areas(s.get("grid-template-areas"), &mut cols, &mut rows);
    if !known {
        e.note_gap(i, Gap::GridPlacement);
    }
    let auto_tracks = |v: &str| -> Vec<Track> {
        let t: Vec<Track> = split_ws(v).iter().take(MAX_TRACKS as usize).map(|t| parse_track(t)).collect();
        if t.is_empty() { vec![AUTO] } else { t }
    };
    let auto_cols = auto_tracks(s.get("grid-auto-columns"));
    let auto_rows = auto_tracks(s.get("grid-auto-rows"));
    let flow = s.get("grid-auto-flow");
    let by_col = flow.contains("column");
    let dense = flow.contains("dense");
    let els = items(e, i);
    // (major start, major span, minor start, minor span); rows are major in row flow.
    let mut wants = Vec::with_capacity(els.len());
    for &c in &els {
        let Some(cs) = &e.styles[c] else { continue };
        let col = range(&parse_line(cs.get("grid-column-start"), &cols, true), &parse_line(cs.get("grid-column-end"), &cols, false));
        let row = range(&parse_line(cs.get("grid-row-start"), &rows, true), &parse_line(cs.get("grid-row-end"), &rows, false));
        wants.push(if by_col { (col, row) } else { (row, col) });
    }
    let minor_explicit = if by_col { rows.tracks.len() } else { cols.tracks.len() } as i32;
    let min_start = |k: usize| wants.iter().filter_map(|w| if k == 0 { w.0.0 } else { w.1.0 }).min().unwrap_or(0).min(0);
    let (major0, minor0) = (min_start(0), min_start(1));
    let minor_end = wants.iter().map(|w| w.1.0.unwrap_or(minor0) + w.1.1).max().unwrap_or(0).max(minor_explicit).max(minor0 + 1);
    let mut cells = Cells::default();
    let mut at: Vec<Option<(i32, i32)>> = vec![None; wants.len()];
    let mut work: u64 = 0;
    for (k, w) in wants.iter().enumerate() {
        work += w.0.1 as u64;
        if let ((Some(a), n), (Some(b), m)) = *w {
            cells.take(a, n, b, m);
            at[k] = Some((a, b));
        }
    }
    // Items with only a definite major position, row by row.
    let mut row_cursor: HashMap<i32, i32> = HashMap::new();
    for (k, w) in wants.iter().enumerate() {
        if let ((Some(a), n), (None, m)) = *w {
            let mut b = if dense { minor0 } else { row_cursor.get(&a).copied().unwrap_or(minor0) };
            while let Some(next) = cells.blocked(a, n, b, m) {
                b = next;
            }
            cells.take(a, n, b, m);
            row_cursor.insert(a, b + m);
            at[k] = Some((a, b));
        }
    }
    let minor_end = wants.iter().zip(&at).filter_map(|(w, a)| a.map(|a| a.1 + w.1.1)).max().unwrap_or(0).max(minor_end);
    // The rest at the cursor.
    let mut cursor = (major0, minor0);
    for (k, w) in wants.iter().enumerate() {
        if at[k].is_some() {
            continue;
        }
        if dense {
            cursor = (major0, minor0);
        }
        let ((_, n), (fixed, m)) = *w;
        let (mut a, mut b) = cursor;
        if let Some(f) = fixed {
            if f < b && !dense {
                a += 1;
            }
            b = f;
        }
        loop {
            work += n as u64;
            if work > u64::from(e.budget) {
                e.budget = 0;
                break;
            }
            if fixed.is_none() && b + m > minor_end && b > minor0 {
                (a, b) = (a + 1, minor0);
                continue;
            }
            match cells.blocked(a, n, b, m) {
                None => break,
                Some(next) if fixed.is_none() => b = next,
                Some(_) => a += 1,
            }
        }
        cells.take(a, n, b, m);
        cursor = (a, if fixed.is_some() { b } else { b + m });
        at[k] = Some((a, b));
    }
    e.budget = e.budget.saturating_sub(u32::try_from(work / 16).unwrap_or(u32::MAX));
    let mut areas = Vec::with_capacity(els.len());
    for ((&el, w), a) in els.iter().zip(&wants).zip(&at) {
        let Some((major, minor)) = *a else { continue };
        let (major, minor) = ((major - major0) as usize, (minor - minor0) as usize);
        let (n, m) = (w.0.1 as usize, w.1.1 as usize);
        areas.push(if by_col {
            Area { el, col: major, cols: n, row: minor, rows: m }
        } else {
            Area { el, col: minor, cols: m, row: major, rows: n }
        });
    }
    let (col0, row0) = if by_col { (major0, minor0) } else { (minor0, major0) };
    let used_cols = areas.iter().map(|a| a.col + a.cols).max().unwrap_or(0);
    let used_rows = areas.iter().map(|a| a.row + a.rows).max().unwrap_or(0);
    let mut out = Grid {
        cols: with_implicit(&cols, &auto_cols, (-col0) as usize, used_cols),
        rows: with_implicit(&rows, &auto_rows, (-row0) as usize, used_rows),
        areas,
        col_gap,
        row_gap,
    };
    let taken = |k: usize, col: bool| out.areas.iter().any(|a| if col { a.col <= k && k < a.col + a.cols } else { a.row <= k && k < a.row + a.rows });
    let empty = |t: &Template, before: i32, col: bool| -> Vec<usize> {
        let before = (-before) as usize;
        t.fit.map_or_else(Vec::new, |(a, b)| (a + before..b + before).filter(|&k| !taken(k, col)).collect())
    };
    let (no_cols, no_rows) = (empty(&cols, col0, true), empty(&rows, row0, false));
    for k in no_cols {
        out.cols[k].collapsed = true;
    }
    for k in no_rows {
        out.rows[k].collapsed = true;
    }
    out
}

/// Explicit tracks with `before` implicit ones in front, and up to `used` in all.
fn with_implicit(t: &Template, auto: &[Track], before: usize, used: usize) -> Vec<Track> {
    let n = auto.len();
    let mut out: Vec<Track> = (0..before).map(|k| auto[(n - before % n + k) % n]).collect();
    out.extend(&t.tracks);
    let explicit = out.len();
    while out.len() < used {
        out.push(auto[(out.len() - explicit) % n]);
    }
    out
}

fn template_areas(v: &str, cols: &mut Template, rows: &mut Template) {
    if v == "none" {
        return;
    }
    let grid: Vec<Vec<String>> = split_ws(v).iter().map(|r| unquote(r).split_whitespace().map(str::to_owned).collect()).collect();
    let width = grid.iter().map(Vec::len).max().unwrap_or(0).min(MAX_TRACKS as usize);
    let mut areas: HashMap<&str, (usize, usize, usize, usize)> = HashMap::new();
    for (r, line) in grid.iter().enumerate().take(MAX_TRACKS as usize) {
        for (c, name) in line.iter().enumerate().take(width) {
            if !name.starts_with('.') {
                let a = areas.entry(name).or_insert((r, r, c, c));
                *a = (a.0.min(r), a.1.max(r), a.2.min(c), a.3.max(c));
            }
        }
    }
    for (name, (r0, r1, c0, c1)) in areas {
        rows.name(&format!("{name}-start"), r0 as i32);
        rows.name(&format!("{name}-end"), r1 as i32 + 1);
        cols.name(&format!("{name}-start"), c0 as i32);
        cols.name(&format!("{name}-end"), c1 as i32 + 1);
    }
    while cols.tracks.len() < width {
        cols.tracks.push(AUTO);
    }
    while rows.tracks.len() < grid.len().min(MAX_TRACKS as usize) {
        rows.tracks.push(AUTO);
    }
}

// ---------------------------------------------------------------------------------------
// Track sizing (§12)

/// Outer sizes an item asks of the tracks `start..start + span`.
#[derive(Debug, Clone, Copy)]
struct Ask {
    start: usize,
    span: usize,
    /// Smallest size (`min-width`, or the automatic minimum).
    least: Lu,
    min: Lu,
    max: Lu,
}

/// Space the tracks are sized for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Space {
    Definite(Lu),
    MinContent,
    MaxContent,
}

#[derive(Debug, Clone, Copy)]
struct Sizing {
    base: Lu,
    /// Growth limit; `LU_MAX` is infinite.
    limit: Lu,
    /// `max` was infinite until the last step.
    growable: bool,
}

const INF: Lu = LU_MAX;

fn gap_sum(tracks: &[Track], gap: Lu) -> Lu {
    gap * (tracks.iter().filter(|t| !t.collapsed).count() as Lu - 1).max(0)
}

/// Share `space` equally between `to` (index, room to grow), the least growable first.
fn share_out(mut space: Lu, mut to: Vec<(usize, Lu)>, out: &mut [Lu]) -> Lu {
    to.sort_by_key(|t| t.1);
    let n = to.len();
    for (k, (track, room)) in to.into_iter().enumerate() {
        let add = (space / (n - k) as Lu).min(room);
        out[track] += add;
        space -= add;
    }
    space
}

struct Tracks<'a> {
    list: &'a [Track],
    space: Space,
    gap: Lu,
    sizes: Vec<Sizing>,
}

/// The steps of §12.5 that raise sizes for an item.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Least,
    ContentMin,
    MaxContentMin,
    ContentMax,
    MaxContentMax,
}

impl Tracks<'_> {
    fn len(&self, l: LenPct) -> Option<Lu> {
        l.resolve(if let Space::Definite(a) = self.space { Some(a) } else { None }).map(|v| v.max(0))
    }

    /// Minimum / maximum sizing function with unresolvable percentages as `auto`.
    fn func(&self, s: Size) -> Size {
        match s {
            Size::Len(l) if self.len(l).is_none() => Size::Auto,
            other => other,
        }
    }

    fn min_of(&self, k: usize) -> Size {
        self.func(self.list[k].min)
    }

    fn max_of(&self, k: usize) -> Size {
        self.func(self.list[k].max)
    }

    fn is_flex(&self, k: usize) -> bool {
        matches!(self.list[k].max, Size::Fr(_))
    }

    /// Whether `step` raises track `k`.
    fn affected(&self, k: usize, step: Step) -> bool {
        let (min, max) = (self.min_of(k), self.max_of(k));
        let intrinsic_max = matches!(max, Size::Auto | Size::MinContent | Size::MaxContent | Size::FitContent(_));
        match step {
            Step::Least => matches!(min, Size::Auto | Size::MinContent | Size::MaxContent),
            Step::ContentMin => matches!(min, Size::MinContent | Size::MaxContent) || self.space != Space::MaxContent && self.space == Space::MinContent && min == Size::Auto,
            Step::MaxContentMin => min == Size::MaxContent || self.space == Space::MaxContent && min == Size::Auto,
            Step::ContentMax => intrinsic_max,
            Step::MaxContentMax => intrinsic_max && max != Size::MinContent,
        }
    }

    /// Raise the tracks for the items `asks` in one step (§12.5.1).
    fn raise(&mut self, asks: &[Ask], step: Step, flex_only: bool) {
        let n = self.sizes.len();
        let to_limits = matches!(step, Step::ContentMax | Step::MaxContentMax);
        let mut planned = vec![0; n];
        for a in asks {
            let range = a.start..(a.start + a.span).min(n);
            let want = match step {
                Step::Least => a.least,
                Step::ContentMin | Step::ContentMax => a.min,
                Step::MaxContentMin | Step::MaxContentMax => a.max,
            };
            let held = |s: &Sizing| if to_limits && s.limit != INF { s.limit } else { s.base };
            let gaps = gap_sum(&self.list[range.clone()], self.gap);
            let space = want - gaps - self.sizes[range.clone()].iter().map(held).sum::<Lu>();
            if space <= 0 {
                continue;
            }
            let to: Vec<usize> = range.filter(|&k| self.affected(k, step) && !self.list[k].collapsed && (!flex_only || self.is_flex(k))).collect();
            if to.is_empty() {
                continue;
            }
            let mut add = vec![0; n];
            if flex_only {
                let total: f32 = to.iter().map(|&k| if let Size::Fr(f) = self.list[k].max { f } else { 0.0 }).sum();
                if total > 0.0 {
                    for &k in &to {
                        if let Size::Fr(f) = self.list[k].max {
                            add[k] = ((space as f64) * f64::from(f) / f64::from(total)) as Lu;
                        }
                    }
                } else {
                    share_out(space, to.iter().map(|&k| (k, INF)).collect(), &mut add);
                }
            } else {
                let room = |k: usize| {
                    let s = &self.sizes[k];
                    if to_limits {
                        if let Size::FitContent(l) = self.max_of(k) {
                            return (self.len(l).unwrap_or(INF) - s.limit.min(INF - 1)).max(0);
                        }
                        if s.limit == INF || s.growable { INF } else { 0 }
                    } else if s.limit == INF {
                        INF
                    } else {
                        s.limit - s.base
                    }
                };
                let left = share_out(space, to.iter().map(|&k| (k, room(k))).collect(), &mut add);
                if left > 0 {
                    // Past the limits: tracks whose maximum follows the contents, else all.
                    let beyond: Vec<usize> = to
                        .iter()
                        .copied()
                        .filter(|&k| {
                            let max = self.max_of(k);
                            if step == Step::MaxContentMin {
                                matches!(max, Size::Auto | Size::MaxContent | Size::FitContent(_))
                            } else {
                                matches!(max, Size::Auto | Size::MinContent | Size::MaxContent | Size::FitContent(_))
                            }
                        })
                        .collect();
                    let beyond = if to_limits { Vec::new() } else if beyond.is_empty() { to.clone() } else { beyond };
                    share_out(left, beyond.into_iter().map(|k| (k, INF)).collect(), &mut add);
                }
            }
            for k in to {
                planned[k] = planned[k].max(add[k]);
            }
        }
        for (k, p) in planned.into_iter().enumerate() {
            let s = &mut self.sizes[k];
            if to_limits {
                if s.limit == INF && asks.iter().any(|a| a.start <= k && k < a.start + a.span) {
                    s.growable = step == Step::ContentMax;
                    s.limit = s.base + p;
                } else if s.limit != INF {
                    s.limit += p;
                }
            } else {
                s.base += p;
                s.limit = s.limit.max(s.base);
            }
        }
    }

    fn intrinsic(&mut self, asks: &[Ask]) {
        let flexible = |t: &Self, a: &Ask| (a.start..(a.start + a.span).min(t.sizes.len())).any(|k| t.is_flex(k));
        let (flex, mut plain): (Vec<Ask>, Vec<Ask>) = asks.iter().partition(|a| flexible(self, a));
        plain.sort_by_key(|a| a.span);
        let steps = [Step::Least, Step::ContentMin, Step::MaxContentMin, Step::ContentMax, Step::MaxContentMax];
        for group in plain.chunk_by(|a, b| a.span == b.span) {
            for step in steps {
                self.raise_limited(group, step);
            }
            for s in &mut self.sizes {
                s.growable = false;
            }
        }
        if !flex.is_empty() {
            for step in &steps[..3] {
                self.raise(&flex, *step, true);
            }
        }
        for s in &mut self.sizes {
            if s.limit == INF {
                s.limit = s.base;
            }
        }
    }

    /// Single-track items set the sizes directly; others share out what they need.
    fn raise_limited(&mut self, group: &[Ask], step: Step) {
        if group[0].span > 1 {
            self.raise(group, step, false);
            return;
        }
        for a in group {
            let k = a.start;
            if k >= self.sizes.len() || !self.affected(k, step) {
                continue;
            }
            let fit = if let Size::FitContent(l) = self.max_of(k) { self.len(l) } else { None };
            let s = &mut self.sizes[k];
            match step {
                Step::Least => s.base = s.base.max(a.least),
                Step::ContentMin => s.base = s.base.max(a.min),
                Step::MaxContentMin => s.base = s.base.max(a.max),
                Step::ContentMax => s.limit = if s.limit == INF { a.min } else { s.limit.max(a.min) },
                Step::MaxContentMax => {
                    let v = fit.map_or(a.max, |f| a.max.min(f.max(a.min)));
                    s.limit = if s.limit == INF { v } else { s.limit.max(v) };
                }
            }
            s.limit = s.limit.max(s.base);
        }
    }

    /// Grow the tracks to their limits (§12.6).
    fn maximise(&mut self) {
        match self.space {
            Space::MinContent => {}
            Space::MaxContent => {
                for k in 0..self.sizes.len() {
                    if !self.is_flex(k) {
                        self.sizes[k].base = self.sizes[k].limit;
                    }
                }
            }
            Space::Definite(a) => {
                let free = a - self.total();
                if free > 0 {
                    let mut add = vec![0; self.sizes.len()];
                    let to = (0..self.sizes.len()).filter(|&k| !self.list[k].collapsed).map(|k| (k, self.sizes[k].limit - self.sizes[k].base)).collect();
                    share_out(free, to, &mut add);
                    for (s, v) in self.sizes.iter_mut().zip(add) {
                        s.base += v;
                    }
                }
            }
        }
    }

    fn total(&self) -> Lu {
        self.sizes.iter().map(|s| s.base).sum::<Lu>() + gap_sum(self.list, self.gap)
    }

    /// Size of 1fr so that `range` fills `space` (§12.7.1).
    fn fr_size(&self, range: std::ops::Range<usize>, space: Lu) -> f64 {
        let mut rigid: Vec<bool> = range.clone().map(|k| !self.is_flex(k)).collect();
        let gaps = gap_sum(&self.list[range.clone()], self.gap);
        loop {
            let (mut left, mut flex) = (((space - gaps) as f64), 0.0);
            for (k, fixed) in range.clone().zip(&rigid) {
                match self.list[k].max {
                    Size::Fr(f) if !fixed => flex += f64::from(f),
                    _ => left -= (self.sizes[k].base) as f64,
                }
            }
            let fr = left.max(0.0) / flex.max(1.0);
            let mut changed = false;
            for (k, fixed) in range.clone().zip(rigid.iter_mut()) {
                if let Size::Fr(f) = self.list[k].max
                    && !*fixed
                    && ((self.sizes[k].base) as f64) > fr * f64::from(f)
                {
                    *fixed = true;
                    changed = true;
                }
            }
            if !changed {
                return fr;
            }
        }
    }

    fn expand_flexible(&mut self, asks: &[Ask]) {
        let n = self.sizes.len();
        if !(0..n).any(|k| self.is_flex(k)) {
            return;
        }
        let fr = match self.space {
            Space::MinContent => 0.0,
            Space::Definite(a) => self.fr_size(0..n, a),
            Space::MaxContent => {
                let mut fr = 0.0f64;
                for k in 0..n {
                    if let Size::Fr(f) = self.list[k].max {
                        fr = fr.max(((self.sizes[k].base) as f64) / f64::from(f).max(1.0));
                    }
                }
                for a in asks {
                    let range = a.start..(a.start + a.span).min(n);
                    if range.clone().any(|k| self.is_flex(k)) {
                        fr = fr.max(self.fr_size(range, a.max));
                    }
                }
                fr
            }
        };
        // Fractions of a unit carry over to the next track.
        let mut carry = 0.0;
        for k in 0..n {
            if let Size::Fr(f) = self.list[k].max {
                let want = fr * f64::from(f) + carry;
                let whole = want.floor();
                if whole as Lu >= self.sizes[k].base {
                    self.sizes[k].base = whole as Lu;
                    carry = (want - whole).max(0.0);
                }
            }
        }
    }

    /// `auto` tracks share what is left (§12.8).
    fn stretch(&mut self, room: Lu) {
        let autos: Vec<usize> = (0..self.sizes.len()).filter(|&k| self.max_of(k) == Size::Auto && !self.list[k].collapsed).collect();
        let free = room - self.total();
        if autos.is_empty() || free <= 0 {
            return;
        }
        let share = free / autos.len() as Lu;
        for k in autos {
            self.sizes[k].base += share;
        }
    }
}

fn size_tracks(tracks: &[Track], space: Space, gap: Lu, asks: &[Ask], stretch: Option<Lu>) -> Vec<Lu> {
    let mut t = Tracks { list: tracks, space, gap, sizes: Vec::new() };
    t.sizes = (0..tracks.len())
        .map(|k| {
            if tracks[k].collapsed {
                return Sizing { base: 0, limit: 0, growable: false };
            }
            let base = if let Size::Len(l) = t.min_of(k) { t.len(l).unwrap_or(0) } else { 0 };
            let limit = if let Size::Len(l) = t.max_of(k) { t.len(l).unwrap_or(INF).max(base) } else { INF };
            Sizing { base, limit, growable: false }
        })
        .collect();
    t.intrinsic(asks);
    t.maximise();
    t.expand_flexible(asks);
    if let Some(room) = stretch {
        t.stretch(room);
    }
    t.sizes.iter().map(|s| s.base).collect()
}

/// Track offsets after `justify-content` / `align-content`; the last entry is the end.
struct Positions {
    start: Vec<Lu>,
    size: Vec<Lu>,
}

impl Positions {
    fn new(tracks: &[Track], sizes: Vec<Lu>, gap: Lu, room: Option<Lu>, to: Alignment) -> Self {
        let n = tracks.iter().filter(|t| !t.collapsed).count() as Lu;
        let used = sizes.iter().sum::<Lu>() + gap_sum(tracks, gap);
        let free = room.map_or(0, |r| r - used);
        let (mut at, between) = match to.to {
            Align::Center => (free / 2, 0),
            Align::End | Align::FlexEnd | Align::Right => (free, 0),
            Align::Between if free > 0 && n > 1 => (0, free / (n - 1)),
            Align::Around if free > 0 && n > 0 => (free / n / 2, free / n),
            Align::Evenly if free > 0 => (free / (n + 1), free / (n + 1)),
            _ => (0, 0),
        };
        if to.safe {
            at = at.max(0);
        }
        let mut start = Vec::with_capacity(sizes.len());
        for (t, s) in tracks.iter().zip(&sizes) {
            start.push(at);
            if !t.collapsed {
                at += s + gap + between;
            }
        }
        Self { start, size: sizes }
    }

    /// Offset and size of a range of tracks.
    fn span(&self, from: usize, n: usize) -> (Lu, Lu) {
        let last = (from + n).min(self.size.len()).saturating_sub(1);
        match (self.start.get(from), self.start.get(last)) {
            (Some(&a), Some(&b)) => (a, b + self.size[last] - a),
            _ => (0, 0),
        }
    }
}

/// What an item asks of the columns.
fn column_ask(e: &mut Engine<'_>, a: &Area, tracks: &[Track], cw: Option<Lu>) -> Ask {
    let (min, max) = e.outer_widths(a.el);
    let b = &e.bs[a.el];
    let range = a.col..(a.col + a.cols).min(tracks.len());
    let mut least = min;
    if b.width.is_auto() || b.width.resolve(None).is_none() && matches!(b.width, super::boxstyle::Length::Len(_)) {
        let spanned = &tracks[range];
        let automatic = b.min_width.is_auto();
        if automatic {
            let auto_min = spanned.iter().any(|t| t.min == Size::Auto);
            let flex = a.cols > 1 && spanned.iter().any(|t| matches!(t.max, Size::Fr(_)));
            if b.scrolls || !auto_min || flex {
                least = b.margin_px(0).h() + b.frame(0).h();
            } else {
                // No more than what fixed maximums leave.
                let fixed = spanned.iter().map(|t| if let Size::Len(l) = t.max { l.resolve(cw) } else { None }).collect::<Option<Vec<Lu>>>();
                if let Some(f) = fixed {
                    least = least.min(f.iter().sum::<Lu>().max(b.margin_px(0).h() + b.frame(0).h()));
                }
            }
        } else if let super::boxstyle::Length::Len(_) | super::boxstyle::Length::Clamp(..) = b.min_width {
            // The item as wide as its own minimum.
            least = b.margin_px(0).h() + e.border_box(a.el, b.min_width.resolve(Some(0)).unwrap_or(0), true, 0);
        }
    }
    Ask { start: a.col, span: a.cols, least, min, max }
}

/// Smallest height an item of outer height `h` asks of its rows (css-grid-1 §6.6).
fn row_least(e: &Engine<'_>, a: &Area, rows: &[Track], area_w: Lu, h: Lu) -> Lu {
    let b = &e.bs[a.el];
    if b.height.resolve(None).is_some() {
        return h;
    }
    let least = b.margin_px(area_w).v() + e.border_box(a.el, b.min_height.resolve(None).unwrap_or(0), false, area_w);
    let spanned = &rows[a.row.min(rows.len())..(a.row + a.rows).min(rows.len())];
    let flex = a.rows > 1 && spanned.iter().any(|t| matches!(t.max, Size::Fr(_)));
    if !b.min_height.is_auto() || b.scrolls || flex { least.min(h) } else { h }
}

/// An item's alignment in its area.
struct Fit {
    justify: Alignment,
    align: Alignment,
    stretch_w: bool,
    stretch_h: bool,
}

fn fit(e: &Engine<'_>, i: usize, c: usize) -> Fit {
    let (g, b) = (&e.bs[i], &e.bs[c]);
    let justify = b.justify_self.or(g.justify_items);
    let align = b.align_self.or(g.align_items);
    let m = &b.margin;
    let replaced = e.is_replaced_box(c);
    let explicit = |a: Alignment| a.to == Align::Stretch;
    Fit {
        justify,
        align,
        stretch_w: b.width.is_auto() && m.left.is_some() && m.right.is_some() && justify.to.is_stretch() && (!replaced || explicit(justify)),
        stretch_h: b.height.is_auto() && m.top.is_some() && m.bottom.is_some() && align.to.is_stretch() && (!replaced && b.ratio.is_none() || explicit(align)),
    }
}

/// Border-box width of an item in an area; `None` for its natural one.
fn item_width(e: &mut Engine<'_>, c: usize, f: &Fit, area_w: Lu) -> Option<Lu> {
    let cb = Cb { w: area_w, h: None };
    if let Some(w) = e.specified_width(c, cb) {
        return Some(w);
    }
    let room = (area_w - e.bs[c].margin_px(area_w).h()).max(0);
    if f.stretch_w {
        return Some(e.clamp_w(c, room, cb));
    }
    (!e.is_replaced_box(c) && e.bs[c].ratio.is_none()).then(|| e.fit_content(c, room, cb))
}

/// Offset of a margin box in the free space of its area.
fn offset(to: Alignment, free: Lu, flipped: bool) -> Lu {
    let off = match to.to {
        Align::Center => free / 2,
        Align::End | Align::FlexEnd | Align::SelfEnd | Align::LastBaseline => if flipped { 0 } else { free },
        Align::Right => free,
        Align::Left => 0,
        _ => if flipped { free } else { 0 },
    };
    if to.safe { off.max(0) } else { off }
}

pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner) -> Contents {
    let cw = inner.w;
    let g = build(e, i, Some(cw), inner.h);
    let (justify, align, rtl) = (e.bs[i].justify_content, e.bs[i].align_content, e.bs[i].rtl);
    let asks: Vec<Ask> = g.areas.iter().map(|a| column_ask(e, a, &g.cols, Some(cw))).collect();
    let sizes = size_tracks(&g.cols, Space::Definite(cw), g.col_gap, &asks, justify.to.is_stretch().then_some(cw));
    let cols = Positions::new(&g.cols, sizes, g.col_gap, Some(cw), justify);
    // Heights at those widths.
    let fits: Vec<Fit> = g.areas.iter().map(|a| fit(e, i, a.el)).collect();
    let mut widths = Vec::with_capacity(g.areas.len());
    let mut laid: Vec<Laid> = Vec::with_capacity(g.areas.len());
    for (a, f) in g.areas.iter().zip(&fits) {
        let area_w = cols.span(a.col, a.cols).1;
        let w = item_width(e, a.el, f, area_w);
        laid.push(e.measure(a.el, Avail { cb_w: area_w, w, shrink: true, ..Avail::default() }));
        widths.push(w);
    }
    // Room above items for baselines to line up.
    let mut ascent: HashMap<usize, Lu> = HashMap::new();
    let above = |e: &Engine<'_>, a: &Area, l: &Laid| l.first.unwrap_or(l.h) + e.bs[a.el].margin_px(cw).top;
    for ((a, f), l) in g.areas.iter().zip(&fits).zip(&laid) {
        if f.align.to == Align::Baseline {
            let v = above(e, a, l);
            let max = ascent.entry(a.row).or_insert(v);
            *max = (*max).max(v);
        }
    }
    let shim = |e: &Engine<'_>, a: &Area, f: &Fit, l: &Laid| if f.align.to == Align::Baseline { ascent.get(&a.row).copied().unwrap_or(0) - above(e, a, l) } else { 0 };
    let asks: Vec<Ask> = g
        .areas
        .iter()
        .zip(&fits)
        .zip(&laid)
        .map(|((a, f), l)| {
            let area_w = cols.span(a.col, a.cols).1;
            let h = l.h + e.bs[a.el].margin_px(area_w).v() + shim(e, a, f, l);
            let least = row_least(e, a, &g.rows, area_w, h);
            Ask { start: a.row, span: a.rows, least, min: h, max: h }
        })
        .collect();
    let row_sizes = |space: Space, room: Option<Lu>| size_tracks(&g.rows, space, g.row_gap, &asks, room.filter(|_| align.to.is_stretch()));
    let (sizes, h) = if let Some(h) = inner.h {
        (row_sizes(Space::Definite(h), Some(h)), h)
    } else {
        let sizes = row_sizes(Space::MaxContent, None);
        let sum = sizes.iter().sum::<Lu>() + gap_sum(&g.rows, g.row_gap);
        let h = sum.min(inner.max_h).max(inner.min_h);
        let percent = g.rows.iter().any(|t| [t.min, t.max].iter().any(|s| matches!(s, Size::Len(l) if l.pct != 0.0)));
        if h == sum && !percent { (sizes, h) } else { (row_sizes(Space::Definite(h), Some(h)), h) }
    };
    // A gap in percent of a height that comes from the rows does not make it any higher.
    let row_gap = if inner.h.is_none() { e.bs[i].gaps(cw, Some(h)).1 } else { g.row_gap };
    let rows = Positions::new(&g.rows, sizes, row_gap, Some(h), align);
    let mut out = Contents { h, ..Contents::default() };
    let mut first: Option<(usize, bool, usize)> = None;
    let mut last: Option<(usize, usize)> = None;
    for (k, (a, f)) in g.areas.iter().zip(&fits).enumerate() {
        let ((ax, aw), (ay, ah)) = (cols.span(a.col, a.cols), rows.span(a.row, a.rows));
        let cb = Cb { w: aw, h: Some(ah) };
        let m = e.bs[a.el].margin_px(aw);
        let height = f.stretch_h.then(|| e.clamp_h(a.el, (ah - m.v()).max(0), cb));
        let l = e.layout(a.el, Avail { cb_w: aw, cb_h: Some(ah), w: widths[k], h: height, shrink: true, ..Avail::default() });
        let autos = e.bs[a.el].margin;
        let (fw, fh) = (aw - l.w - m.h(), ah - l.h - m.v());
        let dx = match (autos.left, autos.right) {
            (None, None) => (fw / 2).max(0),
            (None, _) => fw.max(0),
            (_, None) => 0,
            _ => offset(f.justify, fw, rtl),
        };
        let dy = match (autos.top, autos.bottom) {
            (None, None) => (fh / 2).max(0),
            (None, _) => fh.max(0),
            (_, None) => 0,
            _ if f.align.to == Align::Baseline => shim(e, a, f, &l),
            _ => offset(f.align, fh, false),
        };
        let ax = if rtl { cw - ax - aw } else { ax };
        let (x, y) = (inner.origin.0 + ax + dx + m.left, inner.origin.1 + ay + dy + m.top);
        e.place(a.el, x, y, cb);
        let takes_part = f.align.to == Align::Baseline;
        let key = (a.row, !takes_part, a.col);
        if first.is_none_or(|b| key < b) {
            first = Some(key);
            out.first = Some(y + l.first.unwrap_or(l.h));
        }
        if last.is_none_or(|b| (a.row + a.rows, usize::MAX - a.col) > b) {
            last = Some((a.row + a.rows, usize::MAX - a.col));
            out.last = Some(y + l.last.unwrap_or(l.h));
        }
    }
    for c in e.kids[i].clone() {
        if e.has_box(c) && e.bs[c].is_abs() {
            let placed = e.styles[c].as_ref().is_some_and(|s| {
                ["grid-column-start", "grid-column-end", "grid-row-start", "grid-row-end"].iter().any(|p| s.get(p) != "auto")
            });
            if placed && e.bs[i].contains_abs {
                e.note_gap(c, Gap::GridPlacement);
            }
        }
    }
    out
}

/// (min-content, max-content) widths of the content box.
pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    let g = build(e, i, None, None);
    let asks: Vec<Ask> = g.areas.iter().map(|a| column_ask(e, a, &g.cols, None)).collect();
    let sum = |space: Space| size_tracks(&g.cols, space, g.col_gap, &asks, None).iter().sum::<Lu>() + gap_sum(&g.cols, g.col_gap);
    (sum(Space::MinContent), sum(Space::MaxContent))
}
