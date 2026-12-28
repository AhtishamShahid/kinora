//! What boxes of tables paint differently from others.

use presenton_export::snapshot::{Node, SlideSnapshot};

use crate::paint::{Canvas, FillRule, Paint, rect_path};
use crate::scene::{Geom, color};

fn snap(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// Collapsed borders of a cell lie on its edges, half outside: the offset to paint them at and
/// the box they are of. `g` is the cell's box on whole pixels.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn collapsed(n: &Node, g: &Geom) -> Option<(f32, f32, Geom)> {
    if n.style("border-collapse") != "collapse" || n.style("display") != "table-cell" || n.matrix.is_some() {
        return None;
    }
    let half = g.border.map(|w| f64::from(w) / 2.0);
    let r = n.rect;
    let (left, top) = (snap(r.x - half[3]), snap(r.y - half[0]));
    let (right, bottom) = (snap(r.x + r.w + half[1]), snap(r.y + r.h + half[2]));
    let wider = Geom { w: (right - left) as f32, h: (bottom - top) as f32, ..*g };
    Some(((left - snap(r.x)) as f32, (top - snap(r.y)) as f32, wider))
}

/// Paint the background of a row whose cells do not fill just it: behind the cells that begin
/// in the row, as far as they reach, and not behind those that reach into it. `false` when it
/// is an ordinary box.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn row_background(canvas: &mut dyn Canvas, slide: &SlideSnapshot, n: &Node) -> bool {
    let r = n.rect;
    if n.style("display") != "table-row" || n.matrix.is_some() || n.style("background-image") != "none" {
        return false;
    }
    let cells: Vec<&Node> =
        n.element_children().filter_map(|c| slide.nodes.get(c)).filter(|c| c.style("display") == "table-cell").collect();
    let taller = cells.iter().any(|c| c.rect.h > r.h + 1.0);
    let covered: f64 = cells.iter().map(|c| c.rect.w).sum();
    // Cells of rows above that reach into this one.
    let begun = n.parent.and_then(|p| slide.nodes.get(p)).is_some_and(|section| {
        let rows = section.element_children().filter_map(|row| slide.nodes.get(row)).take_while(|row| row.rect.y < r.y);
        rows.flat_map(Node::element_children).filter_map(|c| slide.nodes.get(c)).any(|c| c.rect.y + c.rect.h > r.y + 1.0)
    });
    let ordinary = !taller && (!begun || covered + 1.0 >= r.w);
    if ordinary {
        return false;
    }
    let Some(paint) = color(n.style("background-color")).filter(|c| !c.is_transparent()).map(Paint::Solid) else {
        return true;
    };
    for c in cells {
        let c = c.rect;
        let (x, y) = (snap(c.x), snap(c.y));
        let (w, h) = (snap(c.x + c.w) - x, snap(c.y + c.h) - y);
        if let Some(path) = rect_path((x - snap(r.x)) as f32, (y - snap(r.y)) as f32, w as f32, h as f32) {
            canvas.fill_path(&path, &paint, FillRule::Winding);
        }
    }
    true
}
