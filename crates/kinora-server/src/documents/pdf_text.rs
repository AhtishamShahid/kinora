//! pdf.js 5.6.205 `PartialEvaluator.getTextContent` (with its
//! `EvaluatorPreprocessor` / `StateManager` / `TextState`), `normalizeUnicode`
//! and `bidi`, ported statement by statement on top of `hayro-syntax`'s object
//! model and content-stream tokenizer. Also records the bounds of top-level
//! image objects (what pdfium's `FPDFPageObj_GetBounds` reports) and where
//! they are drawn, for LiteParse's OCR pass.
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::float_cmp, clippy::many_single_char_names, clippy::too_many_lines)]

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use hayro_syntax::content::UntypedIter;
use hayro_syntax::object::{Array, Dict, Name, Object, ObjRef, Stream};

use super::pdf_font::{Font, matrix};
use super::pdf_tables as t;

pub type M = [f64; 6];
pub const IDENTITY: M = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
const FONT_IDENTITY_MATRIX: M = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];

/// `Util.transform`.
#[must_use]
pub fn transform(m1: &M, m2: &M) -> M {
    [
        m1[0] * m2[0] + m1[2] * m2[1],
        m1[1] * m2[0] + m1[3] * m2[1],
        m1[0] * m2[2] + m1[2] * m2[3],
        m1[1] * m2[2] + m1[3] * m2[3],
        m1[0] * m2[4] + m1[2] * m2[5] + m1[4],
        m1[1] * m2[4] + m1[3] * m2[5] + m1[5],
    ]
}

/// A `textContent.items` entry.
#[derive(Debug, Clone)]
pub struct RawItem {
    pub str: String,
    pub width: f64,
    pub height: f64,
    pub transform: M,
}

/// An image drawn at the page's top level (pdfium page object), with the CTM it was drawn with.
#[derive(Debug, Clone)]
pub struct PlacedImage<'a> {
    pub ctm: M,
    pub src: ImageSrc<'a>,
}

/// Image XObjects are decoded lazily (only pages that get OCR need pixels);
/// inline images borrow the content stream, so they are decoded on the spot.
#[derive(Debug, Clone)]
pub enum ImageSrc<'a> {
    XObject(Stream<'a>),
    Inline(Option<super::pdf::Raster>),
}

#[derive(Clone)]
struct TextState {
    ctm: M,
    font: Option<Rc<Font>>,
    font_name: Option<String>,
    font_size: f64,
    font_matrix: M,
    text_matrix: M,
    text_line_matrix: M,
    char_spacing: f64,
    word_spacing: f64,
    leading: f64,
    text_h_scale: f64,
    text_rise: f64,
}

impl TextState {
    fn new() -> Self {
        Self {
            ctm: IDENTITY,
            font: None,
            font_name: None,
            font_size: 0.0,
            font_matrix: FONT_IDENTITY_MATRIX,
            text_matrix: IDENTITY,
            text_line_matrix: IDENTITY,
            char_spacing: 0.0,
            word_spacing: 0.0,
            leading: 0.0,
            text_h_scale: 1.0,
            text_rise: 0.0,
        }
    }

    fn translate_text_matrix(&mut self, x: f64, y: f64) {
        let m = &mut self.text_matrix;
        m[4] += m[0] * x + m[2] * y;
        m[5] += m[1] * x + m[3] * y;
    }

    fn translate_text_line_matrix(&mut self, x: f64, y: f64) {
        let m = &mut self.text_line_matrix;
        m[4] += m[0] * x + m[2] * y;
        m[5] += m[1] * x + m[3] * y;
    }

    fn carriage_return(&mut self) {
        self.translate_text_line_matrix(0.0, -self.leading);
        self.text_matrix = self.text_line_matrix;
    }
}

struct StateManager {
    state: TextState,
    stack: Vec<TextState>,
}

/// The resources a content stream sees.
#[derive(Clone)]
struct Res<'a> {
    fonts: Dict<'a>,
    xobjects: Dict<'a>,
    ext_g_states: Dict<'a>,
}

impl<'a> Res<'a> {
    fn from_dict(d: &Dict<'a>) -> Self {
        Self {
            fonts: d.get::<Dict<'_>>(b"Font").unwrap_or_default(),
            xobjects: d.get::<Dict<'_>>(b"XObject").unwrap_or_default(),
            ext_g_states: d.get::<Dict<'_>>(b"ExtGState").unwrap_or_default(),
        }
    }
}

/// Text extraction for one page.
pub struct Extractor<'a> {
    pub items: Vec<RawItem>,
    pub images: Vec<PlacedImage<'a>>,
    view_box: [f64; 4],
    font_cache: HashMap<(u32, i32), Rc<Font>>,
    fallback_font: Option<Rc<Font>>,
    /// What forms may still cost on this page.
    form_budget: usize,
}

struct Item {
    initialized: bool,
    str: Vec<String>,
    total_width: f64,
    total_height: f64,
    width: f64,
    height: f64,
    vertical: bool,
    prev_transform: Option<M>,
    prev_text_rise: f64,
    text_advance_scale: f64,
    space_in_flow_min: f64,
    space_in_flow_max: f64,
    tracking_space_min: f64,
    negative_space_max: f64,
    not_a_space: f64,
    transform: M,
}

impl Item {
    fn new() -> Self {
        Self {
            initialized: false,
            str: Vec::new(),
            total_width: 0.0,
            total_height: 0.0,
            width: 0.0,
            height: 0.0,
            vertical: false,
            prev_transform: None,
            prev_text_rise: 0.0,
            text_advance_scale: 0.0,
            space_in_flow_min: 0.0,
            space_in_flow_max: 0.0,
            tracking_space_min: f64::INFINITY,
            negative_space_max: f64::NEG_INFINITY,
            not_a_space: f64::NEG_INFINITY,
            transform: IDENTITY,
        }
    }
}

/// One `getTextContent` invocation (a page or a form XObject).
struct Run<'r, 'a> {
    ex: &'r mut Extractor<'a>,
    res: Res<'a>,
    sm: StateManager,
    item: Item,
    two_last: [String; 2],
    two_last_pos: usize,
    current: Option<TextState>,
    top_level: bool,
    seen: HashSet<(u32, i32)>,
}

/// Forms in forms: each level takes stack.
const MAX_FORM_DEPTH: usize = 32;
/// Bytes of forms read for one page. Forms that use others several times multiply: a few of them
/// would keep the program busy for ever.
const FORM_BUDGET: usize = 64 << 20;
/// What a form costs besides its content.
const FORM_COST: usize = 1024;

const TRACKING_SPACE_FACTOR: f64 = 0.102;
const NOT_A_SPACE_FACTOR: f64 = 0.03;
const NEGATIVE_SPACE_FACTOR: f64 = -0.2;
const SPACE_IN_FLOW_MIN_FACTOR: f64 = 0.102;
const SPACE_IN_FLOW_MAX_FACTOR: f64 = 0.6;
const VERTICAL_SHIFT_RATIO: f64 = 0.25;

fn js_sign(x: f64) -> f64 {
    if x.is_nan() || x == 0.0 { x } else { x.signum() }
}

fn obj_num(o: &Object<'_>) -> Option<f64> {
    match o {
        Object::Number(n) => Some(n.as_f64()),
        _ => None,
    }
}

fn key(r: ObjRef) -> (u32, i32) {
    (r.obj_number, r.gen_number)
}

impl<'a> Extractor<'a> {
    #[must_use]
    pub fn new(view_box: [f64; 4]) -> Self {
        Self { items: Vec::new(), images: Vec::new(), view_box, font_cache: HashMap::new(), fallback_font: None, form_budget: FORM_BUDGET }
    }

    /// Runs `getTextContent` over a page content stream.
    pub fn run_page(&mut self, content: &[u8], resources: &Dict<'a>) {
        let res = Res::from_dict(resources);
        let sm = StateManager { state: TextState::new(), stack: Vec::new() };
        let mut run = Run::new(self, res, sm, true, HashSet::new());
        run.exec(content);
    }

    fn load_font(&mut self, res: &Res<'a>, name: &str) -> Rc<Font> {
        if let Some(r) = res.fonts.get_ref(name.as_bytes()) {
            if let Some(f) = self.font_cache.get(&key(r)) {
                return f.clone();
            }
            let font = Rc::new(res.fonts.get::<Dict<'_>>(name.as_bytes()).map_or_else(Font::error, |d| Font::load(&d)));
            self.font_cache.insert(key(r), font.clone());
            return font;
        }
        if let Some(d) = res.fonts.get::<Dict<'_>>(name.as_bytes()) {
            return Rc::new(Font::load(&d));
        }
        self.fallback_font.get_or_insert_with(|| Rc::new(Font::fallback())).clone()
    }
}

impl<'r, 'a> Run<'r, 'a> {
    fn new(ex: &'r mut Extractor<'a>, res: Res<'a>, sm: StateManager, top_level: bool, seen: HashSet<(u32, i32)>) -> Self {
        Self {
            ex,
            res,
            sm,
            item: Item::new(),
            two_last: [" ".into(), " ".into()],
            two_last_pos: 0,
            current: None,
            top_level,
            seen,
        }
    }

    fn ts(&self) -> &TextState {
        &self.sm.state
    }

    fn save_last_char(&mut self, ch: &str) -> bool {
        let next = (self.two_last_pos + 1) % 2;
        let ret = self.two_last[self.two_last_pos] != " " && self.two_last[next] == " ";
        ch.clone_into(&mut self.two_last[self.two_last_pos]);
        self.two_last_pos = next;
        ret
    }

    fn should_add_whitespace(&self) -> bool {
        self.two_last[self.two_last_pos] != " " && self.two_last[(self.two_last_pos + 1) % 2] == " "
    }

    fn reset_last_chars(&mut self) {
        self.two_last = [" ".into(), " ".into()];
        self.two_last_pos = 0;
    }

    fn push_whitespace(&mut self, width: f64, height: f64, transform: Option<M>) {
        let transform = transform.or(self.item.prev_transform);
        self.ex.items.push(RawItem { str: " ".into(), width, height, transform: transform.unwrap_or(IDENTITY) });
    }

    fn current_text_transform(&self) -> M {
        let ts = self.ts();
        let mut tsm = [ts.font_size * ts.text_h_scale, 0.0, 0.0, ts.font_size, 0.0, ts.text_rise];
        if let Some(font) = &ts.font
            && font.is_type3
            && ts.font_size <= 1.0
            && ts.font_matrix != FONT_IDENTITY_MATRIX
        {
            let glyph_height = font.bbox[3] - font.bbox[1];
            if glyph_height > 0.0 {
                tsm[3] *= glyph_height * ts.font_matrix[3];
            }
        }
        transform(&ts.ctm, &transform(&ts.text_matrix, &tsm))
    }

    fn font_vertical(&self) -> bool {
        self.ts().font.as_ref().is_some_and(|f| f.vertical)
    }

    fn ensure_item(&mut self) {
        if self.item.initialized {
            return;
        }
        let trm = self.current_text_transform();
        self.item.transform = trm;
        if self.font_vertical() {
            self.item.width = trm[0].hypot(trm[1]);
            self.item.total_width = self.item.width;
            self.item.height = 0.0;
            self.item.total_height = 0.0;
            self.item.vertical = true;
        } else {
            self.item.width = 0.0;
            self.item.total_width = 0.0;
            self.item.height = trm[2].hypot(trm[3]);
            self.item.total_height = self.item.height;
            self.item.vertical = false;
        }
        let ts = self.ts();
        let scale_line_x = ts.text_line_matrix[0].hypot(ts.text_line_matrix[1]);
        let scale_ctm_x = ts.ctm[0].hypot(ts.ctm[1]);
        let fs = ts.font_size;
        self.item.text_advance_scale = scale_ctm_x * scale_line_x;
        self.item.tracking_space_min = fs * TRACKING_SPACE_FACTOR;
        self.item.not_a_space = fs * NOT_A_SPACE_FACTOR;
        self.item.negative_space_max = fs * NEGATIVE_SPACE_FACTOR;
        self.item.space_in_flow_min = fs * SPACE_IN_FLOW_MIN_FACTOR;
        self.item.space_in_flow_max = fs * SPACE_IN_FLOW_MAX_FACTOR;
        self.item.initialized = true;
    }

    fn update_advance_scale(&mut self) {
        if !self.item.initialized {
            return;
        }
        let ts = self.ts();
        let scale_factor = ts.ctm[0].hypot(ts.ctm[1]) * ts.text_line_matrix[0].hypot(ts.text_line_matrix[1]);
        #[allow(clippy::float_cmp)]
        if scale_factor == self.item.text_advance_scale {
            return;
        }
        if self.item.vertical {
            self.item.total_height += self.item.height * self.item.text_advance_scale;
            self.item.height = 0.0;
        } else {
            self.item.total_width += self.item.width * self.item.text_advance_scale;
            self.item.width = 0.0;
        }
        self.item.text_advance_scale = scale_factor;
    }

    fn flush(&mut self) {
        if !self.item.initialized {
            return;
        }
        if self.item.vertical {
            self.item.total_height += self.item.height * self.item.text_advance_scale;
        } else {
            self.item.total_width += self.item.width * self.item.text_advance_scale;
        }
        let text = bidi(&normalize_unicode(&self.item.str.concat()), self.item.vertical);
        self.ex.items.push(RawItem {
            str: text,
            width: self.item.total_width.abs(),
            height: self.item.total_height.abs(),
            transform: self.item.transform,
        });
        self.item.initialized = false;
        self.item.str.clear();
    }

    fn append_eol(&mut self) {
        self.reset_last_chars();
        if self.item.initialized {
            self.flush();
        } else {
            let tr = self.current_text_transform();
            self.ex.items.push(RawItem { str: String::new(), width: 0.0, height: 0.0, transform: tr });
        }
    }

    fn add_fake_spaces(&mut self, mut width: f64, transf: Option<M>, orientation: f64) -> bool {
        if orientation * self.item.space_in_flow_min <= width && width <= orientation * self.item.space_in_flow_max {
            if self.item.initialized {
                self.reset_last_chars();
                self.item.str.push(" ".into());
            }
            return false;
        }
        let mut height = 0.0;
        if self.item.vertical {
            height = width;
            width = 0.0;
        }
        self.flush();
        self.reset_last_chars();
        let tr = transf.unwrap_or_else(|| self.current_text_transform());
        self.push_whitespace(width.abs(), height.abs(), Some(tr));
        true
    }

    #[allow(clippy::too_many_lines, clippy::float_cmp)]
    fn compare_with_last_position(&mut self, glyph_width: f64) -> bool {
        let ct = self.current_text_transform();
        let (mut pos_x, mut pos_y) = (ct[4], ct[5]);
        let vb = self.ex.view_box;
        let vertical = self.font_vertical();
        if vertical {
            if pos_x < vb[0] || pos_x > vb[2] || pos_y + glyph_width < vb[1] || pos_y > vb[3] {
                return false;
            }
        } else if pos_x + glyph_width < vb[0] || pos_x > vb[2] || pos_y < vb[1] || pos_y > vb[3] {
            return false;
        }
        let Some(prev) = self.item.prev_transform else { return true };
        if self.ts().font.is_none() {
            return true;
        }
        let (mut last_x, mut last_y) = (prev[4], prev[5]);
        if last_x == pos_x && last_y == pos_y {
            return true;
        }
        let mut rotate = -1;
        if ct[0] != 0.0 && ct[1] == 0.0 && ct[2] == 0.0 {
            rotate = if ct[0] > 0.0 { 0 } else { 180 };
        } else if ct[1] != 0.0 && ct[0] == 0.0 && ct[3] == 0.0 {
            rotate = if ct[1] > 0.0 { 90 } else { 270 };
        }
        match rotate {
            0 => {}
            90 => {
                (pos_x, pos_y) = (pos_y, pos_x);
                (last_x, last_y) = (last_y, last_x);
            }
            180 => {
                (pos_x, pos_y, last_x, last_y) = (-pos_x, -pos_y, -last_x, -last_y);
            }
            270 => {
                (pos_x, pos_y) = (-pos_y, -pos_x);
                (last_x, last_y) = (-last_y, -last_x);
            }
            _ => {
                (pos_x, pos_y) = inverse_rotation(pos_x, pos_y, &ct);
                (last_x, last_y) = inverse_rotation(last_x, last_y, &prev);
            }
        }
        if vertical {
            let advance_y = (last_y - pos_y) / self.item.text_advance_scale;
            let advance_x = pos_x - last_x;
            let orientation = js_sign(if self.item.height == 0.0 || self.item.height.is_nan() { self.item.total_height } else { self.item.height });
            if advance_y < orientation * self.item.negative_space_max {
                if advance_x.abs() > 0.5 * self.item.width {
                    self.append_eol();
                    return true;
                }
                self.reset_last_chars();
                self.flush();
                return true;
            }
            if advance_x.abs() > self.item.width {
                self.append_eol();
                return true;
            }
            if advance_y <= orientation * self.item.not_a_space {
                self.reset_last_chars();
            }
            if advance_y <= orientation * self.item.tracking_space_min {
                if self.should_add_whitespace() {
                    self.reset_last_chars();
                    self.flush();
                    self.push_whitespace(0.0, advance_y.abs(), None);
                } else {
                    self.item.height += advance_y;
                }
            } else if !self.add_fake_spaces(advance_y, Some(prev), orientation) {
                if self.item.str.is_empty() {
                    self.reset_last_chars();
                    self.push_whitespace(0.0, advance_y.abs(), None);
                } else {
                    self.item.height += advance_y;
                }
            }
            if advance_x.abs() > self.item.width * VERTICAL_SHIFT_RATIO {
                self.flush();
            }
            return true;
        }
        let advance_x = (pos_x - last_x) / self.item.text_advance_scale;
        let advance_y = pos_y - last_y;
        let orientation = js_sign(if self.item.width == 0.0 || self.item.width.is_nan() { self.item.total_width } else { self.item.width });
        if advance_x < orientation * self.item.negative_space_max {
            if advance_y.abs() > 0.5 * self.item.height {
                self.append_eol();
                return true;
            }
            self.reset_last_chars();
            self.flush();
            return true;
        }
        let ts = self.ts();
        let rise_delta = ts.text_rise - self.item.prev_text_rise;
        let corrected = if rise_delta == 0.0 { advance_y } else { advance_y - ct[3] / ts.font_size * rise_delta };
        if corrected.abs() > self.item.height {
            self.append_eol();
            return true;
        }
        if advance_x <= orientation * self.item.not_a_space {
            self.reset_last_chars();
        }
        if advance_x <= orientation * self.item.tracking_space_min {
            if self.should_add_whitespace() {
                self.reset_last_chars();
                self.flush();
                self.push_whitespace(advance_x.abs(), 0.0, None);
            } else {
                self.item.width += advance_x;
            }
        } else if !self.add_fake_spaces(advance_x, Some(prev), orientation) {
            if self.item.str.is_empty() {
                self.reset_last_chars();
                self.push_whitespace(advance_x.abs(), 0.0, None);
            } else {
                self.item.width += advance_x;
            }
        }
        if advance_y.abs() > self.item.height * VERTICAL_SHIFT_RATIO {
            self.flush();
        }
        true
    }

    #[allow(clippy::float_cmp)]
    fn build_text_content_item(&mut self, chars: Option<&[u8]>, extra_spacing: f64) {
        {
            let ts = &self.sm.state;
            let cur = self.current.as_ref();
            let changed = cur.is_some_and(|c| {
                c.font_size != ts.font_size
                    || (c.font_name != ts.font_name
                        && (c.font.as_ref().map(|f| f.name.as_str()) != ts.font.as_ref().map(|f| f.name.as_str())
                            || c.font.as_ref().map(|f| f.vertical) != ts.font.as_ref().map(|f| f.vertical)))
            });
            if changed {
                self.flush();
                self.current = Some(self.sm.state.clone());
            }
        }
        let Some(font) = self.ts().font.clone() else { return };
        let vertical = font.vertical;
        let base_char_spacing = if vertical { -self.ts().char_spacing } else { self.ts().char_spacing };
        let Some(chars) = chars else {
            let cs = base_char_spacing + extra_spacing;
            if cs != 0.0 {
                let hs = self.ts().text_h_scale;
                if vertical {
                    self.sm.state.translate_text_matrix(0.0, -cs);
                } else {
                    self.sm.state.translate_text_matrix(cs * hs, 0.0);
                }
            }
            return;
        };
        let glyphs = font.chars_to_glyphs(chars);
        let scale = self.ts().font_matrix[0] * self.ts().font_size;
        let n = glyphs.len();
        for (i, glyph) in glyphs.iter().enumerate() {
            if glyph.is_invisible_format_mark {
                continue;
            }
            let mut char_spacing = base_char_spacing + if i + 1 == n { extra_spacing } else { 0.0 };
            let mut glyph_width = glyph.width;
            if vertical {
                glyph_width = glyph.vmetric.map_or(-glyph_width, |v| v[0]);
            }
            let mut scaled_dim = glyph_width * scale;
            if glyph.original_char_code == 0x20 {
                char_spacing += self.ts().word_spacing;
            }
            let hs = self.ts().text_h_scale;
            if glyph.is_whitespace {
                if vertical {
                    char_spacing += -scaled_dim;
                    self.sm.state.translate_text_matrix(0.0, -char_spacing);
                } else {
                    char_spacing += scaled_dim;
                    self.sm.state.translate_text_matrix(char_spacing * hs, 0.0);
                }
                self.save_last_char(" ");
                continue;
            }
            if !glyph.is_zero_width_diacritic && !self.compare_with_last_position(scaled_dim) {
                if vertical {
                    self.sm.state.translate_text_matrix(0.0, scaled_dim);
                } else {
                    self.sm.state.translate_text_matrix(scaled_dim * hs, 0.0);
                }
                continue;
            }
            self.ensure_item();
            if glyph.is_zero_width_diacritic {
                scaled_dim = 0.0;
            }
            if vertical {
                self.sm.state.translate_text_matrix(0.0, scaled_dim);
                scaled_dim = scaled_dim.abs();
                self.item.height += scaled_dim;
            } else {
                scaled_dim *= hs;
                self.sm.state.translate_text_matrix(scaled_dim, 0.0);
                self.item.width += scaled_dim;
            }
            if scaled_dim != 0.0 && !scaled_dim.is_nan() {
                self.item.prev_transform = Some(self.current_text_transform());
                self.item.prev_text_rise = self.ts().text_rise;
            }
            if self.save_last_char(&glyph.unicode) {
                self.item.str.push(" ".into());
            }
            self.item.str.push(glyph.unicode.clone());
            if char_spacing != 0.0 {
                if vertical {
                    self.sm.state.translate_text_matrix(0.0, -char_spacing);
                } else {
                    self.sm.state.translate_text_matrix(char_spacing * hs, 0.0);
                }
            }
        }
    }

    fn set_font(&mut self, name: &str, size: f64) {
        #[allow(clippy::float_cmp)]
        if self.ts().font.is_some() && self.ts().font_name.as_deref() == Some(name) && self.ts().font_size == size {
            return;
        }
        let res = self.res.clone();
        let font = self.ex.load_font(&res, name);
        let st = &mut self.sm.state;
        st.font_name = Some(name.to_owned());
        st.font_size = size;
        st.font_matrix = if font.error { FONT_IDENTITY_MATRIX } else { font.font_matrix };
        st.font = Some(font);
    }

    fn set_gstate(&mut self, name: &[u8]) {
        let Some(gs) = self.res.ext_g_states.get::<Dict<'_>>(name) else { return };
        let Some(arr) = gs.get::<Array<'_>>(b"Font") else { return };
        if arr.raw_iter().count() < 2 {
            return;
        }
        self.flush();
        // `[fontRef size]`: resolve both through the array's typed iterator.
        let mut typed = arr.iter::<Object<'_>>();
        let font = typed.next();
        let size = typed.next().as_ref().and_then(obj_num).unwrap_or(0.0);
        let font = match font {
            Some(Object::Dict(d)) => Rc::new(Font::load(&d)),
            _ => Rc::new(Font::error()),
        };
        let st = &mut self.sm.state;
        st.font_name = None;
        st.font_size = size;
        st.font_matrix = if font.error { FONT_IDENTITY_MATRIX } else { font.font_matrix };
        st.font = Some(font);
    }

    fn paint_xobject(&mut self, name: &[u8]) {
        self.flush();
        let Some(stream) = self.res.xobjects.get::<Stream<'a>>(name) else { return };
        let dict = stream.dict().clone();
        let subtype = dict.get::<Name<'_>>(b"Subtype");
        let subtype = subtype.as_ref().map(|n| n.as_ref().to_vec()).unwrap_or_default();
        if subtype == b"Image" {
            if self.top_level {
                self.ex.images.push(PlacedImage { ctm: self.ts().ctm, src: ImageSrc::XObject(stream) });
            }
            return;
        }
        if subtype != b"Form" {
            return;
        }
        let id = self.res.xobjects.get_ref(name).map(key);
        // `seen` has the forms this one is in.
        if id.is_some_and(|id| self.seen.contains(&id)) || self.seen.len() >= MAX_FORM_DEPTH {
            return;
        }
        let mut state = self.sm.state.clone();
        if let Some(m) = matrix(&dict, b"Matrix") {
            state.ctm = transform(&state.ctm, &m);
        }
        let res = dict.get::<Dict<'_>>(b"Resources").map_or_else(|| self.res.clone(), |d| Res::from_dict(&d));
        let Ok(data) = stream.decoded() else { return };
        let Some(left) = self.ex.form_budget.checked_sub(data.len() + FORM_COST) else { return };
        self.ex.form_budget = left;
        let mut seen = self.seen.clone();
        if let Some(id) = id {
            seen.insert(id);
        }
        let sm = StateManager { state, stack: Vec::new() };
        let mut run = Run::new(self.ex, res, sm, false, seen);
        run.exec(&data);
    }

    /// The operator loop; stops at the first error like pdf.js does with `ignoreErrors`.
    #[allow(clippy::too_many_lines)]
    fn exec(&mut self, content: &[u8]) {
        let mut iter = UntypedIter::new(content);
        while let Some(instr) = iter.next() {
            let op: Vec<u8> = instr.operator.to_vec();
            let all_args: Vec<Object<'_>> = instr.operands().cloned().collect();
            let args: Vec<Object<'_>> = all_args.clone();
            let want = match op.as_slice() {
                b"Tf" | b"Td" | b"TD" | b"BDC" => 2,
                b"Ts" | b"Tz" | b"TL" | b"Tc" | b"Tw" | b"TJ" | b"Tj" | b"'" | b"Do" | b"gs" | b"BMC" => 1,
                b"\"" => 3,
                b"Tm" | b"cm" => 6,
                b"T*" | b"BT" | b"ET" | b"EMC" | b"q" | b"Q" | b"BI" | b"EI" => 0,
                _ => continue,
            };
            if args.len() < want {
                continue;
            }
            let args = &args[args.len() - want..];
            let n = |i: usize| obj_num(&args[i]);
            if self.current.is_none() {
                self.current = Some(self.sm.state.clone());
            }
            match op.as_slice() {
                b"q" => {
                    let s = self.sm.state.clone();
                    self.sm.stack.push(s);
                }
                b"Q" => {
                    if let Some(s) = self.sm.stack.pop() {
                        self.sm.state = s;
                    }
                }
                b"cm" => {
                    let Some(m) = (0..6).map(n).collect::<Option<Vec<_>>>() else { break };
                    let m: M = [m[0], m[1], m[2], m[3], m[4], m[5]];
                    self.sm.state.ctm = transform(&self.sm.state.ctm, &m);
                }
                b"Tf" => {
                    let (Object::Name(name), Some(size)) = (&args[0], n(1)) else { break };
                    let name: String = name.as_ref().iter().map(|&b| char::from(b)).collect();
                    self.set_font(&name, size);
                }
                b"Ts" => self.sm.state.text_rise = n(0).unwrap_or(f64::NAN),
                b"Tz" => self.sm.state.text_h_scale = n(0).unwrap_or(f64::NAN) / 100.0,
                b"TL" => self.sm.state.leading = n(0).unwrap_or(f64::NAN),
                b"Td" => {
                    let (x, y) = (n(0).unwrap_or(f64::NAN), n(1).unwrap_or(f64::NAN));
                    self.sm.state.translate_text_line_matrix(x, y);
                    self.sm.state.text_matrix = self.sm.state.text_line_matrix;
                }
                b"TD" => {
                    let (x, y) = (n(0).unwrap_or(f64::NAN), n(1).unwrap_or(f64::NAN));
                    self.sm.state.leading = -y;
                    self.sm.state.translate_text_line_matrix(x, y);
                    self.sm.state.text_matrix = self.sm.state.text_line_matrix;
                }
                b"T*" => self.sm.state.carriage_return(),
                b"Tm" => {
                    let Some(m) = (0..6).map(n).collect::<Option<Vec<_>>>() else { break };
                    let m: M = [m[0], m[1], m[2], m[3], m[4], m[5]];
                    self.sm.state.text_matrix = m;
                    self.sm.state.text_line_matrix = m;
                    self.update_advance_scale();
                }
                b"Tc" => self.sm.state.char_spacing = n(0).unwrap_or(f64::NAN),
                b"Tw" => self.sm.state.word_spacing = n(0).unwrap_or(f64::NAN),
                b"BT" => {
                    self.sm.state.text_matrix = IDENTITY;
                    self.sm.state.text_line_matrix = IDENTITY;
                }
                b"TJ" => {
                    if self.ts().font.is_none() {
                        continue;
                    }
                    let Object::Array(arr) = &args[0] else { break };
                    let vertical = self.font_vertical();
                    let space_factor = (if vertical { 1.0 } else { -1.0 }) * self.ts().font_size / 1000.0;
                    let mut buf: Vec<u8> = Vec::new();
                    for el in arr.iter::<Object<'_>>() {
                        match el {
                            Object::String(s) => buf.extend_from_slice(s.as_bytes()),
                            Object::Number(v) if v.as_f64() != 0.0 => {
                                let chars = std::mem::take(&mut buf);
                                let chars = (!chars.is_empty()).then_some(chars.as_slice());
                                self.build_text_content_item(chars, v.as_f64() * space_factor);
                            }
                            _ => {}
                        }
                    }
                    if !buf.is_empty() {
                        self.build_text_content_item(Some(&buf), 0.0);
                    }
                }
                b"Tj" | b"'" | b"\"" => {
                    if self.ts().font.is_none() {
                        continue;
                    }
                    let si = if op == b"\"" { 2 } else { 0 };
                    let Object::String(s) = &args[si] else { break };
                    let bytes = s.as_bytes().to_vec();
                    if op == b"\"" {
                        self.sm.state.word_spacing = n(0).unwrap_or(f64::NAN);
                        self.sm.state.char_spacing = n(1).unwrap_or(f64::NAN);
                    }
                    if op != b"Tj" {
                        self.sm.state.carriage_return();
                    }
                    self.build_text_content_item((!bytes.is_empty()).then_some(bytes.as_slice()), 0.0);
                }
                b"Do" => {
                    let Object::Name(name) = &args[0] else { break };
                    let name = name.as_ref().to_vec();
                    self.paint_xobject(&name);
                }
                b"gs" => {
                    let Object::Name(name) = &args[0] else { break };
                    let name = name.as_ref().to_vec();
                    self.set_gstate(&name);
                }
                b"BMC" | b"BDC" | b"EMC" => self.flush(),
                b"BI" if self.top_level => {
                    let raster = all_args.iter().find_map(|o| if let Object::Stream(s) = o { super::pdf::decode_image(s, false) } else { None });
                    self.ex.images.push(PlacedImage { ctm: self.ts().ctm, src: ImageSrc::Inline(raster) });
                }
                _ => {}
            }
        }
        self.flush();
    }
}

fn inverse_rotation(x: f64, y: f64, m: &M) -> (f64, f64) {
    let scale = m[0].hypot(m[1]);
    ((m[0] * x + m[1] * y) / scale, (m[2] * x + m[3] * y) / scale)
}

/// `normalizeUnicode`: NFKC on runs of compatibility characters; a lone U+FB05 → "ſt".
#[must_use]
pub fn normalize_unicode(s: &str) -> String {
    fn in_class(c: char) -> bool {
        matches!(c as u32,
            0x00a0 | 0x00b5 | 0x037e | 0x0eb3 | 0x2000..=0x200a | 0x202f | 0x2126 | 0xfb00..=0xfb04 | 0xfb06
            | 0xfb20..=0xfb36 | 0xfb38..=0xfb3c | 0xfb3e | 0xfb40..=0xfb41 | 0xfb43..=0xfb44 | 0xfb46..=0xfba1
            | 0xfba4..=0xfba9 | 0xfbae..=0xfbb1 | 0xfbd3..=0xfbdc | 0xfbde..=0xfbe7 | 0xfbea..=0xfbf8 | 0xfbfc..=0xfbfd
            | 0xfc00..=0xfc5d | 0xfc64..=0xfcf1 | 0xfcf5..=0xfd3d | 0xfd88 | 0xfdf4 | 0xfdfa..=0xfdfb | 0xfe71 | 0xfe77
            | 0xfe79 | 0xfe7b | 0xfe7d)
    }
    use unicode_normalization_alignments::UnicodeNormalization;
    if !s.chars().any(|c| in_class(c) || c == '\u{fb05}') {
        return s.to_owned();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_class(c) {
            let start = i;
            while i < chars.len() && in_class(chars[i]) {
                i += 1;
            }
            let run: String = chars[start..i].iter().collect();
            out.extend(run.nfkc().map(|(c, _)| c));
        } else if c == '\u{fb05}' {
            let start = i;
            while i < chars.len() && chars[i] == '\u{fb05}' {
                i += 1;
            }
            out.push_str(if i - start == 1 { "ſt" } else { "undefined" });
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// pdf.js `bidi(str, -1, vertical).str`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn bidi(s: &str, vertical: bool) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len();
    if len == 0 || vertical {
        return s.to_owned();
    }
    let mut types: Vec<&'static str> = Vec::with_capacity(len);
    let mut num_bidi = 0usize;
    for &code in &units {
        let ty = match code {
            0..=0xff => t::BIDI_BASE_TYPES[usize::from(code)],
            0x0590..=0x05f4 => "R",
            0x0600..=0x06ff => t::BIDI_ARABIC_TYPES[usize::from(code & 0xff)],
            0x0700..=0x08ac | 0xfb50..=0xfdff | 0xfe70..=0xfeff => "AL",
            _ => "L",
        };
        if matches!(ty, "R" | "AL" | "AN") {
            num_bidi += 1;
        }
        types.push(ty);
    }
    if num_bidi == 0 {
        return s.to_owned();
    }
    #[allow(clippy::cast_precision_loss)]
    let start_level = u32::from(!((num_bidi as f64) / (len as f64) < 0.3 && len > 4));
    let mut levels = vec![start_level; len];
    let e = if start_level % 2 == 1 { "R" } else { "L" };
    let sor = e;
    let eor = sor;
    let mut last = sor;
    for ty in &mut types {
        if *ty == "NSM" {
            *ty = last;
        } else {
            last = ty;
        }
    }
    last = sor;
    for ty in &mut types {
        if *ty == "EN" {
            *ty = if last == "AL" { "AN" } else { "EN" };
        } else if matches!(*ty, "R" | "L" | "AL") {
            last = ty;
        }
    }
    for ty in &mut types {
        if *ty == "AL" {
            *ty = "R";
        }
    }
    for i in 1..len.saturating_sub(1) {
        if types[i] == "ES" && types[i - 1] == "EN" && types[i + 1] == "EN" {
            types[i] = "EN";
        }
        if types[i] == "CS" && (types[i - 1] == "EN" || types[i - 1] == "AN") && types[i + 1] == types[i - 1] {
            types[i] = types[i - 1];
        }
    }
    for i in 0..len {
        if types[i] == "EN" {
            for j in (0..i).rev() {
                if types[j] != "ET" {
                    break;
                }
                types[j] = "EN";
            }
            for ty in types.iter_mut().skip(i + 1) {
                if *ty != "ET" {
                    break;
                }
                *ty = "EN";
            }
        }
    }
    for ty in &mut types {
        if matches!(*ty, "WS" | "ES" | "ET" | "CS") {
            *ty = "ON";
        }
    }
    last = sor;
    for ty in &mut types {
        if *ty == "EN" {
            *ty = if last == "L" { "L" } else { "EN" };
        } else if matches!(*ty, "R" | "L") {
            last = ty;
        }
    }
    let mut i = 0;
    while i < len {
        if types[i] == "ON" {
            let end = (i + 1..len).find(|&j| types[j] != "ON").unwrap_or(len);
            let mut before = sor;
            for j in (0..i).rev() {
                match types[j] {
                    "L" => {
                        before = "L";
                        break;
                    }
                    "R" | "EN" | "AN" => {
                        before = "R";
                        break;
                    }
                    _ => {}
                }
            }
            let mut after = eor;
            for &tj in &types[end..] {
                match tj {
                    "L" => {
                        after = "L";
                        break;
                    }
                    "R" | "EN" | "AN" => {
                        after = "R";
                        break;
                    }
                    _ => {}
                }
            }
            if before == after {
                types[i..end].fill(before);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    for ty in &mut types {
        if *ty == "ON" {
            *ty = e;
        }
    }
    for i in 0..len {
        let ty = types[i];
        if levels[i].is_multiple_of(2) {
            if ty == "R" {
                levels[i] += 1;
            } else if ty == "AN" || ty == "EN" {
                levels[i] += 2;
            }
        } else if matches!(ty, "L" | "AN" | "EN") {
            levels[i] += 1;
        }
    }
    let highest = levels.iter().copied().max().unwrap_or(0);
    let lowest_odd = levels.iter().copied().filter(|l| l % 2 == 1).min().unwrap_or(99);
    let mut chars: Vec<u16> = units;
    let mut level = highest;
    while level >= lowest_odd {
        let mut start: Option<usize> = None;
        for i in 0..len {
            if levels[i] < level {
                if let Some(s) = start.take() {
                    chars[s..i].reverse();
                }
            } else if start.is_none() {
                start = Some(i);
            }
        }
        if let Some(s) = start {
            chars[s..len].reverse();
        }
        if level == 0 {
            break;
        }
        level -= 1;
    }
    chars.retain(|&c| c != u16::from(b'<') && c != u16::from(b'>'));
    String::from_utf16_lossy(&chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bidi_reverses_hebrew() {
        assert_eq!(bidi("abc", false), "abc");
        assert_eq!(bidi("\u{5d0}\u{5d1}\u{5d2}", false), "\u{5d2}\u{5d1}\u{5d0}");
    }

    #[test]
    fn normalizes_compat_runs() {
        assert_eq!(normalize_unicode("a\u{fb01}b"), "afib");
        assert_eq!(normalize_unicode("x\u{fb05}"), "xſt");
        assert_eq!(normalize_unicode("\u{a0}"), " ");
    }
}
