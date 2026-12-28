//! `line-clamp`: the box ends after so many lines, and the last of them ends in an ellipsis. The
//! ones behind it are still there, and visible where the box does not hide what overflows.

use presenton_export::snapshot::Child;

use super::dom::NodeData;
use super::engine::{Engine, Gap, Lu, to_px};
use super::para::Para;
use super::text::LineItems;

/// How far a text node goes up to the limit.
#[derive(Debug, Clone, Copy, Default)]
pub struct Clamped {
    /// Fragments up to the limit, from the first.
    shown: usize,
    /// Width of the last one before the ellipsis.
    room: Option<f64>,
}

/// Forget what an earlier layout of the paragraph recorded.
pub fn start(e: &mut Engine<'_>, root: usize, para: &Para, over: bool, rtl: bool) {
    for n in &para.nodes {
        if over {
            e.clamped.insert(*n, Clamped::default());
        } else {
            e.clamped.remove(n);
        }
    }
    if over && (rtl || para.objects.iter().any(|o| o.kind == super::para::Object::Atomic)) {
        e.note_gap(root, Gap::TextFeature);
    }
}

/// Record a line up to the limit; the last one with its room and the width of the ellipsis.
pub fn record(e: &mut Engine<'_>, line: &LineItems, last: Option<(Lu, f32)>) {
    let texts = line.items.iter().filter(|it| it.w > 0);
    let Some((avail, ellipsis)) = last else {
        for node in texts.filter_map(|it| it.node) {
            e.clamped.entry(node).or_default().shown += 1;
        }
        return;
    };
    let room = to_px(avail) as f32 - ellipsis;
    // Whole characters, without the spaces the line ends in.
    let cut = line.pieces.iter().filter(|p| p.class != 2 && p.range.is_some()).map(|p| p.x + p.adv).take_while(|x| *x <= room).last().unwrap_or(0.0);
    let mut end = None;
    for it in texts.filter(|it| it.x0 < cut && it.class != 2) {
        let Some(node) = it.node else { continue };
        e.clamped.entry(node).or_default().shown += 1;
        end = Some((node, f64::from(it.x1.min(cut) - it.x0)));
    }
    if let Some((node, width)) = end {
        e.clamped.entry(node).or_default().room = Some(width);
    }
}

/// The note for the painter about the texts among `children` of element `i`.
pub fn style(e: &Engine<'_>, i: usize, children: &[Child]) -> Option<String> {
    let texts = e.dom.nodes[i].children.iter().filter(|&&c| matches!(&e.dom.nodes[c].data, NodeData::Text(_)) && e.frags.get(&c).is_some_and(|f| f.iter().any(|f| f.w > 0.0)));
    let clamped: Vec<Option<&Clamped>> = texts.map(|c| e.clamped.get(c)).collect();
    let recorded = children.iter().filter(|c| matches!(c, Child::Text(_))).count();
    if clamped.iter().all(Option::is_none) || clamped.len() != recorded {
        return None;
    }
    let part = |c: Option<&Clamped>| match c {
        Some(Clamped { shown, room: Some(room) }) => format!("{shown}/{room}"),
        Some(c) => c.shown.to_string(),
        None => usize::MAX.to_string(),
    };
    Some(clamped.iter().copied().map(part).collect::<Vec<_>>().join(" "))
}
