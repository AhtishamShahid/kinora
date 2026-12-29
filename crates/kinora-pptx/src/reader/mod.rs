//! Native PPTX import: the `pptx-to-json` conversion used by template
//! creation (a slide-layout JSON document plus extracted fonts and images).
//!
//! Clean-room: the behaviour is specified only by black-box outputs of the
//! old stack's converter on a probe corpus (`tests/reader/`, recorded with
//! `tools/goldens/pptx-to-json/record.mjs`). Pure parsing: no browser, no
//! layout engine.
//!
//! ```no_run
//! let out = kinora_pptx::reader::convert_file(
//!     std::path::Path::new("deck.pptx"),
//!     std::path::Path::new("/app_data/pptx-to-json/<uuid>"),
//! )?;
//! println!("{}", out.display()); // <dir>/presentation.json
//! # Ok::<(), kinora_pptx::reader::Error>(())
//! ```

// Numbers are compared exactly on purpose: integral values print without a
// fraction and equal paragraph gaps are detected as such, as in the converter.
#![allow(clippy::float_cmp)]

mod chart;
mod color;
mod fonts;
mod geom;
mod num;
mod pkg;
mod shape;
mod table;
mod text;
mod unpack;
mod xml;
pub use unpack::{Budget, MAX_ELEMENTS};
pub use xml::{MAX_DEPTH, attribute, reference};

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha1::{Digest as _, Sha1};

use color::Theme;
use pkg::Package;
use xml::Node;

/// Conversion errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid PPTX package: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("invalid PPTX: {0}")]
    Invalid(String),
}

/// The conversion result before it is written to disk.
pub struct Conversion {
    /// The `presentation.json` document.
    pub document: Value,
    /// Extracted files, keyed by their path relative to the output directory
    /// (`images/<name>-<hash>.<ext>`, `fonts/<name>-<style>-<hash>.<ext>`).
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Conversion {
    /// `presentation.json` exactly as written (two-space indent, trailing newline).
    #[must_use]
    pub fn json_text(&self) -> String {
        let mut s = serde_json::to_string_pretty(&self.document).unwrap_or_default();
        s.push('\n');
        s
    }
}

/// Convert a package held in memory.
pub fn convert<R: Read + Seek>(reader: R) -> Result<Conversion, Error> {
    let pkg = Package::open(reader)?;
    Converter::new(&pkg)?.run()
}

/// Convert `pptx` into `out_dir` (created if needed): `presentation.json`,
/// `fonts/` and `images/`. Returns the path of `presentation.json`.
pub fn convert_file(pptx: &Path, out_dir: &Path) -> Result<PathBuf, Error> {
    let file = std::fs::File::open(pptx)?;
    let conv = convert(std::io::BufReader::new(file))?;
    write_output(&conv, out_dir)
}

/// Write a conversion into `out_dir`.
pub fn write_output(conv: &Conversion, out_dir: &Path) -> Result<PathBuf, Error> {
    std::fs::create_dir_all(out_dir.join("fonts"))?;
    std::fs::create_dir_all(out_dir.join("images"))?;
    for (rel, data) in &conv.files {
        std::fs::write(out_dir.join(rel), data)?;
    }
    let path = out_dir.join("presentation.json");
    std::fs::write(&path, conv.json_text())?;
    Ok(path)
}

/// Per-part context: the part name and its relationships.
pub(crate) struct Part {
    pub rels: Vec<pkg::Rel>,
}

impl Part {
    fn new(pkg: &Package, name: &str) -> Self {
        Self { rels: pkg.rels(name) }
    }

    pub fn target(&self, id: &str) -> Option<&pkg::Rel> {
        self.rels.iter().find(|r| r.id == id)
    }
}

/// A master or layout with its placeholders and text styles.
pub(crate) struct StyleSource {
    pub part: Part,
    pub root: Node,
}

impl StyleSource {
    pub fn sp_tree(&self) -> Option<&Node> {
        self.root.at(&["p:cSld", "p:spTree"])
    }

    /// Placeholder shapes on this master/layout.
    pub fn placeholders(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        if let Some(tree) = self.sp_tree() {
            for c in &tree.children {
                if c.name == "p:sp" && ph_of(c).is_some() {
                    out.push(c);
                }
            }
        }
        out
    }
}

/// `p:nvPr/p:ph` of a shape.
pub(crate) fn ph_of(shape: &Node) -> Option<&Node> {
    shape.children.iter().find(|c| c.name.starts_with("p:nv")).and_then(|nv| nv.at(&["p:nvPr", "p:ph"]))
}

pub(crate) struct Converter<'a> {
    pub pkg: &'a Package,
    pub slide_w_px: f64,
    pub slide_h_px: f64,
    pub scale: f64,
    pub files: BTreeMap<String, Vec<u8>>,
    /// sha1 of file content -> relative path (first name wins).
    pub by_hash: HashMap<String, String>,
    pub fonts_used: Vec<String>,
    pub embedded: fonts::Embedded,
}

/// Everything a slide's shapes need to resolve styles.
pub(crate) struct SlideCtx<'a> {
    pub theme: &'a Theme,
    pub clr_map: &'a HashMap<String, String>,
    pub master: &'a StyleSource,
    pub layout: Option<&'a StyleSource>,
    pub part: &'a Part,
    /// Shapes of the slide itself (as opposed to inherited master/layout decoration).
    pub is_slide: bool,
}

impl SlideCtx<'_> {
    pub fn color_ctx(&self) -> color::Ctx<'_> {
        color::Ctx { theme: self.theme, clr_map: self.clr_map, ph: None }
    }
}

impl<'a> Converter<'a> {
    fn new(pkg: &'a Package) -> Result<Self, Error> {
        let pres = pkg.xml("ppt/presentation.xml").ok_or_else(|| Error::Invalid("missing ppt/presentation.xml".into()))?;
        let size = pres.child("p:sldSz");
        let cx = size.and_then(|s| s.attr_f64("cx")).unwrap_or(12_192_000.0);
        let cy = size.and_then(|s| s.attr_f64("cy")).unwrap_or(6_858_000.0);
        Ok(Self {
            pkg,
            slide_w_px: cx / 9525.0,
            slide_h_px: cy / 9525.0,
            scale: 1280.0 / (cx / 9525.0),
            files: BTreeMap::new(),
            by_hash: HashMap::new(),
            fonts_used: Vec::new(),
            embedded: fonts::Embedded::default(),
        })
    }

    /// EMU -> unscaled pixels. Elements are built in unscaled pixels (values
    /// rounded to 2 decimals) and scaled to the 1280 px canvas by [`scale_tree`].
    pub fn px(&self, emu: f64) -> f64 {
        let _ = self;
        emu / 9525.0
    }

    /// Store an extracted file; identical content is stored once under its first name.
    pub fn store(&mut self, dir: &str, stem: &str, ext: &str, data: Vec<u8>) -> String {
        let digest = Sha1::digest(&data);
        let hash = num::hex(&digest);
        if let Some(existing) = self.by_hash.get(&hash) {
            return existing.clone();
        }
        let rel = format!("{dir}/{}-{}.{ext}", sanitize(stem), &hash[..12]);
        self.by_hash.insert(hash, rel.clone());
        self.files.insert(rel.clone(), data);
        rel
    }

    fn run(mut self) -> Result<Conversion, Error> {
        let pkg = self.pkg;
        let pres_part = Part::new(pkg, "ppt/presentation.xml");
        let pres = pkg.xml("ppt/presentation.xml").ok_or_else(|| Error::Invalid("missing ppt/presentation.xml".into()))?;
        self.embedded = fonts::extract(self.pkg, &pres, &pres_part);
        let mut layouts = Vec::new();
        let slide_ids: Vec<&Node> = pres.child("p:sldIdLst").map(|l| l.children_named("p:sldId").collect()).unwrap_or_default();
        let mut masters: HashMap<String, (StyleSource, Theme, HashMap<String, String>)> = HashMap::new();
        let mut layout_cache: HashMap<String, StyleSource> = HashMap::new();
        for (i, sid) in slide_ids.iter().enumerate() {
            let Some(rid) = sid.attr("r:id") else { continue };
            let Some(rel) = pres_part.target(rid) else { continue };
            let slide_name = rel.target.clone();
            let Some(slide_root) = pkg.xml(&slide_name) else { continue };
            let slide_part = Part::new(pkg, &slide_name);
            let layout_name = slide_part.rels.iter().find(|r| r.rel_type == "slideLayout").map(|r| r.target.clone());
            if let Some(ln) = &layout_name
                && !layout_cache.contains_key(ln)
                && let Some(root) = pkg.xml(ln)
            {
                layout_cache.insert(ln.clone(), StyleSource { part: Part::new(pkg, ln), root });
            }
            let layout = layout_name.as_ref().and_then(|n| layout_cache.get(n));
            let master_name = layout.and_then(|l| l.part.rels.iter().find(|r| r.rel_type == "slideMaster").map(|r| r.target.clone())).unwrap_or_default();
            if !masters.contains_key(&master_name) {
                let root = pkg.xml(&master_name).unwrap_or_default();
                let part = Part::new(pkg, &master_name);
                let theme = part.rels.iter().find(|r| r.rel_type == "theme").and_then(|r| pkg.xml(&r.target)).map(|t| Theme::parse(&t)).unwrap_or_default();
                let mut clr_map = HashMap::new();
                if let Some(m) = root.child("p:clrMap") {
                    for (k, v) in &m.attrs {
                        clr_map.insert(k.clone(), v.clone());
                    }
                }
                masters.insert(master_name.clone(), (StyleSource { part, root }, theme, clr_map));
            }
            let (master, theme, clr_map) = &masters[&master_name];
            let mut elements = self.slide_elements(&slide_root, &slide_part, layout, master, theme, clr_map);
            for e in &mut elements {
                scale_tree(e, self.scale);
            }
            layouts.push(json!({
                "id": format!("slide_{}", i + 1),
                "description": format!("Full slide layout converted from PPTX slide {}.", i + 1),
                "elements": elements,
            }));
        }
        let mut fonts_list = self.fonts_used.clone();
        for f in self.embedded.families() {
            if !fonts_list.contains(&f) {
                fonts_list.push(f);
            }
        }
        fonts_list.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        fonts_list.dedup();
        let font_css = self.embedded.css();
        for (rel, data) in std::mem::take(&mut self.embedded.files) {
            self.files.insert(rel, data);
        }
        let document = json!({
            "font_css": font_css,
            "fonts": fonts_list,
            "fonts_dir": "fonts",
            "images_dir": "images",
            "layouts": layouts,
        });
        Ok(Conversion { document, files: self.files })
    }

    fn slide_elements(&mut self, slide: &Node, part: &Part, layout: Option<&StyleSource>, master: &StyleSource, theme: &Theme, clr_map: &HashMap<String, String>) -> Vec<Value> {
        let mut out = Vec::new();
        // Background: the slide's own, else the layout's, else the master's.
        let bg_sources: [(Option<&Node>, &Part); 3] = [
            (slide.at(&["p:cSld", "p:bg"]), part),
            (layout.and_then(|l| l.root.at(&["p:cSld", "p:bg"])), layout.map_or(part, |l| &l.part)),
            (master.root.at(&["p:cSld", "p:bg"]), &master.part),
        ];
        if let Some((bg, bg_part)) = bg_sources.iter().find_map(|(n, p)| n.map(|n| (n, *p))) {
            let ctx = SlideCtx { theme, clr_map, master, layout, part: bg_part, is_slide: false };
            if let Some(v) = shape::background(self, bg, &ctx) {
                out.push(v);
            }
        }
        // Master and layout decoration (non-placeholder shapes).
        let show_master = layout.is_none_or(|l| l.root.attr("showMasterSp") != Some("0")) && slide.attr("showMasterSp") != Some("0");
        if show_master && let Some(tree) = master.sp_tree() {
            let ctx = SlideCtx { theme, clr_map, master, layout, part: &master.part, is_slide: false };
            for c in &tree.children {
                if ph_of(c).is_none() {
                    shape::convert(self, c, &ctx, &mut out);
                }
            }
        }
        if let Some(l) = layout
            && slide.attr("showMasterSp") != Some("0")
            && let Some(tree) = l.sp_tree()
        {
            let ctx = SlideCtx { theme, clr_map, master, layout, part: &l.part, is_slide: false };
            for c in &tree.children {
                if ph_of(c).is_none() {
                    shape::convert(self, c, &ctx, &mut out);
                }
            }
        }
        if let Some(tree) = slide.at(&["p:cSld", "p:spTree"]) {
            let ctx = SlideCtx { theme, clr_map, master, layout, part, is_slide: true };
            for c in &tree.children {
                shape::convert(self, c, &ctx, &mut out);
            }
        }
        out
    }

    pub fn note_font(&mut self, family: &str) {
        if !self.fonts_used.iter().any(|f| f == family) {
            self.fonts_used.push(family.to_owned());
        }
    }
}

/// File-name stem: runs of characters outside `[A-Za-z0-9_-]` become `_`.
pub(crate) fn sanitize(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() { "image".into() } else { out }
}

/// Insert into a JSON object map (keeps insertion order).
pub(crate) fn put(m: &mut Map<String, Value>, k: &str, v: impl Into<Value>) {
    m.insert(k.to_owned(), v.into());
}

fn scale_num(v: &mut Value, s: f64) {
    if let Some(n) = v.as_f64() {
        *v = num::json(num::round2(n * s));
    }
}

fn scale_fields(v: &mut Value, keys: &[&str], s: f64) {
    if let Value::Object(m) = v {
        for (k, x) in m.iter_mut() {
            if keys.is_empty() || keys.contains(&k.as_str()) {
                match x {
                    Value::Array(a) => a.iter_mut().for_each(|n| scale_num(n, s)),
                    _ => scale_num(x, s),
                }
            }
        }
    }
}

/// Scale the geometric values of an element tree (built in unscaled pixels).
fn scale_tree(v: &mut Value, s: f64) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                match k.as_str() {
                    "position" | "size" | "border_radius" | "padding" => scale_fields(x, &[], s),
                    "points" => {
                        if let Value::Array(a) = x {
                            for p in a {
                                scale_fields(p, &[], s);
                            }
                        }
                    }
                    "font" => scale_fields(x, &["size", "letter_spacing"], s),
                    "stroke" => scale_fields(x, &["width", "dash"], s),
                    "shadow" => scale_fields(x, &["offset_x", "offset_y", "blur"], s),
                    "marker_gap" | "marker_offset" => scale_num(x, s),
                    "corner_radii" => {
                        if let Value::Array(a) = x {
                            for n in a {
                                scale_num(n, s);
                            }
                        }
                    }
                    "borders" => {
                        if let Value::Object(b) = x {
                            b.values_mut().for_each(|side| scale_fields(side, &["width"], s));
                        }
                    }
                    _ => scale_tree(x, s),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| scale_tree(x, s)),
        _ => {}
    }
}
