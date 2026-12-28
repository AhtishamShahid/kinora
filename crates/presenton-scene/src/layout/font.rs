//! Fonts for native layout: `@font-face` faces registered under their CSS alias (every face
//! gets its own internal parley family so weight matching never picks a sibling), CSS font
//! matching, the fixed system-font table that reproduces the golden environment
//! (docs/export-design.md §8 decision 4), and Chromium's rounded font metrics.
//!
//! # Fixed fallback chain (golden environment, recorded with `tools/scene-layout/probe-fonts.mjs`)
//!
//! | CSS family | resolves to |
//! |---|---|
//! | `Arial`, `Helvetica`, `Arimo`, `Liberation Sans`, `sans-serif` | Liberation Sans |
//! | `Times New Roman`, `Tinos`, `Liberation Serif`, `serif`, any unavailable family at the end of a list (Chromium's standard font) | Liberation Serif |
//! | `Courier New`, `Cousine`, `Liberation Mono` | Liberation Mono |
//! | `monospace` | DejaVu Sans Mono |
//! | `Segoe UI`, `system-ui`, `ui-sans-serif`, `Inter` | Inter |
//! | `DejaVu Sans` | DejaVu Sans |
//! | `Calibri` / `Cambria` | Carlito / Caladea |
//! | anything else not supplied by `@font-face` (`Albert Sans`, `Tahoma`, `Noto Sans Arabic`, `Roboto`, ...) | unavailable |
//!
//! Characters no family of the list covers fall back to Liberation Serif (the standard font:
//! Hebrew, Greek, Cyrillic) in the weight asked for, then, in this order and always regular, to
//! Inter, DejaVu Sans (Arabic), WenQuanYi Zen Hei (CJK), FreeSans (Devanagari), Loma (Thai),
//! FreeSerif, DejaVu Sans Mono and Unifont. Emoji come from Noto Color Emoji before any other.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use parley::fontique::{Blob, FontInfoOverride};
use parley::FontContext;
use read_fonts::{FontRef, TableProvider};

/// Supplies resource bytes (fonts by URL as the document references them, system fonts by
/// file name from the table above, images by URL).
pub trait Resources {
    /// Bytes of a document resource (`@font-face` source, image).
    fn fetch(&self, url: &str) -> Option<Arc<Vec<u8>>>;
    /// Bytes of a system font file (e.g. `LiberationSans-Regular.ttf`).
    fn system_font(&self, file: &str) -> Option<Arc<Vec<u8>>>;
}

/// System families: CSS name (lower case) → faces (weight, italic, file).
type SysFaces = &'static [(u16, bool, &'static str)];
const LIB_SANS: SysFaces = &[
    (400, false, "LiberationSans-Regular.ttf"),
    (700, false, "LiberationSans-Bold.ttf"),
    (400, true, "LiberationSans-Italic.ttf"),
    (700, true, "LiberationSans-BoldItalic.ttf"),
];
const LIB_SERIF: SysFaces = &[
    (400, false, "LiberationSerif-Regular.ttf"),
    (700, false, "LiberationSerif-Bold.ttf"),
    (400, true, "LiberationSerif-Italic.ttf"),
    (700, true, "LiberationSerif-BoldItalic.ttf"),
];
const LIB_MONO: SysFaces = &[
    (400, false, "LiberationMono-Regular.ttf"),
    (700, false, "LiberationMono-Bold.ttf"),
    (400, true, "LiberationMono-Italic.ttf"),
    (700, true, "LiberationMono-BoldItalic.ttf"),
];
const DEJAVU_MONO: SysFaces = &[
    (400, false, "DejaVuSansMono.ttf"),
    (700, false, "DejaVuSansMono-Bold.ttf"),
    (400, true, "DejaVuSansMono-Oblique.ttf"),
    (700, true, "DejaVuSansMono-BoldOblique.ttf"),
];
const DEJAVU: SysFaces = &[
    (400, false, "DejaVuSans.ttf"),
    (700, false, "DejaVuSans-Bold.ttf"),
    (400, true, "DejaVuSans-Oblique.ttf"),
    (700, true, "DejaVuSans-BoldOblique.ttf"),
];
const INTER: SysFaces = &[
    (100, false, "Inter-Thin.otf"),
    (200, false, "Inter-ExtraLight.otf"),
    (300, false, "Inter-Light.otf"),
    (400, false, "Inter-Regular.otf"),
    (500, false, "Inter-Medium.otf"),
    (600, false, "Inter-SemiBold.otf"),
    (700, false, "Inter-Bold.otf"),
    (800, false, "Inter-ExtraBold.otf"),
    (900, false, "Inter-Black.otf"),
    (100, true, "Inter-ThinItalic.otf"),
    (200, true, "Inter-ExtraLightItalic.otf"),
    (300, true, "Inter-LightItalic.otf"),
    (400, true, "Inter-Italic.otf"),
    (500, true, "Inter-MediumItalic.otf"),
    (600, true, "Inter-SemiBoldItalic.otf"),
    (700, true, "Inter-BoldItalic.otf"),
    (800, true, "Inter-ExtraBoldItalic.otf"),
    (900, true, "Inter-BlackItalic.otf"),
];
const CARLITO: SysFaces = &[
    (400, false, "Carlito-Regular.ttf"),
    (700, false, "Carlito-Bold.ttf"),
    (400, true, "Carlito-Italic.ttf"),
    (700, true, "Carlito-BoldItalic.ttf"),
];
const CALADEA: SysFaces = &[
    (400, false, "Caladea-Regular.ttf"),
    (700, false, "Caladea-Bold.ttf"),
    (400, true, "Caladea-Italic.ttf"),
    (700, true, "Caladea-BoldItalic.ttf"),
];

/// The documented system table (see the module docs).
#[must_use]
pub fn system_family(name: &str) -> Option<SysFaces> {
    Some(match name.to_ascii_lowercase().as_str() {
        "arial" | "helvetica" | "arimo" | "liberation sans" | "sans-serif" => LIB_SANS,
        "times new roman" | "times" | "tinos" | "liberation serif" | "serif" => LIB_SERIF,
        "courier new" | "cousine" | "liberation mono" => LIB_MONO,
        "monospace" => DEJAVU_MONO,
        "segoe ui" | "system-ui" | "ui-sans-serif" | "inter" => INTER,
        "dejavu sans" => DEJAVU,
        "dejavu sans mono" => DEJAVU_MONO,
        "calibri" | "carlito" => CARLITO,
        "cambria" | "caladea" => CALADEA,
        _ => return None,
    })
}

/// Generic families Chromium resolves without a font list match (`snapshot.js` reports them
/// as the used family when the list reaches them).
#[must_use]
pub fn is_generic(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui" | "math" | "emoji" | "fangsong"
            | "ui-serif" | "ui-sans-serif" | "ui-monospace" | "ui-rounded"
    )
}

/// Per-character system fallback after the standard font, always in the regular weight. The
/// FreeFont and Thai files are not in every installation.
const CHAR_FALLBACK: &[&str] = &[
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

/// Characters shown as emoji.
const EMOJI: &str = "NotoColorEmoji.ttf";

/// The bitmap strike of the emoji font scales by its nominal size: 136 px wide at 109 px per
/// em, where the font's metrics say 2550/2048 em.
pub const EMOJI_EXTRA_ADVANCE: f32 = 136.0 / 109.0 - 2550.0 / 2048.0;

/// Chromium's rounded metrics for one face at one size.
#[derive(Debug, Clone, Copy, Default)]
pub struct Metrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
}

impl Metrics {
    /// `normal` line height.
    #[must_use]
    pub fn line_spacing(&self) -> f32 {
        self.ascent + self.descent + self.line_gap
    }
}

#[derive(Debug)]
pub struct Face {
    /// Internal parley family name.
    pub alias: String,
    pub weight: (f32, f32),
    pub italic: bool,
    pub web: bool,
    /// Units per em and Skia-selected ascender / descender (positive down) / line gap.
    upem: f32,
    asc: f32,
    desc: f32,
    gap: f32,
    x_height: f32,
    underline: f32,
    pub has_opsz: bool,
    coverage: Option<HashMap<u32, bool>>,
    data: Arc<Vec<u8>>,
}

/// Invisible operators (function application and the like): no font is asked for them.
pub fn is_invisible(c: char) -> bool {
    matches!(c, '\u{2060}'..='\u{2064}')
}

impl Face {
    #[must_use]
    pub fn metrics(&self, size: f32) -> Metrics {
        let s = size / self.upem;
        let mut ascent = (self.asc * s).round();
        let mut descent = (self.desc * s).round();
        let raw_asc = self.asc * s;
        let raw_desc = self.desc * s;
        if raw_asc < 3.0 || raw_asc + raw_desc < 2.0 {
            ascent = raw_asc;
            descent = raw_desc;
        }
        let line_gap = (self.gap * s).round();
        let _ = &mut descent;
        Metrics { ascent, descent, line_gap, x_height: self.x_height * s }
    }

    /// The tables of the font.
    pub fn font(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.data, 0).ok()
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn upem(&self) -> f32 {
        self.upem
    }

    /// Thickness the font suggests for an underline.
    pub fn underline(&self, size: f32) -> f32 {
        self.underline * size / self.upem
    }

    /// The glyph of a character.
    pub fn glyph(&self, c: char) -> Option<u32> {
        self.font()?.cmap().ok()?.map_codepoint(u32::from(c)).map(read_fonts::types::GlyphId::to_u32).filter(|&g| g != 0)
    }

    /// Whether the face has a glyph for `c`.
    pub fn covers(&mut self, c: char) -> bool {
        let cp = u32::from(c);
        if let Some(&v) = self.coverage.as_ref().and_then(|known| known.get(&cp)) {
            return v;
        }
        let v = self.glyph(c).is_some();
        self.coverage.get_or_insert_default().insert(cp, v);
        v
    }

    /// Whether the face has the substitutions of the OpenType feature `tag`.
    pub fn substitutes(&self, tag: [u8; 4]) -> bool {
        FontRef::from_index(&self.data, 0)
            .ok()
            .and_then(|f| f.gsub().ok())
            .and_then(|gsub| gsub.feature_list().ok())
            .is_some_and(|list| list.feature_records().iter().any(|r| r.feature_tag().to_be_bytes() == tag))
    }
}

/// Top of the letter x, for fonts that do not declare their x-height.
fn height_of_x(font: &read_fonts::FontRef<'_>) -> Option<f32> {
    let glyph = font.cmap().ok()?.map_codepoint('x')?;
    let head = font.head().ok()?;
    let loca = font.loca(head.index_to_loc_format() == 1).ok()?;
    let outline = loca.get_glyf(glyph, &font.glyf().ok()?).ok()??;
    Some(f32::from(outline.y_max())).filter(|&h| h > 0.0)
}

/// Units per em, ascent, descent, line gap, x-height, underline thickness, optical sizes.
fn read_metrics(data: &[u8], index: u32) -> Option<(f32, f32, f32, f32, f32, f32, bool)> {
    let font = read_fonts::FontRef::from_index(data, index).ok()?;
    let upem = f32::from(font.head().ok()?.units_per_em());
    let hhea = font.hhea().ok();
    let os2 = font.os2().ok();
    let (mut asc, mut desc, mut gap) = hhea.as_ref().map_or((0.0, 0.0, 0.0), |h| {
        (f32::from(h.ascender().to_i16()), f32::from(h.descender().to_i16()), f32::from(h.line_gap().to_i16()))
    });
    if let Some(os2) = &os2 {
        let typo = (f32::from(os2.s_typo_ascender()), f32::from(os2.s_typo_descender()), f32::from(os2.s_typo_line_gap()));
        let use_typo = os2.fs_selection().bits() & (1 << 7) != 0;
        if use_typo {
            (asc, desc, gap) = typo;
        } else if asc == 0.0 && desc == 0.0 {
            if typo.0 != 0.0 || typo.1 != 0.0 {
                (asc, desc, gap) = typo;
            } else {
                asc = f32::from(os2.us_win_ascent());
                desc = -f32::from(os2.us_win_descent());
                gap = 0.0;
            }
        }
    }
    let axes: Vec<String> = font
        .fvar()
        .ok()
        .and_then(|f| f.axes().ok().map(|a| a.iter().map(|x| x.axis_tag().to_string()).collect()))
        .unwrap_or_default();
    let x_height = os2.and_then(|t| t.sx_height()).map_or(0.0, f32::from);
    let x_height = if x_height > 0.0 { x_height } else { height_of_x(&font).unwrap_or(asc * 0.56) };
    let underline = font.post().map_or(0.0, |p| f32::from(p.underline_thickness().to_i16()));
    Some((upem, asc, -desc, gap, x_height, underline, axes.iter().any(|a| a == "opsz")))
}

/// The font database of one layout run.
pub struct FontDb<'r> {
    pub fcx: FontContext,
    pub faces: Vec<Face>,
    /// Web families (lower-case CSS alias) → faces.
    web: HashMap<String, Vec<usize>>,
    /// System faces by file name.
    sys_files: HashMap<&'static str, Option<usize>>,
    res: &'r dyn Resources,
    /// Fetched web font bytes by URL.
    fetched: HashMap<String, Option<Arc<Vec<u8>>>>,
    /// Web faces that are loaded in the browser's sense.
    pub loaded: HashSet<usize>,
    counter: usize,
}

impl<'r> FontDb<'r> {
    #[must_use]
    pub fn new(res: &'r dyn Resources) -> Self {
        let mut fcx = FontContext::new();
        // Deterministic: no system font discovery beyond what we register.
        let _ = &mut fcx;
        FontDb {
            fcx,
            faces: Vec::new(),
            web: HashMap::new(),
            sys_files: HashMap::new(),
            res,
            fetched: HashMap::new(),
            loaded: HashSet::new(),
            counter: 0,
        }
    }

    fn register(&mut self, data: Arc<Vec<u8>>, weight: (f32, f32), italic: bool, web: bool) -> Option<usize> {
        let (upem, asc, desc, gap, x_height, underline, has_opsz) = read_metrics(&data, 0)?;
        self.counter += 1;
        let alias = format!("presenton-face-{}", self.counter);
        let ov = FontInfoOverride {
            family_name: Some(&alias),
            ..Default::default()
        };
        self.fcx.collection.register_fonts(Blob::new(Arc::clone(&data) as Arc<dyn AsRef<[u8]> + Send + Sync>), Some(ov));
        self.faces.push(Face {
            alias,
            weight,
            italic,
            web,
            upem,
            asc,
            desc,
            gap,
            x_height,
            underline,
            has_opsz,
            coverage: None,
            data,
        });
        Some(self.faces.len() - 1)
    }

    /// Register an `@font-face` rule (first loadable source).
    pub fn add_font_face(&mut self, f: &super::css::FontFace) {
        for src in &f.src {
            let data = if let Some(d) = self.fetched.get(src) {
                d.clone()
            } else {
                let d = self.res.fetch(src);
                self.fetched.insert(src.clone(), d.clone());
                d
            };
            if let Some(data) = data {
                if let Some(i) = self.register(data, f.weight, f.italic, true) {
                    self.web.entry(f.family.to_ascii_lowercase()).or_default().push(i);
                }
                return;
            }
        }
    }

    fn sys_face(&mut self, file: &'static str, weight: u16, italic: bool) -> Option<usize> {
        if let Some(v) = self.sys_files.get(file) {
            return *v;
        }
        let w = f32::from(weight);
        let face = self.res.system_font(file).and_then(|d| self.register(d, (w, w), italic, false));
        self.sys_files.insert(file, face);
        face
    }

    /// CSS font matching within a set of (weight range, italic) candidates.
    fn pick(cands: &[(f32, f32, bool)], weight: f32, italic: bool) -> Option<usize> {
        if cands.is_empty() {
            return None;
        }
        let style_ok: Vec<usize> = (0..cands.len()).filter(|&i| cands[i].2 == italic).collect();
        let pool: Vec<usize> = if style_ok.is_empty() { (0..cands.len()).collect() } else { style_ok };
        // Exact range hit.
        if let Some(&i) = pool.iter().find(|&&i| cands[i].0 <= weight && weight <= cands[i].1) {
            return Some(i);
        }
        let below = |i: usize| cands[i].1 < weight;
        let dist_down = |i: usize| weight - cands[i].1;
        let dist_up = |i: usize| cands[i].0 - weight;
        let best_down = pool.iter().copied().filter(|&i| below(i)).min_by(|&a, &b| dist_down(a).total_cmp(&dist_down(b)));
        let best_up = pool.iter().copied().filter(|&i| !below(i)).min_by(|&a, &b| dist_up(a).total_cmp(&dist_up(b)));
        if (400.0..=500.0).contains(&weight) {
            // Up to 500 first, then down, then up.
            if let Some(u) = best_up
                && cands[u].0 <= 500.0
            {
                return Some(u);
            }
            best_down.or(best_up)
        } else if weight < 400.0 {
            best_down.or(best_up)
        } else {
            best_up.or(best_down)
        }
    }

    /// The face for `family` at weight/style, if the family is available (web or system).
    pub fn match_family(&mut self, family: &str, weight: f32, italic: bool) -> Option<usize> {
        let key = family.to_ascii_lowercase();
        if let Some(list) = self.web.get(&key) {
            let cands: Vec<(f32, f32, bool)> = list.iter().map(|&i| (self.faces[i].weight.0, self.faces[i].weight.1, self.faces[i].italic)).collect();
            let list = list.clone();
            return Self::pick(&cands, weight, italic).map(|i| list[i]);
        }
        let sys = system_family(family)?;
        let cands: Vec<(f32, f32, bool)> = sys.iter().map(|(w, it, _)| (f32::from(*w), f32::from(*w), *it)).collect();
        let i = Self::pick(&cands, weight, italic)?;
        let (w, it, file) = sys[i];
        self.sys_face(file, w, it)
    }

    #[must_use]
    pub fn is_web_family(&self, family: &str) -> bool {
        self.web.contains_key(&family.to_ascii_lowercase())
    }

    /// Chromium's "standard" font (used when nothing in a list is available).
    pub fn default_face(&mut self, weight: f32, italic: bool) -> Option<usize> {
        self.match_family("Times New Roman", weight, italic)
    }

    /// Faces the characters of `text` need beyond `stack`, in the order of the system's
    /// fallback chain. Files are only read when a character asks for them.
    pub fn fallback(&mut self, stack: &[usize], text: &str, weight: f32, italic: bool) -> Vec<usize> {
        let mut missing: Vec<char> = text.chars().filter(|&c| !c.is_whitespace() && !c.is_control() && !is_invisible(c)).collect();
        missing.sort_unstable();
        missing.dedup();
        for &f in stack {
            missing.retain(|&c| !self.faces[f].covers(c));
        }
        let mut out = Vec::new();
        let mut chain = CHAR_FALLBACK.iter();
        let mut next = if missing.is_empty() { None } else { self.default_face(weight, italic) };
        while !missing.is_empty() {
            if let Some(f) = next
                && !stack.contains(&f)
            {
                let before = missing.len();
                missing.retain(|&c| !self.faces[f].covers(c));
                if missing.len() < before {
                    out.push(f);
                }
            }
            let Some(file) = chain.next() else { break };
            next = self.sys_face(file, 400, false);
        }
        out
    }

    /// The emoji font, if installed.
    pub fn emoji_face(&mut self) -> Option<usize> {
        self.sys_face(EMOJI, 400, false)
    }

    /// The faces text in `families` renders with: every available family's matched face in
    /// list order, or the standard font when there is none. The first one's metrics define the
    /// inline box.
    pub fn stack(&mut self, families: &[String], weight: f32, italic: bool) -> Vec<usize> {
        let mut out = Vec::new();
        for f in families {
            if let Some(face) = self.match_family(f, weight, italic)
                && !out.contains(&face)
            {
                out.push(face);
            }
        }
        if out.is_empty() {
            out.extend(self.default_face(weight, italic));
        }
        out
    }

    /// Whether a web family's face for (weight, italic) is loaded; system families are
    /// available per the table. Mirrors `snapshot.js`'s availability probe.
    pub fn available(&mut self, family: &str, weight: f32, italic: bool) -> bool {
        if self.is_web_family(family) {
            return self.match_family(family, weight, italic).is_some_and(|f| self.loaded.contains(&f));
        }
        system_family(family).is_some()
    }

    /// `document.fonts.load("<weight> 16px <family>")`.
    pub fn load(&mut self, family: &str, weight: f32, italic: bool) {
        if self.is_web_family(family)
            && let Some(f) = self.match_family(family, weight, italic)
        {
            self.loaded.insert(f);
        }
    }
}
