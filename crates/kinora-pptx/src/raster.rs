//! The raster picture path: decode, fit into a canvas at twice the box size,
//! bake brightness / invert / opacity / rounded corners / stroke, encode PNG.

use std::io::Write;

use crate::dml::parse_color;

/// Pictures with more pixels are not decoded. The size stands in the first bytes of a file, so a
/// tiny one can ask for any amount of memory.
pub const MAX_PIXELS: usize = 100_000_000;

/// Whether a picture may be decoded.
#[must_use]
pub fn affordable(width: usize, height: usize) -> bool {
    width.checked_mul(height).is_some_and(|n| n <= MAX_PIXELS)
}

/// The memory for the pixels of a PNG, if it may be decoded.
#[must_use]
pub fn png_buffer<R: std::io::BufRead + std::io::Seek>(reader: &png::Reader<R>) -> Option<Vec<u8>> {
    let info = reader.info();
    let fits = affordable(usize::try_from(info.width).ok()?, usize::try_from(info.height).ok()?);
    fits.then(|| reader.output_buffer_size()).flatten().map(|n| vec![0; n])
}

/// An 8-bit RGBA image (straight alpha).
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// Decode PNG or JPEG bytes.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<Rgba> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        decode_jpeg(bytes)
    } else {
        None
    }
}

fn decode_png(bytes: &[u8]) -> Option<Rgba> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = png_buffer(&reader)?;
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (
        usize::try_from(info.width).ok()?,
        usize::try_from(info.height).ok()?,
    );
    let comps = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    if comps == 4 && info.line_size == w * 4 {
        buf.truncate(w * h * 4);
        return Some(Rgba {
            width: w,
            height: h,
            data: buf,
        });
    }
    let mut data = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &buf[y * info.line_size..];
        for x in 0..w {
            let p = &row[x * comps..x * comps + comps];
            match comps {
                1 => data.extend_from_slice(&[p[0], p[0], p[0], 255]),
                2 => data.extend_from_slice(&[p[0], p[0], p[0], p[1]]),
                3 => data.extend_from_slice(&[p[0], p[1], p[2], 255]),
                _ => data.extend_from_slice(p),
            }
        }
    }
    Some(Rgba {
        width: w,
        height: h,
        data,
    })
}

fn decode_jpeg(bytes: &[u8]) -> Option<Rgba> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers().ok()?;
    let (w, h) = dec.dimensions().filter(|(w, h)| affordable(*w, *h))?;
    let data = dec.decode().ok()?;
    (data.len() == w * h * 4).then_some(Rgba {
        width: w,
        height: h,
        data,
    })
}

/// How the source fills the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Cover,
    Contain,
    Fill,
}

/// Effects baked into the raster.
pub struct Effects {
    pub opacity: f64,
    pub invert: bool,
    pub brightness: f64,
    /// Corner radii in canvas pixels: top-left, top-right, bottom-right, bottom-left.
    pub radii: [f64; 4],
    /// Stroke colour, opacity and width in canvas pixels.
    pub stroke: Option<(String, f64, f64)>,
}

/// Fit `src` into a `w` x `h` canvas and apply the effects.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn render(src: &Rgba, w: usize, h: usize, fit: Fit, fx: &Effects) -> Rgba {
    let (sw, sh) = (src.width as f64, src.height as f64);
    let (cw, ch) = (w as f64, h as f64);
    // Source rectangle (in source px) and destination rectangle (canvas px).
    let (mut sx0, mut sy0, mut sx1, mut sy1) = (0.0, 0.0, sw, sh);
    let (mut dx0, mut dy0, mut dx1, mut dy1) = (0.0, 0.0, cw, ch);
    match fit {
        Fit::Fill => {}
        Fit::Cover => {
            if sw / sh > cw / ch {
                let vis = sh * cw / ch;
                sx0 = (sw - vis) / 2.0;
                sx1 = sx0 + vis;
            } else {
                let vis = sw * ch / cw;
                sy0 = (sh - vis) / 2.0;
                sy1 = sy0 + vis;
            }
        }
        Fit::Contain => {
            if sw / sh > cw / ch {
                let dh = cw * sh / sw;
                dy0 = (ch - dh) / 2.0;
                dy1 = dy0 + dh;
            } else {
                let dw = ch * sw / sh;
                dx0 = (cw - dw) / 2.0;
                dx1 = dx0 + dw;
            }
        }
    }
    let mut out = vec![0u8; w * h * 4];
    // Separable area-average resampling of premultiplied colour.
    let xs = weights(sx0, sx1, dx0, dx1, w, src.width);
    let ys = weights(sy0, sy1, dy0, dy1, h, src.height);
    let mut row = vec![0f32; w * 4];
    for (oy, yw) in ys.iter().enumerate() {
        if yw.1.is_empty() {
            continue;
        }
        row.fill(0.0);
        for &(sy, wy) in &yw.1 {
            let line = &src.data[sy * src.width * 4..(sy + 1) * src.width * 4];
            for (ox, xw) in xs.iter().enumerate() {
                let acc = &mut row[ox * 4..ox * 4 + 4];
                for &(sx, wx) in &xw.1 {
                    let p = &line[sx * 4..sx * 4 + 4];
                    let a = f32::from(p[3]) / 255.0;
                    let wgt = wx * wy;
                    acc[0] += f32::from(p[0]) * a * wgt;
                    acc[1] += f32::from(p[1]) * a * wgt;
                    acc[2] += f32::from(p[2]) * a * wgt;
                    acc[3] += a * wgt;
                }
            }
        }
        for ox in 0..w {
            let acc = &row[ox * 4..ox * 4 + 4];
            let cover = xs[ox].0 * yw.0;
            let a = acc[3];
            let o = &mut out[(oy * w + ox) * 4..(oy * w + ox) * 4 + 4];
            if a > 0.0 {
                for c in 0..3 {
                    o[c] = (acc[c] / a).round().clamp(0.0, 255.0) as u8;
                }
                o[3] = (a * cover * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    apply_effects(&mut out, w, h, fx);
    Rgba {
        width: w,
        height: h,
        data: out,
    }
}

/// For every output index: (coverage of the destination rect, [(source index, weight)]).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn weights(
    s0: f64,
    s1: f64,
    d0: f64,
    d1: f64,
    out_len: usize,
    src_len: usize,
) -> Vec<(f32, Vec<(usize, f32)>)> {
    let scale = (s1 - s0) / (d1 - d0).max(1e-9);
    (0..out_len)
        .map(|o| {
            let (o0, o1) = (o as f64, o as f64 + 1.0);
            let (c0, c1) = (o0.max(d0), o1.min(d1));
            if c1 <= c0 {
                return (0.0, Vec::new());
            }
            let cover = (c1 - c0) as f32;
            // Source span; at least one source pixel wide when upscaling.
            let mut a = s0 + (c0 - d0) * scale;
            let mut b = s0 + (c1 - d0) * scale;
            if b - a < 1.0 {
                let mid = f64::midpoint(a, b);
                a = mid - 0.5;
                b = mid + 0.5;
            }
            let (a, b) = (a.max(0.0), b.min(src_len as f64));
            let mut ws = Vec::new();
            let mut i = a.floor() as usize;
            let mut total = 0.0f32;
            while (i as f64) < b && i < src_len {
                let w = ((i as f64 + 1.0).min(b) - (i as f64).max(a)) as f32;
                if w > 0.0 {
                    ws.push((i, w));
                    total += w;
                }
                i += 1;
            }
            if total > 0.0 {
                for (_, w) in &mut ws {
                    *w /= total;
                }
            }
            (cover, ws)
        })
        .collect()
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn apply_effects(px: &mut [u8], w: usize, h: usize, fx: &Effects) {
    let (fw, fh) = (w as f64, h as f64);
    let max_r = fw.min(fh) / 2.0;
    let r = fx.radii.map(|r| r.clamp(0.0, max_r));
    let rounded = r.iter().any(|v| *v > 0.0);
    let stroke = fx.stroke.as_ref().filter(|s| s.2 > 0.0).map(|(c, o, sw)| {
        let c = parse_color(c);
        let rgb = u32::from_str_radix(&c.hex, 16).unwrap_or(0);
        (
            [
                f64::from(rgb >> 16),
                f64::from((rgb >> 8) as u8),
                f64::from(rgb as u8),
            ],
            (o * c.alpha).clamp(0.0, 1.0),
            *sw,
        )
    });
    let brightness = if fx.brightness.is_finite() {
        fx.brightness.max(0.0)
    } else {
        1.0
    };
    let opacity = fx.opacity.clamp(0.0, 1.0);
    for y in 0..h {
        for x in 0..w {
            let p = &mut px[(y * w + x) * 4..(y * w + x) * 4 + 4];
            let (mut cr, mut cg, mut cb) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
            let mut a = f64::from(p[3]) / 255.0;
            if (brightness - 1.0).abs() > f64::EPSILON {
                cr = (cr * brightness).min(255.0);
                cg = (cg * brightness).min(255.0);
                cb = (cb * brightness).min(255.0);
            }
            if fx.invert {
                (cr, cg, cb) = (255.0 - cr, 255.0 - cg, 255.0 - cb);
            }
            let (cx, cy) = (x as f64 + 0.5, y as f64 + 0.5);
            let sd = if rounded || stroke.is_some() {
                signed_distance(cx, cy, fw, fh, r)
            } else {
                -1e9
            };
            if let Some((rgb, so, sw)) = &stroke {
                // Ring of width `sw` inside the edge, over the image.
                let ring = (sd + sw + 0.5).clamp(0.0, 1.0) * so;
                cr = cr * (1.0 - ring) + rgb[0] * ring;
                cg = cg * (1.0 - ring) + rgb[1] * ring;
                cb = cb * (1.0 - ring) + rgb[2] * ring;
                a = a + (1.0 - a) * ring;
            }
            if rounded {
                a *= (0.5 - sd).clamp(0.0, 1.0);
            }
            a *= opacity;
            if a <= 0.0 {
                p.copy_from_slice(&[0, 0, 0, 0]);
            } else {
                p[0] = cr.round() as u8;
                p[1] = cg.round() as u8;
                p[2] = cb.round() as u8;
                p[3] = (a * 255.0).round() as u8;
            }
        }
    }
}

/// Signed distance from a point to the edge of a rounded rectangle (negative inside).
fn signed_distance(x: f64, y: f64, w: f64, h: f64, r: [f64; 4]) -> f64 {
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (px, py) = (x - cx, y - cy);
    let radius = match (px < 0.0, py < 0.0) {
        (true, true) => r[0],
        (false, true) => r[1],
        (false, false) => r[2],
        (true, false) => r[3],
    };
    let qx = px.abs() - (cx - radius);
    let qy = py.abs() - (cy - radius);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    outside + qx.max(qy).min(0.0) - radius
}

/// Encode as PNG.
pub fn encode_png<W: Write>(img: &Rgba, w: W) -> std::io::Result<()> {
    let to_io = |e: png::EncodingError| std::io::Error::other(e.to_string());
    let mut enc = png::Encoder::new(
        w,
        u32::try_from(img.width).map_err(std::io::Error::other)?,
        u32::try_from(img.height).map_err(std::io::Error::other)?,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(to_io)?;
    writer.write_image_data(&img.data).map_err(to_io)?;
    writer.finish().map_err(to_io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_corner_is_transparent() {
        let src = Rgba {
            width: 4,
            height: 4,
            data: vec![200; 64],
        };
        let fx = Effects {
            opacity: 1.0,
            invert: false,
            brightness: 1.0,
            radii: [8.0; 4],
            stroke: None,
        };
        let out = render(&src, 40, 40, Fit::Cover, &fx);
        assert_eq!(out.data[3], 0);
        assert_eq!(out.data[(20 * 40 + 20) * 4 + 3], 200);
    }
}
