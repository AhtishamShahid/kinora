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
//! | `sans-serif`, `Arial`, `Helvetica` | Liberation Sans | `LiberationSans-*.ttf` |
//! | `Courier New` | Liberation Mono | `LiberationMono-*.ttf` |
//! | `Inter`, `system-ui`, `ui-sans-serif`, `Segoe UI` | Inter | `Inter-*.otf` |
//! | `monospace` | DejaVu Sans Mono | `DejaVuSansMono*.ttf` |
//! | `Calibri`, `Cambria` | Carlito, Caladea | `Carlito-*.ttf`, `Caladea-*.ttf` |
//! | emoji (by default or with a variation selector) | Noto Color Emoji | `NotoColorEmoji.ttf` |
//! | characters missing from the list | the first with them of Liberation Serif, Inter, DejaVu Sans, WenQuanYi Zen Hei, `FreeSans`, Loma, DejaVu Sans Bold, `FreeSerif`, DejaVu Serif, DejaVu Serif Bold, DejaVu Sans Mono, Unifont, all but the first in the weight of the file | [`CHAR_FALLBACK`] |

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parley::fontique::{Blob, FontInfoOverride, FontStyle, FontWeight};
use parley::{FontContext, LayoutContext};

use crate::paint::FontFace;
use crate::resources::Resources;

/// Where a face's bytes come from.
#[derive(Debug, Clone)]
enum Source {
    File(PathBuf),
    Url(String),
}

#[derive(Debug, Clone)]
struct FaceDecl {
    /// Family as the document names it.
    family: String,
    /// Declared weight range (`None` for `auto`: the font's own value is used).
    weight: Option<(f32, f32)>,
    italic: Option<bool>,
    /// Declared by `@font-face` (web font): Blink synthesises bold for these when the face's
    /// maximum weight is below 600 and 600+ is asked for; for installed fonts when the
    /// request exceeds the face weight by more than 200.
    web: bool,
    sources: Vec<Source>,
}

/// What [`FontLibrary`] knows of a registered face.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FaceMeta {
    /// Taken for single characters: Blink synthesises bold from 600.
    pub fallback: bool,
    pub lo: f32,
    pub hi: f32,
    pub web: bool,
}

/// One registered face of a family, under its internal parley family name.
#[derive(Debug, Clone)]
struct Registered {
    name: String,
    /// [`FontFace::id`] of the face.
    key: u64,
    lo: f32,
    hi: f32,
    italic: bool,
}

/// Font registry plus the shaping contexts (one per render; not `Sync`).
pub struct FontLibrary {
    decls: HashMap<String, Vec<FaceDecl>>,
    registered: HashMap<String, Vec<Registered>>,
    meta: HashMap<u64, FaceMeta>,
    loaded: HashMap<String, (Arc<Vec<u8>>, Blob<u8>)>,
    generic: HashMap<String, String>,
    default_family: String,
    fallbacks: Vec<String>,
    emoji: Option<String>,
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
    "/usr/share/fonts/opentype/inter",
    "/usr/share/fonts/opentype/unifont",
    "/usr/share/fonts/truetype/crosextra",
    "/usr/share/fonts/opentype/tlwg",
    "/usr/share/fonts/truetype/freefont",
    "/usr/share/fonts/truetype/noto",
];

/// Files Chromium takes characters from that no family of an element has, in this order; the
/// layout engine measures with the same ones. Not every installation has all of them.
pub const CHAR_FALLBACK: &[&str] = &[
    "Inter-Regular.otf",
    "DejaVuSans.ttf",
    "wqy-zenhei.ttc",
    "FreeSans.ttf",
    "Loma.otf",
    "DejaVuSans-Bold.ttf",
    "FreeSerif.ttf",
    "DejaVuSerif.ttf",
    "DejaVuSerif-Bold.ttf",
    "DejaVuSansMono.ttf",
    "unifont.otf",
];

/// Families the fallback files are registered under.
const FALLBACK_PREFIX: &str = "\u{2}fallback ";

/// Installed families are kept apart from web fonts of the same name, which `Segoe UI` and the
/// like do not mean.
const SYSTEM_PREFIX: &str = "\u{2}system ";

/// Installed families besides the Liberation ones: name, file name before the style, styles as
/// weight, italic and file name end. The layout engine measures with the same files.
const INSTALLED: &[(&str, &str, &[(f32, bool, &str)])] = &[
    (
        "Inter",
        "Inter",
        &[
            (100.0, false, "-Thin.otf"),
            (200.0, false, "-ExtraLight.otf"),
            (300.0, false, "-Light.otf"),
            (400.0, false, "-Regular.otf"),
            (500.0, false, "-Medium.otf"),
            (600.0, false, "-SemiBold.otf"),
            (700.0, false, "-Bold.otf"),
            (800.0, false, "-ExtraBold.otf"),
            (900.0, false, "-Black.otf"),
            (100.0, true, "-ThinItalic.otf"),
            (200.0, true, "-ExtraLightItalic.otf"),
            (300.0, true, "-LightItalic.otf"),
            (400.0, true, "-Italic.otf"),
            (500.0, true, "-MediumItalic.otf"),
            (600.0, true, "-SemiBoldItalic.otf"),
            (700.0, true, "-BoldItalic.otf"),
            (800.0, true, "-ExtraBoldItalic.otf"),
            (900.0, true, "-BlackItalic.otf"),
        ],
    ),
    ("DejaVu Sans", "DejaVuSans", DEJAVU_STYLES),
    ("DejaVu Sans Mono", "DejaVuSansMono", DEJAVU_STYLES),
    ("Carlito", "Carlito", CROS_STYLES),
    ("Caladea", "Caladea", CROS_STYLES),
];
const DEJAVU_STYLES: &[(f32, bool, &str)] = &[
    (400.0, false, ".ttf"),
    (700.0, false, "-Bold.ttf"),
    (400.0, true, "-Oblique.ttf"),
    (700.0, true, "-BoldOblique.ttf"),
];
const CROS_STYLES: &[(f32, bool, &str)] = &[
    (400.0, false, "-Regular.ttf"),
    (700.0, false, "-Bold.ttf"),
    (400.0, true, "-Italic.ttf"),
    (700.0, true, "-BoldItalic.ttf"),
];

/// The font of characters shown as emoji.
pub const EMOJI: &str = "NotoColorEmoji.ttf";

/// The strike of the emoji font is 136 px wide at 109 px per em, where the font's metrics say
/// 2550/2048 em; Chromium advances by the strike.
pub(crate) const EMOJI_EXTRA_ADVANCE: f32 = 136.0 / 109.0 - 2550.0 / 2048.0;

impl FontLibrary {
    #[must_use]
    pub fn new() -> Self {
        Self {
            decls: HashMap::new(),
            registered: HashMap::new(),
            meta: HashMap::new(),
            loaded: HashMap::new(),
            generic: HashMap::new(),
            default_family: "Liberation Serif".to_owned(),
            fallbacks: Vec::new(),
            emoji: None,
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
            for (suffix, weight, italic) in [
                ("Regular", 400.0, false),
                ("Bold", 700.0, false),
                ("Italic", 400.0, true),
                ("BoldItalic", 700.0, true),
            ] {
                if let Some(p) = find(&format!("{stem}-{suffix}.ttf")) {
                    lib.add_file(family, &p, Some(weight), Some(italic));
                }
            }
        }
        for (family, stem, styles) in INSTALLED {
            for (weight, italic, end) in *styles {
                if let Some(p) = find(&format!("{stem}{end}")) {
                    lib.add_file(
                        &format!("{SYSTEM_PREFIX}{family}"),
                        &p,
                        Some(*weight),
                        Some(*italic),
                    );
                }
            }
            lib.set_alias(family, &format!("{SYSTEM_PREFIX}{family}"));
        }
        for (css, family) in [
            ("serif", "Liberation Serif"),
            ("times new roman", "Liberation Serif"),
            ("times", "Liberation Serif"),
            ("sans-serif", "Liberation Sans"),
            ("arial", "Liberation Sans"),
            ("helvetica", "Liberation Sans"),
            ("arimo", "Liberation Sans"),
            ("tinos", "Liberation Serif"),
            ("cousine", "Liberation Mono"),
            ("system-ui", "Inter"),
            ("ui-sans-serif", "Inter"),
            ("segoe ui", "Inter"),
            ("monospace", "DejaVu Sans Mono"),
            ("courier new", "Liberation Mono"),
            ("calibri", "Carlito"),
            ("cambria", "Caladea"),
        ] {
            let instead = match family {
                "Inter" => "Liberation Sans",
                "DejaVu Sans Mono" => "Liberation Mono",
                other => other,
            };
            let system = format!("{SYSTEM_PREFIX}{family}");
            let family = [system.as_str(), family]
                .into_iter()
                .find(|f| lib.has_family(f))
                .unwrap_or(instead);
            lib.set_alias(css, family);
        }
        "Liberation Serif".clone_into(&mut lib.default_family);
        for file in CHAR_FALLBACK {
            if let Some(p) = find(file) {
                let family = format!("{FALLBACK_PREFIX}{file}");
                lib.add_file(&family, &p, None, None);
                lib.add_fallback(&family);
            }
        }
        if let Some(p) = find(EMOJI) {
            lib.add_file(EMOJI, &p, None, None);
            lib.emoji = Some(EMOJI.to_owned());
        }
        lib
    }

    /// Map a CSS family name (case-insensitive) or generic keyword to a registered family,
    /// used when the name itself has no faces.
    pub fn set_alias(&mut self, css_name: &str, family: &str) {
        self.generic
            .insert(css_name.to_lowercase(), family.to_owned());
    }

    /// A registered family for characters that neither the requested families nor the
    /// fallbacks added before have.
    pub fn add_fallback(&mut self, family: &str) {
        self.fallbacks.push(family.to_owned());
    }

    fn add_decl(&mut self, decl: FaceDecl) {
        self.registered.remove(&decl.family.to_lowercase());
        self.decls
            .entry(decl.family.to_lowercase())
            .or_default()
            .push(decl);
    }

    /// Register a font file under `family` (read on first use).
    pub fn add_file(
        &mut self,
        family: &str,
        path: &Path,
        weight: Option<f32>,
        italic: Option<bool>,
    ) {
        self.add_decl(FaceDecl {
            family: family.to_owned(),
            weight: weight.map(|w| (w, w)),
            italic,
            web: false,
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
            let Some(close) = rest[open..].find('}') else {
                break;
            };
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
        self.decls.contains_key(&lc)
            || self
                .generic
                .get(&lc)
                .is_some_and(|f| self.decls.contains_key(&f.to_lowercase()))
    }

    /// Register the faces of `family` (or of the family a generic name maps to) on first
    /// use, each under its own internal family name, and return them.
    fn ensure(&mut self, family: &str, res: &dyn Resources) -> Option<Vec<Registered>> {
        let lc = family.to_lowercase();
        let lc = if self.decls.contains_key(&lc) {
            lc
        } else {
            self.generic
                .get(&lc)
                .map(|f| f.to_lowercase())
                .filter(|f| self.decls.contains_key(f))?
        };
        if let Some(r) = self.registered.get(&lc) {
            return (!r.is_empty()).then(|| r.clone());
        }
        let decls = self.decls[&lc].clone();
        let mut out = Vec::new();
        for (i, d) in decls.iter().enumerate() {
            let Some((data, blob)) = d.sources.iter().find_map(|s| self.load_cached(s, res)) else {
                continue;
            };
            let name = format!("{}\u{1}{i}", d.family);
            let ov = FontInfoOverride {
                family_name: Some(&name),
                weight: d
                    .weight
                    .filter(|(a, b)| (a - b).abs() < f32::EPSILON)
                    .map(|(a, _)| FontWeight::new(a)),
                style: d.italic.map(|i| {
                    if i {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    }
                }),
                ..Default::default()
            };
            let id = blob.id();
            let faces = self.fcx.collection.register_fonts(blob, Some(ov));
            let Some(info) = faces.iter().flat_map(|(_, infos)| infos.iter()).next() else {
                continue;
            };
            let own = info.weight().value();
            let (lo, hi) = d.weight.unwrap_or((own, own));
            let italic = d
                .italic
                .unwrap_or(!matches!(info.style(), FontStyle::Normal));
            for (_, infos) in &faces {
                for info in infos {
                    let index = info.index();
                    let key = face_key(id, index);
                    self.blobs.insert(
                        key,
                        FontFace {
                            data: data.clone(),
                            index,
                            id: key,
                        },
                    );
                    let m = self.meta.entry(key).or_insert(FaceMeta {
                        fallback: d.family.starts_with(FALLBACK_PREFIX),
                        lo,
                        hi,
                        web: d.web,
                    });
                    m.lo = m.lo.min(lo);
                    m.hi = m.hi.max(hi);
                }
            }
            out.push(Registered {
                name,
                key: face_key(id, info.index()),
                lo,
                hi,
                italic,
            });
        }
        self.registered.insert(lc, out.clone());
        (!out.is_empty()).then_some(out)
    }

    fn load_cached(&mut self, s: &Source, res: &dyn Resources) -> Option<(Arc<Vec<u8>>, Blob<u8>)> {
        let key = match s {
            Source::File(p) => format!("file:{}", p.display()),
            Source::Url(u) => format!("url:{u}"),
        };
        if let Some(v) = self.loaded.get(&key) {
            return Some(v.clone());
        }
        let data = Arc::new(load(s, res)?);
        let blob = Blob::new(data.clone() as Arc<dyn AsRef<[u8]> + Send + Sync>);
        self.loaded.insert(key, (data.clone(), blob.clone()));
        Some((data, blob))
    }

    /// Whether every face declared for `family` comes from `@font-face`.
    #[must_use]
    pub fn is_web_family(&self, family: &str) -> bool {
        self.decls
            .get(&family.to_lowercase())
            .is_some_and(|d| d.iter().all(|f| f.web))
    }

    /// Weight range, origin of a registered face (by [`FontFace::id`]).
    pub(crate) fn meta(&self, id: u64) -> Option<FaceMeta> {
        self.meta.get(&id).copied()
    }

    /// The font stack for a computed `font-family` value and the text to draw: the
    /// available listed families, then the default family when none is, then the fallbacks
    /// that have characters of `text` the others lack.
    pub(crate) fn stack(
        &mut self,
        font_family: &str,
        text: &str,
        weight: f32,
        italic: bool,
        res: &dyn Resources,
    ) -> Vec<String> {
        let mut out: Vec<Registered> = Vec::new();
        for name in parse_family_list(font_family) {
            if let Some(f) = self
                .ensure(&name, res)
                .and_then(|faces| select_face(&faces, weight, italic))
                && !out.iter().any(|o| o.name == f.name)
            {
                out.push(f);
            }
        }
        let mut missing: Vec<char> = text
            .chars()
            .filter(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{fe00}'..='\u{fe0f}'))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        let listed = !out.is_empty();
        for f in &out {
            self.drop_covered(&mut missing, f.key);
        }
        let default = std::iter::once(self.default_family.clone());
        let chain: Vec<String> = default.chain(self.fallbacks.iter().cloned()).collect();
        for (k, family) in chain.iter().enumerate() {
            if missing.is_empty() && (k > 0 || listed) {
                break;
            }
            let Some(f) = self
                .ensure(family, res)
                .and_then(|faces| select_face(&faces, weight, italic))
            else {
                continue;
            };
            let before = missing.len();
            self.drop_covered(&mut missing, f.key);
            if (missing.len() < before || k == 0 && !listed)
                && !out.iter().any(|o| o.name == f.name)
            {
                out.push(f);
            }
        }
        out.into_iter().map(|f| f.name).collect()
    }

    /// Remove the characters a face has from `missing`.
    fn drop_covered(&self, missing: &mut Vec<char>, key: u64) {
        use skrifa::MetadataProvider;
        if missing.is_empty() {
            return;
        }
        let Some(face) = self.blobs.get(&key) else {
            return;
        };
        if let Ok(font) = skrifa::FontRef::from_index(&face.data, face.index) {
            let map = font.charmap();
            missing.retain(|&c| map.map(c).is_none_or(|g| g.to_u32() == 0));
        }
    }

    /// The registered name of the emoji font, if it is installed.
    pub(crate) fn emoji_face(&mut self, res: &dyn Resources) -> Option<String> {
        let family = self.emoji.clone()?;
        Some(self.ensure(&family, res)?.first()?.name.clone())
    }

    /// The [`FontFace`] for a shaped run's font data.
    pub(crate) fn face(&mut self, data: &parley::FontData) -> FontFace {
        let key = face_key(data.data.id(), data.index);
        if let Some(f) = self.blobs.get(&key) {
            return f.clone();
        }
        let face = FontFace {
            data: Arc::new(data.data.data().to_vec()),
            index: data.index,
            id: key,
        };
        self.blobs.insert(key, face.clone());
        face
    }
}

/// CSS Fonts 4 font matching (§5.2) over one family's faces: style first, then weight;
/// among equally good faces the one declared last wins, as in Blink.
fn select_face(faces: &[Registered], weight: f32, italic: bool) -> Option<Registered> {
    let styled: Vec<&Registered> = {
        let want: Vec<&Registered> = faces.iter().filter(|f| f.italic == italic).collect();
        if want.is_empty() {
            faces.iter().collect()
        } else {
            want
        }
    };
    // Lower score is better.
    let score = |f: &Registered| -> (u8, f32) {
        if (f.lo..=f.hi).contains(&weight) {
            return (0, 0.0);
        }
        let above = f.lo > weight;
        if (400.0..=500.0).contains(&weight) {
            if above && f.lo <= 500.0 {
                (1, f.lo - weight)
            } else if !above {
                (2, weight - f.hi)
            } else {
                (3, f.lo - weight)
            }
        } else if weight < 400.0 {
            if above {
                (2, f.lo - weight)
            } else {
                (1, weight - f.hi)
            }
        } else if above {
            (1, f.lo - weight)
        } else {
            (2, weight - f.hi)
        }
    };
    let mut best: Option<(&Registered, (u8, f32))> = None;
    for f in styled {
        let s = score(f);
        if best.is_none_or(|(_, b)| s.0 < b.0 || (s.0 == b.0 && s.1 <= b.1)) {
            best = Some((f, s));
        }
    }
    best.map(|(f, _)| f.clone())
}

fn face_key(blob: u64, index: u32) -> u64 {
    blob.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(index)
}

fn load(s: &Source, res: &dyn Resources) -> Option<Vec<u8>> {
    let bytes = match s {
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
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k.trim().to_lowercase().as_str() {
            "font-family" => family = parse_family_list(v).into_iter().next(),
            "font-weight" => {
                let parts: Vec<&str> = v.split_whitespace().collect();
                let w = |t: &str| match t {
                    "normal" => Some(400.0),
                    "bold" => Some(700.0),
                    n => n.parse::<f32>().ok(),
                };
                weight = match parts.as_slice() {
                    [one] => w(one).map(|x| (x, x)),
                    [a, b] => w(a).zip(w(b)).map(|(a, b)| (a.min(b), a.max(b))),
                    _ => None,
                };
            }
            "font-style" => italic = Some(v.starts_with("italic") || v.starts_with("oblique")),
            "src" => {
                for part in v.split("url(").skip(1) {
                    let Some(end) = part.find(')') else { continue };
                    let url = part[..end].trim().trim_matches(|c| c == '"' || c == '\'');
                    let lower = url.to_lowercase();
                    if std::path::Path::new(url)
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("woff2"))
                        || lower.contains("format(\"woff2\")")
                    {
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
    Some(FaceDecl {
        family,
        weight,
        italic,
        web: true,
        sources,
    })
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
        assert_eq!(
            parse_family_list("\"Albert Sans\", Arial, sans-serif"),
            ["Albert Sans", "Arial", "sans-serif"]
        );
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
        assert_eq!(syne.weight, Some((400.0, 800.0)));
        assert!(matches!(&syne.sources[0], Source::Url(u) if u == "/v/Syne[wght].ttf"));
    }
}
