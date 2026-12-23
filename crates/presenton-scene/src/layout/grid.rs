//! The grid subset the renderer emits: explicit `grid-template-columns`/`-rows` track lists
//! (`<length>`, `%`, `fr`, `auto`, `min-content`, `max-content`, `minmax()`, `repeat(n, ...)`),
//! auto-placement in row order (with `grid-column`/`grid-row` line numbers and spans), gaps,
//! `justify-items`/`align-items` (`stretch`, `start`, `center`, `end`).

use super::css::split_ws;
use super::dom::NodeData;
use super::engine::{Avail, Engine, Gap, Lu, item_align, lu, to_px};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Size {
    Fixed(f32, f32),
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
}

#[derive(Debug, Clone, Copy)]
struct Track {
    min: Size,
    max: Size,
}

fn parse_size(t: &str) -> Size {
    match t {
        "auto" => Size::Auto,
        "min-content" => Size::MinContent,
        "max-content" => Size::MaxContent,
        _ => {
            if let Some(f) = t.strip_suffix("fr").and_then(|n| n.parse::<f32>().ok()) {
                return Size::Fr(f);
            }
            if t == "0" {
                return Size::Fixed(0.0, 0.0);
            }
            super::style::len_pct(t).map_or(Size::Auto, |(px, pct)| Size::Fixed(px, pct))
        }
    }
}

fn parse_tracks(v: &str, out: &mut Vec<Track>) -> bool {
    let mut ok = true;
    for t in split_ws(v) {
        if let Some(inner) = t.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')) {
            let Some((n, rest)) = inner.split_once(',') else { return false };
            let Ok(n) = n.trim().parse::<usize>() else {
                ok = false;
                continue;
            };
            let mut one = Vec::new();
            ok &= parse_tracks(rest.trim(), &mut one);
            for _ in 0..n {
                if out.len() + one.len() > MAX_TRACKS {
                    return false;
                }
                out.extend(one.iter().copied());
            }
        } else if let Some(inner) = t.strip_prefix("minmax(").and_then(|x| x.strip_suffix(')')) {
            let Some((a, b)) = inner.split_once(',') else { return false };
            out.push(Track { min: parse_size(a.trim()), max: parse_size(b.trim()) });
        } else if t.starts_with('[') {
        } else {
            let s = parse_size(t);
            let min = if matches!(s, Size::Fr(_)) { Size::Auto } else { s };
            out.push(Track { min, max: s });
        }
    }
    ok
}

/// More tracks and higher line numbers than any slide has; hostile styles ask for billions.
const MAX_TRACKS: usize = 1000;

fn line_no(v: &str) -> Option<i32> {
    v.trim().parse::<i32>().ok().map(|n| n.clamp(-(MAX_TRACKS as i32), MAX_TRACKS as i32))
}

fn span_of(v: &str) -> Option<i32> {
    v.trim().strip_prefix("span").and_then(|n| n.trim().parse::<i32>().ok()).map(|n| n.min(MAX_TRACKS as i32))
}

struct Placed {
    el: usize,
    col: usize,
    row: usize,
    cspan: usize,
    rspan: usize,
}

fn items(e: &mut Engine<'_>, i: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for c in e.box_children(i) {
        match &e.dom.nodes[c].data {
            NodeData::Text(t) => {
                if !t.trim().is_empty() {
                    e.note_gap(i, Gap::AtomicInline);
                }
            }
            _ => {
                if e.style(c).is_some_and(|s| !matches!(s.get("position"), "absolute" | "fixed")) {
                    out.push(c);
                }
            }
        }
    }
    out
}

fn place(e: &mut Engine<'_>, i: usize, kids: &[usize], ncols: usize) -> Vec<Placed> {
    let ncols = ncols.max(1);
    let mut occupied: Vec<Vec<bool>> = Vec::new();
    let mut out = Vec::new();
    let (mut cur_r, mut cur_c) = (0usize, 0usize);
    for &c in kids {
        let s = e.style(c).expect("style");
        let cs = line_no(s.get("grid-column-start"));
        let rs = line_no(s.get("grid-row-start"));
        let cspan = span_of(s.get("grid-column-end"))
            .or_else(|| line_no(s.get("grid-column-end")).zip(cs).map(|(e2, s2)| e2 - s2))
            .unwrap_or(1)
            .max(1) as usize;
        let rspan = span_of(s.get("grid-row-end"))
            .or_else(|| line_no(s.get("grid-row-end")).zip(rs).map(|(e2, s2)| e2 - s2))
            .unwrap_or(1)
            .max(1) as usize;
        if s.get("grid-auto-flow") != "row" {
            e.note_gap(i, Gap::GridPlacement);
        }
        let cspan = cspan.min(ncols);
        let (row, col) = if let (Some(cs), Some(rs)) = (cs, rs) {
            ((rs - 1).max(0) as usize, (cs - 1).max(0) as usize)
        } else {
            let fixed_col = cs.map(|c| (c - 1).max(0) as usize);
            let mut r = cur_r;
            let mut col = fixed_col.unwrap_or(cur_c);
            loop {
                // An item starting past the last column makes more of them.
                if col + cspan > ncols && fixed_col.is_none() {
                    r += 1;
                    col = fixed_col.unwrap_or(0);
                    continue;
                }
                let free = (r..r + rspan).all(|rr| (col..col + cspan).all(|cc| !occupied.get(rr).and_then(|row| row.get(cc)).copied().unwrap_or(false)));
                if free {
                    break;
                }
                if fixed_col.is_some() {
                    r += 1;
                } else {
                    col += 1;
                }
            }
            (r, col)
        };
        for rr in row..row + rspan {
            while occupied.len() <= rr {
                occupied.push(vec![false; ncols.max(col + cspan)]);
            }
            for cc in col..col + cspan {
                if occupied[rr].len() <= cc {
                    occupied[rr].resize(cc + 1, false);
                }
                occupied[rr][cc] = true;
            }
        }
        cur_r = row;
        cur_c = col + cspan;
        out.push(Placed { el: c, col, row, cspan, rspan });
    }
    out
}

/// Size tracks: fixed, then content-based, then fr shares of the remaining space.
fn size_tracks(e: &mut Engine<'_>, tracks: &[Track], avail: Option<Lu>, gap: Lu, contrib: &[(usize, usize, Lu, Lu)]) -> Vec<Lu> {
    let n = tracks.len();
    let mut base: Vec<Lu> = vec![0; n];
    let mut growth: Vec<Option<Lu>> = vec![None; n];
    let res = |s: Size| -> Option<Lu> {
        match s {
            Size::Fixed(px, pct) => {
                if pct == 0.0 {
                    Some(lu(px))
                } else {
                    avail.map(|a| lu(px) + lu(pct / 100.0 * to_px(a) as f32))
                }
            }
            _ => None,
        }
    };
    for (k, t) in tracks.iter().enumerate() {
        base[k] = res(t.min).unwrap_or(0);
        growth[k] = res(t.max);
    }
    // Content contributions of single-span items in intrinsic tracks.
    for &(start, span, mn, mx) in contrib {
        if span != 1 || start >= n {
            continue;
        }
        let t = tracks[start];
        let min_c = match t.min {
            Size::MinContent | Size::Auto => mn,
            Size::MaxContent => mx,
            _ => 0,
        };
        base[start] = base[start].max(min_c);
        let max_c = match t.max {
            Size::MinContent => Some(mn),
            Size::MaxContent | Size::Auto => Some(mx),
            _ => None,
        };
        if let Some(m) = max_c {
            growth[start] = Some(growth[start].map_or(m, |g| if res(t.max).is_some() { g } else { g.max(m) }));
        }
    }
    let _ = e;
    for k in 0..n {
        if let Some(g) = growth[k]
            && g < base[k]
        {
            growth[k] = Some(base[k]);
        }
    }
    let gaps = gap * (n as Lu - 1).max(0);
    // Maximise non-fr tracks within free space.
    if let Some(a) = avail {
        let mut free = a - gaps - base.iter().sum::<Lu>();
        if free > 0 {
            let growable: Vec<usize> = (0..n).filter(|&k| !matches!(tracks[k].max, Size::Fr(_)) && growth[k].is_some_and(|g| g > base[k])).collect();
            // Distribute equally up to limits.
            let mut active = growable;
            while free > 0 && !active.is_empty() {
                let share = free / active.len() as Lu;
                if share == 0 {
                    break;
                }
                let mut next = Vec::new();
                for &k in &active {
                    let g = growth[k].expect("growable");
                    let add = share.min(g - base[k]);
                    base[k] += add;
                    free -= add;
                    if base[k] < g {
                        next.push(k);
                    }
                }
                active = next;
            }
        }
    } else {
        for k in 0..n {
            if let Some(g) = growth[k] {
                base[k] = base[k].max(g);
            }
        }
    }
    // fr tracks.
    let flex: f32 = tracks.iter().map(|t| if let Size::Fr(f) = t.max { f } else { 0.0 }).sum();
    if flex > 0.0 {
        let fixed_sum: Lu = (0..n).filter(|&k| !matches!(tracks[k].max, Size::Fr(_))).map(|k| base[k]).sum();
        let leftover = avail.map(|a| a - gaps - fixed_sum);
        let fr_size: f64 = match leftover {
            Some(l) if l > 0 => {
                let mut hyp = f64::from(l) / f64::from(flex.max(1.0));
                // Tracks whose base exceeds their share are treated as inflexible.
                for (k, t) in tracks.iter().enumerate() {
                    if let Size::Fr(f) = t.max
                        && f64::from(base[k]) > hyp * f64::from(f)
                    {
                        hyp = hyp.min(f64::from(l) / f64::from(flex.max(1.0)));
                    }
                }
                hyp
            }
            _ => {
                // Indefinite: max over items of contribution / fr.
                let mut m = 0.0f64;
                for &(start, span, _, mx) in contrib {
                    if span == 1
                        && start < n
                        && let Size::Fr(f) = tracks[start].max
                    {
                        m = m.max(f64::from(mx) / f64::from(f.max(1.0)));
                    }
                }
                m
            }
        };
        for (k, t) in tracks.iter().enumerate() {
            if let Size::Fr(f) = t.max {
                base[k] = base[k].max((fr_size * f64::from(f)) as Lu);
            }
        }
    }
    base
}

/// "Stretch auto tracks": free space is shared equally by tracks with an `auto` max sizing
/// function.
fn stretch_auto(tracks: &[Track], sizes: &mut [Lu], avail: Lu, gap: Lu) {
    let autos: Vec<usize> = (0..tracks.len().min(sizes.len())).filter(|&k| matches!(tracks[k].max, Size::Auto)).collect();
    if autos.is_empty() {
        return;
    }
    let used: Lu = sizes.iter().sum::<Lu>() + gap * (sizes.len() as Lu - 1).max(0);
    let free = avail - used;
    if free <= 0 {
        return;
    }
    let share = free / autos.len() as Lu;
    for &k in &autos {
        sizes[k] += share;
    }
}

fn tracks_of(e: &Engine<'_>, i: usize, prop: &str) -> Vec<Track> {
    let mut t = Vec::new();
    let v = e.style(i).map_or("none", |s| s.get(prop)).to_owned();
    if v != "none" {
        parse_tracks(&v, &mut t);
    }
    t
}

pub fn layout(e: &mut Engine<'_>, i: usize, cw: Lu, ch: Option<Lu>, origin: (Lu, Lu)) -> Lu {
    let s = e.style(i).expect("style").clone();
    let col_gap = lu(s.px("column-gap").unwrap_or(0.0));
    let row_gap = lu(s.px("row-gap").unwrap_or(0.0));
    let mut cols = tracks_of(e, i, "grid-template-columns");
    if cols.is_empty() {
        cols.push(Track { min: Size::Auto, max: Size::Fr(1.0) });
        if let Some(t) = cols.first_mut() {
            t.max = Size::Auto;
        }
    }
    let kids = items(e, i);
    let placed = place(e, i, &kids, cols.len());
    let ncols = placed.iter().map(|p| p.col + p.cspan).max().unwrap_or(0).max(cols.len());
    while cols.len() < ncols {
        cols.push(Track { min: Size::Auto, max: Size::Auto });
    }
    let contrib: Vec<(usize, usize, Lu, Lu)> = placed
        .iter()
        .map(|p| {
            let (mn, mx) = e.intrinsic_widths(p.el);
            let (m, _) = e.margin(p.el, cw);
            (p.col, p.cspan, mn + m.left + m.right, mx + m.left + m.right)
        })
        .collect();
    let mut col_sizes = size_tracks(e, &cols, Some(cw), col_gap, &contrib);
    if matches!(s.get("justify-content"), "normal" | "stretch") {
        stretch_auto(&cols, &mut col_sizes, cw, col_gap);
    }
    let nrows = placed.iter().map(|p| p.row + p.rspan).max().unwrap_or(0);
    let mut rows = tracks_of(e, i, "grid-template-rows");
    while rows.len() < nrows {
        rows.push(Track { min: Size::Auto, max: Size::Auto });
    }
    let col_start = |c: usize, sizes: &[Lu], gap: Lu| -> Lu { sizes[..c].iter().sum::<Lu>() + gap * c as Lu };
    let span_size = |c: usize, n: usize, sizes: &[Lu], gap: Lu| -> Lu {
        sizes[c..(c + n).min(sizes.len())].iter().sum::<Lu>() + gap * (n as Lu - 1).max(0)
    };
    let justify_items = s.get("justify-items").to_owned();
    let align_items = s.get("align-items").to_owned();
    // Item widths and natural heights.
    let mut widths = Vec::new();
    let mut row_contrib = Vec::new();
    for p in &placed {
        let area_w = span_size(p.col, p.cspan, &col_sizes, col_gap);
        let cs = e.style(p.el).expect("style").clone();
        let (m, _) = e.margin(p.el, cw);
        let js = match cs.get("justify-self") {
            "auto" | "normal" => justify_items.clone(),
            v => v.to_owned(),
        };
        let w = if let Some(w) = e.size_prop(p.el, "width", Some(area_w)) {
            w
        } else if matches!(js.as_str(), "normal" | "stretch" | "legacy") {
            (area_w - m.left - m.right).max(0)
        } else {
            let (mn, mx) = e.intrinsic_widths(p.el);
            mx.min((area_w - m.left - m.right).max(mn))
        };
        let (_, h) = e.layout(p.el, Avail { cb_w: area_w, cb_h: None, w: Some(w), h: None, shrink: false });
        widths.push((w, js));
        row_contrib.push((p.row, p.rspan, h + m.top + m.bottom, h + m.top + m.bottom));
    }
    let row_avail = ch;
    let mut row_sizes = size_tracks(e, &rows, row_avail.filter(|_| rows.iter().any(|t| matches!(t.max, Size::Fr(_)))), row_gap, &row_contrib);
    if let Some(h) = ch
        && matches!(s.get("align-content"), "normal" | "stretch")
    {
        stretch_auto(&rows, &mut row_sizes, h, row_gap);
    }
    for (k, p) in placed.iter().enumerate() {
        let area_x = col_start(p.col, &col_sizes, col_gap);
        let area_y = col_start(p.row, &row_sizes, row_gap);
        let area_w = span_size(p.col, p.cspan, &col_sizes, col_gap);
        let area_h = span_size(p.row, p.rspan, &row_sizes, row_gap);
        let cs = e.style(p.el).expect("style").clone();
        let (m, _) = e.margin(p.el, cw);
        let (w, js) = widths[k].clone();
        let align = item_align(&cs, &align_items);
        let h = if align == "stretch" && cs.get("height") == "auto" {
            let h = (area_h - m.top - m.bottom).max(0);
            e.layout(p.el, Avail { cb_w: area_w, cb_h: Some(area_h), w: Some(w), h: Some(h), shrink: false });
            h
        } else {
            e.layout(p.el, Avail { cb_w: area_w, cb_h: Some(area_h), w: Some(w), h: None, shrink: false }).1
        };
        let fx = area_w - w - m.left - m.right;
        let x = match js.as_str() {
            "center" => fx / 2,
            "end" | "flex-end" | "right" | "self-end" => fx,
            _ => 0,
        } + m.left;
        let fy = area_h - h - m.top - m.bottom;
        let y = match align.as_str() {
            "center" => fy / 2,
            "flex-end" | "end" | "self-end" => fy,
            _ => 0,
        } + m.top;
        e.geo[p.el].x = origin.0 + area_x + x;
        e.geo[p.el].y = origin.1 + area_y + y;
    }
    for c in e.box_children(i) {
        if e.style(c).is_some_and(|s| matches!(s.get("position"), "absolute" | "fixed")) {
            e.note_gap(c, Gap::StaticPosition);
        }
    }
    row_sizes.iter().sum::<Lu>() + row_gap * (row_sizes.len() as Lu - 1).max(0)
}

/// (min-content, max-content) content widths of a grid container (without padding).
pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    let s = e.style(i).expect("style").clone();
    let col_gap = lu(s.px("column-gap").unwrap_or(0.0));
    let mut cols = tracks_of(e, i, "grid-template-columns");
    if cols.is_empty() {
        cols.push(Track { min: Size::Auto, max: Size::Auto });
    }
    let kids = items(e, i);
    let placed = place(e, i, &kids, cols.len());
    let contrib: Vec<(usize, usize, Lu, Lu)> = placed
        .iter()
        .map(|p| {
            let (mn, mx) = e.intrinsic_widths(p.el);
            (p.col, p.cspan, mn, mx)
        })
        .collect();
    let minc: Vec<(usize, usize, Lu, Lu)> = contrib.iter().map(|&(a, b, mn, _)| (a, b, mn, mn)).collect();
    let mn = size_tracks(e, &cols, None, col_gap, &minc);
    let mx = size_tracks(e, &cols, None, col_gap, &contrib);
    let g = col_gap * (cols.len() as Lu - 1).max(0);
    (mn.iter().sum::<Lu>() + g, mx.iter().sum::<Lu>() + g)
}
