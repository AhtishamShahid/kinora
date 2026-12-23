//! Painting order, as export-core orders shapes: document order, stably
//! sorted by stacking level. Each element's key is the list of `z-index`
//! values of the stacking contexts it sits in; a context's own box sorts
//! before everything inside it. Unlike CSS, in-flow and positioned
//! `z-index: auto` boxes stay in document order (export-core does not lift
//! positioned boxes above in-flow ones; see the `box-nesting` probe).

use crate::snapshot::{Node, SlideSnapshot};

fn z_index(n: &Node) -> Option<i64> {
    n.style("z-index").parse().ok()
}

fn positioned(n: &Node) -> bool {
    n.style("position") != "static"
}

/// The element's stacking level when it starts a stacking context.
fn context_z(s: &SlideSnapshot, i: usize) -> Option<i64> {
    let n = &s.nodes[i];
    if i == 0 {
        return None;
    }
    let flex_item = n.parent.is_some_and(|p| {
        let d = s.nodes[p].style("display");
        d.contains("flex") || d.contains("grid")
    });
    if let Some(z) = z_index(n)
        && (positioned(n) || flex_item)
    {
        return Some(z);
    }
    let other = matches!(n.style("position"), "fixed" | "sticky")
        || n.style("opacity").parse::<f64>().is_ok_and(|o| o < 1.0)
        || n.style("transform") != "none"
        || n.style("rotate") != "none"
        || n.style("scale") != "none"
        || n.style("translate") != "none"
        || n.style("filter") != "none"
        || n.style("clip-path") != "none"
        || n.style("mix-blend-mode") != "normal";
    other.then_some(0)
}

/// Items of the stacking context rooted at `c`: every descendant outside a
/// nested context as its own item at level 0, nested contexts as one item at
/// their level (in document order).
fn collect(s: &SlideSnapshot, n: usize, items: &mut Vec<(i64, usize)>) {
    for c in s.nodes[n].element_children() {
        if let Some(z) = context_z(s, c) {
            items.push((z, c));
        } else {
            items.push((0, c));
            collect(s, c, items);
        }
    }
}

fn paint(s: &SlideSnapshot, c: usize, out: &mut Vec<usize>) {
    out.push(c);
    let mut items = Vec::new();
    collect(s, c, &mut items);
    // Stable: equal levels keep document order.
    items.sort_by_key(|(z, _)| *z);
    for (_, i) in items {
        if context_z(s, i).is_some() {
            paint(s, i, out);
        } else {
            out.push(i);
        }
    }
}

/// Node indices in painting order (back to front). Node 0 is the slide root.
#[must_use]
pub fn paint_order(s: &SlideSnapshot) -> Vec<usize> {
    let mut out = Vec::with_capacity(s.nodes.len());
    if !s.nodes.is_empty() {
        paint(s, 0, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Child, Rect};
    use std::collections::BTreeMap;

    fn node(parent: Option<usize>, style: &[(&str, &str)], children: &[usize]) -> Node {
        Node {
            tag: "div".into(),
            parent,
            rect: Rect::default(),
            style: style.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>(),
            children: children.iter().map(|c| Child::Element(*c)).collect(),
            ..Node::default()
        }
    }

    #[test]
    fn z_layers() {
        // 0: root [1, 2, 3]; 1 positioned z=-1; 2 static; 3 positioned auto [4]; 4 positioned z=2
        let s = SlideSnapshot {
            nodes: vec![
                node(None, &[], &[1, 2, 3]),
                node(Some(0), &[("position", "absolute"), ("z-index", "-1")], &[]),
                node(Some(0), &[], &[]),
                node(Some(0), &[("position", "relative")], &[4]),
                node(Some(3), &[("position", "absolute"), ("z-index", "2")], &[]),
            ],
            ..SlideSnapshot::default()
        };
        assert_eq!(paint_order(&s), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn document_order_within_level() {
        // 0: root [1, 2]; 1 positioned [3]; 2 static; 3 positioned z=-1
        let s = SlideSnapshot {
            nodes: vec![
                node(None, &[], &[1, 2]),
                node(Some(0), &[("position", "absolute")], &[3]),
                node(Some(0), &[], &[]),
                node(Some(1), &[("position", "absolute"), ("z-index", "-1")], &[]),
            ],
            ..SlideSnapshot::default()
        };
        assert_eq!(paint_order(&s), vec![0, 3, 1, 2]);
    }
}
