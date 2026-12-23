//! Approved PPTX deviations (parity/deviations.toml) applied when comparing
//! `pptx-inspect` snapshots: the golden is made to accept what the deviation
//! allows, and nothing else.
//!
//! * `export-native-charts`: a native chart (`graphicFrame` with `chart`)
//!   stands where the old export placed a picture, at the same place; picture
//!   names after it are compared without their counter.
//! * `export-geometry-tolerance`: `xfrm` x/y/w/h may differ by up to
//!   [`TOLERANCE`] px.

use serde_json::Value;

pub const TOLERANCE: f64 = 0.5;

/// Accept `actual`'s deviations into `golden` for every step whose bodies are
/// both PPTX snapshots. Returns whether `golden` changed.
pub fn accept(golden: &mut Value, actual: &Value) -> bool {
    let (Some(gs), Some(acts)) = (golden.as_array_mut(), actual.as_array()) else { return false };
    let mut changed = false;
    for (g, a) in gs.iter_mut().zip(acts) {
        if let (Some(gp), Some(ap)) = (pptx_of(g), a.pointer("/body/pptx").filter(|_| a.pointer("/body/kind") == Some(&Value::from("pptx")))) {
            changed |= accept_deck(gp, ap);
        }
    }
    changed
}

fn pptx_of(step: &mut Value) -> Option<&mut Value> {
    if step.pointer("/body/kind") != Some(&Value::from("pptx")) {
        return None;
    }
    step.pointer_mut("/body/pptx")
}

fn accept_deck(golden: &mut Value, actual: &Value) -> bool {
    let mut changed = false;
    let mut chart_seen = false;
    let empty = Vec::new();
    let actual_slides = actual.get("slides").and_then(Value::as_array).unwrap_or(&empty);
    let Some(slides) = golden.get_mut("slides").and_then(Value::as_array_mut) else { return false };
    for (gs, as_) in slides.iter_mut().zip(actual_slides) {
        let actual_shapes = as_.get("shapes").and_then(Value::as_array).unwrap_or(&empty);
        let Some(shapes) = gs.get_mut("shapes").and_then(Value::as_array_mut) else { continue };
        changed |= accept_shapes(shapes, actual_shapes, &mut chart_seen);
    }
    changed
}

fn accept_shapes(golden: &mut [Value], actual: &[Value], chart_seen: &mut bool) -> bool {
    let mut changed = false;
    for (g, a) in golden.iter_mut().zip(actual) {
        let kind = |v: &Value| v.get("kind").and_then(Value::as_str).map(str::to_owned);
        if kind(a).as_deref() == Some("graphicFrame") && a.get("chart").is_some() && kind(g).as_deref() == Some("pic") {
            if xfrm_close(g.get("xfrm"), a.get("xfrm")) {
                *g = a.clone();
                *chart_seen = true;
                changed = true;
            }
            continue;
        }
        if let (Some(gx), Some(ax)) = (g.get_mut("xfrm"), a.get("xfrm"))
            && gx != ax
            && xfrm_close(Some(gx), Some(ax))
        {
            *gx = ax.clone();
            changed = true;
        }
        if *chart_seen
            && let (Some(gn), Some(an)) = (g.get("name").and_then(Value::as_str), a.get("name").and_then(Value::as_str))
            && gn != an
            && strip_counter(gn) == strip_counter(an)
        {
            g["name"] = Value::from(an);
            changed = true;
        }
        if let (Some(gc), Some(ac)) = (g.get_mut("shapes").and_then(Value::as_array_mut), a.get("shapes").and_then(Value::as_array)) {
            changed |= accept_shapes(gc, ac, chart_seen);
        }
    }
    changed
}

fn strip_counter(name: &str) -> &str {
    name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end()
}

fn xfrm_close(a: Option<&Value>, b: Option<&Value>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return a == b };
    ["x", "y", "w", "h"].iter().all(|k| match (a.get(*k).and_then(Value::as_f64), b.get(*k).and_then(Value::as_f64)) {
        (Some(x), Some(y)) => (x - y).abs() <= TOLERANCE + 1e-9,
        (x, y) => x == y,
    }) && a.as_object().is_none_or(|o| o.keys().filter(|k| !["x", "y", "w", "h"].contains(&k.as_str())).all(|k| a.get(k) == b.get(k)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(shapes: &Value) -> Value {
        json!([{ "body": { "kind": "pptx", "pptx": { "slides": [{ "shapes": shapes }] } } }])
    }

    #[test]
    fn charts_and_tolerance_only() {
        let mut g = step(&json!([
            { "kind": "pic", "name": "Presenton Native Image 1", "xfrm": { "x": 1.0, "y": 2.0, "w": 3.0, "h": 4.0 } },
            { "kind": "pic", "name": "Presenton Native Image 2", "xfrm": { "x": 10.0, "y": 0.0, "w": 5.0, "h": 5.0 } },
            { "kind": "sp", "name": "Shape 3", "xfrm": { "x": 0.0, "y": 0.0, "w": 9.0, "h": 9.0 } }
        ]));
        let a = step(&json!([
            { "kind": "graphicFrame", "chart": {}, "name": "Chart 2048", "xfrm": { "x": 1.2, "y": 2.0, "w": 3.0, "h": 4.0 } },
            { "kind": "pic", "name": "Presenton Native Image 1", "xfrm": { "x": 10.4, "y": 0.0, "w": 5.0, "h": 5.0 } },
            { "kind": "sp", "name": "Shape 3", "xfrm": { "x": 0.0, "y": 0.0, "w": 9.6, "h": 9.0 } }
        ]));
        assert!(accept(&mut g, &a));
        let (gs, as_) = (&g[0]["body"]["pptx"]["slides"][0]["shapes"], &a[0]["body"]["pptx"]["slides"][0]["shapes"]);
        assert_eq!(gs[0], as_[0]);
        assert_eq!(gs[1], as_[1]);
        assert_ne!(gs[2], as_[2], "0.6 px is outside the tolerance");
    }
}
