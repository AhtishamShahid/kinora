//! Font sources and matching.
//!
//! Faces are registered under the family name the document uses (the CSS `@font-face`
//! alias), never under the font's internal name (docs/export-design.md E3), and are loaded
//! lazily: a face's bytes are read the first time its family is used.
//!
//! When no family of a `font-family` list is available, Chromium uses its default fonts.
//! [`FontLibrary::with_default_chain`] reproduces the golden environment's result with a
//! fixed, documented chain (decision 4 of docs/export-design.md §8):
//!
//! | CSS | Family | Files |
//! |---|---|---|
//! | no family available, `serif`, `Times New Roman` | Liberation Serif | `LiberationSerif-*.ttf` |
//! | `sans-serif`, `Arial`, `Helvetica`, `system-ui` | Liberation Sans | `LiberationSans-*.ttf` |
//! | `monospace`, `Courier New` | Liberation Mono | `LiberationMono-*.ttf` |
//! | characters missing from the list: general | DejaVu Sans | `DejaVuSans*.ttf` |
//! | CJK, Hangul, full-width forms | WenQuanYi Zen Hei | `wqy-zenhei.ttc` |
//! | emoji | Noto Color Emoji (not drawable: no outlines) | — |

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parley::fontique::{Blob, FontInfoOverride, FontStyle, FontWeight};
use parley::{FontContext, LayoutContext};

use crate::paint::FontFace;
use crate::resources::Resources;

/// Where a face's bytes come from.
#[derive(Debug, Clone)]
enum Source {
    Bytes(Arc<Vec<u8>>),
    File(PathBuf),
    Url(String),
}

#[derive(Debug, Clone)]
struct FaceDecl {
    /// Family as the document names it.
    family: String,
    /// Declared weight (`None` for a range or `auto`: the font's own value is used).
    weight: Option<f32>,
    italic: Option<bool>,
    sources: Vec<Source>,
}

/// A fallback family used for characters that the requested families do not cover.
#[derive(Debug, Clone)]
struct Fallback {
    family: String,
    /// Inclusive code point ranges the family is tried for.
    ranges: Vec<(u32, u32)>,
}

/// Font registry plus the shaping contexts (one per render; not `Sync`).
pub struct FontLibrary {
    decls: HashMap<String, Vec<FaceDecl>>,
    registered: HashSet<String>,
    generic: HashMap<String, String>,
    default_family: String,
    fallbacks: Vec<Fallback>,
    blobs: HashMap<u64, FontFace>,
    pub(crate) fcx: FontContext,
    pub(crate) lcx: LayoutContext<()>,
}

impl Default for FontLibrary {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FontLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontLibrary")
            .field("families", &self.decls.len())
            .field("registered", &self.registered.len())
            .finish_non_exhaustive()
    }
}

/// Directories searched by [`FontLibrary::with_default_chain`] for the fallback files.
pub const DEFAULT_FONT_DIRS: &[&str] = &[
    "/usr/share/fonts/truetype/liberation",
    "/usr/share/fonts/truetype/liberation2",
    "/usr/share/fonts/liberation",
    "/usr/share/fonts/truetype/dejavu",
    "/usr/share/fonts/dejavu",
    "/usr/share/fonts/truetype/wqy",
    "/usr/share/fonts/wqy-zenhei",
];

impl FontLibrary {
    #[must_use]
    pub fn new() -> Self {
        Self {
            decls: HashMap::new(),
            registered: HashSet::new(),
            generic: HashMap::new(),
            default_family: "Liberation Serif".to_owned(),
            fallbacks: Vec::new(),
            blobs: HashMap::new(),
            fcx: FontContext::new(),
            lcx: LayoutContext::new(),
        }
    }

    /// A library with the fixed default chain (module docs), looked up in `dirs`
    /// ([`DEFAULT_FONT_DIRS`] when empty). Missing files are skipped.
    #[must_use]
    pub fn with_default_chain(dirs: &[PathBuf]) -> Self {
        let mut lib = Self::new();
        let dirs: Vec<PathBuf> = if dirs.is_empty() {
            DEFAULT_FONT_DIRS.iter().map(PathBuf::from).collect()
        } else {
            dirs.to_vec()
        };
        let find = |name: &str| dirs.iter().map(|d| d.join(name)).find(|p| p.is_file());
        for (family, stem) in [
            ("Liberation Serif", "LiberationSerif"),
            ("Liberation Sans", "LiberationSans"),
            ("Liberation Mono", "LiberationMono"),
        ] {
            for (suffix, weight, italic) in
                [("Regular", 400.0, false), ("Bold", 700.0, false), ("Italic", 400.0, true), ("BoldItalic", 700.0, true)]
            {
                if let Some(p) = find(&format!("{stem}-{suffix}.ttf")) {
                    lib.add_file(family, &p, Some(weight), Some(italic));
                }
            }
        }
        for (file, weight) in [("DejaVuSans.ttf", 400.0), ("DejaVuSans-Bold.ttf", 700.0)] {
            if let Some(p) = find(file) {
                lib.add_file("DejaVu Sans", &p, Some(weight), Some(false));
            }
        }
        if let Some(p) = find("wqy-zenhei.ttc") {
            lib.add_file("WenQuanYi Zen Hei", &p, None, None);
        }
        for (css, family) in [
            ("serif", "Liberation Serif"),
            ("times new roman", "Liberation Serif"),
            ("times", "Liberation Serif"),
            ("sans-serif", "Liberation Sans"),
            ("arial", "Liberation Sans"),
            ("helvetica", "Liberation Sans"),
            ("system-ui", "Liberation Sans"),
            ("ui-sans-serif", "Liberation Sans"),
            ("-apple-system", "Liberation Sans"),
            ("monospace", "Liberation Mono"),
            ("ui-monospace", "Liberation Mono"),
            ("courier new", "Liberation Mono"),
            ("courier", "Liberation Mono"),
        ] {
            lib.set_alias(css, family);
        }
        lib.default_family = "Liberation Serif".to_owned();
        lib.add_fallback("DejaVu Sans", &[(0x80, 0x2FFF), (0xFB00, 0xFFFF)]);
        lib.add_fallback(
            "WenQuanYi Zen Hei",
            &[(0x2E80, 0x9FFF), (0xAC00, 0xD7AF), (0xF900, 0xFAFF), (0xFE30, 0xFE4F), (0xFF00, 0xFFEF), (0x20000, 0x2FFFF)],
        );
        lib
    }

    /// Map a CSS family name (case-insensitive) or generic keyword to a registered family,
    /// used when the name itself has no faces.
    pub fn set_alias(&mut self, css_name: &str, family: &str) {
        self.generic.insert(css_name.to_lowercase(), family.to_owned());
    }

    /// The family used when no family in a list is available.
    pub fn set_default_family(&mut self, family: &str) {
        self.default_family = family.to_owned();
    }

    /// A fallback family for characters in `ranges` that the requested families lack.
    pub fn add_fallback(&mut self, family: &str, ranges: &[(u32, u32)]) {
        self.fallbacks.push(Fallback { family: family.to_owned(), ranges: ranges.to_vec() });
    }

    fn add_decl(&mut self, decl: FaceDecl) {
        self.registered.remove(&decl.family.to_lowercase());
        self.decls.entry(decl.family.to_lowercase()).or_default().push(decl);
    }

    /// Register font bytes under `family`.
    pub fn add_bytes(&mut self, family: &str, data: Arc<Vec<u8>>, weight: Option<f32>, italic: Option<bool>) {
        self.add_decl(FaceDecl { family: family.to_owned(), weight, italic, sources: vec![Source::Bytes(data)] });
    }

    /// Register a font file under `family` (read on first use).
    pub fn add_file(&mut self, family: &str, path: &Path, weight: Option<f32>, italic: Option<bool>) {
        self.add_decl(FaceDecl {
            family: family.to_owned(),
            weight,
            italic,
            sources: vec![Source::File(path.to_owned())],
        });
    }

    /// Register every `@font-face` rule of a style sheet. `src` URLs are fetched through
    /// [`Resources`] on first use; only TrueType/OpenType (and WOFF 1) sources are used.
    /// Returns the number of rules registered.
    pub fn add_css(&mut self, css: &str) -> usize {
        let mut n = 0;
        let mut rest = css;
        while let Some(at) = rest.find("@font-face") {
            rest = &rest[at + "@font-face".len()..];
            let Some(open) = rest.find('{') else { break };
            let Some(close) = rest[open..].find('}') else { break };
            let body = &rest[open + 1..open + close];
            rest = &rest[open + close + 1..];
            if let Some(decl) = parse_font_face(body) {
                self.add_decl(decl);
                n += 1;
            }
        }
        n
    }

    /// `true` when `family` has registered faces (or is an alias of one).
    #[must_use]
    pub fn has_family(&self, family: &str) -> bool {
        let lc = family.to_lowercase();
        self.decls.contains_key(&lc) || self.generic.get(&lc).is_some_and(|f| self.decls.contains_key(&f.to_lowercase()))
    }

    /// Load and register the faces of `family` (case-insensitive) in the shaping context.
    /// Returns the registered family name, or `None` when it has no loadable face.
    pub(crate) fn ensure(&mut self, family: &str, res: &dyn Resources) -> Option<String> {
        let lc = family.to_lowercase();
        let lc = if self.decls.contains_key(&lc) {
            lc
        } else {
            self.generic.get(&lc).map(|f| f.to_lowercase()).filter(|f| self.decls.contains_key(f))?
        };
        let name = self.decls[&lc][0].family.clone();
        if self.registered.contains(&lc) {
            return Some(name);
        }
        self.registered.insert(lc.clone());
        let decls = self.decls[&lc].clone();
        let mut any = false;
        for d in decls {
            let Some(bytes) = d.sources.iter().find_map(|s| load(s, res)) else { continue };
            let data = Arc::new(bytes);
            let blob = Blob::new(data.clone() as Arc<dyn AsRef<[u8]> + Send + Sync>);
            let ov = FontInfoOverride {
                family_name: Some(&name),
                weight: d.weight.map(FontWeight::new),
                style: d.italic.map(|i| if i { FontStyle::Italic } else { FontStyle::Normal }),
                ..Default::default()
            };
            let id = blob.id();
            let faces = self.fcx.collection.register_fonts(blob, Some(ov));
            if !faces.is_empty() {
                any = true;
                for (_, infos) in faces {
                    for info in infos {
                        let index = info.index();
                        self.blobs.insert(face_key(id, index), FontFace { data: data.clone(), index, id: face_key(id, index) });
                    }
                }
            }
        }
        any.then_some(name)
    }

    /// The font stack for a computed `font-family` value and the text to draw: the
    /// available listed families, then the default family when none is, then the fallbacks
    /// covering characters of `text`.
    pub(crate) fn stack(&mut self, font_family: &str, text: &str, res: &dyn Resources) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in parse_family_list(font_family) {
            if let Some(f) = self.ensure(&name, res)
                && !out.contains(&f)
            {
                out.push(f);
            }
        }
        if out.is_empty() {
            let d = self.default_family.clone();
            if let Some(f) = self.ensure(&d, res) {
                out.push(f);
            }
        }
        let fallbacks = self.fallbacks.clone();
        for fb in fallbacks {
            let needed = text.chars().any(|c| {
                let c = c as u32;
                fb.ranges.iter().any(|&(a, b)| (a..=b).contains(&c))
            });
            if needed
                && let Some(f) = self.ensure(&fb.family, res)
                && !out.contains(&f)
            {
                out.push(f);
            }
        }
        out
    }

    /// The [`FontFace`] for a shaped run's font data.
    pub(crate) fn face(&mut self, data: &parley::FontData) -> FontFace {
        let key = face_key(data.data.id(), data.index);
        if let Some(f) = self.blobs.get(&key) {
            return f.clone();
        }
        let face = FontFace { data: Arc::new(data.data.data().to_vec()), index: data.index, id: key };
        self.blobs.insert(key, face.clone());
        face
    }
}

fn face_key(blob: u64, index: u32) -> u64 {
    blob.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(index)
}

fn load(s: &Source, res: &dyn Resources) -> Option<Vec<u8>> {
    let bytes = match s {
        Source::Bytes(b) => return Some(b.as_ref().clone()),
        Source::File(p) => std::fs::read(p).ok()?,
        Source::Url(u) => res.fetch(u)?,
    };
    match bytes.get(..4)? {
        b"wOFF" => crate::woff::decode_woff1(&bytes),
        b"wOF2" => None,
        _ => Some(bytes),
    }
}

/// Split a computed `font-family` value into unquoted names.
#[must_use]
pub fn parse_family_list(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in v.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => quote = Some(c),
            (None, ',') => {
                let t = cur.trim();
                if !t.is_empty() {
                    out.push(t.to_owned());
                }
                cur.clear();
            }
            (None, c) => cur.push(c),
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_owned());
    }
    out
}

fn parse_font_face(body: &str) -> Option<FaceDecl> {
    let mut family = None;
    let mut weight = None;
    let mut italic = None;
    let mut sources = Vec::new();
    for decl in split_decls(body) {
        let Some((k, v)) = decl.split_once(':') else { continue };
        let v = v.trim();
        match k.trim().to_lowercase().as_str() {
            "font-family" => family = parse_family_list(v).into_iter().next(),
            "font-weight" => {
                let parts: Vec<&str> = v.split_whitespace().collect();
                weight = match parts.as_slice() {
                    [one] => match *one {
                        "normal" => Some(400.0),
                        "bold" => Some(700.0),
                        n => n.parse().ok(),
                    },
                    _ => None,
                };
            }
            "font-style" => italic = Some(v.starts_with("italic") || v.starts_with("oblique")),
            "src" => {
                for part in v.split("url(").skip(1) {
                    let Some(end) = part.find(')') else { continue };
                    let url = part[..end].trim().trim_matches(|c| c == '"' || c == '\'');
                    let lower = url.to_lowercase();
                    if lower.ends_with(".woff2") || lower.contains("format(\"woff2\")") {
                        continue;
                    }
                    sources.push(Source::Url(url.to_owned()));
                }
            }
            _ => {}
        }
    }
    let family = family?;
    if sources.is_empty() {
        return None;
    }
    Some(FaceDecl { family, weight, italic, sources })
}

fn split_decls(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    for (i, c) in body.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ';') if depth == 0 => {
                out.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&body[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_list() {
        assert_eq!(parse_family_list("\"Albert Sans\", Arial, sans-serif"), ["Albert Sans", "Arial", "sans-serif"]);
    }

    #[test]
    fn font_face_rules() {
        let mut lib = FontLibrary::new();
        let n = lib.add_css(
            "@font-face{font-family:\"Montserrat Bold\";font-weight:700;src:url('/a/M B.ttf')format(\"truetype\")}\
             @font-face{font-family:Syne;font-style:normal;font-weight:400 800;src:url(/v/Syne[wght].ttf)format(\"truetype\")}\
             @font-face{font-family:K;src:url(/k.woff2)format(\"woff2\")}",
        );
        assert_eq!(n, 2);
        assert!(lib.has_family("montserrat bold"));
        let syne = &lib.decls["syne"][0];
        assert_eq!(syne.weight, None);
        assert!(matches!(&syne.sources[0], Source::Url(u) if u == "/v/Syne[wght].ttf"));
    }
}
