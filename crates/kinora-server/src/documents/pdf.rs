//! LiteParse's PDF pipeline (`core/parser.js` + `engines/pdf/pdfjs.js`):
//! pdf.js text items (see `pdf_text`) filtered and decoded like
//! `PdfJsEngine.extractPage`, OCR for text-poor pages (`processPageOcr`, see
//! `ocr`), then the grid projection (`grid`). Page rendering for OCR only
//! composites the page's top-level images onto white (pdfium also draws
//! vector art and text; see `parity/deviations.toml`). Image uploads enter
//! through [`parse_image_pages`], the same pipeline on the one-image page
//! ImageMagick used to produce.
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::float_cmp, clippy::many_single_char_names, clippy::manual_midpoint)]

use hayro_syntax::Pdf;
use hayro_syntax::object::{Array, Dict, Object, Stream};
use hayro_syntax::object::stream::{ImageColorSpace, ImageDecodeParams};
use hayro_syntax::page::Rotation;

use kinora_pptx::raster::{MAX_PIXELS, affordable};

use super::grid::{self, PageItems, TextItem};
use super::image::Rgb;
use super::js;
use super::ocr;
use super::pdf_text::{Extractor, ImageSrc, M, PlacedImage, transform};

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    /// pdf.js could not open the document (upstream answers 400 "unreadable").
    #[error("{0}")]
    Unreadable(String),
    #[error("{0}")]
    Failed(String),
}

pub struct PdfOptions {
    pub dpi: u32,
    pub ocr_language: String,
}

/// A decoded image: RGB samples plus optional alpha (soft mask / stencil).
#[derive(Debug, Clone)]
pub struct Raster {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}

/// The page geometry pdf.js' `getViewport({ scale: 1 })` produces.
struct Viewport {
    width: f64,
    height: f64,
    transform: M,
    view_box: [f64; 4],
}

fn viewport(page: &hayro_syntax::page::Page<'_>) -> Viewport {
    let norm = |r: hayro_syntax::object::Rect| [r.x0.min(r.x1), r.y0.min(r.y1), r.x0.max(r.x1), r.y0.max(r.y1)];
    let media = norm(page.media_box());
    let crop = norm(page.crop_box());
    let mut vb = media;
    #[allow(clippy::float_cmp)]
    if crop != media {
        let i = [crop[0].max(media[0]), crop[1].max(media[1]), crop[2].min(media[2]), crop[3].min(media[3])];
        if i[2] - i[0] > 0.0 && i[3] - i[1] > 0.0 {
            vb = i;
        }
    }
    let rotation = match page.rotation() {
        Rotation::None => 0,
        Rotation::Horizontal => 90,
        Rotation::Flipped => 180,
        Rotation::FlippedHorizontal => 270,
    };
    viewport_of(vb, rotation)
}

fn viewport_of(vb: [f64; 4], rotation: i32) -> Viewport {
    let (cx, cy) = ((vb[2] + vb[0]) / 2.0, (vb[3] + vb[1]) / 2.0);
    let (a, b, c, d) = match rotation {
        180 => (-1.0, 0.0, 0.0, 1.0),
        90 => (0.0, 1.0, 1.0, 0.0),
        270 => (0.0, -1.0, -1.0, 0.0),
        _ => (1.0, 0.0, 0.0, -1.0),
    };
    let (off_x, off_y, width, height) = if a == 0.0 {
        ((cy - vb[1]).abs(), (cx - vb[0]).abs(), vb[3] - vb[1], vb[2] - vb[0])
    } else {
        ((cx - vb[0]).abs(), (cy - vb[1]).abs(), vb[2] - vb[0], vb[3] - vb[1])
    };
    Viewport { width, height, transform: [a, b, c, d, off_x - a * cx - c * cy, off_y - b * cx - d * cy], view_box: vb }
}

/// One page as LiteParse's `extractPage` returns it.
pub(crate) struct PageData {
    pub width: f64,
    pub height: f64,
    pub items: Vec<TextItem>,
    pub images: usize,
    pub garbled: Vec<[f64; 4]>,
}

const MIN_IMAGE_SIZE_PT: f64 = 25.0;
const MAX_IMAGE_PAGE_COVERAGE: f64 = 0.9;

fn apply(p: (f64, f64), m: &M) -> (f64, f64) {
    (p.0 * m[0] + p.1 * m[2] + m[4], p.0 * m[1] + p.1 * m[3] + m[5])
}

/// The page's items, images and garbled regions (`PdfJsEngine.extractPage`).
fn extract_page<'a>(page: &hayro_syntax::page::Page<'a>) -> (PageData, Vec<PlacedImage<'a>>, Viewport) {
    let vp = viewport(page);
    let mut ex = Extractor::new(vp.view_box);
    if let Some(content) = page.page_stream() {
        ex.run_page(content, &resources_of(page));
    }
    let mut items = Vec::new();
    let mut garbled = Vec::new();
    for item in &ex.items {
        if item.height == 0.0 || item.width == 0.0 {
            continue;
        }
        let cm = transform(&vp.transform, &item.transform);
        let ll = apply((0.0, 0.0), &cm);
        let scale_x = (item.transform[0].powi(2) + item.transform[1].powi(2)).sqrt();
        let scale_y = (item.transform[2].powi(2) + item.transform[3].powi(2)).sqrt();
        let ur = apply((item.width / scale_x, item.height / scale_y), &cm);
        let (left, right) = (js::min(ll.0, ur.0), js::max(ll.0, ur.0));
        let (top, bottom) = (js::min(ll.1, ur.1), js::max(ll.1, ur.1));
        if top < 0.0 || left < 0.0 || top > vp.height || left > vp.width {
            continue;
        }
        let (width, height) = (right - left, bottom - top);
        let mut rotation = cm[1].atan2(cm[0]) * (180.0 / std::f64::consts::PI);
        if rotation < 0.0 {
            rotation += 360.0;
        }
        let mut s = item.str.clone();
        if s.contains('|') {
            let matches = pipe_matches(&s);
            if !matches.is_empty() {
                s = matches;
            }
        }
        if is_garbled_font_output(&s) {
            garbled.push([left, top, width, height]);
            continue;
        }
        items.push(TextItem { str: strip_control_chars(&s), x: left, y: top, width, height, r: rotation });
    }
    let images: Vec<PlacedImage<'a>> = ex.images;
    let (pw, ph) = (vp.width, vp.height);
    let counted = images
        .iter()
        .filter(|im| {
            let (x0, y0, x1, y1) = unit_square_bounds(&im.ctm);
            let (w, h) = (x1 - x0, y1 - y0);
            !(w < MIN_IMAGE_SIZE_PT || h < MIN_IMAGE_SIZE_PT || (w > pw * MAX_IMAGE_PAGE_COVERAGE && h > ph * MAX_IMAGE_PAGE_COVERAGE))
        })
        .count();
    (PageData { width: vp.width, height: vp.height, items, images: counted, garbled }, images, vp)
}

fn resources_of<'a>(page: &hayro_syntax::page::Page<'a>) -> Dict<'a> {
    // Inherited resources: walk up the page tree.
    let mut node = page.raw().clone();
    for _ in 0..64 {
        if let Some(r) = node.get::<Dict<'_>>(b"Resources") {
            return r;
        }
        match node.get::<Dict<'_>>(b"Parent") {
            Some(p) => node = p,
            None => break,
        }
    }
    Dict::default()
}

/// pdfium's object bounds: the image matrix applied to the unit square (f32 math).
#[allow(clippy::cast_possible_truncation)]
fn unit_square_bounds(m: &M) -> (f64, f64, f64, f64) {
    let pts = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|p| apply(p, m));
    let f = |v: f64| f64::from(v as f32);
    (
        f(pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min)),
        f(pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min)),
        f(pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max)),
        f(pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max)),
    )
}

/// `/\s*\|([^|])\|\s*/g` matches, captures joined.
fn pipe_matches(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut p = 0;
    let mut any = false;
    while p < c.len() {
        let mut q = p;
        while q < c.len() && js::is_space(c[q]) {
            q += 1;
        }
        if q + 2 < c.len() && c[q] == '|' && c[q + 1] != '|' && c[q + 2] == '|' {
            out.push(c[q + 1]);
            any = true;
            let mut e = q + 3;
            while e < c.len() && js::is_space(c[e]) {
                e += 1;
            }
            p = e;
        } else {
            p += 1;
        }
    }
    if any { out } else { String::new() }
}

fn win1252(code: u32) -> Option<char> {
    Some(match code {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8a => '\u{0160}',
        0x8b => '\u{2039}',
        0x8c => '\u{0152}',
        0x8e => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9a => '\u{0161}',
        0x9b => '\u{203A}',
        0x9c => '\u{0153}',
        0x9e => '\u{017E}',
        0x9f => '\u{0178}',
        _ => return None,
    })
}

/// First UTF-16 code unit of a character (`char.charCodeAt(0)`).
fn first_unit(c: char) -> u32 {
    let mut b = [0u16; 2];
    u32::from(c.encode_utf16(&mut b)[0])
}

/// `stripControlChars`.
fn strip_control_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let lig = match ch {
            '\u{FB00}' => Some("ff"),
            '\u{FB01}' => Some("fi"),
            '\u{FB02}' => Some("fl"),
            '\u{FB03}' => Some("ffi"),
            '\u{FB04}' => Some("ffl"),
            '\u{FB05}' | '\u{FB06}' => Some("st"),
            _ => None,
        };
        if let Some(l) = lig {
            out.push_str(l);
            continue;
        }
        let code = first_unit(ch);
        if (0x80..=0x9f).contains(&code) {
            if let Some(m) = win1252(code) {
                out.push(m);
            }
            continue;
        }
        if code <= 0x1f && code != 0x09 && code != 0x0a && code != 0x0d {
            continue;
        }
        out.push(ch);
    }
    out
}

/// `isGarbledFontOutput`.
#[allow(clippy::cast_precision_loss)]
fn is_garbled_font_output(s: &str) -> bool {
    let total = js::len16(s);
    if total < 3 {
        return false;
    }
    let (mut pua, mut arabic, mut latin_ext, mut basic, mut suspicious, mut control, mut normal) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for ch in s.chars() {
        let code = first_unit(ch);
        if code <= 0x1f && code != 0x09 && code != 0x0a && code != 0x0d {
            control += 1;
        } else if (0x80..=0x9f).contains(&code) {
            if win1252(code).is_some() {
                normal += 1;
            } else {
                control += 1;
            }
        } else if (0xe000..=0xf8ff).contains(&code) {
            pua += 1;
        } else if (0x600..=0x6ff).contains(&code) || (0x750..=0x77f).contains(&code) || (0x8a0..=0x8ff).contains(&code) {
            arabic += 1;
        } else if (0x100..=0x24f).contains(&code) || (0x1e00..=0x1eff).contains(&code) {
            latin_ext += 1;
        } else if (0x41..=0x5a).contains(&code) || (0x61..=0x7a).contains(&code) {
            basic += 1;
            normal += 1;
        } else if (0x700..=0x7ff).contains(&code)
            || (0x800..=0x83f).contains(&code)
            || (0xfff0..=0xffff).contains(&code)
            || (0x2500..=0x25ff).contains(&code)
            || (0x0300..=0x036f).contains(&code)
        {
            suspicious += 1;
        } else if (0x20..=0x7e).contains(&code) || code == 0x09 || code == 0x0a || code == 0x0d {
            normal += 1;
        }
    }
    let total = total as f64;
    if control > 0 && control > normal {
        return true;
    }
    if pua >= 2 || (arabic >= 2 && latin_ext >= 2) {
        return true;
    }
    if suspicious >= 3 || suspicious as f64 > total * 0.2 {
        return true;
    }
    if latin_ext as f64 > total * 0.3 && (basic as f64) < total * 0.2 {
        return true;
    }
    (arabic >= 1 || suspicious >= 1) && latin_ext >= 3
}

/// `processPageOcr`'s merge: OCR words become text items unless they overlap
/// PDF text (or, for garbled-only pages, miss the garbled regions).
pub(crate) fn merge_ocr(page: &mut PageData, words: &[ocr::Word], dpi: u32, needs_full: bool) {
    let scale = 72.0 / f64::from(dpi);
    let rect = |b: &[f64; 4]| (b[0] * scale, b[1] * scale, (b[2] - b[0]) * scale, (b[3] - b[1]) * scale);
    let has_garbled = !page.garbled.is_empty();
    let mut out = Vec::new();
    for w in words {
        if w.confidence <= 0.1 {
            continue;
        }
        let (x, y, wd, ht) = rect(&w.bbox);
        if has_garbled && !needs_full {
            let tol = 5.0;
            let hit = page.garbled.iter().any(|r| x < r[0] + r[2] + tol && x + wd > r[0] - tol && y < r[1] + r[3] + tol && y + ht > r[1] - tol);
            if !hit {
                continue;
            }
        }
        let tol = 2.0;
        let overlaps = page.items.iter().any(|it| {
            let right = it.x + it.width;
            let bottom = it.y + it.height;
            x < right + tol && x + wd > it.x - tol && y < bottom + tol && y + ht > it.y - tol
        });
        if overlaps {
            continue;
        }
        let s = ocr::clean_table_artifacts(&w.text);
        if s.is_empty() {
            continue;
        }
        out.push(TextItem { str: s, x, y, width: wd, height: ht, r: f64::NAN });
    }
    page.items.extend(out);
}

/// The bitmap size `@hyzyla/pdfium` renders: `floor(floor(pt) * dpi / 72)`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn render_size(width_pt: f64, height_pt: f64, dpi: u32) -> (usize, usize) {
    let scale = f64::from(dpi) / 72.0;
    ((width_pt.floor() * scale).floor().max(1.0) as usize, (height_pt.floor() * scale).floor().max(1.0) as usize)
}

/// The resolution to render a page at for OCR: `dpi`, or less for a page that would take too much
/// memory; none if nothing could be read then.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn affordable_dpi(vp: &Viewport, dpi: u32) -> Option<u32> {
    let fits = |dpi| {
        let (w, h) = render_size(vp.width, vp.height, dpi);
        affordable(w, h)
    };
    if fits(dpi) {
        return Some(dpi);
    }
    let pixels = vp.width * vp.height * (f64::from(dpi) / 72.0).powi(2);
    let less = (f64::from(dpi) * (MAX_PIXELS as f64 / pixels).sqrt()) as u32;
    (less >= 36 && fits(less)).then_some(less)
}

/// A white page bitmap at `dpi` and the matrix from PDF user space to its pixels.
fn blank_page(vp: &Viewport, dpi: u32) -> (Rgb, M) {
    let (w, h) = render_size(vp.width, vp.height, dpi);
    #[allow(clippy::cast_precision_loss)]
    let dev = transform(&[w as f64 / vp.width, 0.0, 0.0, h as f64 / vp.height, 0.0, 0.0], &vp.transform);
    (Rgb { width: u32::try_from(w).unwrap_or(0), height: u32::try_from(h).unwrap_or(0), data: vec![255; w * h * 3] }, dev)
}

/// White page with the top-level images composited (bilinear sampling).
fn render_page(images: &[PlacedImage<'_>], vp: &Viewport, dpi: u32) -> Rgb {
    let (mut canvas, dev) = blank_page(vp, dpi);
    for im in images {
        let raster = match &im.src {
            ImageSrc::XObject(s) => decode_image(s, true),
            ImageSrc::Inline(r) => r.clone(),
        };
        if let Some(r) = raster {
            draw_image(&mut canvas, &r, &transform(&dev, &im.ctm));
        }
    }
    canvas
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss, clippy::many_single_char_names)]
fn draw_image(canvas: &mut Rgb, img: &Raster, m: &M) {
    let det = m[0] * m[3] - m[1] * m[2];
    if det == 0.0 || !det.is_finite() || img.width == 0 || img.height == 0 {
        return;
    }
    let inv = [m[3] / det, -m[1] / det, -m[2] / det, m[0] / det, (m[2] * m[5] - m[3] * m[4]) / det, (m[1] * m[4] - m[0] * m[5]) / det];
    let (cw, ch) = (canvas.width as usize, canvas.height as usize);
    let pts = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|p| apply(p, m));
    let x0 = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min).floor().max(0.0) as usize;
    let x1 = (pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max).ceil().max(0.0) as usize).min(cw);
    let y0 = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min).floor().max(0.0) as usize;
    let y1 = (pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max).ceil().max(0.0) as usize).min(ch);
    let (iw, ih) = (img.width as f64, img.height as f64);
    let sample = |buf: &[u8], comps: usize, sx: f64, sy: f64, k: usize| -> f64 {
        let fx = (sx - 0.5).clamp(0.0, iw - 1.0);
        let fy = (sy - 0.5).clamp(0.0, ih - 1.0);
        let (xa, ya) = (fx.floor() as usize, fy.floor() as usize);
        let (xb, yb) = ((xa + 1).min(img.width - 1), (ya + 1).min(img.height - 1));
        let (tx, ty) = (fx - xa as f64, fy - ya as f64);
        let at = |x: usize, y: usize| f64::from(buf[(y * img.width + x) * comps + k]);
        let top = at(xa, ya) * (1.0 - tx) + at(xb, ya) * tx;
        let bot = at(xa, yb) * (1.0 - tx) + at(xb, yb) * tx;
        top * (1.0 - ty) + bot * ty
    };
    for py in y0..y1 {
        for px in x0..x1 {
            let (u, v) = apply((px as f64 + 0.5, py as f64 + 0.5), &inv);
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let (sx, sy) = (u * iw, (1.0 - v) * ih);
            let a = img.alpha.as_ref().map_or(1.0, |al| sample(al, 1, sx, sy, 0) / 255.0);
            let o = (py * cw + px) * 3;
            for k in 0..3 {
                let s = sample(&img.rgb, 3, sx, sy, k);
                let d = f64::from(canvas.data[o + k]);
                canvas.data[o + k] = (s * a + d * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn dict_get<'a>(d: &Dict<'a>, long: &[u8], short: &[u8]) -> Option<Object<'a>> {
    d.get::<Object<'_>>(long).or_else(|| d.get::<Object<'_>>(short))
}

enum Cs {
    Gray,
    Rgb,
    Cmyk,
    Indexed(Box<Cs>, Vec<u8>),
}

impl Cs {
    fn comps(&self) -> usize {
        match self {
            Self::Gray | Self::Indexed(..) => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }

    fn to_rgb(&self, v: &[u8], out: &mut Vec<u8>) {
        match self {
            Self::Gray => out.extend_from_slice(&[v[0]; 3]),
            Self::Rgb => out.extend_from_slice(&v[..3]),
            Self::Cmyk => {
                let k = 255 - u32::from(v[3]);
                for &c in &v[..3] {
                    out.push(u8::try_from((255 - u32::from(c)) * k / 255).unwrap_or(0));
                }
            }
            Self::Indexed(base, lut) => {
                let n = base.comps();
                let i = usize::from(v[0]) * n;
                if i + n <= lut.len() {
                    base.to_rgb(&lut[i..i + n], out);
                } else {
                    out.extend_from_slice(&[0, 0, 0]);
                }
            }
        }
    }
}

fn color_space(o: &Object<'_>) -> Option<Cs> {
    color_space_in(o, false)
}

/// The base of an indexed space cannot be one itself (PDF 32000-1, 8.6.6.3).
fn color_space_in(o: &Object<'_>, indexed: bool) -> Option<Cs> {
    match o {
        Object::Name(n) => match n.as_ref() {
            b"DeviceGray" | b"G" | b"CalGray" => Some(Cs::Gray),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => Some(Cs::Rgb),
            b"DeviceCMYK" | b"CMYK" => Some(Cs::Cmyk),
            _ => None,
        },
        Object::Array(a) => {
            let items: Vec<Object<'_>> = a.iter::<Object<'_>>().collect();
            let Some(Object::Name(head)) = items.first() else { return None };
            match head.as_ref() {
                b"ICCBased" => {
                    let Some(Object::Stream(s)) = items.get(1) else { return None };
                    match s.dict().get::<i64>(b"N") {
                        Some(1) => Some(Cs::Gray),
                        Some(4) => Some(Cs::Cmyk),
                        _ => Some(Cs::Rgb),
                    }
                }
                b"Indexed" | b"I" if !indexed => {
                    let base = color_space_in(items.get(1)?, true)?;
                    let lut = match items.get(3)? {
                        Object::String(s) => s.as_bytes().to_vec(),
                        Object::Stream(s) => s.decoded().ok()?.into_owned(),
                        _ => return None,
                    };
                    Some(Cs::Indexed(Box::new(base), lut))
                }
                b"CalGray" => Some(Cs::Gray),
                b"CalRGB" | b"Lab" => Some(Cs::Rgb),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Decodes an image XObject (or inline image) to RGB + alpha. Unsupported
/// color spaces (Separation, DeviceN, resource-named spaces) are skipped.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn decode_image(s: &Stream<'_>, has_mask: bool) -> Option<Raster> {
    let d = s.dict();
    let width = usize::try_from(dict_get(d, b"Width", b"W").and_then(Object::into_i32)?).ok()?;
    let height = usize::try_from(dict_get(d, b"Height", b"H").and_then(Object::into_i32)?).ok()?;
    if width == 0 || height == 0 || !affordable(width, height) {
        return None;
    }
    let is_mask = matches!(dict_get(d, b"ImageMask", b"IM"), Some(Object::Boolean(true)));
    let cs = if is_mask { None } else { dict_get(d, b"ColorSpace", b"CS").as_ref().and_then(color_space) };
    let bpc = if is_mask { 1 } else { dict_get(d, b"BitsPerComponent", b"BPC").and_then(Object::into_u8).unwrap_or(8) };
    let params = ImageDecodeParams {
        is_indexed: matches!(cs, Some(Cs::Indexed(..))),
        bpc: Some(bpc),
        num_components: cs.as_ref().and_then(|c| u8::try_from(c.comps()).ok()),
        target_dimension: None,
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
    };
    // The size in a JPEG or JPEG 2000 file itself can be another one.
    if imagesize::blob_size(&s.raw_data()).is_ok_and(|size| !affordable(size.width, size.height)) {
        return None;
    }
    let res = s.decoded_image(&params).ok()?;
    let (cs, bpc) = match res.image_data.as_ref().and_then(|i| i.color_space) {
        Some(ImageColorSpace::Gray) => (Some(Cs::Gray), 8),
        Some(ImageColorSpace::Rgb) => (Some(Cs::Rgb), 8),
        Some(ImageColorSpace::Cmyk) => (Some(Cs::Cmyk), 8),
        _ => (cs, bpc),
    };
    let data = res.data;
    let decode_inverted = dict_get(d, b"Decode", b"D")
        .and_then(Object::into_array)
        .map(|a: Array<'_>| a.iter::<f64>().take(2).collect::<Vec<_>>())
        .is_some_and(|v| v.len() == 2 && v[0] > v[1]);
    if is_mask {
        let row = width.div_ceil(8);
        let mut alpha = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let bit = data.get(y * row + x / 8).map_or(1, |b| (b >> (7 - x % 8)) & 1);
                let painted = (bit == 0) != decode_inverted;
                alpha.push(if painted { 255 } else { 0 });
            }
        }
        return Some(Raster { width, height, rgb: vec![0; width * height * 3], alpha: Some(alpha) });
    }
    let cs = cs?;
    let comps = cs.comps();
    let bpc = usize::from(bpc);
    if ![1, 2, 4, 8, 16].contains(&bpc) {
        return None;
    }
    let row_bytes = (width * comps * bpc).div_ceil(8);
    let mut rgb = Vec::with_capacity(width * height * 3);
    let mut px = vec![0u8; comps];
    let max = (1u32 << bpc.min(8)) - 1;
    let indexed = matches!(cs, Cs::Indexed(..));
    for y in 0..height {
        let row = data.get(y * row_bytes..(y + 1) * row_bytes)?;
        for x in 0..width {
            for (c, slot) in px.iter_mut().enumerate() {
                let i = x * comps + c;
                let v = match bpc {
                    8 => u32::from(row[i]),
                    16 => u32::from(row[i * 2]),
                    _ => {
                        let bit = i * bpc;
                        (u32::from(row[bit / 8]) >> (8 - bpc - bit % 8)) & max
                    }
                };
                let v = if indexed || bpc >= 8 { v } else { v * 255 / max };
                let v = if decode_inverted && !indexed { 255 - v.min(255) } else { v };
                *slot = u8::try_from(v.min(255)).unwrap_or(255);
            }
            cs.to_rgb(&px, &mut rgb);
        }
    }
    let mut alpha = None;
    if has_mask
        && let Some(sm) = d.get::<Stream<'_>>(b"SMask")
        // A mask has none itself.
        && let Some(m) = decode_image(&sm, false)
    {
        let mut a = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let (mx, my) = (x * m.width / width, y * m.height / height);
                a.push(m.rgb[(my * m.width + mx) * 3]);
            }
        }
        alpha = Some(a);
    }
    Some(Raster { width, height, rgb, alpha })
}

fn open(bytes: &[u8]) -> Result<Pdf, PdfError> {
    let pdf = Pdf::new(bytes.to_vec()).map_err(|e| PdfError::Unreadable(e.to_string()))?;
    if pdf.pages().is_empty() {
        return Err(PdfError::Unreadable("Invalid PDF structure.".into()));
    }
    Ok(pdf)
}

/// Upstream's scanned-PDF probe: fewer than 50 characters of
/// `page.extract_text().strip()` (pdfplumber) on the first five pages.
#[must_use]
pub fn is_scanned(bytes: &[u8]) -> bool {
    let Ok(pdf) = open(bytes) else { return false };
    let mut chars = 0usize;
    for page in pdf.pages().iter().take(5) {
        let (data, _, _) = extract_page(page);
        chars += plumber_text_len(&data.items);
        if chars >= 50 {
            return false;
        }
    }
    chars < 50
}

/// Length of pdfplumber's default `extract_text().strip()` approximated from
/// the pdf.js items: lines cluster by top within 3 pt, words split at
/// whitespace or gaps over 3 pt and are joined by one space, lines by `\n`.
fn plumber_text_len(items: &[grid::TextItem]) -> usize {
    let mut glyphs: Vec<(f64, f64, f64, bool)> = Vec::new(); // (top, x0, x1, is_space)
    for it in items.iter().filter(|i| !i.str.is_empty()) {
        let n = it.str.chars().count();
        #[allow(clippy::cast_precision_loss)]
        let step = it.width / n as f64;
        for (k, c) in it.str.chars().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let x0 = it.x + step * k as f64;
            glyphs.push((it.y, x0, x0 + step, js::is_space(c)));
        }
    }
    glyphs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut lines: Vec<Vec<(f64, f64, f64, bool)>> = Vec::new();
    let mut line_top = f64::NAN;
    for g in glyphs {
        if lines.is_empty() || g.0 - line_top > 3.0 {
            line_top = g.0;
            lines.push(Vec::new());
        }
        if let Some(l) = lines.last_mut() {
            l.push(g);
        }
    }
    let mut len = 0usize;
    let mut nonempty_lines = 0usize;
    for mut line in lines {
        line.sort_by(|a, b| a.1.total_cmp(&b.1));
        let (mut words, mut chars, mut in_word, mut last_x1) = (0usize, 0usize, false, f64::NAN);
        for (_, x0, x1, space) in line {
            if space {
                in_word = false;
                continue;
            }
            if !in_word || x0 - last_x1 > 3.0 {
                words += 1;
            }
            in_word = true;
            chars += 1;
            last_x1 = x1;
        }
        if words > 0 {
            len += chars + words - 1;
            nonempty_lines += 1;
        }
    }
    len + nonempty_lines.saturating_sub(1)
}

#[cfg(test)]
mod scanned_probe {
    /// `DOC=<dir>`: prints the probe's character count per PDF.
    #[test]
    #[ignore = "manual probe"]
    fn counts() {
        let dir = std::env::var("DOC").expect("DOC");
        let mut files: Vec<_> = std::fs::read_dir(dir).expect("dir").map(|e| e.expect("entry").path()).collect();
        files.sort();
        for f in files.into_iter().filter(|f| f.extension().is_some_and(|e| e == "pdf")) {
            let Ok(pdf) = super::open(&std::fs::read(&f).expect("read")) else { continue };
            let n: usize = pdf.pages().iter().take(5).map(|p| super::plumber_text_len(&super::extract_page(p).0.items)).sum();
            println!("COUNT {} {n}", f.file_name().expect("name").to_string_lossy());
        }
    }
}

/// One page of an ImageMagick image PDF: `/MediaBox [0 0 <w> <h>]` and
/// `q <a> 0 0 <d> <e> <f> cm /Im0 Do Q`.
pub(crate) struct ImagePage<'a> {
    pub image: &'a Raster,
    /// The `MediaBox` width and height in pt.
    pub size: (f64, f64),
    /// The image matrix (`cm` operands).
    pub matrix: M,
}

/// LiteParse `parse(pdf).text` for a PDF whose pages each hold just one
/// image (no text layer): what ImageMagick's `-density 150` PDF of an image
/// file amounted to. Each page is rendered, OCRed and laid out exactly as
/// [`parse_pdf`] would (the page box is read as `f32`, the matrix as `f64`).
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn parse_image_pages(pages: &[ImagePage<'_>], opts: &PdfOptions) -> String {
    let as_box = |v: f64| f64::from(v as f32);
    let mut out = Vec::with_capacity(pages.len());
    for page in pages {
        let vp = viewport_of([0.0, 0.0, as_box(page.size.0), as_box(page.size.1)], 0);
        let mut data = PageData { width: vp.width, height: vp.height, items: Vec::new(), images: 1, garbled: Vec::new() };
        let Some(dpi) = affordable_dpi(&vp, opts.dpi) else {
            out.push(PageItems { width: data.width, height: data.height, items: data.items });
            continue;
        };
        let (mut canvas, dev) = blank_page(&vp, dpi);
        if affordable(page.image.width, page.image.height) {
            draw_image(&mut canvas, page.image, &transform(&dev, &page.matrix));
        }
        let words = ocr::recognize(&canvas, dpi, &opts.ocr_language);
        drop(canvas);
        merge_ocr(&mut data, &words, dpi, true);
        out.push(PageItems { width: data.width, height: data.height, items: data.items });
    }
    grid::project_pages(&out)
}

/// LiteParse `parse(pdf).text` for PDF bytes.
pub fn parse_pdf(bytes: &[u8], opts: &PdfOptions) -> Result<String, PdfError> {
    let pdf = open(bytes)?;
    let mut pages = Vec::new();
    for page in pdf.pages().iter() {
        let (mut data, images, vp) = extract_page(page);
        let text_len: usize = data.items.iter().map(|i| js::len16(&i.str)).sum();
        let needs_full = text_len < 100 || data.images > 0;
        if (needs_full || !data.garbled.is_empty())
            && let Some(dpi) = affordable_dpi(&vp, opts.dpi)
        {
            let raster = render_page(&images, &vp, dpi);
            let words = ocr::recognize(&raster, dpi, &opts.ocr_language);
            merge_ocr(&mut data, &words, dpi, needs_full);
        }
        pages.push(PageItems { width: data.width, height: data.height, items: data.items });
    }
    Ok(grid::project_pages(&pages))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipes_and_controls() {
        assert_eq!(pipe_matches(" |a|  |r|  |X| "), "arX");
        assert_eq!(pipe_matches("a | b"), "");
        assert_eq!(strip_control_chars("a\u{1}\u{92}\u{fb01}"), "a\u{2019}fi");
        assert!(is_garbled_font_output("\u{e000}\u{e001}x"));
        assert!(!is_garbled_font_output("Hello"));
    }
}

#[cfg(test)]
mod fixture_probe {
    /// `DOC=<file or dir> cargo test -p kinora-server documents::pdf::fixture_probe -- --ignored --nocapture`
    #[test]
    #[ignore = "manual probe"]
    fn dump() {
        let path = std::path::PathBuf::from(std::env::var("DOC").expect("DOC"));
        let mut files = vec![path.clone()];
        if path.is_dir() {
            files = std::fs::read_dir(&path).expect("dir").map(|e| e.expect("entry").path()).collect();
            files.sort();
        }
        for f in files {
            let lang = std::env::var("LANGS").unwrap_or_else(|_| "eng".into());
            match super::super::extract_text(&f, &lang) {
                Ok(text) => println!("=== {}\nOk({})", f.display(), serde_json::to_string(&text).unwrap_or_default()),
                Err(e) => println!("=== {}\nERR {e:?}", f.display()),
            }
        }
    }
}
