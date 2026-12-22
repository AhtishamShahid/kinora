//! Normalise a `.pptx` into a stable JSON description: slides in order, each
//! with its shapes (kind, geometry, transform in CSS px, fill, line, effects,
//! text runs), tables, charts and speaker notes.
//!
//! Lengths are converted from EMU to CSS px (1 px = 9 525 EMU) and rounded to
//! 0.01 px; this is the unit Presenton's slide JSON uses, so goldens are
//! directly comparable with the source layout.

pub mod xml;

use std::{
    collections::HashMap,
    io::{Read, Seek},
};

use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value, json};

use crate::xml::El;

pub const EMU_PER_PX: f64 = 9525.0;

pub struct Package<R: Read + Seek> {
    zip: zip::ZipArchive<R>,
}

impl<R: Read + Seek> Package<R> {
    pub fn open(reader: R) -> Result<Self> {
        Ok(Self { zip: zip::ZipArchive::new(reader)? })
    }

    fn part(&mut self, name: &str) -> Result<String> {
        let mut f = self.zip.by_name(name).with_context(|| format!("missing part {name}"))?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        Ok(s)
    }

    fn xml(&mut self, name: &str) -> Result<El> {
        xml::parse(&self.part(name)?)
    }

    fn part_names(&self) -> Vec<String> {
        self.zip.file_names().map(str::to_owned).collect()
    }

    /// Relationships of a part: id -> (type suffix, resolved target part name).
    fn rels(&mut self, part: &str) -> Result<HashMap<String, (String, String)>> {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let rels_name = format!("{dir}/_rels/{file}.rels");
        let mut out = HashMap::new();
        let Ok(raw) = self.part(&rels_name) else { return Ok(out) };
        for r in xml::parse(&raw)?.children_named("Relationship") {
            let (Some(id), Some(target), Some(ty)) = (r.attr("Id"), r.attr("Target"), r.attr("Type")) else {
                continue;
            };
            let kind = ty.rsplit('/').next().unwrap_or(ty).to_owned();
            let resolved = if r.attr("TargetMode") == Some("External") {
                target.to_owned()
            } else {
                resolve(dir, target)
            };
            out.insert(id.to_owned(), (kind, resolved));
        }
        Ok(out)
    }
}

fn resolve(dir: &str, target: &str) -> String {
    if let Some(abs) = target.strip_prefix('/') {
        return abs.to_owned();
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in target.split('/') {
        match seg {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn px(emu: Option<&str>) -> Value {
    emu.and_then(|v| v.parse::<f64>().ok())
        .map_or(Value::Null, |v| json!((v / EMU_PER_PX * 100.0).round() / 100.0))
}

fn num(v: Option<&str>) -> Value {
    v.and_then(|v| v.parse::<f64>().ok()).map_or(Value::Null, |n| json!(n))
}

/// Insert only non-null values, keeping the JSON compact.
fn put(m: &mut Map<String, Value>, k: &str, v: Value) {
    if !v.is_null() && v != json!({}) && v != json!([]) {
        m.insert(k.to_owned(), v);
    }
}

fn color(el: Option<&El>) -> Value {
    let Some(el) = el else { return Value::Null };
    let c = el.children.iter().find(|c| matches!(c.local(), "srgbClr" | "schemeClr" | "prstClr" | "sysClr"));
    let Some(c) = c else { return Value::Null };
    let mut m = Map::new();
    let val = c.attr("val").or_else(|| c.attr("lastClr")).unwrap_or_default();
    m.insert(c.local().to_owned(), json!(val));
    for adj in &c.children {
        put(&mut m, adj.local(), num(adj.attr("val")));
    }
    Value::Object(m)
}

fn fill(sp_pr: &El) -> Value {
    if sp_pr.child("noFill").is_some() {
        return json!("none");
    }
    if let Some(s) = sp_pr.child("solidFill") {
        return json!({ "solid": color(Some(s)) });
    }
    if let Some(g) = sp_pr.child("gradFill") {
        let stops: Vec<Value> = g
            .path(&["gsLst"])
            .map(|l| l.children.iter().map(|gs| json!({ "pos": num(gs.attr("pos")), "color": color(Some(gs)) })).collect())
            .unwrap_or_default();
        let mut m = Map::new();
        put(&mut m, "stops", Value::Array(stops));
        put(&mut m, "lin_ang", num(g.path(&["lin"]).and_then(|l| l.attr("ang"))));
        put(&mut m, "path", g.child("path").and_then(|p| p.attr("path")).map_or(Value::Null, |p| json!(p)));
        return json!({ "gradient": m });
    }
    if let Some(b) = sp_pr.child("blipFill") {
        return json!({ "blip": true, "stretch": b.child("stretch").is_some() });
    }
    Value::Null
}

fn line(sp_pr: &El) -> Value {
    let Some(ln) = sp_pr.child("ln") else { return Value::Null };
    if ln.child("noFill").is_some() {
        return json!("none");
    }
    let mut m = Map::new();
    put(&mut m, "w", px(ln.attr("w")));
    put(&mut m, "fill", fill(ln));
    put(&mut m, "dash", ln.child("prstDash").and_then(|d| d.attr("val")).map_or(Value::Null, |v| json!(v)));
    put(&mut m, "cap", ln.attr("cap").map_or(Value::Null, |v| json!(v)));
    for end in ["headEnd", "tailEnd"] {
        put(&mut m, end, ln.child(end).and_then(|e| e.attr("type")).map_or(Value::Null, |v| json!(v)));
    }
    Value::Object(m)
}

fn effects(sp_pr: &El) -> Value {
    let Some(effect_list) = sp_pr.child("effectLst") else { return Value::Null };
    let list: Vec<Value> = effect_list
        .children
        .iter()
        .map(|e| {
            let mut m = Map::new();
            m.insert("type".into(), json!(e.local()));
            for (k, v) in &e.attrs {
                let val = if matches!(k.as_str(), "blurRad" | "dist" | "rad") { px(Some(v)) } else { num(Some(v)) };
                put(&mut m, k, if val.is_null() { json!(v) } else { val });
            }
            put(&mut m, "color", color(Some(e)));
            Value::Object(m)
        })
        .collect();
    Value::Array(list)
}

fn geometry(sp_pr: &El) -> Value {
    if let Some(p) = sp_pr.child("prstGeom") {
        let adj: Map<String, Value> = p
            .path(&["avLst"])
            .map(|l| {
                l.children
                    .iter()
                    .filter_map(|g| Some((g.attr("name")?.to_owned(), json!(g.attr("fmla")?))))
                    .collect()
            })
            .unwrap_or_default();
        let mut m = Map::new();
        m.insert("preset".into(), json!(p.attr("prst")));
        put(&mut m, "adj", Value::Object(adj));
        return Value::Object(m);
    }
    if let Some(c) = sp_pr.child("custGeom") {
        let mut paths = Vec::new();
        c.find_all("path", &mut paths);
        let cmds: usize = paths.iter().map(|p| p.children.len()).sum();
        return json!({ "custom": { "paths": paths.len(), "commands": cmds } });
    }
    Value::Null
}

fn xfrm(el: Option<&El>) -> Value {
    let Some(x) = el else { return Value::Null };
    let mut m = Map::new();
    if let Some(off) = x.child("off") {
        put(&mut m, "x", px(off.attr("x")));
        put(&mut m, "y", px(off.attr("y")));
    }
    if let Some(ext) = x.child("ext") {
        put(&mut m, "w", px(ext.attr("cx")));
        put(&mut m, "h", px(ext.attr("cy")));
    }
    put(&mut m, "rot", x.attr("rot").and_then(|r| r.parse::<f64>().ok()).map_or(Value::Null, |r| json!(r / 60000.0)));
    for f in ["flipH", "flipV"] {
        if matches!(x.attr(f), Some("1" | "true")) {
            m.insert(f.into(), json!(true));
        }
    }
    Value::Object(m)
}

fn run_props(rpr: Option<&El>) -> Value {
    let Some(r) = rpr else { return Value::Null };
    let mut m = Map::new();
    put(&mut m, "sz", r.attr("sz").and_then(|s| s.parse::<f64>().ok()).map_or(Value::Null, |s| json!(s / 100.0)));
    for k in ["b", "i", "u", "strike", "baseline", "cap"] {
        put(&mut m, k, r.attr(k).map_or(Value::Null, |v| json!(v)));
    }
    put(&mut m, "spc", num(r.attr("spc")));
    put(&mut m, "latin", r.child("latin").and_then(|l| l.attr("typeface")).map_or(Value::Null, |v| json!(v)));
    put(&mut m, "fill", fill(r));
    put(&mut m, "effects", effects(r));
    Value::Object(m)
}

fn text_body(tx: Option<&El>) -> Value {
    let Some(tx) = tx else { return Value::Null };
    let mut m = Map::new();
    if let Some(bp) = tx.child("bodyPr") {
        let mut b = Map::new();
        for (k, v) in &bp.attrs {
            let val = if k.ends_with("Ins") { px(Some(v)) } else { json!(v) };
            b.insert(k.clone(), val);
        }
        if let Some(fit) = bp.children.iter().find(|c| c.local().ends_with("Autofit")) {
            b.insert("autofit".into(), json!(fit.local()));
        }
        put(&mut m, "body", Value::Object(b));
    }
    let paras: Vec<Value> = tx
        .children_named("p")
        .map(|p| {
            let mut pm = Map::new();
            if let Some(ppr) = p.child("pPr") {
                put(&mut pm, "algn", ppr.attr("algn").map_or(Value::Null, |v| json!(v)));
                put(&mut pm, "lvl", num(ppr.attr("lvl")));
                put(&mut pm, "lnSpcPct", ppr.path(&["lnSpc", "spcPct"]).map_or(Value::Null, |s| num(s.attr("val"))));
                put(&mut pm, "lnSpcPts", ppr.path(&["lnSpc", "spcPts"]).map_or(Value::Null, |s| num(s.attr("val"))));
                put(&mut pm, "spcBef", ppr.path(&["spcBef", "spcPts"]).map_or(Value::Null, |s| num(s.attr("val"))));
                put(&mut pm, "spcAft", ppr.path(&["spcAft", "spcPts"]).map_or(Value::Null, |s| num(s.attr("val"))));
                let bullet = ppr
                    .child("buChar")
                    .map(|c| json!({ "char": c.attr("char") }))
                    .or_else(|| ppr.child("buAutoNum").map(|c| json!({ "autonum": c.attr("type") })))
                    .or_else(|| ppr.child("buNone").map(|_| json!("none")))
                    .unwrap_or(Value::Null);
                put(&mut pm, "bullet", bullet);
            }
            put(&mut pm, "runs", Value::Array(runs(p)));
            Value::Object(pm)
        })
        .collect();
    put(&mut m, "paragraphs", Value::Array(paras));
    Value::Object(m)
}

/// Text runs of a paragraph. A line break (`a:br`) is folded into the text as
/// `"\n"`, and adjacent runs with identical properties are merged, so a writer
/// that emits `a:br` and one that puts a literal newline into `a:t` normalise
/// to the same runs.
fn runs(p: &El) -> Vec<Value> {
    let mut out: Vec<(String, Value)> = Vec::new();
    for r in p.children.iter().filter(|c| matches!(c.local(), "r" | "br" | "fld")) {
        let props = run_props(r.child("rPr"));
        let text = if r.local() == "br" { "\n" } else { r.child("t").map(|t| t.text.as_str()).unwrap_or_default() };
        match out.last_mut() {
            Some((t, last)) if r.local() == "br" || *last == props => t.push_str(text),
            _ => out.push((text.to_owned(), props)),
        }
    }
    out.into_iter()
        .map(|(t, props)| {
            let mut rm = Map::new();
            rm.insert("t".into(), json!(t));
            put(&mut rm, "props", props);
            Value::Object(rm)
        })
        .collect()
}

/// Speaker-notes text: paragraphs joined with `"\n"`, line breaks as `"\n"`.
fn notes_text(root: &El) -> String {
    let mut paras = Vec::new();
    root.find_all("p", &mut paras);
    paras
        .iter()
        .map(|p| {
            p.children
                .iter()
                .map(|c| match c.local() {
                    "br" => "\n",
                    "r" | "fld" => c.child("t").map(|t| t.text.as_str()).unwrap_or_default(),
                    _ => "",
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn table(tbl: &El) -> Value {
    let cols: Vec<Value> = tbl.path(&["tblGrid"]).map(|g| g.children.iter().map(|c| px(c.attr("w"))).collect()).unwrap_or_default();
    let rows: Vec<Value> = tbl
        .children_named("tr")
        .map(|tr| {
            let cells: Vec<Value> = tr
                .children_named("tc")
                .map(|tc| {
                    let mut m = Map::new();
                    put(&mut m, "text", text_body(tc.child("txBody")));
                    if let Some(pr) = tc.child("tcPr") {
                        put(&mut m, "fill", fill(pr));
                        for side in ["lnL", "lnR", "lnT", "lnB"] {
                            if let Some(l) = pr.child(side) {
                                let mut wrapper = El { children: vec![l.clone()], ..El::default() };
                                wrapper.children[0].name = "a:ln".into();
                                put(&mut m, side, line(&wrapper));
                            }
                        }
                        for k in ["gridSpan", "rowSpan", "hMerge", "vMerge", "anchor"] {
                            put(&mut m, k, pr.attr(k).or_else(|| tc.attr(k)).map_or(Value::Null, |v| json!(v)));
                        }
                    }
                    Value::Object(m)
                })
                .collect();
            json!({ "h": px(tr.attr("h")), "cells": cells })
        })
        .collect();
    json!({ "cols": cols, "rows": rows })
}

fn chart<R: Read + Seek>(pkg: &mut Package<R>, part: &str) -> Result<Value> {
    let root = pkg.xml(part)?;
    let plot = root.find("plotArea").ok_or_else(|| anyhow!("chart without plotArea"))?;
    let embedded = pkg.rels(part)?.values().any(|(kind, _)| kind == "package");
    let mut kinds = Vec::new();
    for c in plot.children.iter().filter(|c| c.local().ends_with("Chart")) {
        let mut m = Map::new();
        m.insert("type".into(), json!(c.local()));
        for k in ["barDir", "grouping", "varyColors", "gapWidth", "overlap", "holeSize", "radarStyle", "scatterStyle", "firstSliceAng"] {
            put(&mut m, k, c.child(k).and_then(|e| e.attr("val")).map_or(Value::Null, |v| json!(v)));
        }
        let series: Vec<Value> = c
            .children_named("ser")
            .map(|s| {
                let mut pts = Vec::new();
                s.find_all("pt", &mut pts);
                let mut sm = Map::new();
                put(&mut sm, "name", s.find("tx").and_then(|t| t.find("v")).map_or(Value::Null, |v| json!(v.text)));
                sm.insert("points".into(), json!(pts.len()));
                put(&mut sm, "fill", s.child("spPr").map_or(Value::Null, fill));
                put(&mut sm, "dPt", json!(s.children_named("dPt").count()));
                put(&mut sm, "smooth", s.child("smooth").and_then(|e| e.attr("val")).map_or(Value::Null, |v| json!(v)));
                put(&mut sm, "dLbls", json!(s.child("dLbls").is_some()));
                Value::Object(sm)
            })
            .collect();
        m.insert("series".into(), Value::Array(series));
        kinds.push(Value::Object(m));
    }
    let axes: Vec<Value> = plot
        .children
        .iter()
        .filter(|c| c.local().ends_with("Ax"))
        .map(|a| {
            json!({ "type": a.local(), "pos": a.child("axPos").and_then(|p| p.attr("val")),
                "delete": a.child("delete").and_then(|p| p.attr("val")),
                "gridlines": a.child("majorGridlines").is_some(),
                "title": a.child("title").is_some() })
        })
        .collect();
    let legend = root.find("legend").map(|l| json!({ "pos": l.child("legendPos").and_then(|p| p.attr("val")) }));
    Ok(json!({
        "plots": kinds, "axes": axes, "legend": legend,
        "title": root.path(&["chart", "title"]).is_some(),
        "embedded_workbook": embedded,
    }))
}

fn shape<R: Read + Seek>(pkg: &mut Package<R>, el: &El, rels: &HashMap<String, (String, String)>) -> Result<Value> {
    let mut m = Map::new();
    let kind = el.local();
    m.insert("kind".into(), json!(kind));
    let nv = el.children.iter().find(|c| c.local().starts_with("nv"));
    put(&mut m, "name", nv.and_then(|n| n.child("cNvPr")).and_then(|c| c.attr("name")).map_or(Value::Null, |v| json!(v)));
    put(&mut m, "descr", nv.and_then(|n| n.child("cNvPr")).and_then(|c| c.attr("descr")).map_or(Value::Null, |v| json!(v)));
    match kind {
        "grpSp" => {
            put(&mut m, "xfrm", xfrm(el.path(&["grpSpPr", "xfrm"])));
            let mut children = Vec::new();
            for c in el.children.iter().filter(|c| matches!(c.local(), "sp" | "pic" | "grpSp" | "graphicFrame" | "cxnSp")) {
                children.push(shape(pkg, c, rels)?);
            }
            m.insert("children".into(), Value::Array(children));
        }
        "graphicFrame" => {
            put(&mut m, "xfrm", xfrm(el.child("xfrm")));
            let data = el.path(&["graphic", "graphicData"]);
            if let Some(tbl) = data.and_then(|d| d.child("tbl")) {
                m.insert("table".into(), table(tbl));
            } else if let Some(c) = data.and_then(|d| d.child("chart")) {
                let target = c.attr("r:id").and_then(|id| rels.get(id)).map(|(_, t)| t.clone());
                if let Some(t) = target {
                    m.insert("chart".into(), chart(pkg, &t)?);
                }
            } else {
                put(&mut m, "uri", data.and_then(|d| d.attr("uri")).map_or(Value::Null, |v| json!(v)));
            }
        }
        _ => {
            let sp_pr = el.child("spPr");
            put(&mut m, "xfrm", xfrm(sp_pr.and_then(|s| s.child("xfrm"))));
            if let Some(sp) = sp_pr {
                put(&mut m, "geom", geometry(sp));
                put(&mut m, "fill", fill(sp));
                put(&mut m, "line", line(sp));
                put(&mut m, "effects", effects(sp));
            }
            if let Some(b) = el.child("blipFill") {
                let embed = b.child("blip").and_then(|bl| bl.attr("r:embed")).and_then(|id| rels.get(id));
                let mut pm = Map::new();
                put(&mut pm, "media_ext", embed.and_then(|(_, t)| t.rsplit('.').next()).map_or(Value::Null, |e| json!(e)));
                if let Some(src) = b.child("srcRect") {
                    let r: Map<String, Value> = src.attrs.iter().map(|(k, v)| (k.clone(), num(Some(v)))).collect();
                    put(&mut pm, "srcRect", Value::Object(r));
                }
                put(&mut pm, "stretch", json!(b.child("stretch").is_some()));
                let alpha = b.child("blip").and_then(|bl| bl.child("alphaModFix")).and_then(|a| a.attr("amt"));
                put(&mut pm, "alpha", num(alpha));
                m.insert("picture".into(), Value::Object(pm));
            }
            put(&mut m, "text", text_body(el.child("txBody")));
        }
    }
    Ok(Value::Object(m))
}

/// Normalise a whole package.
pub fn inspect<R: Read + Seek>(reader: R) -> Result<Value> {
    let mut pkg = Package::open(reader)?;
    let pres = pkg.xml("ppt/presentation.xml")?;
    let pres_rels = pkg.rels("ppt/presentation.xml")?;
    let size = pres.child("sldSz").map(|s| json!({ "w": px(s.attr("cx")), "h": px(s.attr("cy")) }));
    let slide_parts: Vec<String> = pres
        .child("sldIdLst")
        .map(|l| {
            l.children
                .iter()
                .filter_map(|s| s.attr("r:id").and_then(|id| pres_rels.get(id)).map(|(_, t)| t.clone()))
                .collect()
        })
        .unwrap_or_default();

    let mut slides = Vec::new();
    for part in &slide_parts {
        let root = pkg.xml(part)?;
        let rels = pkg.rels(part)?;
        let tree = root.path(&["cSld", "spTree"]).ok_or_else(|| anyhow!("{part}: no spTree"))?;
        let mut shapes = Vec::new();
        for c in tree.children.iter().filter(|c| matches!(c.local(), "sp" | "pic" | "grpSp" | "graphicFrame" | "cxnSp")) {
            shapes.push(shape(&mut pkg, c, &rels)?);
        }
        let bg = root.path(&["cSld", "bg", "bgPr"]).map_or(Value::Null, fill);
        let notes = rels.values().find(|(k, _)| k == "notesSlide").map(|(_, t)| t.clone());
        let notes_text = match notes {
            Some(n) => {
                let nroot = pkg.xml(&n)?;
                Value::String(notes_text(&nroot))
            }
            None => Value::Null,
        };
        let layout = rels.values().find(|(k, _)| k == "slideLayout").map(|(_, t)| t.clone());
        let mut sm = Map::new();
        put(&mut sm, "background", bg);
        put(&mut sm, "layout", layout.map_or(Value::Null, Value::String));
        sm.insert("shapes".into(), Value::Array(shapes));
        put(&mut sm, "notes", notes_text);
        slides.push(Value::Object(sm));
    }

    let mut names = pkg.part_names();
    names.sort();
    let fonts: Vec<Value> = pres
        .child("embeddedFontLst")
        .map(|l| l.children.iter().filter_map(|f| f.child("font").and_then(|x| x.attr("typeface")).map(|t| json!(t))).collect())
        .unwrap_or_default();
    Ok(json!({
        "slide_size": size,
        "slides": slides,
        "embedded_fonts": fonts,
        "parts": names,
    }))
}
