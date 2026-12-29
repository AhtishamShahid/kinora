//! Tables (`a:tbl` in a graphic frame).

use serde_json::{Map, Value};

use super::color;
use super::num::j2;
use super::shape::{Frame, name_of, pos, size};
use super::xml::Node;
use super::{Converter, SlideCtx, put};

fn cell_font(conv: &mut Converter<'_>, rpr: Option<&Node>, ctx: &SlideCtx<'_>) -> Map<String, Value> {
    let mut m = Map::new();
    if let Some(sz) = rpr.and_then(|r| r.attr_f64("sz")) {
        put(&mut m, "size", j2(sz / 100.0 * 4.0 / 3.0));
    }
    if let Some(f) = rpr.and_then(|r| r.child("a:latin")).and_then(|l| l.attr("typeface")).filter(|f| !f.is_empty()) {
        conv.note_font(f);
        put(&mut m, "family", f);
    }
    if let Some(c) = rpr.and_then(|r| r.child("a:solidFill")).and_then(color::color_child).and_then(|c| color::resolve(c, ctx.color_ctx())) {
        put(&mut m, "color", c.hex.clone());
        if c.alpha < 1.0 {
            put(&mut m, "opacity", j2(c.alpha));
        }
    }
    put(&mut m, "bold", rpr.and_then(|r| r.attr_bool("b")).unwrap_or(false));
    if let Some(i) = rpr.and_then(|r| r.attr_bool("i")) {
        put(&mut m, "italic", i);
    }
    if rpr.and_then(|r| r.attr("u")).is_some_and(|u| u != "none") {
        put(&mut m, "underline", true);
    }
    m
}

fn border(conv: &Converter<'_>, ln: Option<&Node>, ctx: &SlideCtx<'_>) -> Option<Value> {
    let ln = ln?;
    let c = ln.child("a:solidFill").and_then(color::color_child).and_then(|c| color::resolve(c, ctx.color_ctx()))?;
    let mut m = Map::new();
    put(&mut m, "color", c.hex.clone());
    put(&mut m, "width", j2(conv.px(ln.attr_f64("w").unwrap_or(12700.0))));
    Some(Value::Object(m))
}

fn cell(conv: &mut Converter<'_>, tc: &Node, ctx: &SlideCtx<'_>) -> Value {
    let paras: Vec<&Node> = tc.at(&["a:txBody"]).map(|b| b.children_named("a:p").collect()).unwrap_or_default();
    let merged = tc.attr_bool("hMerge").unwrap_or(false) || tc.attr_bool("vMerge").unwrap_or(false);
    let mut runs: Vec<(String, Option<Map<String, Value>>)> = Vec::new();
    let mut align = None;
    if !merged {
        let multi = paras.len() > 1;
        let n = paras.len();
        for (i, p) in paras.iter().enumerate() {
            let ppr = p.child("a:pPr");
            if i == 0 {
                align = ppr.and_then(|n| n.attr("algn"));
            }
            let styled = multi || ppr.is_some() || p.children.iter().any(|c| c.name == "a:r" && c.child("a:rPr").is_some_and(|r| !r.is_empty()));
            let mut pr: Vec<(String, Option<Map<String, Value>>)> = Vec::new();
            for r in &p.children {
                if r.name != "a:r" && r.name != "a:fld" {
                    continue;
                }
                let text = r.child("a:t").map(|t| t.text.clone()).unwrap_or_default();
                if text.is_empty() {
                    continue;
                }
                let font = styled.then(|| cell_font(conv, r.child("a:rPr"), ctx));
                pr.push((text, font));
            }
            if i + 1 < n
                && let Some(last) = pr.last_mut().map(|l| &mut l.0).or_else(|| runs.last_mut().map(|l| &mut l.0))
            {
                last.push('\n');
            }
            for r in pr {
                match runs.last_mut() {
                    Some(last) if last.1 == r.1 => last.0.push_str(&r.0),
                    _ => runs.push(r),
                }
            }
        }
    }
    let mut m = Map::new();
    let tcpr = tc.child("a:tcPr");
    if let Some(c) = tcpr.and_then(|p| p.child("a:solidFill")).and_then(color::color_child).and_then(|c| color::resolve(c, ctx.color_ctx())) {
        put(&mut m, "color", Value::Object(super::shape::color_value(&c)));
    }
    let font = runs.iter().find_map(|r| r.1.clone()).unwrap_or_else(|| {
        let mut f = Map::new();
        put(&mut f, "bold", false);
        f
    });
    put(&mut m, "font", Value::Object(font));
    if let Some(a) = align {
        put(
            &mut m,
            "alignment",
            match a {
                "ctr" => "center",
                "r" => "right",
                "just" => "justify",
                _ => "left",
            },
        );
    }
    let mut borders = Map::new();
    for (tag, key) in [("a:lnL", "left"), ("a:lnR", "right"), ("a:lnT", "top"), ("a:lnB", "bottom")] {
        if let Some(b) = border(conv, tcpr.and_then(|p| p.child(tag)), ctx) {
            put(&mut borders, key, b);
        }
    }
    if !borders.is_empty() {
        put(&mut m, "borders", Value::Object(borders));
    }
    let runs: Vec<Value> = runs
        .into_iter()
        .map(|(t, f)| {
            let mut r = Map::new();
            put(&mut r, "text", t);
            if let Some(f) = f {
                put(&mut r, "font", Value::Object(f));
            }
            Value::Object(r)
        })
        .collect();
    put(&mut m, "runs", runs);
    Value::Object(m)
}

pub fn table(conv: &mut Converter<'_>, frame_node: &Node, tbl: &Node, f: &Frame, ctx: &SlideCtx<'_>) -> Option<Value> {
    let rows: Vec<&Node> = tbl.children_named("a:tr").collect();
    let first = rows.first()?;
    let columns: Vec<Value> = first.children_named("a:tc").map(|tc| cell(conv, tc, ctx)).collect();
    let body: Vec<Value> = rows[1..].iter().map(|r| Value::Array(r.children_named("a:tc").map(|tc| cell(conv, tc, ctx)).collect())).collect();
    let ncols = columns.len();
    let nrows = rows.len();
    let mut m = Map::new();
    put(&mut m, "type", "table");
    put(&mut m, "position", pos(f));
    put(&mut m, "size", size(f));
    put(&mut m, "columns", columns);
    put(&mut m, "rows", body);
    put(&mut m, "decorative", true);
    put(&mut m, "name", name_of(frame_node));
    put(&mut m, "min_columns", ncols.min(3));
    put(&mut m, "max_columns", ncols);
    put(&mut m, "min_rows", nrows.min(3));
    put(&mut m, "max_rows", nrows);
    Some(Value::Object(m))
}
