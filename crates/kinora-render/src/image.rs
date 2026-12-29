//! Image decoding (PNG, JPEG, WebP, GIF first frame) and SVG detection.

use kinora_export::raster::{affordable, png_buffer};

use crate::paint::{Image, ImageFormat};

/// What a resource decodes to.
pub enum Decoded {
    Raster(Image),
    Svg(String),
}

/// Sniff and wrap encoded image bytes. Pixels are decoded lazily ([`Image::pixels`]).
#[must_use]
pub fn decode(bytes: Vec<u8>) -> Option<Decoded> {
    let head = bytes.get(..bytes.len().min(512))?;
    let format = if head.starts_with(b"\x89PNG") {
        ImageFormat::Png
    } else if head.starts_with(b"\xFF\xD8") {
        ImageFormat::Jpeg
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        ImageFormat::Webp
    } else if head.starts_with(b"GIF8") {
        ImageFormat::Gif
    } else {
        let text = String::from_utf8(bytes).ok()?;
        return text.contains("<svg").then_some(Decoded::Svg(text));
    };
    let size = imagesize::blob_size(&bytes).ok()?;
    let (w, h) = (
        u32::try_from(size.width).ok()?,
        u32::try_from(size.height).ok()?,
    );
    if w == 0 || h == 0 {
        return None;
    }
    let (w, h) = if format == ImageFormat::Jpeg && jpeg_orientation_swaps(&bytes) {
        (h, w)
    } else {
        (w, h)
    };
    Some(Decoded::Raster(Image::from_encoded(w, h, bytes, format)))
}

/// EXIF orientations 5–8 swap width and height (Chromium applies `image-orientation:
/// from-image`).
fn jpeg_orientation_swaps(bytes: &[u8]) -> bool {
    matches!(jpeg_orientation(bytes), Some(5..=8))
}

/// The EXIF orientation tag of a JPEG, if present.
#[must_use]
pub fn jpeg_orientation(b: &[u8]) -> Option<u16> {
    let mut i = 2;
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            return None;
        }
        let marker = b[i + 1];
        let len = usize::from(u16::from_be_bytes([b[i + 2], b[i + 3]]));
        if marker == 0xE1 && b.get(i + 4..i + 10) == Some(b"Exif\0\0") {
            let t = b.get(i + 10..i + 2 + len)?;
            let le = t.get(..2)? == b"II";
            let r16 = |o: usize| -> Option<u16> {
                let s: [u8; 2] = t.get(o..o + 2)?.try_into().ok()?;
                Some(if le {
                    u16::from_le_bytes(s)
                } else {
                    u16::from_be_bytes(s)
                })
            };
            let r32 = |o: usize| -> Option<u32> {
                let s: [u8; 4] = t.get(o..o + 4)?.try_into().ok()?;
                Some(if le {
                    u32::from_le_bytes(s)
                } else {
                    u32::from_be_bytes(s)
                })
            };
            let ifd = r32(4)? as usize;
            let n = usize::from(r16(ifd)?);
            for k in 0..n {
                let e = ifd + 2 + k * 12;
                if r16(e)? == 0x0112 {
                    return r16(e + 8);
                }
            }
            return None;
        }
        if marker == 0xDA {
            return None;
        }
        i += 2 + len;
    }
    None
}

/// Decode to premultiplied RGBA8.
#[must_use]
pub fn decode_pixels(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    let mut rgba = match format {
        ImageFormat::Png => decode_png(bytes)?,
        ImageFormat::Jpeg => {
            let opts = zune_jpeg::zune_core::options::DecoderOptions::default()
                .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
            let mut d = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
            d.decode_headers().ok()?;
            let (w, h) = d.dimensions().filter(|(w, h)| affordable(*w, *h))?;
            let px = d.decode().ok()?;
            apply_orientation(px, w, h, jpeg_orientation(bytes).unwrap_or(1))
        }
        ImageFormat::Webp => {
            let mut d = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
            let (w, h) = d.dimensions();
            if !affordable(w as usize, h as usize) {
                return None;
            }
            let mut buf = vec![0u8; d.output_buffer_size()?];
            d.read_image(&mut buf).ok()?;
            if d.has_alpha() {
                buf
            } else {
                let mut out = Vec::with_capacity(w as usize * h as usize * 4);
                for p in buf.chunks_exact(3) {
                    out.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
                out
            }
        }
        ImageFormat::Gif => {
            let mut opts = gif::DecodeOptions::new();
            opts.set_color_output(gif::ColorOutput::RGBA);
            let mut d = opts.read_info(std::io::Cursor::new(bytes)).ok()?;
            let (w, h) = (usize::from(d.width()), usize::from(d.height()));
            if !affordable(w, h) {
                return None;
            }
            let frame = d.read_next_frame().ok()??;
            let mut out = vec![0u8; w * h * 4];
            let (fl, ft, fw) = (
                usize::from(frame.left),
                usize::from(frame.top),
                usize::from(frame.width),
            );
            // A frame can be empty, or partly or wholly outside the picture.
            let n = fw.min(w.saturating_sub(fl)) * 4;
            if n > 0 {
                for (y, line) in (ft..h).zip(frame.buffer.chunks_exact(fw * 4)) {
                    let start = (y * w + fl) * 4;
                    out[start..start + n].copy_from_slice(&line[..n]);
                }
            }
            out
        }
    };
    premultiply(&mut rgba);
    Some(rgba)
}

fn decode_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut d = png::Decoder::new(std::io::Cursor::new(bytes));
    d.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut r = d.read_info().ok()?;
    let mut buf = png_buffer(&r)?;
    let info = r.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    match info.color_type {
        png::ColorType::Rgba => Some(buf),
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(buf.len() * 2);
            for p in buf.chunks_exact(2) {
                out.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
            Some(out)
        }
        _ => None,
    }
}

fn apply_orientation(px: Vec<u8>, w: usize, h: usize, o: u16) -> Vec<u8> {
    if !(2..=8).contains(&o) {
        return px;
    }
    let (ow, oh) = if o >= 5 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; px.len()];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                _ => (y, w - 1 - x),
            };
            let s = (y * w + x) * 4;
            let d = (ny * ow + nx) * 4;
            out[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    let _ = oh;
    out
}

/// Straight to premultiplied alpha, in place.
pub fn premultiply(rgba: &mut [u8]) {
    for p in rgba.chunks_exact_mut(4) {
        let a = u16::from(p[3]);
        if a < 255 {
            for c in &mut p[..3] {
                *c = u8::try_from((u16::from(*c) * a + 127) / 255).unwrap_or(255);
            }
        }
    }
}

/// Premultiplied to straight alpha, in place.
pub fn unpremultiply(rgba: &mut [u8]) {
    for p in rgba.chunks_exact_mut(4) {
        let a = u16::from(p[3]);
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = u8::try_from((u16::from(*c) * 255 + a / 2) / a).unwrap_or(255);
            }
        }
    }
}
