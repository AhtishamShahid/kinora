//! Image documents. Upstream normalizes the image with Pillow
//! (`DocumentConversionService.convert_image_to_png`: `exif_transpose`, alpha
//! pasted onto white, RGB), LiteParse turns the PNG into a one-page PDF with
//! ImageMagick (`-density 150`, so the page is `px * 72 / 150` points) and
//! OCRs it at 300 dpi (`render → tesseract → grid`). Both steps run
//! natively: [`decode_like_pillow`] reproduces Pillow's decoding (PNG, JPEG,
//! GIF, BMP, TIFF, WebP: modes, first frame, transparency and orientation),
//! and `pdf::parse_image_pages` renders the page ImageMagick's PDF described
//! without making the PDF. [`decode_like_imagemagick`] reads image files that
//! reached ImageMagick without Pillow (extensionless uploads LiteParse sniffs).
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::many_single_char_names)]

use std::io::Cursor;

use kinora_pptx::raster::{MAX_PIXELS, affordable, png_buffer};

/// An 8-bit RGB image (`width * height * 3` bytes).
#[derive(Debug, Clone)]
pub struct Rgb {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}


/// Pillow's `paste(rgba, mask=alpha)` onto white (`BLEND` with its rounding).
fn over_white(v: u8, a: u8) -> u8 {
    let tmp = u32::from(v) * u32::from(a) + 255 * (255 - u32::from(a)) + 128;
    u8::try_from((tmp + (tmp >> 8)) >> 8).unwrap_or(255)
}

/// Decoded pixels before Pillow's RGB normalization: 3 (RGB) or 4 (RGBA,
/// composited onto white) bytes per pixel.
struct Pixels {
    width: u32,
    height: u32,
    alpha: bool,
    data: Vec<u8>,
    orientation: u16,
}

impl Pixels {
    fn rgb(width: u32, height: u32, data: Vec<u8>) -> Self {
        Self { width, height, alpha: false, data, orientation: 1 }
    }

    fn rgba(width: u32, height: u32, data: Vec<u8>) -> Self {
        Self { width, height, alpha: true, data, orientation: 1 }
    }

    /// The RGBA/LA/P+transparency branch pastes onto white; everything else
    /// is already `convert("RGB")`; then `exif_transpose`.
    fn finish(self) -> Option<Rgb> {
        let n = usize::try_from(self.width).ok()? * usize::try_from(self.height).ok()?;
        let data = if self.alpha {
            let src = self.data.get(..n * 4)?;
            src.chunks_exact(4).flat_map(|p| [over_white(p[0], p[3]), over_white(p[1], p[3]), over_white(p[2], p[3])]).collect()
        } else {
            self.data.get(..n * 3)?.to_vec()
        };
        Some(apply_orientation(Rgb { width: self.width, height: self.height, data }, self.orientation))
    }
}

/// Whose reading of 16-bit samples to reproduce.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flavor {
    /// Pillow: `I;16` gray clips at 255, 16-bit color keeps the high byte.
    Pillow,
    /// ImageMagick (Q16) writing 8-bit PDF samples: `ScaleQuantumToChar`.
    ImageMagick,
}

impl Flavor {
    fn gray16(self, hi: u8, lo: u8) -> u8 {
        match self {
            Self::Pillow => clip16(hi, lo),
            Self::ImageMagick => quantum_to_char(hi, lo),
        }
    }

    fn color16_word(self, v: u16) -> u8 {
        let [hi, lo] = v.to_be_bytes();
        self.color16(hi, lo)
    }

    fn color16(self, hi: u8, lo: u8) -> u8 {
        match self {
            Self::Pillow => hi,
            Self::ImageMagick => quantum_to_char(hi, lo),
        }
    }
}

/// ImageMagick Q16 `ScaleQuantumToChar`.
fn quantum_to_char(hi: u8, lo: u8) -> u8 {
    let q = u32::from(u16::from_be_bytes([hi, lo])) + 128;
    u8::try_from((q - (q >> 8)) >> 8).unwrap_or(255)
}

/// Decodes like `Image.open` + `seek(0)` + `exif_transpose` + the
/// RGB/white-background conversion of `convert_image_to_png`; `None` where
/// Pillow would raise. Formats are recognized by content, as Pillow does.
#[must_use]
pub fn decode_like_pillow(bytes: &[u8]) -> Option<Rgb> {
    decode_pixels(bytes, Flavor::Pillow)?.finish()
}

/// One image (frame or page) of a file as ImageMagick hands it to its PDF
/// writer: the frame's own pixels, its page (canvas) size and its offset on
/// that page, all in pixels.
pub struct ImFrame {
    pub raster: super::pdf::Raster,
    pub page: (u32, u32),
    pub offset: (i32, i32),
}

/// The images `convert <file> -density 150 ... <pdf>` writes one page each
/// for, decoded the way ImageMagick reads them (for files LiteParse got
/// without Pillow's normalization): no EXIF orientation applied, alpha and
/// PNG `tRNS` kept as a soft mask, 16-bit samples and TIFF color maps scaled
/// like `ScaleQuantumToChar`, every GIF frame uncomposited at its offset,
/// every TIFF page. Animated WebP gives its first frame only.
#[must_use]
pub fn decode_like_imagemagick(bytes: &[u8]) -> Option<Vec<ImFrame>> {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return gif_frames(bytes);
    }
    let mut frames = vec![im_frame(decode_pixels(bytes, Flavor::ImageMagick)?, None)?];
    if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        let mut page = 1;
        while more_frames(&frames)
            && let Some(px) = decode_tiff_page(bytes, Flavor::ImageMagick, page)
        {
            frames.extend(im_frame(px, None));
            page += 1;
        }
    }
    Some(frames)
}

/// Frames are read until together they are as large as one picture may be.
fn more_frames(frames: &[ImFrame]) -> bool {
    frames.len() < 1000 && frames.iter().map(|f| f.raster.width * f.raster.height).sum::<usize>() < MAX_PIXELS
}

fn im_frame(px: Pixels, canvas: Option<((u32, u32), (i32, i32))>) -> Option<ImFrame> {
    let (width, height) = (usize::try_from(px.width).ok()?, usize::try_from(px.height).ok()?);
    let n = width.checked_mul(height)?;
    let (page, offset) = canvas.unwrap_or(((px.width, px.height), (0, 0)));
    let raster = if px.alpha {
        let src = px.data.get(..n * 4)?;
        let rgb = src.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        let alpha = src.chunks_exact(4).map(|p| p[3]).collect();
        super::pdf::Raster { width, height, rgb, alpha: Some(alpha) }
    } else {
        let mut rgb = px.data;
        if rgb.len() < n * 3 {
            return None;
        }
        rgb.truncate(n * 3);
        super::pdf::Raster { width, height, rgb, alpha: None }
    };
    Some(ImFrame { raster, page, offset })
}

/// Every GIF frame on its own (ImageMagick without `-coalesce`): the frame
/// rectangle, its palette, its transparency index as alpha.
fn gif_frames(bytes: &[u8]) -> Option<Vec<ImFrame>> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::Indexed);
    let mut dec = opts.read_info(Cursor::new(bytes)).ok()?;
    let screen = (u32::from(dec.width()), u32::from(dec.height()));
    let global = dec.global_palette().map(<[u8]>::to_vec);
    let mut frames = Vec::new();
    while more_frames(&frames)
        && let Ok(Some(frame)) = dec.read_next_frame()
    {
        let palette = frame.palette.as_deref().or(global.as_deref()).unwrap_or_default();
        let color = |i: u8| {
            let k = usize::from(i) * 3;
            palette.get(k..k + 3).map_or([0, 0, 0], |c| [c[0], c[1], c[2]])
        };
        let (w, h) = (u32::from(frame.width), u32::from(frame.height));
        let px = match frame.transparent {
            Some(t) => Pixels::rgba(w, h, frame.buffer.iter().flat_map(|&i| { let c = color(i); [c[0], c[1], c[2], if i == t { 0 } else { 255 }] }).collect()),
            None => Pixels::rgb(w, h, frame.buffer.iter().flat_map(|&i| color(i)).collect()),
        };
        frames.extend(im_frame(px, Some((screen, (i32::from(frame.left), i32::from(frame.top))))));
    }
    (!frames.is_empty()).then_some(frames)
}

fn decode_pixels(bytes: &[u8], flavor: Flavor) -> Option<Pixels> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes, flavor)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        decode_jpeg(bytes)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        decode_gif(bytes)
    } else if bytes.starts_with(b"BM") {
        decode_bmp(bytes)
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        decode_tiff_page(bytes, flavor, 0)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        decode_webp(bytes)
    } else {
        None
    }
}

/// Unpacks `bits`-per-sample rows (1/2/4/8, MSB first) to one byte per sample.
fn unpack_row(row: &[u8], bits: u8, count: usize) -> Vec<u8> {
    if bits == 8 {
        return row[..count.min(row.len())].to_vec();
    }
    let per = 8 / usize::from(bits);
    let mask = (1u16 << bits) - 1;
    (0..count)
        .map(|i| {
            let b = row.get(i / per).copied().unwrap_or(0);
            let shift = 8 - usize::from(bits) * (i % per + 1);
            u8::try_from((u16::from(b) >> shift) & mask).unwrap_or(0)
        })
        .collect()
}

/// Scales a 1/2/4-bit gray sample like Pillow's `L;n` / `1` raw modes.
fn scale_gray(v: u8, bits: u8) -> u8 {
    match bits {
        1 => v * 255,
        2 => v * 85,
        4 => v * 17,
        _ => v,
    }
}

/// `Image.convert("RGB")` from mode `I;16`: values clip at 255.
fn clip16(hi: u8, lo: u8) -> u8 {
    u8::try_from(u16::from_be_bytes([hi, lo]).min(255)).unwrap_or(255)
}

fn decode_png(bytes: &[u8], flavor: Flavor) -> Option<Pixels> {
    let mut dec = png::Decoder::new(Cursor::new(bytes));
    dec.set_transformations(png::Transformations::IDENTITY);
    let mut reader = dec.read_info().ok()?;
    let mut buf = png_buffer(&reader)?;
    let info = reader.next_frame(&mut buf).ok()?;
    let _ = reader.finish();
    let (w, h) = (info.width, info.height);
    let (wu, hu) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    let bits = info.bit_depth as u8;
    let stride = info.line_size;
    let pinfo = reader.info();
    let orientation = pinfo.exif_metadata.as_deref().map_or(1, exif_orientation);
    let palette = pinfo.palette.as_deref().unwrap_or(&[]);
    let trns = pinfo.trns.as_deref();
    let mut px = match info.color_type {
        png::ColorType::Indexed => {
            // Mode P; with tRNS it is "P + transparency" (RGBA branch).
            let mut out = Vec::with_capacity(wu * hu * 4);
            for y in 0..hu {
                for i in unpack_row(&buf[y * stride..(y + 1) * stride], bits, wu) {
                    let k = usize::from(i);
                    let rgb = palette.get(k * 3..k * 3 + 3).unwrap_or(&[0, 0, 0]);
                    out.extend_from_slice(rgb);
                    if trns.is_some() {
                        out.push(trns.and_then(|t| t.get(k)).copied().unwrap_or(255));
                    }
                }
            }
            if trns.is_some() { Pixels::rgba(w, h, out) } else { Pixels::rgb(w, h, out) }
        }
        png::ColorType::Grayscale | png::ColorType::Rgb if flavor == Flavor::ImageMagick && trns.is_some() => {
            // ImageMagick turns a gray/RGB `tRNS` color into transparency.
            // The `png` crate keeps 16-bit keys as is and the low bytes of shorter ones.
            let t = trns.unwrap_or_default();
            let key: Vec<u16> = if bits == 16 { t.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect() } else { t.iter().map(|&v| u16::from(v)).collect() };
            let comps = if info.color_type == png::ColorType::Rgb { 3 } else { 1 };
            let mut out = Vec::with_capacity(wu * hu * 4);
            for y in 0..hu {
                let row = &buf[y * stride..(y + 1) * stride];
                let raw: Vec<u16> = if bits == 16 {
                    row.chunks_exact(2).take(wu * comps).map(|c| u16::from_be_bytes([c[0], c[1]])).collect()
                } else {
                    unpack_row(row, bits, wu * comps).into_iter().map(u16::from).collect()
                };
                for p in raw.chunks_exact(comps) {
                    let to8 = |v: u16| if bits == 16 { flavor.color16_word(v) } else if comps == 1 { scale_gray(u8::try_from(v).unwrap_or(0), bits) } else { u8::try_from(v).unwrap_or(0) };
                    let a = if p == key.get(..comps).unwrap_or(&[]) { 0 } else { 255 };
                    match comps {
                        1 => { let g = to8(p[0]); out.extend([g, g, g, a]); }
                        _ => out.extend([to8(p[0]), to8(p[1]), to8(p[2]), a]),
                    }
                }
            }
            Pixels::rgba(w, h, out)
        }
        png::ColorType::Grayscale => {
            // Mode 1/L/I;16; tRNS is ignored by convert("RGB").
            let mut out = Vec::with_capacity(wu * hu * 3);
            for y in 0..hu {
                let row = &buf[y * stride..(y + 1) * stride];
                if bits == 16 {
                    for x in 0..wu {
                        out.extend([flavor.gray16(row[2 * x], row[2 * x + 1]); 3]);
                    }
                } else {
                    for v in unpack_row(row, bits, wu) {
                        out.extend([scale_gray(v, bits); 3]);
                    }
                }
            }
            Pixels::rgb(w, h, out)
        }
        ct => {
            // RGB / LA / RGBA (16-bit samples: see `Flavor::color16`).
            let (comps, alpha) = match ct {
                png::ColorType::GrayscaleAlpha => (2, true),
                png::ColorType::Rgb => (3, false),
                _ => (4, true),
            };
            let mut out = Vec::with_capacity(wu * hu * 4);
            for y in 0..hu {
                let row = &buf[y * stride..(y + 1) * stride];
                for x in 0..wu {
                    let s = |c: usize| {
                        let i = x * comps + c;
                        if bits == 16 { flavor.color16(row[i * 2], row[i * 2 + 1]) } else { row[i] }
                    };
                    match comps {
                        2 => out.extend([s(0), s(0), s(0), s(1)]),
                        3 => out.extend([s(0), s(1), s(2)]),
                        _ => out.extend([s(0), s(1), s(2), s(3)]),
                    }
                }
            }
            Pixels { width: w, height: h, alpha, data: out, orientation: 1 }
        }
    };
    px.orientation = orientation;
    Some(px)
}

/// Pillow's `cmyk2rgb`.
fn cmyk_to_rgb(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    let nk = 255 - u32::from(k);
    let mul = |a: u8| {
        let t = u32::from(a) * nk + 128;
        ((t >> 8) + t) >> 8
    };
    let f = |a: u8| u8::try_from(nk - mul(a)).unwrap_or(0);
    [f(c), f(m), f(y)]
}

fn decode_jpeg(bytes: &[u8]) -> Option<Pixels> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let mut probe = zune_jpeg::JpegDecoder::new(ZCursor::new(bytes));
    probe.decode_headers().ok()?;
    let cmyk = matches!(probe.input_colorspace(), Some(ColorSpace::CMYK | ColorSpace::YCCK));
    let out = if cmyk { ColorSpace::CMYK } else { ColorSpace::RGB };
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(out);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers().ok()?;
    let (w, h) = dec.dimensions().filter(|(w, h)| affordable(*w, *h))?;
    let mut data = dec.decode().ok()?;
    let orientation = dec.exif().map_or(1, |e| exif_orientation(e));
    if cmyk {
        // Pillow reads Adobe CMYK JPEGs inverted ("CMYK;I"), then cmyk2rgb.
        let adobe = bytes.windows(5).any(|w| w == b"Adobe");
        data = data
            .chunks_exact(4)
            .flat_map(|p| {
                let v = |x: u8| if adobe { 255 - x } else { x };
                cmyk_to_rgb(v(p[0]), v(p[1]), v(p[2]), v(p[3]))
            })
            .collect();
    }
    let mut px = Pixels::rgb(u32::try_from(w).ok()?, u32::try_from(h).ok()?, data);
    px.orientation = orientation;
    Some(px)
}

/// GIF first frame as Pillow loads it: mode P on the logical screen, the
/// area outside the frame filled with the transparency (or background)
/// index; with a transparency index it takes the RGBA branch.
fn decode_gif(bytes: &[u8]) -> Option<Pixels> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::Indexed);
    let mut dec = opts.read_info(Cursor::new(bytes)).ok()?;
    let (sw, sh) = (usize::from(dec.width()), usize::from(dec.height()));
    if !affordable(sw, sh) {
        return None;
    }
    let global = dec.global_palette().map(<[u8]>::to_vec);
    let bg = dec.bg_color().and_then(|b| u8::try_from(b).ok()).unwrap_or(0);
    let frame = dec.read_next_frame().ok()??;
    let palette = frame.palette.clone().or(global).unwrap_or_default();
    let trns = frame.transparent;
    let mut idx = vec![trns.unwrap_or(bg); sw * sh];
    let (fl, ft, fw, fh) = (usize::from(frame.left), usize::from(frame.top), usize::from(frame.width), usize::from(frame.height));
    for y in 0..fh {
        for x in 0..fw {
            if fl + x < sw && ft + y < sh {
                idx[(ft + y) * sw + fl + x] = frame.buffer.get(y * fw + x).copied().unwrap_or(0);
            }
        }
    }
    let color = |i: u8| {
        let k = usize::from(i) * 3;
        palette.get(k..k + 3).map_or([0, 0, 0], |c| [c[0], c[1], c[2]])
    };
    let (w, h) = (u32::try_from(sw).ok()?, u32::try_from(sh).ok()?);
    Some(match trns {
        Some(t) => Pixels::rgba(w, h, idx.iter().flat_map(|&i| { let c = color(i); [c[0], c[1], c[2], if i == t { 0 } else { 255 }] }).collect()),
        None => Pixels::rgb(w, h, idx.iter().flat_map(|&i| color(i)).collect()),
    })
}

fn le16(d: &[u8], o: usize) -> u32 {
    u32::from(u16::from_le_bytes([*d.get(o).unwrap_or(&0), *d.get(o + 1).unwrap_or(&0)]))
}

fn le32(d: &[u8], o: usize) -> u32 {
    le16(d, o) | le16(d, o + 2) << 16
}

/// `BmpImagePlugin`: palette, 16/24/32-bit (bit fields Pillow accepts),
/// RLE8/RLE4. Alpha only counts for 32-bit bit fields with an alpha mask.
#[allow(clippy::too_many_lines)]
fn decode_bmp(d: &[u8]) -> Option<Pixels> {
    let offset = le32(d, 10) as usize;
    let hsize = le32(d, 14) as usize;
    let (w, h_raw, bits, compression, mut colors, masks_at);
    if hsize == 12 {
        w = i64::from(le16(d, 18));
        h_raw = i64::from(u16::try_from(le16(d, 20)).ok()?.cast_signed());
        bits = le16(d, 24);
        compression = 0;
        colors = 0;
        masks_at = 0;
    } else if [40, 52, 56, 64, 108, 124].contains(&hsize) {
        w = i64::from(le32(d, 18).cast_signed());
        h_raw = i64::from(le32(d, 22).cast_signed());
        bits = le16(d, 28);
        compression = le32(d, 30);
        colors = le32(d, 46) as usize;
        masks_at = 14 + hsize;
    } else {
        return None;
    }
    let top_down = h_raw < 0;
    let h = h_raw.unsigned_abs();
    let (wu, hu) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    if wu == 0 || hu == 0 || !affordable(wu, hu) {
        return None;
    }
    // Bit-field masks: in the header (v2+) or right after a 40-byte one.
    let masks: Option<[u32; 4]> = (compression == 3 || compression == 6).then(|| {
        let at = if hsize >= 52 { 14 + 40 } else { masks_at };
        let a = if hsize >= 56 || compression == 6 { le32(d, at + 12) } else { 0 };
        [le32(d, at), le32(d, at + 4), le32(d, at + 8), a]
    });
    let stride = (wu * bits as usize).div_ceil(32) * 4;
    let row_of = |y: usize| if top_down { y } else { hu - 1 - y };
    let pixels = d.get(offset..)?;
    let w32 = u32::try_from(wu).ok()?;
    let h32 = u32::try_from(hu).ok()?;
    if bits <= 8 {
        if ![1, 2, 4, 8].contains(&bits) {
            return None;
        }
        if colors == 0 || colors > (1 << bits) {
            colors = 1 << bits;
        }
        let entry = if hsize == 12 { 3 } else { 4 };
        let pal_at = 14 + hsize + if compression == 3 && hsize == 40 { 12 } else { 0 };
        let palette: Vec<[u8; 3]> = (0..colors)
            .map(|i| {
                let p = pal_at + i * entry;
                [*d.get(p + 2).unwrap_or(&0), *d.get(p + 1).unwrap_or(&0), *d.get(p).unwrap_or(&0)]
            })
            .collect();
        let mut idx = vec![0u8; wu * hu];
        match compression {
            0 => {
                for y in 0..hu {
                    let row = pixels.get(row_of(y) * stride..row_of(y) * stride + stride)?;
                    idx[y * wu..(y + 1) * wu].copy_from_slice(&unpack_row(row, u8::try_from(bits).ok()?, wu));
                }
            }
            1 | 2 => bmp_rle(pixels, &mut idx, wu, hu, compression == 2, top_down),
            _ => return None,
        }
        let out = idx.iter().flat_map(|&i| palette.get(usize::from(i)).copied().unwrap_or([0, 0, 0])).collect();
        return Some(Pixels::rgb(w32, h32, out));
    }
    let bpp = bits as usize / 8;
    let (rm, gm, bm, am) = match (bits, masks) {
        (16, None) => (0x7c00, 0x3e0, 0x1f, 0),
        (24 | 32, None) => (0xff_0000, 0xff00, 0xff, 0),
        (_, Some(m)) => (m[0], m[1], m[2], m[3]),
        _ => return None,
    };
    // Pillow's supported mask sets; anything else raises.
    let alpha = bits == 32 && am == 0xff00_0000 && (rm, gm, bm) == (0xff_0000, 0xff00, 0xff);
    let ok = match bits {
        32 => matches!((rm, gm, bm, am), (0xff_0000, 0xff00, 0xff, 0 | 0xff00_0000) | (0xff, 0xff00, 0xff_0000, 0xff00_0000) | (0xff00_0000, 0xff_0000, 0xff00, 0 | 0xff)),
        24 => (rm, gm, bm) == (0xff_0000, 0xff00, 0xff),
        16 => matches!((rm, gm, bm), (0xf800, 0x7e0, 0x1f) | (0x7c00, 0x3e0, 0x1f)),
        _ => false,
    };
    if !ok {
        return None;
    }
    let chan = |v: u32, mask: u32| -> u8 {
        if mask == 0 {
            return 255;
        }
        let shift = mask.trailing_zeros();
        let max = mask >> shift;
        let c = (v & mask) >> shift;
        u8::try_from(if max == 255 { c } else { c * 255 / max }).unwrap_or(255)
    };
    let alpha_any = alpha && compression != 0;
    let mut out = Vec::with_capacity(wu * hu * 4);
    for y in 0..hu {
        let row = pixels.get(row_of(y) * stride..row_of(y) * stride + wu * bpp)?;
        for x in 0..wu {
            let v = match bpp {
                2 => le16(row, x * 2),
                3 => le16(row, x * 3) | u32::from(row[x * 3 + 2]) << 16,
                _ => le32(row, x * 4),
            };
            out.extend([chan(v, rm), chan(v, gm), chan(v, bm)]);
            if alpha_any {
                out.push(chan(v, am));
            }
        }
    }
    Some(Pixels { width: w32, height: h32, alpha: alpha_any, data: out, orientation: 1 })
}

/// Pillow's `BmpRleDecoder` (indices; unset pixels stay 0).
fn bmp_rle(src: &[u8], idx: &mut [u8], w: usize, h: usize, rle4: bool, top_down: bool) {
    let (mut x, mut y, mut p) = (0usize, 0usize, 0usize);
    let mut put = |x: usize, y: usize, v: u8| {
        if x < w && y < h {
            let row = if top_down { y } else { h - 1 - y };
            idx[row * w + x] = v;
        }
    };
    while p + 1 < src.len() && y < h {
        let (n, v) = (usize::from(src[p]), src[p + 1]);
        p += 2;
        if n > 0 {
            for i in 0..n {
                let c = if rle4 { if i % 2 == 0 { v >> 4 } else { v & 15 } } else { v };
                put(x, y, c);
                x += 1;
            }
            continue;
        }
        match v {
            0 => {
                x = 0;
                y += 1;
            }
            1 => break,
            2 => {
                x += usize::from(*src.get(p).unwrap_or(&0));
                y += usize::from(*src.get(p + 1).unwrap_or(&0));
                p += 2;
            }
            n => {
                let n = usize::from(n);
                let bytes = if rle4 { n.div_ceil(2) } else { n };
                for i in 0..n {
                    let b = *src.get(p + if rle4 { i / 2 } else { i }).unwrap_or(&0);
                    let c = if rle4 { if i % 2 == 0 { b >> 4 } else { b & 15 } } else { b };
                    put(x, y, c);
                    x += 1;
                }
                p += bytes + (bytes & 1);
            }
        }
    }
}

/// TIFF first page (`tiff` crate) with Pillow's mode conversions; palette
/// images are read as gray indices and mapped through `ColorMap`.
#[allow(clippy::too_many_lines)]
fn decode_tiff_page(bytes: &[u8], flavor: Flavor, page: usize) -> Option<Pixels> {
    use tiff::ColorType as C;
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::Tag;
    let mut owned = None;
    let mut dec = Decoder::new(Cursor::new(bytes)).ok()?;
    if page > 0 {
        dec.seek_to_image(page).ok()?;
    }
    let photometric: u16 = dec.find_tag_unsigned(Tag::PhotometricInterpretation).ok()??;
    let colormap: Option<Vec<u16>> = if photometric == 3 { dec.find_tag_unsigned_vec(Tag::ColorMap).ok()? } else { None };
    if photometric == 3 {
        // The crate rejects palette images: re-read them as BlackIsZero.
        owned = Some(tiff_with_photometric(bytes, page, 1)?);
    }
    let mut dec = match &owned {
        Some(b) => {
            let mut d = Decoder::new(Cursor::new(b.as_slice())).ok()?;
            if page > 0 {
                d.seek_to_image(page).ok()?;
            }
            d
        }
        None => dec,
    };
    let (w, h) = dec.dimensions().ok()?;
    let (wu, hu) = (w as usize, h as usize);
    if !affordable(wu, hu) {
        return None;
    }
    let orientation: u16 = dec.find_tag_unsigned(Tag::Orientation).ok().flatten().unwrap_or(1);
    let extra: Vec<u16> = dec.find_tag_unsigned_vec(Tag::ExtraSamples).ok().flatten().unwrap_or_default();
    let ct = dec.colortype().ok()?;
    let img = dec.read_image().ok()?;
    let (samples8, depth16): (Vec<u8>, bool) = match img {
        DecodingResult::U8(v) => (v, false),
        DecodingResult::U16(v) => (v.iter().flat_map(|s| s.to_be_bytes()).collect(), true),
        _ => return None,
    };
    // Packed samples (1, 2 or 4 bits) and palettes are unpacked by the row, everything else by the
    // sample. The crate reads just the first plane of a file with one plane per sample.
    let packed = matches!(ct, C::Gray(bits) | C::Palette(bits) if bits < 8 || colormap.is_some());
    let channels = match ct {
        C::Gray(_) | C::Palette(_) => 1,
        C::GrayA(_) => 2,
        C::RGB(_) | C::YCbCr(_) => 3,
        _ => 4,
    };
    let fits = if packed { matches!(ct.bit_depth(), 1 | 2 | 4 | 8) } else { samples8.len() >= wu * hu * channels * if depth16 { 2 } else { 1 } };
    if !fits {
        return None;
    }
    let sample = |i: usize| -> u8 {
        if depth16 { flavor.color16(samples8[i * 2], samples8[i * 2 + 1]) } else { samples8[i] }
    };
    let mut px = match ct {
        C::Gray(bits) | C::Palette(bits) if packed => {
            let stride = (wu * usize::from(bits)).div_ceil(8);
            let mut out = Vec::with_capacity(wu * hu * 3);
            for y in 0..hu {
                let row = samples8.get(y * stride..(y + 1) * stride)?;
                for v in unpack_row(row, bits, wu) {
                    match &colormap {
                        Some(m) => {
                            let n = m.len() / 3;
                            let k = usize::from(v);
                            out.extend([0, n, 2 * n].map(|o| flavor.color16_word(m.get(o + k).copied().unwrap_or(0))));
                        }
                        None => out.extend([scale_gray(v, bits); 3]),
                    }
                }
            }
            Pixels::rgb(w, h, out)
        }
        C::Gray(16) => Pixels::rgb(w, h, (0..wu * hu).flat_map(|i| [flavor.gray16(samples8[2 * i], samples8[2 * i + 1]); 3]).collect()),
        C::Gray(8) => Pixels::rgb(w, h, (0..wu * hu).flat_map(|i| [samples8[i]; 3]).collect()),
        C::GrayA(_) => Pixels::rgba(w, h, (0..wu * hu).flat_map(|i| { let (g, a) = (sample(2 * i), sample(2 * i + 1)); [g, g, g, a] }).collect()),
        C::RGB(_) | C::YCbCr(_) => Pixels::rgb(w, h, (0..wu * hu * 3).map(sample).collect()),
        C::RGBA(_) => {
            let premultiplied = extra.first() == Some(&1);
            Pixels::rgba(
                w,
                h,
                (0..wu * hu)
                    .flat_map(|i| {
                        let a = sample(4 * i + 3);
                        let c = |k: usize| {
                            let v = sample(4 * i + k);
                            // Pillow's "RGBa" unpacker un-premultiplies.
                            if !premultiplied || a == 255 { v } else if a == 0 { 0 } else { u8::try_from((u32::from(v) * 255 / u32::from(a)).min(255)).unwrap_or(255) }
                        };
                        [c(0), c(1), c(2), a]
                    })
                    .collect(),
            )
        }
        C::CMYK(_) => Pixels::rgb(w, h, (0..wu * hu).flat_map(|i| cmyk_to_rgb(sample(4 * i), sample(4 * i + 1), sample(4 * i + 2), sample(4 * i + 3))).collect()),
        _ => return None,
    };
    px.orientation = orientation;
    Some(px)
}

/// A copy of the TIFF with IFD `page`'s `PhotometricInterpretation` set to `value`.
fn tiff_with_photometric(bytes: &[u8], page: usize, value: u16) -> Option<Vec<u8>> {
    let le = bytes.starts_with(b"II");
    let r16 = |o: usize| bytes.get(o..o + 2).map(|b| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let r32 = |o: usize| bytes.get(o..o + 4).map(|b| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) });
    let mut ifd = r32(4)? as usize;
    for _ in 0..page {
        ifd = r32(ifd + 2 + usize::from(r16(ifd)?) * 12)? as usize;
        if ifd == 0 {
            return None;
        }
    }
    let n = usize::from(r16(ifd)?);
    let mut out = bytes.to_vec();
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        if r16(e)? == 262 {
            let v = if le { value.to_le_bytes() } else { value.to_be_bytes() };
            out.get_mut(e + 8..e + 10)?.copy_from_slice(&v);
            return Some(out);
        }
    }
    None
}

/// WebP via `image-webp`: animated files give the first frame composited
/// on a transparent canvas (libwebp's `WebPAnimDecoder`, mode RGBA).
fn decode_webp(bytes: &[u8]) -> Option<Pixels> {
    let mut dec = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    if dec.is_animated() {
        dec.set_background_color([0, 0, 0, 0]).ok()?;
    }
    let (w, h) = dec.dimensions();
    if !affordable(w as usize, h as usize) {
        return None;
    }
    let orientation = dec.exif_metadata().ok().flatten().map_or(1, |e| exif_orientation(&e));
    let mut buf = vec![0; dec.output_buffer_size()?];
    dec.read_image(&mut buf).ok()?;
    let mut px = if dec.has_alpha() { Pixels::rgba(w, h, buf) } else { Pixels::rgb(w, h, buf) };
    px.orientation = orientation;
    Some(px)
}

/// The EXIF orientation tag (0x0112) from an APP1 payload.
fn exif_orientation(exif: &[u8]) -> u16 {
    let d = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let le = match d.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return 1,
    };
    let u16_at = |o: usize| d.get(o..o + 2).map(|b| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let u32_at = |o: usize| d.get(o..o + 4).map(|b| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) });
    let Some(ifd) = u32_at(4).and_then(|v| usize::try_from(v).ok()) else { return 1 };
    let Some(n) = u16_at(ifd) else { return 1 };
    for i in 0..usize::from(n) {
        let e = ifd + 2 + i * 12;
        if u16_at(e) == Some(0x0112) {
            return u16_at(e + 8).filter(|v| (1..=8).contains(v)).unwrap_or(1);
        }
    }
    1
}

/// `ImageOps.exif_transpose` for orientations 2–8.
fn apply_orientation(img: Rgb, o: u16) -> Rgb {
    if o <= 1 {
        return img;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    let swap = o >= 5;
    let (nw, nh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; w * h * 3];
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let (s, d) = ((sy * w + sx) * 3, (y * nw + x) * 3);
            out[d..d + 3].copy_from_slice(&img.data[s..s + 3]);
        }
    }
    Rgb { width: u32::try_from(nw).unwrap_or(0), height: u32::try_from(nh).unwrap_or(0), data: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_blend_matches_pillow() {
        assert_eq!(over_white(0, 255), 0);
        assert_eq!(over_white(0, 0), 255);
        assert_eq!(over_white(0, 128), 127);
    }

    #[test]
    fn orientation_six_rotates() {
        let img = Rgb { width: 2, height: 1, data: vec![1, 1, 1, 2, 2, 2] };
        let r = apply_orientation(img, 6);
        assert_eq!((r.width, r.height), (1, 2));
        assert_eq!(r.data, vec![1, 1, 1, 2, 2, 2]);
    }
}

#[cfg(test)]
mod pillow_probe {
    /// `IMG=<dir> OUT=<dir> cargo test -p kinora-server documents::image::pillow_probe -- --ignored`
    /// writes `<name>.rgb` (`"<w> <h>\n"` + RGB) for comparison with
    /// `tools/documents/pillow_reference.py`.
    #[test]
    #[ignore = "manual probe"]
    fn dump() {
        let src = std::path::PathBuf::from(std::env::var("IMG").expect("IMG"));
        let out = std::path::PathBuf::from(std::env::var("OUT").expect("OUT"));
        std::fs::create_dir_all(&out).expect("out");
        for e in std::fs::read_dir(&src).expect("dir") {
            let p = e.expect("entry").path();
            let name = p.file_name().expect("name").to_string_lossy().to_string();
            match super::decode_like_pillow(&std::fs::read(&p).expect("read")) {
                Some(img) => {
                    let mut b = format!("{} {}\n", img.width, img.height).into_bytes();
                    b.extend_from_slice(&img.data);
                    std::fs::write(out.join(format!("{name}.rgb")), b).expect("write");
                }
                None => println!("{name}: not decoded"),
            }
        }
    }
}
