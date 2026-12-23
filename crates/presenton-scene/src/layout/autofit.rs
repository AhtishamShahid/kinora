//! Port of the deck runtime's text autofit (`fitTemplateV2HtmlText`, from upstream's
//! `text-autofit.ts`), run against the native layout. DOM side effects (the `data-presenton-*`
//! attributes and the inline style writes) are reproduced because the snapshot records them.

use super::engine::{Avail, Engine, Lu, to_px};
use super::snapshot::js_num;

/// `readPx`: a `px` inline value as a number.
fn read_px(v: Option<&str>) -> Option<f64> {
    let v = v?;
    if !v.ends_with("px") {
        return None;
    }
    let n: f64 = v.trim_end_matches("px").trim().parse().ok()?;
    n.is_finite().then_some(n)
}

/// The inline declaration of `prop` on element `i` (overrides first).
fn inline_value(e: &Engine<'_>, i: usize, prop: &str) -> Option<String> {
    if let Some(o) = e.overrides.get(&i)
        && let Some((_, v)) = o.iter().rev().find(|(k, _)| k == prop)
    {
        return Some(v.clone());
    }
    let style = e.dom.element(i)?.attr("style")?;
    super::css::parse_declarations(style).into_iter().rev().find(|d| d.name == prop).map(|d| {
        // CSSOM serialises the number as parsed.
        normalize_px(&d.value)
    })
}

fn normalize_px(v: &str) -> String {
    match v.strip_suffix("px").and_then(|n| n.trim().parse::<f64>().ok()) {
        Some(n) => format!("{}px", js_num(n)),
        None => v.to_owned(),
    }
}

/// Pixel-snapped size (`offsetHeight`, `clientWidth`, ...).
fn snap(size: Lu, pos: Lu) -> i64 {
    let r = |v: Lu| (f64::from(v) / 64.0).round() as i64;
    r(pos + size) - r(pos)
}

/// `scrollWidth` of `content`: the snapped extent of its subtree's line content and
/// line boxes, measured from its padding-box left edge at absolute x `left`.
fn scroll_extent(e: &Engine<'_>, content: usize, left: Lu) -> i64 {
    let (mut lo, mut hi) = (left, left);
    for d in std::iter::once(content).chain(e.dom.descendants(content)) {
        if let Some(&(l, r)) = e.scroll_w.get(&d) {
            let x = abs_pos(e, d).0;
            lo = lo.min(x + l);
            hi = hi.max(x + r);
        }
    }
    // The scrollable overflow rect spans both sides when lines overflow to the left.
    snap(hi - lo, left)
}

fn abs_pos(e: &Engine<'_>, i: usize) -> (Lu, Lu) {
    let mut x = 0;
    let mut y = 0;
    let mut cur = Some(i);
    while let Some(c) = cur {
        let g = e.geo[c];
        x += g.x;
        y += g.y;
        cur = if let Some(cb) = g.abs_cb {
            let b = e.border(cb);
            x += b.left;
            y += b.top;
            Some(cb)
        } else {
            e.dom.nodes[c].parent.filter(|&p| e.dom.element(p).is_some())
        };
    }
    (x, y)
}

struct Entry {
    el: usize,
    font_size: Option<f64>,
    letter_spacing: Option<f64>,
}

/// Fit every `[data-presenton-text-autofit]` box under `slide_root`. Returns the count of
/// shrunk boxes.
pub fn fit(e: &mut Engine<'_>, slide_root: usize) -> usize {
    let boxes: Vec<usize> = e
        .dom
        .descendants(slide_root)
        .into_iter()
        .filter(|&i| e.dom.element(i).is_some_and(|el| el.attr("data-presenton-text-autofit").is_some()) && e.style(i).is_some())
        .collect();
    let mut shrunk = 0;
    for b in boxes {
        if fit_box(e, b) {
            shrunk += 1;
        }
    }
    shrunk
}

#[allow(clippy::too_many_lines)]
fn fit_box(e: &mut Engine<'_>, bx: usize) -> bool {
    let Some(content) = e.dom.element_children(bx).next() else { return false };
    let mut entries = Vec::new();
    let mut els = vec![bx];
    els.extend(e.dom.descendants(content).into_iter().filter(|&d| e.dom.element(d).is_some()));
    for el in els {
        let stored = |e: &mut Engine<'_>, key: &str, prop: &str| -> Option<f64> {
            let element = e.dom.element(el).expect("element");
            if let Some(saved) = element.attr(key) {
                return saved.parse::<f64>().ok().filter(|v| v.is_finite());
            }
            let v = read_px(inline_value(e, el, prop).as_deref());
            let text = v.map_or(String::new(), js_num);
            e.dom.element_mut(el).expect("element").set_attr(key, text);
            v
        };
        let fs = stored(e, "data-presenton-fit-font-size", "font-size");
        let ls = stored(e, "data-presenton-fit-letter-spacing", "letter-spacing");
        if fs.is_some() || ls.is_some() {
            entries.push(Entry { el, font_size: fs, letter_spacing: ls });
        }
    }
    let apply = |e: &mut Engine<'_>, scale: f64| {
        for en in &entries {
            if let Some(f) = en.font_size {
                e.set_override(en.el, "font-size", Some(format!("{}px", js_num(f * scale))));
            }
            if let Some(l) = en.letter_spacing {
                e.set_override(en.el, "letter-spacing", Some(format!("{}px", js_num(l * scale))));
            }
        }
    };
    apply(e, 1.0);
    if let Some(el) = e.dom.element_mut(bx) {
        el.attrs.retain(|(k, _)| k != "data-presenton-text-fit-scale");
    }
    e.set_override(content, "overflow-wrap", Some("normal".into()));
    e.set_override(content, "word-break", Some("normal".into()));
    let restore = |e: &mut Engine<'_>| {
        e.set_override(content, "overflow-wrap", None);
        e.set_override(content, "word-break", None);
    };
    let relayout = |e: &mut Engine<'_>| {
        e.restyle(bx);
        let g = e.geo[bx];
        let parent = e.dom.nodes[bx].parent.unwrap_or(0);
        let cb_w = e.geo[parent].w;
        let (x, y, abs_cb) = (g.x, g.y, g.abs_cb);
        e.layout(bx, Avail { cb_w, cb_h: None, w: Some(g.w), h: Some(g.h), shrink: false });
        let g2 = &mut e.geo[bx];
        g2.x = x;
        g2.y = y;
        g2.abs_cb = abs_cb;
    };
    relayout(e);
    let bpos = abs_pos(e, bx);
    let bb = e.border(bx);
    let box_h = snap(e.geo[bx].h - bb.top - bb.bottom, bpos.1 + bb.top);
    let cpos = abs_pos(e, content);
    let cb = e.border(content);
    let content_client_w = |e: &Engine<'_>| snap(e.geo[content].w - cb.left - cb.right, cpos.0 + cb.left);
    let box_w = content_client_w(e);
    if entries.is_empty() || box_w <= 0 || box_h <= 0 {
        restore(e);
        relayout(e);
        return false;
    }
    let content_width = inline_value(e, content, "width");
    let check = |e: &mut Engine<'_>, scale: f64| -> (bool, bool) {
        apply(e, scale);
        if scale < 1.0 {
            e.set_override(content, "width", Some(format!("{}px", js_num(box_w as f64 * 0.98))));
        } else {
            e.set_override(content, "width", content_width.clone());
        }
        relayout(e);
        let cpos = abs_pos(e, content);
        let content_h = snap(e.geo[content].h, cpos.1);
        let client_w = snap(e.geo[content].w - cb.left - cb.right, cpos.0 + cb.left);
        let scroll_w = client_w.max(scroll_extent(e, content, cpos.0 + cb.left));
        let words_fit = scroll_w as f64 <= client_w as f64 + 0.5;
        if content_h as f64 <= box_h as f64 + 0.5 {
            return (words_fit, true);
        }
        e.set_override(content, "white-space", Some("nowrap".into()));
        relayout(e);
        let single = snap(e.geo[content].h, abs_pos(e, content).1);
        e.set_override(content, "white-space", None);
        relayout(e);
        (words_fit, height_fits(content_h as f64, box_h as f64, single as f64))
    };
    let scale = find_scale(e, &check, 0.35);
    let result = check(e, scale);
    e.set_override(content, "width", content_width.clone());
    if !result.0 {
        restore(e);
    }
    relayout(e);
    if scale < 1.0 {
        if let Some(el) = e.dom.element_mut(bx) {
            el.set_attr("data-presenton-text-fit-scale", js_num(scale));
        }
        let _ = to_px(0);
        return true;
    }
    false
}

fn height_fits(content: f64, bx: f64, single: f64) -> bool {
    // NaN counts as "no size" too.
    if bx.is_nan() || content.is_nan() || bx <= 0.0 || content <= 0.0 {
        return true;
    }
    if content <= bx + 0.5 {
        return true;
    }
    if single > 0.0 && content <= single * 1.2 {
        return true;
    }
    content <= bx + single.max(0.0) * 0.25
}

fn find_scale(e: &mut Engine<'_>, check: &dyn Fn(&mut Engine<'_>, f64) -> (bool, bool), min: f64) -> f64 {
    let initial = check(e, 1.0);
    if initial.0 && initial.1 {
        return 1.0;
    }
    let largest = |e: &mut Engine<'_>, passes: &dyn Fn((bool, bool)) -> bool| -> Option<f64> {
        if !passes(check(e, min)) {
            return None;
        }
        let mut low = min;
        let mut high = 1.0;
        for _ in 0..9 {
            let mid = f64::midpoint(low, high);
            if passes(check(e, mid)) {
                low = mid;
            } else {
                high = mid;
            }
        }
        Some(low)
    };
    let scale = largest(e, &|r| r.0 && r.1).or_else(|| largest(e, &|r| r.0)).unwrap_or(min);
    min.max((scale * 1000.0).floor() / 1000.0)
}
