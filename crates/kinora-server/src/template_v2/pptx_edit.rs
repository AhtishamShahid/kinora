//! PPTX part rewriting for the template slide preview: font replacement
//! (`replace_fonts_in_pptx` in `templates/pptx_font_utils.py`), the slide
//! cap (`_trim_pptx_to_max_slides`) and the preview canvas size
//! (`_preview_dimensions_from_pptx`).
//!
//! Parts are edited through a small tree that keeps every element's
//! original qualified name and attributes, so unchanged markup (prefixes,
//! namespace declarations) is written back as it was read. Upstream
//! re-serializes changed parts with ElementTree, which renames namespace
//! prefixes; the documents are equivalent.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::case_sensitive_file_extension_comparisons)]

use std::collections::HashMap;
use std::io::{Cursor, Write};

use kinora_pptx::reader::{Budget, MAX_DEPTH, MAX_ELEMENTS, attribute};
use quick_xml::events::{BytesEnd, BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;

const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const NS_CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";

const TEXT_STYLE_TAGS: [&str; 3] = ["rPr", "defRPr", "endParaRPr"];
const FONT_TAGS: [&str; 3] = ["latin", "ea", "cs"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ns {
    A,
    P,
    Rel,
    Ct,
    Other,
}

#[derive(Debug)]
enum Node {
    El(El),
    Other(Event<'static>),
}

#[derive(Debug)]
struct El {
    start: BytesStart<'static>,
    ns: Ns,
    local: String,
    children: Vec<Node>,
    /// Written as `<x/>` when it has no children.
    empty: bool,
}

impl El {
    fn is(&self, ns: Ns, local: &str) -> bool {
        self.ns == ns && self.local == local
    }

    fn attr(&self, key: &str) -> Option<String> {
        self.start
            .attributes()
            .flatten()
            .find(|a| a.key.as_ref() == key)
            .and_then(|a| attribute(&a))
    }

    /// An attribute in namespace `ns` (any prefix), via the element's
    /// declarations and the inherited `prefixes`.
    fn attr_ns(&self, prefixes: &HashMap<String, String>, ns: &str, local: &str) -> Option<String> {
        self.start.attributes().flatten().find_map(|a| {
            let key = a.key.as_ref();
            let (prefix, name) = key.split_once(':')?;
            (name == local && prefixes.get(prefix).is_some_and(|u| u == ns)).then(|| attribute(&a)).flatten()
        })
    }

    fn set_attr(&mut self, key: &str, value: &str) {
        let name = self.start.name().as_ref().to_owned();
        let attrs: Vec<(String, String)> = self
            .start
            .attributes()
            .flatten()
            .map(|a| if a.key.as_ref() == key { (a.key.as_ref().to_owned(), escape(value)) } else { (a.key.as_ref().to_owned(), a.value.into_owned()) })
            .collect();
        let found = attrs.iter().any(|(k, _)| k == key);
        let mut start = BytesStart::new(name);
        for (k, v) in &attrs {
            start.push_attribute(quick_xml::events::attributes::Attribute { key: quick_xml::name::QName(k), value: std::borrow::Cow::Borrowed(v) });
        }
        if !found {
            start.push_attribute((key, value));
        }
        self.start = start;
    }

    fn prefix(&self) -> Option<String> {
        let name = self.start.name().as_ref().to_owned();
        name.split_once(':').map(|(p, _)| p.to_owned())
    }

    fn elements(&self) -> impl Iterator<Item = &El> {
        self.children.iter().filter_map(|c| if let Node::El(e) = c { Some(e) } else { None })
    }

    fn first_child(&self, ns: Ns, local: &str) -> Option<&El> {
        self.elements().find(|e| e.is(ns, local))
    }

    fn first_child_index(&self, ns: Ns, local: &str) -> Option<usize> {
        self.children.iter().position(|c| matches!(c, Node::El(e) if e.is(ns, local)))
    }

    fn new_child(&self, local: &str) -> El {
        let name = self.prefix().map_or_else(|| local.to_owned(), |p| format!("{p}:{local}"));
        El { start: BytesStart::new(name), ns: Ns::A, local: local.to_owned(), children: Vec::new(), empty: true }
    }
}

fn escape(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

fn ns_of(r: &ResolveResult<'_>) -> Ns {
    match r {
        ResolveResult::Bound(ns) if ns.as_ref() == NS_A => Ns::A,
        ResolveResult::Bound(ns) if ns.as_ref() == NS_P => Ns::P,
        ResolveResult::Bound(ns) if ns.as_ref() == NS_REL => Ns::Rel,
        ResolveResult::Bound(ns) if ns.as_ref() == NS_CT => Ns::Ct,
        _ => Ns::Other,
    }
}

/// A parsed part: prolog/epilog nodes and the root element.
struct Doc {
    nodes: Vec<Node>,
}

impl Doc {
    fn parse(data: &[u8]) -> Option<Self> {
        let mut reader = NsReader::from_str(std::str::from_utf8(data).ok()?);
        reader.config_mut().trim_text(false);
        reader.config_mut().allow_dangling_amp = true;
        let mut stack: Vec<El> = Vec::new();
        let mut top: Vec<Node> = Vec::new();
        let mut nodes = 0;
        loop {
            nodes += 1;
            if nodes > 2 * MAX_ELEMENTS {
                return None;
            }
            let (resolved, event) = reader.read_resolved_event().ok()?;
            let ns = ns_of(&resolved);
            match event {
                Event::Eof => break,
                Event::Start(_) if stack.len() >= MAX_DEPTH => return None,
                Event::Start(e) => {
                    let local = e.local_name().as_ref().to_owned();
                    stack.push(El { start: e.into_owned(), ns, local, children: Vec::new(), empty: false });
                }
                Event::Empty(e) => {
                    let local = e.local_name().as_ref().to_owned();
                    let el = El { start: e.into_owned(), ns, local, children: Vec::new(), empty: true };
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(Node::El(el)),
                        None => top.push(Node::El(el)),
                    }
                }
                Event::End(_) => {
                    let el = stack.pop()?;
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(Node::El(el)),
                        None => top.push(Node::El(el)),
                    }
                }
                other => {
                    let node = Node::Other(other.into_owned());
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(node),
                        None => top.push(node),
                    }
                }
            }
        }
        stack.is_empty().then_some(Self { nodes: top })
    }

    fn root_mut(&mut self) -> Option<&mut El> {
        self.nodes.iter_mut().find_map(|n| if let Node::El(e) = n { Some(e) } else { None })
    }

    fn write(&self) -> Vec<u8> {
        fn write_node(w: &mut quick_xml::Writer<Vec<u8>>, node: &Node) {
            match node {
                Node::Other(e) => {
                    let _ = w.write_event(e.borrow());
                }
                Node::El(el) => {
                    if el.children.is_empty() && el.empty {
                        let _ = w.write_event(Event::Empty(el.start.borrow()));
                    } else {
                        let _ = w.write_event(Event::Start(el.start.borrow()));
                        for c in &el.children {
                            write_node(w, c);
                        }
                        let _ = w.write_event(Event::End(BytesEnd::new(el.start.name().as_ref().to_owned())));
                    }
                }
            }
        }
        let mut w = quick_xml::Writer::new(Vec::new());
        for n in &self.nodes {
            write_node(&mut w, n);
        }
        w.into_inner()
    }
}

/// `_first_typeface`.
fn first_typeface(style: Option<&El>) -> Option<String> {
    let style = style?;
    FONT_TAGS.iter().find_map(|tag| style.first_child(Ns::A, tag).and_then(|f| f.attr("typeface")).filter(|t| !t.is_empty()))
}

type VariantMapping = HashMap<String, HashMap<String, String>>;

/// `_replace_fonts_in_xml_root`.
fn replace_fonts_in_root(root: &mut El, mapping: &[(String, String)], variants: &VariantMapping) -> bool {
    fn styles(el: &mut El, mapping: &[(String, String)], variants: &VariantMapping, changed: &mut bool) {
        for child in &mut el.children {
            let Node::El(c) = child else { continue };
            if c.ns == Ns::A && TEXT_STYLE_TAGS.contains(&c.local.as_str()) {
                let flags = (c.attr("b"), c.attr("i"));
                for tag in FONT_TAGS {
                    let Some(index) = c.first_child_index(Ns::A, tag) else { continue };
                    let Node::El(font) = &mut c.children[index] else { continue };
                    let Some(typeface) = font.attr("typeface").filter(|t| !t.is_empty()) else { continue };
                    let mut replacement = None;
                    if let Some(vm) = variants.get(&typeface).filter(|m| !m.is_empty()) {
                        let variant = crate::fonts::font_style_variant_from_flags(&typeface, &[(flags.0.as_deref(), flags.1.as_deref())]);
                        replacement = vm.get(variant).cloned();
                    }
                    if replacement.is_none() {
                        replacement = mapping.iter().find(|(k, _)| *k == typeface).map(|(_, v)| v.clone());
                    }
                    if let Some(r) = replacement.filter(|r| !r.is_empty() && *r != typeface) {
                        font.set_attr("typeface", &r);
                        *changed = true;
                    }
                }
            }
            styles(c, mapping, variants, changed);
        }
    }
    fn paragraphs(el: &mut El, mapping: &[(String, String)], variants: &VariantMapping, changed: &mut bool) {
        for child in &mut el.children {
            let Node::El(c) = child else { continue };
            if c.is(Ns::A, "p") {
                paragraph(c, mapping, variants, changed);
            }
            paragraphs(c, mapping, variants, changed);
        }
    }
    fn paragraph(p: &mut El, mapping: &[(String, String)], variants: &VariantMapping, changed: &mut bool) {
        let default = p.first_child(Ns::A, "pPr").and_then(|ppr| ppr.first_child(Ns::A, "defRPr"));
        let default_flags = default.map(|d| (d.attr("b"), d.attr("i")));
        let Some(mut inherited) = first_typeface(default) else { return };
        let mut vm = variants.get(&inherited).filter(|m| !m.is_empty());
        if vm.is_none()
            && let Some((source, _)) = mapping.iter().find(|(_, r)| *r == inherited)
        {
            vm = variants.get(source).filter(|m| !m.is_empty());
            inherited = source.clone();
        }
        let Some(vm) = vm else { return };
        for child in &mut p.children {
            let Node::El(run) = child else { continue };
            if !(run.is(Ns::A, "r") || run.is(Ns::A, "fld")) {
                continue;
            }
            let index = if let Some(i) = run.first_child_index(Ns::A, "rPr") {
                i
            } else {
                let rpr = run.new_child("rPr");
                run.children.insert(0, Node::El(rpr));
                run.empty = false;
                0
            };
            let Node::El(rpr) = &mut run.children[index] else { continue };
            if first_typeface(Some(rpr)).is_some() {
                continue;
            }
            let flags = [(rpr.attr("b"), rpr.attr("i")), default_flags.clone().unwrap_or_default()];
            let refs: Vec<(Option<&str>, Option<&str>)> = flags.iter().map(|(b, i)| (b.as_deref(), i.as_deref())).collect();
            let variant = crate::fonts::font_style_variant_from_flags(&inherited, &refs);
            let Some(replacement) = vm.get(variant).filter(|r| !r.is_empty()) else { continue };
            let mut latin = rpr.new_child("latin");
            latin.set_attr("typeface", replacement);
            rpr.children.push(Node::El(latin));
            rpr.empty = false;
            *changed = true;
        }
    }
    let mut changed = false;
    // `root.findall(".//tag")` never matches the root itself.
    styles(root, mapping, variants, &mut changed);
    paragraphs(root, mapping, variants, &mut changed);
    changed
}

fn zip_entries(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut budget = Budget::new(bytes.len() as u64);
    let mut out = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        let data = budget.read(&mut f).map_err(|e| e.to_string())?;
        out.push((f.name().to_owned(), data));
    }
    Ok(out)
}

fn write_zip(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(name.as_str(), opts).map_err(|e| e.to_string())?;
        w.write_all(data).map_err(|e| e.to_string())?;
    }
    Ok(w.finish().map_err(|e| e.to_string())?.into_inner())
}

/// `replace_fonts_in_pptx` (the XML path; both mappings in insertion order).
pub fn replace_fonts_in_pptx(bytes: &[u8], mapping: &[(String, String)], variants: &VariantMapping) -> Result<Vec<u8>, String> {
    const PREFIXES: [&str; 4] = ["ppt/slides/", "ppt/slideLayouts/", "ppt/slideMasters/", "ppt/charts/"];
    let mut entries = zip_entries(bytes)?;
    for (name, data) in &mut entries {
        if !(name.ends_with(".xml") && PREFIXES.iter().any(|p| name.starts_with(p))) {
            continue;
        }
        let Some(mut doc) = Doc::parse(data) else { continue };
        let Some(root) = doc.root_mut() else { continue };
        if replace_fonts_in_root(root, mapping, variants) {
            *data = doc.write();
        }
    }
    write_zip(&entries)
}

/// `_relationship_target_path`.
fn relationship_target_path(base_dir: &str, target: &str) -> String {
    if let Some(t) = target.strip_prefix('/') {
        return t.trim_start_matches('/').to_owned();
    }
    let mut parts: Vec<&str> = Vec::new();
    let joined = format!("{base_dir}/{target}");
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// `_trim_pptx_to_max_slides`: `None` when the deck already fits.
pub fn trim_pptx_to_max_slides(bytes: &[u8], max_slides: usize) -> Result<Option<Vec<u8>>, String> {
    let mut entries = zip_entries(bytes)?;
    let get = |entries: &[(String, Vec<u8>)], n: &str| entries.iter().position(|(name, _)| name == n).ok_or_else(|| format!("'There is no item named {n:?} in the archive'"));
    let pres_i = get(&entries, "ppt/presentation.xml")?;
    let rels_i = get(&entries, "ppt/_rels/presentation.xml.rels")?;
    let mut pres = Doc::parse(&entries[pres_i].1).ok_or("invalid presentation.xml")?;
    let mut rels = Doc::parse(&entries[rels_i].1).ok_or("invalid presentation.xml.rels")?;
    // Namespace prefixes of the root (for `r:id`).
    let pres_root = pres.root_mut().ok_or("invalid presentation.xml")?;
    let prefixes: HashMap<String, String> = pres_root
        .start
        .attributes()
        .flatten()
        .filter_map(|a| {
            let key = a.key.as_ref();
            let prefix = key.strip_prefix("xmlns:")?;
            Some((prefix.to_owned(), attribute(&a)?))
        })
        .collect();
    let list_i = pres_root.first_child_index(Ns::P, "sldIdLst").ok_or("PPTX presentation is missing slide references")?;
    let Node::El(list) = &mut pres_root.children[list_i] else { return Err("PPTX presentation is missing slide references".into()) };
    let slide_positions: Vec<usize> = list.children.iter().enumerate().filter(|(_, c)| matches!(c, Node::El(e) if e.is(Ns::P, "sldId"))).map(|(i, _)| i).collect();
    if slide_positions.len() <= max_slides {
        return Ok(None);
    }
    let removed_ids: Vec<Option<String>> = slide_positions[max_slides..]
        .iter()
        .map(|&i| if let Node::El(e) = &list.children[i] { e.attr_ns(&prefixes, NS_R, "id") } else { None })
        .collect();
    let drop: std::collections::HashSet<usize> = slide_positions[max_slides..].iter().copied().collect();
    let mut index = 0;
    list.children.retain(|_| {
        let keep = !drop.contains(&index);
        index += 1;
        keep
    });
    let rels_root = rels.root_mut().ok_or("invalid presentation.xml.rels")?;
    let mut removed_parts = std::collections::HashSet::new();
    let mut removed_part_names = std::collections::HashSet::new();
    for id in removed_ids.into_iter().flatten() {
        let Some(pos) = rels_root.children.iter().position(|c| matches!(c, Node::El(e) if e.is(Ns::Rel, "Relationship") && e.attr("Id").as_deref() == Some(id.as_str()))) else {
            continue;
        };
        let Node::El(rel) = rels_root.children.remove(pos) else { continue };
        let target = rel.attr("Target").unwrap_or_default();
        if !target.is_empty() {
            let slide_path = relationship_target_path("ppt", &target);
            removed_parts.insert(format!("{}.rels", slide_path.replace("ppt/slides/", "ppt/slides/_rels/")));
            removed_part_names.insert(format!("/{slide_path}"));
            removed_parts.insert(slide_path);
        }
    }
    let ct_i = get(&entries, "[Content_Types].xml")?;
    if !removed_part_names.is_empty() {
        let mut ct = Doc::parse(&entries[ct_i].1).ok_or("invalid [Content_Types].xml")?;
        let root = ct.root_mut().ok_or("invalid [Content_Types].xml")?;
        let before = root.children.len();
        root.children.retain(|c| !matches!(c, Node::El(e) if e.attr("PartName").is_some_and(|p| removed_part_names.contains(&p))));
        let _ = Ns::Ct;
        if root.children.len() != before {
            entries[ct_i].1 = ct.write();
        }
    }
    entries[pres_i].1 = pres.write();
    entries[rels_i].1 = rels.write();
    entries.retain(|(name, _)| !removed_parts.contains(name));
    write_zip(&entries).map(Some)
}

pub const PREVIEW_WIDTH: i64 = 1280;
pub const PREVIEW_HEIGHT: i64 = 720;
const EMU_PER_PIXEL: f64 = 9525.0;

/// `_preview_dimensions_from_pptx`.
#[must_use]
pub fn preview_dimensions(bytes: &[u8]) -> (i64, i64) {
    let size = (|| {
        let entries = zip_entries(bytes).ok()?;
        let data = entries.into_iter().find(|(n, _)| n == "ppt/presentation.xml")?.1;
        let mut doc = Doc::parse(&data)?;
        let root = doc.root_mut()?;
        let sz = root.first_child(Ns::P, "sldSz")?;
        let cx: i64 = sz.attr("cx")?.trim().parse().ok()?;
        let cy: i64 = sz.attr("cy")?.trim().parse().ok()?;
        Some((cx, cy))
    })();
    let Some((cx, cy)) = size else { return (PREVIEW_WIDTH, PREVIEW_HEIGHT) };
    #[allow(clippy::cast_precision_loss)]
    let (w, h) = (cx as f64 / EMU_PER_PIXEL, cy as f64 / EMU_PER_PIXEL);
    if w <= 0.0 || h <= 0.0 {
        return (PREVIEW_WIDTH, PREVIEW_HEIGHT);
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let normalized = (h * PREVIEW_WIDTH as f64 / w).round_ties_even() as i64;
    (PREVIEW_WIDTH, normalized.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_changed_is_written_as_it_was() {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<p:x xmlns:p=\"urn:p\" t=\"R&amp;D &quot;&#233;&#10;\"><a> R&amp;D &#233;&#x20AC; &lt;b&gt; </a><!-- & --><![CDATA[a & b]]><b/><c></c>a & b &other;</p:x>";
        let mut doc = Doc::parse(xml.as_bytes()).expect("xml");
        assert_eq!(String::from_utf8(doc.write()).expect("text"), xml);
        let root = doc.root_mut().expect("root");
        assert_eq!(root.attr("t").as_deref(), Some("R&D \"\u{e9}\n"));
        root.set_attr("u", "Q&A");
        let text = String::from_utf8(doc.write()).expect("text");
        assert!(text.contains("t=\"R&amp;D &quot;&#233;&#10;\" u=\"Q&amp;A\""), "{text}");
    }

    #[test]
    fn replaces_style_typefaces_and_keeps_markup() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:pPr><a:defRPr><a:latin typeface="Old"/></a:defRPr></a:pPr><a:r><a:t>x</a:t></a:r><a:r><a:rPr b="1"><a:latin typeface="Old"/></a:rPr><a:t>y &amp; z</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let mut doc = Doc::parse(xml).expect("parse");
        let mut variants = VariantMapping::new();
        variants.insert("Old".into(), HashMap::from([("regular".to_owned(), "New".to_owned())]));
        let mapping = vec![("Old".to_owned(), "New".to_owned())];
        assert!(replace_fonts_in_root(doc.root_mut().expect("root"), &mapping, &variants));
        let out = String::from_utf8(doc.write()).expect("utf8");
        assert!(out.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>"));
        assert!(out.contains(r#"<a:defRPr><a:latin typeface="New"/></a:defRPr>"#), "{out}");
        assert!(out.contains(r#"<a:r><a:rPr><a:latin typeface="New"/></a:rPr><a:t>x</a:t></a:r>"#), "{out}");
        // The bold run is not covered by the variant mapping: plain mapping.
        assert!(out.contains(r#"<a:rPr b="1"><a:latin typeface="New"/></a:rPr><a:t>y &amp; z</a:t>"#), "{out}");
    }
}
