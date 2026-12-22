//! LiteParse's spatial text layout (`processing/gridProjection.js`,
//! `bbox.js`, `cleanText.js`, `@llamaindex/liteparse` 1.5.2), ported
//! statement by statement. Default config: `preserveVerySmallText` and
//! `preserveLayoutAlignmentAcrossPages` off, no markup, no debug logging.
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::float_cmp, clippy::many_single_char_names, clippy::struct_excessive_bools)]

use super::js;

/// A positioned text item (pdf.js text item or OCR word), in PDF points,
/// y down from the top of the page.
#[derive(Debug, Clone)]
pub struct TextItem {
    pub str: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Rotation in degrees (0 for OCR words).
    pub r: f64,
}

#[derive(Debug, Clone, Default)]
pub struct PageItems {
    pub width: f64,
    pub height: f64,
    pub items: Vec<TextItem>,
}

const FLOATING_SPACES: f64 = 2.0;
const COLUMN_SPACES: f64 = 4.0;
const FLOWING_MAX_TOTAL_ANCHORS: usize = 4;
const FLOWING_MAX_LEFT_ANCHORS: usize = 3;
const FLOWING_MIN_LINES: usize = 3;
const FLOWING_WIDE_LINE_RATIO: f64 = 0.5;
const FLOWING_WIDE_LINE_THRESHOLD: f64 = 0.6;
const FLOWING_COLUMN_GAP_MULTIPLIER: f64 = 4.0;
const FLOWING_MIN_LINE_ITEMS: usize = 3;
const FLOWING_SPACE_HEIGHT_RATIO: f64 = 0.15;
const FLOWING_SPACE_MIN_THRESHOLD: f64 = 0.3;
const FLOWING_MAX_INDENT: f64 = 8.0;
const SMALL_FONT_SIZE_THRESHOLD: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Snap {
    Left,
    Right,
    Center,
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Debug, Clone)]
struct B {
    x: f64,
    y: f64,
    rx: f64,
    ry: f64,
    w: f64,
    h: f64,
    r: f64,
    s: String,
    str_len: f64,
    page_bbox: Option<Rect>,
    snap: Option<Snap>,
    left_anchor: Option<String>,
    right_anchor: Option<String>,
    center_anchor: Option<String>,
    is_dup: bool,
    should_space: Option<f64>,
    force_unsnapped: bool,
    rendered: bool,
    margin: bool,
    rotated: bool,
    d: f64,
}

impl B {
    fn raw_w(&self) -> f64 {
        self.page_bbox.map_or(self.w, |p| p.w)
    }
    fn space(&self) -> f64 {
        self.should_space.unwrap_or(0.0)
    }
    fn rect(&self) -> Rect {
        self.page_bbox.unwrap_or(Rect { x: self.x, y: self.y, w: self.w, h: self.h })
    }
}

type Line = Vec<usize>;
type Anchors = js::Obj<Vec<usize>>;

fn round_anchor(a: f64) -> f64 {
    js::round(a * 4.0) / 4.0
}

#[allow(clippy::cast_precision_loss)]
fn code_points(s: &str) -> f64 {
    s.chars().count() as f64
}

/// `projectPagesToGrid` + `cleanRawText`, joined like `LiteParse.parse`.
#[must_use]
pub fn project_pages(pages: &[PageItems]) -> String {
    let mut texts: Vec<String> = pages.iter().map(project_page).collect();
    for t in &mut texts {
        *t = remove_margins(t).replace('\0', " ");
    }
    texts.join("\n\n")
}

/// `detectAndRemoveMarginOnPage`.
fn remove_margins(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut min_x, mut min_y, mut max_y): (Option<usize>, Option<usize>, Option<usize>) = (None, None, None);
    for (i, line) in lines.iter().enumerate() {
        if js::trim(line).is_empty() {
            continue;
        }
        let x = line.find(|c: char| !js::is_space(c)).map_or(0, |b| js::len16(&line[..b]));
        if min_x.is_none_or(|m| x < m) {
            min_x = Some(x);
        }
        if min_y.is_none() {
            min_y = Some(i);
        }
        max_y = Some(i);
    }
    let (Some(min_x), Some(min_y), Some(max_y)) = (min_x, min_y, max_y) else {
        return String::new();
    };
    lines[min_y..=max_y].iter().map(|l| js::slice_from16(js::trim_end(l), min_x).to_owned()).collect::<Vec<_>>().join("\n")
}

fn build_bbox(page: &PageItems) -> Vec<B> {
    page.items
        .iter()
        .map(|it| {
            let w = it.width;
            B {
                x: it.x,
                y: it.y,
                rx: 0.0,
                ry: 0.0,
                w: js::round(w),
                h: js::round(it.height),
                r: if it.r.is_nan() { 0.0 } else { it.r },
                s: it.str.clone(),
                str_len: code_points(&it.str),
                page_bbox: Some(Rect { x: it.x, y: it.y, w, h: it.height }),
                snap: None,
                left_anchor: None,
                right_anchor: None,
                center_anchor: None,
                is_dup: false,
                should_space: None,
                force_unsnapped: false,
                rendered: false,
                margin: false,
                rotated: false,
                d: 0.0,
            }
        })
        .collect()
}

/// `getMedianTextBoxSize` (NaN where JS gets `undefined`).
fn median_sizes(b: &[B], ids: impl Iterator<Item = usize> + Clone) -> (f64, f64) {
    let mut widths: Vec<f64> = ids.clone().filter(|&i| b[i].w > 0.0).map(|i| b[i].w / b[i].str_len).collect();
    js::sort_by(&mut widths, |a, c| a - c);
    let mut heights: Vec<f64> = ids.filter(|&i| b[i].h > 0.0).map(|i| b[i].h).collect();
    js::sort_by(&mut heights, |a, c| a - c);
    (widths.get(widths.len() / 2).copied().unwrap_or(f64::NAN), heights.get(heights.len() / 2).copied().unwrap_or(f64::NAN))
}

fn is_dots(s: &str, c: char) -> bool {
    !s.is_empty() && s.chars().all(|x| x == c)
}

fn is_small_text_line(b: &[B], line: &Line) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let small = line.iter().filter(|&&i| b[i].h < SMALL_FONT_SIZE_THRESHOLD).count() as f64;
    #[allow(clippy::cast_precision_loss)]
    let n = line.len() as f64;
    small / n > 0.5
}

#[allow(clippy::too_many_lines)]
fn project_page(page: &PageItems) -> String {
    let mut b = build_bbox(page);
    let mut boxes: Vec<usize> = (0..b.len()).collect();

    let dot_count = boxes.iter().filter(|&&i| is_dots(&b[i].s, '.')).count();
    #[allow(clippy::cast_precision_loss)]
    if dot_count > 100 && dot_count as f64 > boxes.len() as f64 * 0.05 {
        boxes.retain(|&i| !is_dots(&b[i].s, '.') && !is_dots(&b[i].s, '·') && !is_dots(&b[i].s, '"'));
    }
    let (mut median_width, median_height) = median_sizes(&b, boxes.iter().copied());

    handle_rotation(&mut b, &mut boxes, page.height);
    let mut lines = bbox_to_line(&mut b, boxes, median_width, median_height, page.width);

    for line in &mut lines {
        if !line.is_empty() && is_small_text_line(&b, line) {
            line.retain(|&i| b[i].h >= SMALL_FONT_SIZE_THRESHOLD);
        }
    }

    let mut fwd_left: js::Obj<f64> = js::Obj::new();
    let mut fwd_right: js::Obj<f64> = js::Obj::new();
    let mut fwd_center: js::Obj<f64> = js::Obj::new();
    let mut fwd_floating: js::Obj<f64> = js::Obj::new();
    let mut raw: Vec<Option<String>> = vec![None; lines.len()];

    // Blocks separated by two or more blank lines.
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    {
        let mut empty = 0;
        let mut start: isize = -1;
        for (i, line) in lines.iter().enumerate() {
            if line.is_empty() {
                empty += 1;
                if empty > 1 {
                    if start >= 0 {
                        #[allow(clippy::cast_sign_loss)]
                        blocks.push((start as usize, i + 1));
                    }
                    start = -1;
                }
            } else {
                empty = 0;
                if start < 0 {
                    #[allow(clippy::cast_possible_wrap)]
                    {
                        start = i as isize;
                    }
                }
            }
        }
        if start > -1 {
            #[allow(clippy::cast_sign_loss)]
            blocks.push((start as usize, lines.len()));
        }
    }

    for &(bs, be) in &blocks {
        let block_lines: Vec<Line> = lines[bs..be].to_vec();
        let (al, ar, ac) = extract_anchors(&mut b, &block_lines, page.height);

        if is_flowing_block(&b, &block_lines, &al, &ar, &ac, page.width) {
            median_width = median_sizes(&b, block_lines.iter().flatten().copied()).0;
            let mut min_x = f64::INFINITY;
            for line in &lines[bs..be] {
                if let Some(&first) = line.first() {
                    min_x = js::min(min_x, b[first].x);
                }
            }
            if min_x == f64::INFINITY {
                min_x = 0.0;
            }
            for li in bs..be {
                if raw[li].is_none() {
                    raw[li] = Some(String::new());
                }
                if lines[li].is_empty() {
                    continue;
                }
                raw[li] = Some(render_flowing(&mut b, &lines[li], min_x, median_width));
            }
            continue;
        }

        let mut snap_left: Vec<f64> = unique(al.keys().iter().map(|k| js::parse_float(k)));
        let mut snap_right: Vec<f64> = unique(ar.keys().iter().map(|k| js::parse_float(k)));
        let mut snap_center: Vec<f64> = unique(ac.keys().iter().map(|k| js::parse_float(k)));
        let mut floating_set: Vec<f64> = Vec::new();
        let mut has_changed = true;
        let mut left_snap: Vec<(usize, usize, usize)> = Vec::new();
        let mut right_snap: Vec<(usize, usize, usize)> = Vec::new();
        let mut center_snap: Vec<(usize, usize, usize)> = Vec::new();
        median_width = median_sizes(&b, lines[bs..be].iter().flatten().copied()).0;

        #[allow(clippy::needless_range_loop)] // `li` is also the line's key below
        for li in bs..be {
            let line = lines[li].clone();
            let force_unsnapped = !line.is_empty() && is_small_text_line(&b, &line);
            let mut prev: Option<usize> = None;
            for (bi, &id) in line.iter().enumerate() {
                b[id].force_unsnapped = force_unsnapped;
                let space_threshold = 2.0;
                match prev {
                    Some(p) if b[id].x - (b[p].x + b[p].w) > space_threshold => {
                        let x_delta = b[id].x - (b[p].x + b[p].w);
                        let prev_char_width = b[p].w / b[p].str_len;
                        b[id].should_space = Some(1.0);
                        if x_delta > prev_char_width * 2.0 {
                            let both_same_column = x_delta < page.width * 0.1;
                            if (!b[id].force_unsnapped && x_delta > prev_char_width * 8.0)
                                || b[id].snap == Some(Snap::Left)
                                || b[p].snap == Some(Snap::Right)
                                || (b[id].snap.is_some() && b[p].snap.is_some())
                            {
                                b[id].should_space = Some(if both_same_column { FLOATING_SPACES } else { COLUMN_SPACES });
                            } else {
                                b[id].should_space = Some(if both_same_column { 1.0 } else { FLOATING_SPACES });
                            }
                        }
                    }
                    _ => b[id].should_space = Some(0.0),
                }
                prev = Some(id);
                match b[id].snap {
                    None => push_unique(&mut floating_set, js::round(b[id].x)),
                    Some(Snap::Left) => left_snap.push((id, li, bi)),
                    Some(Snap::Right) => right_snap.push((id, li, bi)),
                    Some(Snap::Center) => center_snap.push((id, li, bi)),
                }
            }
        }
        let mut snap_floating = floating_set;
        js::sort_by(&mut snap_floating, |a, c| a - c);
        js::sort_by(&mut snap_center, |a, c| a - c);
        js::sort_by(&mut snap_right, |a, c| a - c);
        js::sort_by(&mut snap_left, |a, c| a - c);

        // Per-line flowing detection.
        let mut flowing: Vec<bool> = vec![false; lines.len() + 1];
        {
            let mut block_min_x = f64::INFINITY;
            for line in &lines[bs..be] {
                if let Some(&first) = line.first() {
                    block_min_x = js::min(block_min_x, b[first].x);
                }
            }
            if block_min_x == f64::INFINITY {
                block_min_x = 0.0;
            }
            let gap_threshold = median_width * FLOWING_COLUMN_GAP_MULTIPLIER;
            let mark = |li: usize, b: &mut Vec<B>, raw: &mut Vec<Option<String>>, flowing: &mut Vec<bool>| {
                if raw[li].as_deref().is_none_or(str::is_empty) {
                    raw[li] = Some(String::new());
                }
                raw[li] = Some(render_flowing(b, &lines[li], block_min_x, median_width));
                flowing[li] = true;
            };
            #[allow(clippy::needless_range_loop)] // `li` also indexes `raw` / `flowing` through `mark`
            for li in bs..be {
                let line = &lines[li];
                if line.len() < FLOWING_MIN_LINE_ITEMS {
                    continue;
                }
                let last = line[line.len() - 1];
                let span = b[last].x + b[last].w - b[line[0]].x;
                if span > page.width * FLOWING_WIDE_LINE_RATIO && line_max_gap(&b, line) < gap_threshold {
                    mark(li, &mut b, &mut raw, &mut flowing);
                }
            }
            for li in bs..be {
                if flowing[li] || lines[li].is_empty() {
                    continue;
                }
                if li > 0 && flowing[li - 1] && line_max_gap(&b, &lines[li]) < gap_threshold {
                    mark(li, &mut b, &mut raw, &mut flowing);
                }
            }
            for li in (bs..be).rev() {
                if flowing[li] || lines[li].is_empty() {
                    continue;
                }
                if flowing[li + 1] && line_max_gap(&b, &lines[li]) < gap_threshold {
                    mark(li, &mut b, &mut raw, &mut flowing);
                }
            }
        }

        let mut maps = SnapMaps { left: snap_left, right: snap_right, floating: snap_floating };
        let mut center = snap_center;
        let mut fwd = Fwd { left: &mut fwd_left, right: &mut fwd_right, floating: &mut fwd_floating };

        while has_changed || !maps.right.is_empty() || !maps.left.is_empty() || !center.is_empty() {
            has_changed = false;
            for li in bs..be {
                if raw[li].as_deref().is_none_or(str::is_empty) {
                    raw[li] = Some(String::new());
                }
                let line = lines[li].clone();
                for (bi, &id) in line.iter().enumerate() {
                    if b[id].rendered {
                        continue;
                    }
                    if !b[id].force_unsnapped {
                        if b[id].snap.is_some() {
                            continue;
                        }
                        if maps.left.first().is_some_and(|&a| a < b[id].x)
                            || maps.right.first().is_some_and(|&a| a < b[id].x)
                            || center.first().is_some_and(|&a| a < js::round(b[id].x + b[id].w / 2.0))
                        {
                            continue;
                        }
                    }
                    if !can_render(&b, &line, id) {
                        break;
                    }
                    let mut target = js::min(js::round(b[id].x / median_width), COLUMN_SPACES);
                    let mut last_snap_left = 0.0;
                    for key in fwd.left.keys() {
                        if js::parse_float(&key) <= b[id].x {
                            let v = fwd.left.get(&key).copied().unwrap_or(f64::NAN);
                            if v > last_snap_left {
                                last_snap_left = v;
                            }
                        }
                    }
                    let cur = raw[li].take().unwrap_or_default();
                    let trim_len = js::len16f(js::trim_end(&cur));
                    let line_max = js::max(last_snap_left, trim_len + b[id].space());
                    if target < line_max {
                        target = line_max;
                    }
                    if !b[id].force_unsnapped
                        && let Some(&fa) = fwd.floating.get(&js::num_key(js::round(b[id].x)))
                        && fa != 0.0
                        && !fa.is_nan()
                        && target < fa
                    {
                        let adjusted = js::min(fa, target + 4.0);
                        if adjusted > target {
                            target = adjusted;
                        }
                    }
                    let mut s = js::trim_end(&cur).to_owned();
                    if target > js::len16f(&s) {
                        s.push_str(&js::spaces(target - js::len16f(&s)));
                    }
                    s.push_str(&b[id].s);
                    b[id].rendered = true;
                    has_changed = true;
                    let next = line.get(bi + 1).copied();
                    let len = js::len16f(&s);
                    raw[li] = Some(s);
                    if !b[id].force_unsnapped {
                        update_forward(&b, id, next, &maps, &mut fwd, len);
                    }
                }
            }

            let left_first = maps.left.first().copied();
            let right_first = maps.right.first().copied();
            let center_first = center.first().copied();
            if let Some(l0) = left_first
                && right_first.is_none_or(|r| l0 <= r)
                && center_first.is_none_or(|c| l0 <= c)
            {
                let this_turn: Vec<(usize, usize, usize)> = left_snap
                    .iter()
                    .copied()
                    .filter(|&(id, li, _)| b[id].left_anchor.as_deref().is_some_and(|a| js::parse_float(a) == l0) && !flowing[li])
                    .collect();
                has_changed = true;
                if this_turn.is_empty() {
                    maps.left.remove(0);
                    continue;
                }
                let mut target = js::min(js::round(l0 / median_width), COLUMN_SPACES);
                let line_max = js::max_of(this_turn.iter().map(|&(id, li, _)| {
                    let r = raw[li].as_deref().unwrap_or("");
                    let mut space_end = 0.0;
                    if !r.ends_with(' ') {
                        space_end = b[id].space();
                    }
                    if b[id].space() > 1.0 {
                        let trailing = js::len16f(r) - js::len16f(js::trim_end(r));
                        if trailing < b[id].space() {
                            space_end = b[id].space() - trailing;
                        }
                    }
                    js::len16f(r) + space_end + 1.0
                }));
                if target < line_max {
                    target = line_max;
                }
                if let Some(&fv) = fwd.left.get(&js::num_key(l0))
                    && fv != 0.0
                    && !fv.is_nan()
                    && target < fv
                {
                    target = fv;
                }
                fwd.left.set(js::num_key(l0), target);
                for &(id, li, bi) in &this_turn {
                    if flowing[li] {
                        continue;
                    }
                    let mut s = raw[li].take().unwrap_or_default();
                    if target > js::len16f(&s) {
                        s.push_str(&js::spaces(target - js::len16f(&s)));
                    }
                    s.push_str(&b[id].s);
                    b[id].rendered = true;
                    let len = js::len16f(&s);
                    raw[li] = Some(s);
                    let next = lines[li].get(bi + 1).copied();
                    update_forward(&b, id, next, &maps, &mut fwd, len);
                }
                pad_block(&mut raw, &flowing, bs, be, target);
                maps.left.remove(0);
            } else if let Some(r0) = right_first
                && left_first.is_none_or(|l| r0 <= l)
                && center_first.is_none_or(|c| r0 <= c)
            {
                has_changed = true;
                let this_turn: Vec<(usize, usize, usize)> = right_snap
                    .iter()
                    .copied()
                    .filter(|&(id, li, _)| b[id].right_anchor.as_deref().is_some_and(|a| js::parse_float(a) == r0) && !flowing[li])
                    .collect();
                if this_turn.is_empty() {
                    maps.right.remove(0);
                    continue;
                }
                let mut target = js::min(js::round(r0 / median_width), COLUMN_SPACES);
                let line_max = js::max_of(this_turn.iter().map(|&(id, li, _)| {
                    let mut last_snap_left: f64 = 0.0;
                    for key in fwd.left.keys() {
                        if js::parse_int(&key) <= b[id].x {
                            last_snap_left = js::max(last_snap_left, fwd.left.get(&key).copied().unwrap_or(f64::NAN));
                        }
                    }
                    let r = raw[li].as_deref().unwrap_or("");
                    js::max(last_snap_left, js::len16f(js::trim_end(r)) + b[id].space()) + b[id].str_len
                }));
                if target < line_max {
                    target = line_max;
                }
                if let Some(&fv) = fwd.right.get(&js::num_key(r0))
                    && fv != 0.0
                    && !fv.is_nan()
                    && target < fv
                {
                    target = fv;
                }
                fwd.right.set(js::num_key(r0), target);
                for &(id, li, bi) in &this_turn {
                    if flowing[li] {
                        continue;
                    }
                    let mut s = js::trim_end(raw[li].as_deref().unwrap_or("")).to_owned();
                    if target > js::len16f(&s) + b[id].str_len {
                        s.push_str(&js::spaces(target - js::len16f(&s) - b[id].str_len));
                    }
                    s.push_str(&b[id].s);
                    b[id].rendered = true;
                    let len = js::len16f(&s);
                    raw[li] = Some(s);
                    let next = lines[li].get(bi + 1).copied();
                    update_forward(&b, id, next, &maps, &mut fwd, len);
                }
                pad_block(&mut raw, &flowing, bs, be, target);
                maps.right.remove(0);
            } else if let Some(c0) = center_first
                && left_first.is_none_or(|l| c0 <= l)
                && right_first.is_none_or(|r| c0 <= r)
            {
                has_changed = true;
                let this_turn: Vec<(usize, usize, usize)> = center_snap
                    .iter()
                    .copied()
                    .filter(|&(id, li, _)| b[id].center_anchor.as_deref().is_some_and(|a| js::parse_float(a) == c0) && !flowing[li])
                    .collect();
                if this_turn.is_empty() {
                    center.remove(0);
                    continue;
                }
                let mut target = js::min(js::round(c0 / median_width), COLUMN_SPACES);
                let line_max = js::max_of(this_turn.iter().map(|&(id, li, _)| {
                    let r = raw[li].as_deref().unwrap_or("");
                    let mut space_end = 0.0;
                    if !r.ends_with(' ') {
                        space_end = b[id].space();
                    }
                    if b[id].space() > 1.0 {
                        let trailing = js::len16f(r) - js::len16f(js::trim_end(r));
                        if trailing < b[id].space() {
                            space_end = b[id].space() - trailing;
                        }
                    }
                    js::len16f(r) + js::round(b[id].str_len / 2.0) + space_end
                }));
                if target < line_max {
                    target = line_max;
                }
                if let Some(&fv) = fwd_center.get(&js::num_key(c0))
                    && fv != 0.0
                    && !fv.is_nan()
                    && target < fv
                {
                    target = fv;
                }
                fwd_center.set(js::num_key(c0), target);
                for &(id, li, _) in &this_turn {
                    if flowing[li] {
                        continue;
                    }
                    let mut s = raw[li].take().unwrap_or_default();
                    let half = js::round(b[id].str_len / 2.0);
                    if target > js::len16f(&s) + half {
                        s.push_str(&js::spaces(target - js::len16f(&s) - half));
                    }
                    s.push_str(&b[id].s);
                    b[id].rendered = true;
                    raw[li] = Some(s);
                }
                center.remove(0);
            }
        }
    }

    // fixSparseBlocks
    for &(bs, be) in &blocks {
        let mut total = 0usize;
        let mut ws = 0usize;
        for line in raw.iter_mut().take(be).skip(bs) {
            let Some(s) = line.as_mut() else { continue };
            if s.is_empty() {
                continue;
            }
            *s = js::trim_end(s).to_owned();
            if s.is_empty() {
                continue;
            }
            total += js::len16(s);
            ws += s.chars().filter(|&c| js::is_space(c)).map(char::len_utf16).sum::<usize>();
        }
        #[allow(clippy::cast_precision_loss)]
        if total >= 500 && ws as f64 / total as f64 > 0.8 {
            for line in raw.iter_mut().take(be).skip(bs) {
                if let Some(s) = line.as_mut()
                    && !s.is_empty()
                {
                    *s = collapse_runs(s);
                }
            }
        }
    }
    // `rawLines` is a sparse JS array: holes join as "", trailing holes vanish.
    while raw.last().is_some_and(Option::is_none) {
        raw.pop();
    }
    raw.into_iter().map(Option::unwrap_or_default).collect::<Vec<_>>().join("\n")
}

/// `line.replace(/\s{4,}/g, "  ")`.
fn collapse_runs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    let mut n = 0;
    let flush = |out: &mut String, run: &mut String, n: &mut usize| {
        if *n >= 4 {
            out.push_str("  ");
        } else {
            out.push_str(run);
        }
        run.clear();
        *n = 0;
    };
    for c in s.chars() {
        if js::is_space(c) {
            run.push(c);
            n += c.len_utf16();
        } else {
            flush(&mut out, &mut run, &mut n);
            out.push(c);
        }
    }
    flush(&mut out, &mut run, &mut n);
    out
}

fn unique(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut out = Vec::new();
    for v in values {
        push_unique(&mut out, v);
    }
    out
}

/// `Set.add` (SameValueZero).
fn push_unique(set: &mut Vec<f64>, v: f64) {
    if !set.iter().any(|&x| x == v || (x.is_nan() && v.is_nan())) {
        set.push(v);
    }
}

fn pad_block(raw: &mut [Option<String>], flowing: &[bool], bs: usize, be: usize, target: f64) {
    for i in bs..be {
        if flowing[i] {
            continue;
        }
        let s = raw[i].get_or_insert_with(String::new);
        let len = js::len16f(s);
        if len < target {
            s.push_str(&js::spaces(target - len));
        }
    }
}

struct SnapMaps {
    left: Vec<f64>,
    right: Vec<f64>,
    floating: Vec<f64>,
}

struct Fwd<'a> {
    left: &'a mut js::Obj<f64>,
    right: &'a mut js::Obj<f64>,
    floating: &'a mut js::Obj<f64>,
}

fn update_forward(b: &[B], id: usize, next: Option<usize>, maps: &SnapMaps, fwd: &mut Fwd<'_>, line_len: f64) {
    let right_bound = b[id].x + b[id].w;
    let mut target = line_len;
    if let Some(n) = next
        && b[n].space() > 0.0
    {
        target += b[n].space();
    }
    update_bound(&maps.left, fwd.left, right_bound, target);
    update_bound(&maps.right, fwd.right, right_bound, target);
    update_bound(&maps.floating, fwd.floating, right_bound, target);
}

fn update_bound(snap_map: &[f64], fwd: &mut js::Obj<f64>, right_bound: f64, target: f64) {
    let falsy = |v: Option<&f64>| v.is_none_or(|&x| x == 0.0 || x.is_nan());
    for i in (0..snap_map.len()).rev() {
        let anchor = snap_map[i];
        if right_bound <= anchor {
            let key = js::num_key(anchor);
            let cur = fwd.get(&key);
            if falsy(cur) || cur.is_some_and(|&c| target > c) {
                fwd.set(key, target);
            }
            for j in (0..i).rev() {
                let nearby = snap_map[j];
                if anchor - nearby > 2.0 {
                    break;
                }
                let key = js::num_key(nearby);
                let cur = fwd.get(&key);
                if falsy(cur) || cur.is_some_and(|&c| target > c) {
                    fwd.set(key, target);
                }
            }
        } else {
            return;
        }
    }
}

fn can_render(b: &[B], line: &Line, id: usize) -> bool {
    for &item in line {
        if item == id {
            return true;
        }
        if !b[item].rendered {
            return false;
        }
    }
    false
}

fn line_max_gap(b: &[B], line: &Line) -> f64 {
    let mut max_gap = 0.0;
    for w in line.windows(2) {
        let gap = b[w[1]].x - (b[w[0]].x + b[w[0]].w);
        if gap > max_gap {
            max_gap = gap;
        }
    }
    max_gap
}

fn render_flowing(b: &mut [B], line: &Line, min_x: f64, median_width: f64) -> String {
    let indent = js::min(js::max(js::round((b[line[0]].x - min_x) / median_width), 0.0), FLOWING_MAX_INDENT);
    let mut out = js::spaces(indent);
    for (i, &id) in line.iter().enumerate() {
        if i > 0 {
            let p = line[i - 1];
            let gap = b[id].x - (b[p].x + b[p].w);
            let threshold = js::max(b[id].h * FLOWING_SPACE_HEIGHT_RATIO, FLOWING_SPACE_MIN_THRESHOLD);
            if gap > threshold && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        out.push_str(&b[id].s);
        b[id].rendered = true;
    }
    out
}

fn is_flowing_block(b: &[B], lines: &[Line], al: &Anchors, ar: &Anchors, ac: &Anchors, page_width: f64) -> bool {
    if al.len() + ar.len() + ac.len() > FLOWING_MAX_TOTAL_ANCHORS || al.len() > FLOWING_MAX_LEFT_ANCHORS {
        return false;
    }
    let mut non_empty = 0usize;
    let mut wide = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        non_empty += 1;
        let last = line[line.len() - 1];
        if b[last].x + b[last].w - b[line[0]].x > page_width * FLOWING_WIDE_LINE_RATIO {
            wide += 1;
        }
    }
    if non_empty < FLOWING_MIN_LINES {
        return false;
    }
    #[allow(clippy::cast_precision_loss)]
    let ratio = wide as f64 / non_empty as f64;
    ratio > FLOWING_WIDE_LINE_THRESHOLD
}

/// `extractAnchorsPointsFromLines`.
#[allow(clippy::too_many_lines)]
fn extract_anchors(b: &mut [B], lines: &[Line], page_height: f64) -> (Anchors, Anchors, Anchors) {
    let mut left = Anchors::new();
    let mut right = Anchors::new();
    let mut center = Anchors::new();
    for line in lines {
        for &id in line {
            left.entry(js::num_key(round_anchor(b[id].x))).push(id);
            right.entry(js::num_key(round_anchor(b[id].x + b[id].w))).push(id);
            center.entry(js::num_key(js::round(b[id].x + b[id].w / 2.0))).push(id);
        }
    }
    group(&mut left);
    group(&mut right);
    group(&mut center);
    delta_min(b, &mut right, page_height * 0.17);
    delta_min(b, &mut left, page_height * 0.2);
    delta_min(b, &mut center, page_height * 0.05);
    intercept(b, &mut right, lines);
    intercept(b, &mut left, lines);
    intercept(b, &mut center, lines);

    // tryAlignFloating(anchorLeft, 2, x, roundAnchor(x))
    let survived = |b: &[B], id: usize, l: &Anchors, r: &Anchors, c: &Anchors| {
        l.contains(&js::num_key(round_anchor(b[id].x)))
            || r.contains(&js::num_key(round_anchor(b[id].x + b[id].w)))
            || c.contains(&js::num_key(js::round(b[id].x + b[id].w / 2.0)))
    };
    for li in 0..lines.len() {
        for &id in &lines[li] {
            if survived(b, id, &left, &right, &center) {
                continue;
            }
            let mut cands: Vec<&Line> = Vec::new();
            if li > 0 {
                cands.push(&lines[li - 1]);
            }
            if li + 1 < lines.len() {
                cands.push(&lines[li + 1]);
            }
            let mut candidate = String::new();
            let mut prev_diff = 3.0;
            for cl in cands {
                for &cid in cl {
                    let val = round_anchor(b[cid].x);
                    if !left.contains(&js::num_key(val)) {
                        continue;
                    }
                    let diff = (val - b[id].x).abs();
                    if diff <= 2.0 && diff < prev_diff {
                        candidate = js::num_key(val);
                        prev_diff = diff;
                    }
                }
            }
            if candidate.is_empty() {
                continue;
            }
            let key = js::num_key(js::parse_float(&candidate));
            if let Some(list) = left.get_mut(&key)
                && !list.contains(&id)
            {
                list.push(id);
            }
        }
    }

    for coll in [&mut left, &mut right, &mut center] {
        for key in coll.keys() {
            if let Some(list) = coll.get_mut(&key) {
                js::sort_by(list, |&a, &c| b[a].y - b[c].y);
            }
        }
    }

    let mut duplicates: Vec<usize> = Vec::new();
    for key in left.keys() {
        for &id in left.get(&key).into_iter().flatten() {
            b[id].snap = Some(Snap::Left);
            b[id].left_anchor = Some(key.clone());
        }
    }
    for key in right.keys() {
        for &id in right.get(&key).into_iter().flatten() {
            if b[id].snap.is_some() {
                b[id].is_dup = true;
                duplicates.push(id);
            }
            b[id].snap = Some(Snap::Right);
            b[id].right_anchor = Some(key.clone());
        }
    }
    for key in center.keys() {
        for &id in center.get(&key).into_iter().flatten() {
            if b[id].snap.is_some() && !b[id].is_dup {
                b[id].is_dup = true;
                duplicates.push(id);
            }
            b[id].snap = Some(Snap::Center);
            b[id].center_anchor = Some(key.clone());
        }
    }

    let count = |coll: &Anchors, a: &Option<String>| -> usize {
        a.as_ref().map_or(0, |k| coll.get(&js::num_key(js::parse_float(k))).map_or(0, Vec::len))
    };
    let remove = |coll: &mut Anchors, a: &Option<String>, id: usize| -> bool {
        if let Some(k) = a
            && let Some(list) = coll.get_mut(&js::num_key(js::parse_float(k)))
            && let Some(pos) = list.iter().position(|&x| x == id)
        {
            list.remove(pos);
            return true;
        }
        false
    };

    let mut changed = true;
    while changed && !duplicates.is_empty() {
        changed = false;
        let mut i = duplicates.len();
        while i > 0 {
            i -= 1;
            let id = duplicates[i];
            let (lc, rc, cc) = (count(&left, &b[id].left_anchor), count(&right, &b[id].right_anchor), count(&center, &b[id].center_anchor));
            if lc >= rc && lc >= cc {
                b[id].snap = Some(Snap::Left);
                let ra = b[id].right_anchor.clone();
                let ca = b[id].center_anchor.clone();
                changed |= remove(&mut right, &ra, id);
                changed |= remove(&mut center, &ca, id);
                duplicates.remove(i);
            }
        }
    }
    changed = true;
    while changed && !duplicates.is_empty() {
        changed = false;
        let mut i = duplicates.len();
        while i > 0 {
            i -= 1;
            let id = duplicates[i];
            let (lc, rc, cc) = (count(&left, &b[id].left_anchor), count(&right, &b[id].right_anchor), count(&center, &b[id].center_anchor));
            if rc >= lc && rc >= cc {
                b[id].snap = Some(Snap::Right);
                let la = b[id].left_anchor.clone();
                let ca = b[id].center_anchor.clone();
                changed |= remove(&mut left, &la, id);
                changed |= remove(&mut center, &ca, id);
                duplicates.remove(i);
            }
        }
    }
    for &id in &duplicates {
        b[id].snap = Some(Snap::Center);
        let la = b[id].left_anchor.clone();
        let ra = b[id].right_anchor.clone();
        remove(&mut left, &la, id);
        remove(&mut right, &ra, id);
    }

    for coll in [&mut left, &mut right, &mut center] {
        for key in coll.keys() {
            let list = coll.get(&key).cloned().unwrap_or_default();
            if list.len() < 2 {
                if let Some(&first) = list.first() {
                    b[first].snap = None;
                }
                coll.remove(&key);
            }
        }
    }
    (left, right, center)
}

fn group(coll: &mut Anchors) {
    let mut sorted: Vec<f64> = coll.keys().iter().map(|k| js::parse_float(k)).collect();
    js::sort_by(&mut sorted, |a, b| a - b);
    for i in 0..sorted.len() {
        let anchor = sorted[i];
        let ka = js::num_key(anchor);
        if !coll.contains(&ka) {
            continue;
        }
        for &next in &sorted[i + 1..] {
            let kn = js::num_key(next);
            if !coll.contains(&kn) {
                continue;
            }
            if next - anchor > 2.0 {
                break;
            }
            let la = coll.get(&ka).map_or(0, Vec::len);
            let ln = coll.get(&kn).map_or(0, Vec::len);
            if ln > la {
                let moved = coll.remove(&ka).unwrap_or_default();
                if let Some(list) = coll.get_mut(&kn) {
                    list.extend(moved);
                }
                break;
            }
            let moved = coll.remove(&kn).unwrap_or_default();
            if let Some(list) = coll.get_mut(&ka) {
                list.extend(moved);
            }
        }
    }
}

fn delta_min(b: &[B], coll: &mut Anchors, max_delta: f64) {
    for key in coll.keys() {
        let Some(list) = coll.get_mut(&key) else { continue };
        let mut i: isize = 0;
        #[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss)]
        while (i as usize) < list.len() {
            let u = i as usize;
            let mut keep = false;
            if u > 0 && b[list[u]].y - b[list[u - 1]].y < max_delta {
                keep = true;
            }
            if u + 1 < list.len() && b[list[u + 1]].y - b[list[u]].y < max_delta {
                keep = true;
            }
            if !keep {
                list.remove(u);
                i -= 1;
            }
            i += 1;
        }
    }
}

fn intercept(b: &[B], coll: &mut Anchors, lines: &[Line]) {
    for key in coll.keys() {
        let Some(list) = coll.get(&key) else { continue };
        let pos = js::parse_int(&key);
        let mut keep = false;
        for i in 1..list.len() {
            let (a1, a2) = (list[i - 1], list[i]);
            let mut hit = false;
            for line in lines {
                if !line.is_empty() && b[line[0]].y > b[a1].y && b[line[0]].y < b[a2].y {
                    if line.iter().any(|&it| b[it].x < pos && b[it].x + b[it].w > pos) {
                        hit = true;
                    }
                    if hit {
                        break;
                    }
                }
            }
            if !hit {
                keep = true;
                break;
            }
        }
        if !keep {
            coll.remove(&key);
        }
    }
}

/// `handleRotationReadingOrder`.
#[allow(clippy::too_many_lines)]
fn handle_rotation(b: &mut [B], boxes: &mut [usize], page_height: f64) {
    if !boxes.iter().any(|&i| b[i].r != 0.0) {
        return;
    }
    let mut by_rot: js::Obj<Vec<usize>> = js::Obj::new();
    for &id in boxes.iter() {
        by_rot.entry(js::num_key(b[id].r)).push(id);
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for key in by_rot.keys() {
        let mut g = by_rot.get(&key).cloned().unwrap_or_default();
        js::sort_by(&mut g, |&x, &y| b[x].y - b[y].y);
        groups.push(g);
    }
    let min_x = |b: &[B], g: &Vec<usize>| js::min_of(g.iter().map(|&i| b[i].x));
    {
        let snapshot: Vec<B> = b.to_vec();
        js::sort_by(&mut groups, |g1, g2| min_x(&snapshot, g1) - min_x(&snapshot, g2));
    }
    for index in 0..groups.len() {
        let group = groups[index].clone();
        let r0 = b[group[0]].r;
        if r0 != 90.0 && r0 != 270.0 {
            continue;
        }
        let mut global_overlap = false;
        for &o in boxes.iter() {
            if b[o].r != r0 {
                let ob = &b[o];
                if group.iter().any(|&g| {
                    let gb = &b[g];
                    gb.x >= ob.x && gb.x <= ob.x + ob.w && gb.y < ob.y + ob.h && gb.y + gb.h > ob.y && ob.r != gb.r
                }) {
                    global_overlap = true;
                }
            }
        }
        if global_overlap {
            for &g in &group {
                if b[g].d != 0.0 && !b[g].d.is_nan() {
                    b[g].y += b[g].d;
                    b[g].d = 0.0;
                }
                b[g].r = 0.0;
                b[g].rotated = true;
            }
            continue;
        }
        let group_max_x = js::max_of(group.iter().map(|&i| b[i].x + b[i].w));
        let mut delta_y = 0.0;
        if index != 0 {
            let prev_max_y = js::max_of(groups[index - 1].iter().map(|&i| b[i].y + b[i].h));
            delta_y = prev_max_y + page_height;
        }
        if r0 == 90.0 {
            for &g in &group {
                let (nx, ny, nw, nh) = (js::round(b[g].y), b[g].x + delta_y, b[g].h, b[g].w);
                let bb = &mut b[g];
                bb.x = nx;
                bb.y = ny;
                bb.w = nw;
                bb.h = nh;
                bb.r = 0.0;
                bb.rotated = true;
            }
        }
        if r0 == 270.0 {
            let max_y = js::max_of(group.iter().map(|&i| b[i].y + b[i].h));
            for &g in &group {
                let (nx, ny, nw, nh) = (js::round(max_y - b[g].y - b[g].h), b[g].x + delta_y, b[g].h, b[g].w);
                let bb = &mut b[g];
                bb.x = nx;
                bb.y = ny;
                bb.w = nw;
                bb.h = nh;
                bb.r = 0.0;
                bb.rotated = true;
            }
        }
        let global_delta = delta_y + group_max_x + page_height;
        for other in groups.iter().skip(index + 1) {
            for &o in other {
                if b[o].r == 90.0 || b[o].r == 270.0 {
                    let d = if b[o].d != 0.0 && !b[o].d.is_nan() { b[o].d } else { 0.0 };
                    b[o].d = d + global_delta;
                    continue;
                }
                b[o].y += global_delta;
            }
        }
    }
    js::sort_by(boxes, |&x, &y| b[x].y - b[y].y);
    for group in &mut groups {
        if b[group[0]].r == 180.0 {
            js::sort_by(group, |&x, &y| b[x].x - b[y].x);
            for &g in group.iter() {
                let bb = &mut b[g];
                bb.x = js::round(bb.ry);
                bb.y = bb.rx;
                bb.r = 0.0;
                bb.rotated = true;
            }
        }
    }
}

fn str_to_sub(s: &str) -> String {
    const MAP: &[(char, char)] = &[
        ('0', '₀'), ('1', '₁'), ('2', '₂'), ('3', '₃'), ('4', '₄'), ('5', '₅'), ('6', '₆'), ('7', '₇'), ('8', '₈'), ('9', '₉'),
        ('+', '₊'), ('-', '₋'), ('a', 'ₐ'), ('e', 'ₑ'), ('o', 'ₒ'), ('x', 'ₓ'), ('ə', 'ₔ'), ('h', 'ₕ'), ('k', 'ₖ'), ('l', 'ₗ'),
        ('m', 'ₘ'), ('n', 'ₙ'), ('p', 'ₚ'), ('r', 'ᵣ'), ('s', 'ₛ'), ('t', 'ₜ'),
    ];
    map_all(s, MAP)
}

fn str_to_sup(s: &str) -> String {
    const MAP: &[(char, char)] = &[
        ('0', '⁰'), ('1', '¹'), ('2', '²'), ('3', '³'), ('4', '⁴'), ('5', '⁵'), ('6', '⁶'), ('7', '⁷'), ('8', '⁸'), ('9', '⁹'),
        ('+', '⁺'), ('-', '⁻'), ('a', 'ᵃ'), ('b', 'ᵇ'), ('c', 'ᶜ'), ('d', 'ᵈ'), ('e', 'ᵉ'), ('f', 'ᶠ'), ('g', 'ᵍ'), ('h', 'ʰ'),
        ('i', 'ⁱ'), ('j', 'ʲ'), ('k', 'ᵏ'), ('l', 'ˡ'), ('m', 'ᵐ'), ('n', 'ⁿ'), ('o', 'ᵒ'), ('p', 'ᵖ'), ('r', 'ʳ'), ('s', 'ˢ'),
        ('t', 'ᵗ'), ('u', 'ᵘ'), ('v', 'ᵛ'), ('w', 'ʷ'), ('x', 'ˣ'), ('y', 'ʸ'), ('z', 'ᶻ'), ('A', 'ᴬ'), ('B', 'ᴮ'), ('D', 'ᴰ'),
        ('E', 'ᴱ'), ('G', 'ᴳ'), ('H', 'ᴴ'), ('I', 'ᴵ'), ('J', 'ᴶ'), ('K', 'ᴷ'), ('L', 'ᴸ'), ('M', 'ᴹ'), ('N', 'ᴺ'), ('O', 'ᴼ'),
        ('P', 'ᴾ'), ('R', 'ᴿ'), ('T', 'ᵀ'), ('U', 'ᵁ'), ('V', 'ⱽ'), ('W', 'ᵂ'),
    ];
    map_all(s, MAP)
}

/// Map every UTF-16 unit, or return the input unchanged if one has no mapping.
fn map_all(s: &str, map: &[(char, char)]) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match map.iter().find(|(k, _)| *k == c) {
            Some((_, v)) => out.push(*v),
            None => return s.to_owned(),
        }
    }
    out
}

fn looks_like_table_number(s: &str) -> bool {
    // /^[$]?-?[\d,]+\.?\d*%?$/ on the trimmed string, length >= 2.
    let t = js::trim(s);
    if js::len16(t) < 2 {
        return false;
    }
    let mut rest = t.strip_prefix('$').unwrap_or(t);
    rest = rest.strip_prefix('-').unwrap_or(rest);
    let n = rest.find(|c: char| !(c.is_ascii_digit() || c == ',')).unwrap_or(rest.len());
    if n == 0 {
        return false;
    }
    rest = &rest[n..];
    rest = rest.strip_prefix('.').unwrap_or(rest);
    rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    rest = rest.strip_prefix('%').unwrap_or(rest);
    rest.is_empty()
}

fn is_margin_number(s: &str) -> bool {
    // /^\d{1,2}[O]?$/
    let t = js::trim(s);
    let body = t.strip_suffix('O').unwrap_or(t);
    (1..=2).contains(&body.len()) && body.bytes().all(|c| c.is_ascii_digit())
}

fn merge_rect(a: &B, c: &B) -> Rect {
    let (ar, cr) = (a.rect(), c.rect());
    let left = js::min(ar.x, cr.x);
    let top = js::min(ar.y, cr.y);
    let right = js::max(ar.x + ar.w, cr.x + cr.w);
    let bottom = js::max(ar.y + ar.h, cr.y + cr.h);
    Rect { x: left, y: top, w: right - left, h: bottom - top }
}

/// `bboxToLine`.
#[allow(clippy::too_many_lines)]
fn bbox_to_line(b: &mut [B], mut boxes: Vec<usize>, median_width: f64, median_height: f64, page_width: f64) -> Vec<Line> {
    let y_tol = js::max(median_height * 0.5, 5.0);
    if page_width != 0.0 && !page_width.is_nan() {
        let mid = page_width * 0.5;
        for &id in &boxes {
            let c = b[id].x + b[id].w / 2.0;
            if c > mid - 5.0 && c < mid + 20.0 && is_margin_number(&b[id].s) && b[id].w < 15.0 {
                b[id].margin = true;
            }
        }
    }
    js::sort_by(&mut boxes, |&p, &q| if (b[p].y - b[q].y).abs() < y_tol { b[p].x - b[q].x } else { b[p].y - b[q].y });

    let mut i = 1;
    while i < boxes.len() {
        let (p, c) = (boxes[i - 1], boxes[i]);
        let can = b[c].y == b[p].y && b[c].h == b[p].h && {
            let dx = b[c].x - b[p].x - b[p].raw_w();
            (dx < 0.0 && dx > -1.0) || (0.0..0.1).contains(&dx)
        };
        if can {
            let merged = merge_rect(&b[p], &b[c]);
            let (cx, cw, cs, cl) = (b[c].x, b[c].w, b[c].s.clone(), b[c].str_len);
            let pb = &mut b[p];
            pb.w = cx + cw - pb.x;
            pb.s.push_str(&cs);
            pb.str_len += cl;
            pb.page_bbox = Some(merged);
            boxes.remove(i);
        } else {
            i += 1;
        }
    }

    let mut lines: Vec<Line> = Vec::new();
    let mut current: Line = Vec::new();
    let mut first = true;
    for &id in &boxes {
        if first {
            current.push(id);
            first = false;
            continue;
        }
        let line_min_y = js::min_of(current.iter().map(|&i| b[i].y));
        let line_max_y = js::max_of(current.iter().map(|&i| b[i].y + b[i].h));
        let mut collide = false;
        for &c in &current {
            let overlap = js::min(b[c].x + b[c].w, b[id].x + b[id].w) - js::max(b[c].x, b[id].x);
            let min_w = js::min(b[c].w, b[id].w);
            if overlap > js::max(median_width / 3.0, 5.0) && overlap > min_w * 0.5 {
                collide = true;
                break;
            }
        }
        let line_margin = current.iter().any(|&i| b[i].margin);
        let mismatch = line_margin != b[id].margin;
        let y_tolerance = if b[id].rotated { js::max(median_height * 2.0, 20.0) } else { 0.0 };
        let within = b[id].rotated && (b[id].y - line_min_y).abs() < y_tolerance;
        let mid = b[id].y + b[id].h * 0.5;
        if !collide && !mismatch && (within || (mid >= line_min_y && mid <= line_max_y) || (b[id].y >= line_min_y && b[id].y <= line_max_y)) {
            current.push(id);
        } else {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            current = vec![id];
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    for line in &mut lines {
        js::sort_by(line, |&p, &q| b[p].x - b[q].x);
    }
    js::sort_by(&mut lines, |l1, l2| b[l1[0]].y - b[l2[0]].y);

    // Merge words.
    for line in &mut lines {
        let mut i = 1;
        while i < line.len() {
            let (p, c) = (line[i - 1], line[i]);
            let both_numbers = looks_like_table_number(&b[p].s) && looks_like_table_number(&b[c].s);
            let rounded_gap = b[c].x - b[p].x - b[p].w;
            let raw_gap = b[c].x - b[p].x - b[p].raw_w();
            if !both_numbers && rounded_gap <= 1.0 && raw_gap <= 1.0 {
                if b[c].h != 0.0 && b[c].h < b[p].h * 0.7 {
                    if b[c].s.starts_with(' ') {
                        break;
                    }
                    b[c].s = if b[c].y > b[p].y + b[p].h * 0.2 { str_to_sub(&b[c].s) } else { str_to_sup(&b[c].s) };
                }
                let mut append = b[c].s.clone();
                let mut add_len = b[c].str_len;
                if rounded_gap < 0.0 {
                    let prev_cw = if b[p].str_len > 0.0 { b[p].w / b[p].str_len } else { 1.0 };
                    let cur_cw = if b[c].str_len > 0.0 { b[c].w / b[c].str_len } else { 1.0 };
                    let overlap = -rounded_gap;
                    let mut cands: Vec<f64> = Vec::new();
                    for v in [(overlap / prev_cw).floor(), (overlap / prev_cw).ceil(), (overlap / cur_cw).floor(), (overlap / cur_cw).ceil()] {
                        push_unique(&mut cands, v);
                    }
                    for n in cands {
                        if n > 0.0 && n < b[c].str_len && n <= b[p].str_len {
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let k = n as usize;
                            let ps = &b[p].s;
                            let plen = js::len16(ps);
                            let prev_end = js::slice_from16(ps, plen.saturating_sub(k)).to_lowercase();
                            let cs = &b[c].s;
                            let cur_start = cs[..js::byte_at16(cs, k)].to_lowercase();
                            if prev_end == cur_start {
                                append = js::slice_from16(cs, k).to_owned();
                                add_len = b[c].str_len - n;
                                break;
                            }
                        }
                    }
                }
                let merged = merge_rect(&b[p], &b[c]);
                let (cx, cw) = (b[c].x, b[c].w);
                let pb = &mut b[p];
                pb.w = cx + cw - pb.x;
                pb.s.push_str(&append);
                pb.str_len += add_len;
                pb.page_bbox = Some(merged);
                line.remove(i);
            } else if !both_numbers && b[c].x - b[p].x - b[p].w < b[p].w / b[p].str_len {
                let merged = merge_rect(&b[p], &b[c]);
                let (cx, cw, cs, cl) = (b[c].x, b[c].w, b[c].s.clone(), b[c].str_len);
                let pb = &mut b[p];
                pb.w = cx + cw - pb.x;
                if !pb.s.ends_with(' ') {
                    pb.s.push(' ');
                    pb.str_len += 1.0;
                }
                pb.s.push_str(&cs);
                pb.str_len += cl;
                pb.page_bbox = Some(merged);
                line.remove(i);
            } else {
                i += 1;
            }
        }
    }

    // Merge vertically overlapping lines without horizontal overlap.
    let mut i: usize = 1;
    while lines.len() > 1 && i < lines.len() - 1 {
        let (prev, cur) = (&lines[i - 1], &lines[i]);
        let p_min = js::min_of(prev.iter().map(|&x| b[x].y));
        let p_max = js::max_of(prev.iter().map(|&x| b[x].y + b[x].h));
        let c_min = js::min_of(cur.iter().map(|&x| b[x].y));
        let c_max = js::max_of(cur.iter().map(|&x| b[x].y + b[x].h));
        if p_max > c_min && p_min < c_max {
            let mut overlap = false;
            for &c in cur {
                for &p in prev {
                    if (b[c].x >= b[p].x && b[c].x <= b[p].x + b[p].w) || (b[p].x >= b[c].x && b[p].x <= b[c].x + b[c].w) {
                        overlap = true;
                        break;
                    }
                }
            }
            if !overlap {
                let cur = lines.remove(i);
                lines[i - 1].extend(cur);
                js::sort_by(&mut lines[i - 1], |&p, &q| b[p].x - b[q].x);
                continue;
            }
        }
        i += 1;
    }

    // Blank lines for vertical gaps.
    let mut i = 1;
    while i < lines.len() {
        let pm = line_metrics(b, &lines[i - 1], median_height);
        let cm = line_metrics(b, &lines[i], median_height);
        let y_delta = cm.0 - pm.1;
        let reference = js::max(median_height, js::min(pm.1 - pm.0, cm.1 - cm.0));
        if y_delta > reference {
            let blanks = js::round(y_delta / reference) - 1.0;
            let n = js::min(js::max(blanks, 1.0), 10.0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = n as usize;
            for _ in 0..n {
                lines.insert(i, Vec::new());
            }
            i += n;
        }
        i += 1;
    }
    lines
}

/// `getRepresentativeLineMetrics`: (top, bottom).
fn line_metrics(b: &[B], line: &Line, median_height: f64) -> (f64, f64) {
    let min_h = median_height * 0.5;
    let rep: Vec<usize> = line.iter().copied().filter(|&i| b[i].h >= min_h).collect();
    let items = if rep.is_empty() { line.clone() } else { rep };
    (js::min_of(items.iter().map(|&i| b[i].y)), js::max_of(items.iter().map(|&i| b[i].y + b[i].h)))
}
