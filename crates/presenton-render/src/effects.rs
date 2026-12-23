//! CSS `filter`, applied to a picture of what it is on, and colour glyphs.

use presenton_export::mapper::css;
use tiny_skia::Pixmap;

use crate::paint::{Color, GlyphRun, Image, ImageFormat, Transform};
use crate::raster::blur;

/// One function of a computed `filter`, in CSS px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Blur(f32),
    Shadow {
        x: f32,
        y: f32,
        sigma: f32,
        color: Color,
    },
    /// Rows for r, g, b, a: factors of r, g, b, a and a constant; components are in 0..=1.
    Matrix([[f32; 5]; 4]),
}

const fn rows(r: [f32; 3], g: [f32; 3], b: [f32; 3]) -> Op {
    Op::Matrix([
        [r[0], r[1], r[2], 0.0, 0.0],
        [g[0], g[1], g[2], 0.0, 0.0],
        [b[0], b[1], b[2], 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0, 0.0],
    ])
}

/// The functions of `filter`; ones that change nothing are left out.
#[must_use]
pub fn parse(v: &str) -> Vec<Op> {
    if v == "none" {
        return Vec::new();
    }
    css::split_ws(v)
        .iter()
        .filter_map(|f| parse_one(f))
        .collect()
}

fn parse_one(v: &str) -> Option<Op> {
    let (name, arg) = v.strip_suffix(')')?.split_once('(')?;
    let arg = arg.trim();
    let amount = || {
        let n = arg.strip_suffix('%').map_or_else(
            || arg.parse::<f32>(),
            |p| p.parse::<f32>().map(|p| p / 100.0),
        );
        n.unwrap_or(1.0).max(0.0)
    };
    // The matrices of the filter effects specification.
    match name {
        "blur" => (css::px(arg) > 0.0).then_some(Op::Blur(css::px(arg) as f32)),
        "drop-shadow" => {
            let s = *css::shadows(arg).first()?;
            let b = |x: f64| x.round().clamp(0.0, 255.0) as u8;
            let color = Color {
                r: b(s.color.r),
                g: b(s.color.g),
                b: b(s.color.b),
                a: s.color.a as f32,
            };
            (color.a > 0.0).then_some(Op::Shadow {
                x: s.x as f32,
                y: s.y as f32,
                sigma: s.blur as f32,
                color,
            })
        }
        "opacity" => {
            let mut m = [
                [1.0, 0.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0, 0.0],
                [0.0; 5],
            ];
            m[3][3] = amount().min(1.0);
            Some(Op::Matrix(m))
        }
        "brightness" => {
            let k = amount();
            Some(rows([k, 0.0, 0.0], [0.0, k, 0.0], [0.0, 0.0, k]))
        }
        "contrast" | "invert" => {
            let k = amount();
            let (scale, shift) = if name == "contrast" {
                (k, 0.5 - 0.5 * k)
            } else {
                (1.0 - 2.0 * k.min(1.0), k.min(1.0))
            };
            let Op::Matrix(mut m) = rows([scale, 0.0, 0.0], [0.0, scale, 0.0], [0.0, 0.0, scale])
            else {
                return None;
            };
            m.iter_mut().take(3).for_each(|row| row[4] = shift);
            Some(Op::Matrix(m))
        }
        "saturate" | "grayscale" => {
            let k = if name == "grayscale" {
                1.0 - amount().min(1.0)
            } else {
                amount()
            };
            let (r, g, b) = if name == "grayscale" {
                (0.2126, 0.7152, 0.0722)
            } else {
                (0.213, 0.715, 0.072)
            };
            Some(rows(
                [r + (1.0 - r) * k, g - g * k, b - b * k],
                [r - r * k, g + (1.0 - g) * k, b - b * k],
                [r - r * k, g - g * k, b + (1.0 - b) * k],
            ))
        }
        "sepia" => {
            let k = 1.0 - amount().min(1.0);
            Some(rows(
                [0.393 + 0.607 * k, 0.769 - 0.769 * k, 0.189 - 0.189 * k],
                [0.349 - 0.349 * k, 0.686 + 0.314 * k, 0.168 - 0.168 * k],
                [0.272 - 0.272 * k, 0.534 - 0.534 * k, 0.131 + 0.869 * k],
            ))
        }
        "hue-rotate" => {
            let (s, c) = arg
                .strip_suffix("deg")
                .and_then(|d| d.parse::<f32>().ok())
                .unwrap_or(0.0)
                .to_radians()
                .sin_cos();
            Some(rows(
                [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                ],
                [
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                ],
                [
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                ],
            ))
        }
        _ => None,
    }
}

/// How far outside its source the result reaches, in CSS px.
#[must_use]
pub fn reach(ops: &[Op]) -> f32 {
    ops.iter()
        .map(|op| match op {
            Op::Blur(sigma) => 3.0 * sigma,
            Op::Shadow { x, y, sigma, .. } => 3.0 * sigma + x.abs().max(y.abs()),
            Op::Matrix(_) => 0.0,
        })
        .sum()
}

/// The largest blur, which decides how coarse the picture may be.
#[must_use]
pub fn softness(ops: &[Op]) -> f32 {
    ops.iter()
        .map(|op| if let Op::Blur(s) = op { *s } else { 0.0 })
        .fold(0.0, f32::max)
}

/// Apply `ops` to a picture of `scale` pixels per CSS px.
pub fn apply(pm: &mut Pixmap, ops: &[Op], scale: f32) {
    for op in ops {
        match op {
            Op::Blur(sigma) => blur(pm, sigma * scale),
            Op::Shadow { .. } => {
                let Some(mut under) = shadow(pm, op, scale) else {
                    continue;
                };
                under.draw_pixmap(
                    0,
                    0,
                    pm.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
                *pm = under;
            }
            Op::Matrix(m) => {
                for px in pm.data_mut().chunks_exact_mut(4).filter(|p| p[3] > 0) {
                    let a = f32::from(px[3]) / 255.0;
                    let c = [0, 1, 2].map(|k| f32::from(px[k]) / 255.0 / a);
                    let of = |row: &[f32; 5]| {
                        (row[0] * c[0] + row[1] * c[1] + row[2] * c[2] + row[3] * a + row[4])
                            .clamp(0.0, 1.0)
                    };
                    let alpha = of(&m[3]);
                    for (k, row) in m.iter().take(3).enumerate() {
                        px[k] = (of(row) * alpha * 255.0).round() as u8;
                    }
                    px[3] = (alpha * 255.0).round() as u8;
                }
            }
        }
    }
}

/// The drop shadow of a picture alone.
#[must_use]
pub fn shadow(pm: &Pixmap, op: &Op, scale: f32) -> Option<Pixmap> {
    let Op::Shadow { x, y, sigma, color } = *op else {
        return None;
    };
    let mut out = Pixmap::new(pm.width(), pm.height())?;
    out.draw_pixmap(
        0,
        0,
        pm.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        Transform::from_translate(x * scale, y * scale),
        None,
    );
    for px in out.data_mut().chunks_exact_mut(4) {
        let a = f32::from(px[3]) / 255.0 * color.a;
        px.copy_from_slice(
            &[
                f32::from(color.r) * a,
                f32::from(color.g) * a,
                f32::from(color.b) * a,
                255.0 * a,
            ]
            .map(|v| v.round() as u8),
        );
    }
    blur(&mut out, sigma * scale);
    Some(out)
}

/// The pictures of a run set in a bitmap font (emoji) with the boxes they go into, from the
/// start of the baseline; `None` for fonts with outlines.
#[must_use]
pub fn bitmap_glyphs(run: &GlyphRun) -> Option<Vec<(Image, [f32; 4])>> {
    use skrifa::MetadataProvider;
    use skrifa::bitmap::{BitmapData, BitmapStrikes, Origin};
    let font = skrifa::FontRef::from_index(&run.font.data, run.font.index).ok()?;
    let strikes = BitmapStrikes::new(&font);
    if strikes.is_empty() || font.outline_glyphs().format().is_some() {
        return None;
    }
    let mut out = Vec::new();
    for g in &run.glyphs {
        let id = skrifa::GlyphId::new(u32::from(g.id));
        let Some(b) = strikes.glyph_for_size(skrifa::instance::Size::new(run.size), id) else {
            continue;
        };
        let BitmapData::Png(bytes) = b.data else {
            continue;
        };
        let k = run.size / b.ppem_y.max(1.0);
        let (w, h) = (b.width as f32 * k, b.height as f32 * k);
        let top = match b.placement_origin {
            Origin::TopLeft => -b.inner_bearing_y * k,
            Origin::BottomLeft => -b.inner_bearing_y * k - h,
        };
        out.push((
            Image::from_encoded(b.width, b.height, bytes.to_vec(), ImageFormat::Png),
            [g.x + b.inner_bearing_x * k, g.y + top, w, h],
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filtered(filter: &str) -> [u8; 4] {
        let mut pm = Pixmap::new(1, 1).expect("pixmap");
        pm.data_mut().copy_from_slice(&[200, 100, 50, 255]);
        apply(&mut pm, &parse(filter), 1.0);
        pm.data().try_into().expect("pixel")
    }

    #[test]
    fn colours() {
        assert_eq!(filtered("none"), [200, 100, 50, 255]);
        assert_eq!(filtered("brightness(0.5)"), [100, 50, 25, 255]);
        assert_eq!(filtered("invert(1)"), [55, 155, 205, 255]);
        assert_eq!(filtered("grayscale(100%)"), [118, 118, 118, 255]);
        assert_eq!(filtered("contrast(0)"), [128, 128, 128, 255]);
        assert_eq!(
            filtered("saturate(1) hue-rotate(0deg)"),
            [200, 100, 50, 255]
        );
        assert_eq!(filtered("opacity(0.5)")[3], 128);
    }

    #[test]
    fn functions() {
        assert_eq!(parse("blur(0px)"), []);
        let ops = parse("drop-shadow(rgba(0, 0, 0, 0.5) 2px 4px 6px) blur(8px)");
        assert!(matches!(
            ops[..],
            [
                Op::Shadow {
                    x: 2.0,
                    y: 4.0,
                    sigma: 6.0,
                    ..
                },
                Op::Blur(8.0)
            ]
        ));
        assert!((reach(&ops) - 46.0).abs() < 1e-6);
    }
}
