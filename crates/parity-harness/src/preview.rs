//! Approved deviation `export-preview-raster` (parity/deviations.toml): template
//! preview PNGs are rendered natively instead of by export-core in Chromium, so
//! their bytes differ. In the preview scenarios only ([`SCENARIOS`]):
//!
//! * a downloaded PNG whose golden is one of the old stack's preview images (an
//!   image the golden LLM requests of these scenarios carry) is accepted when it
//!   has the same dimensions and is perceptually similar ([`similarity`] ≥
//!   [`THRESHOLD`]);
//! * in request diffs, a string that is exactly a `data:image/png;base64,` URL
//!   becomes `<png WxH>`; requests then match as text, and each pair of images of
//!   matched requests must pass the same perceptual check.
//!
//! Everything else (other scenarios, other files, other request content) is
//! compared exactly as before.
//!
//! ## The measure
//!
//! Slides are mostly white with sparse text, so a plain mean SSIM is close to 1
//! even against a blank page (0.97–0.99 on the 57/58 previews), and so is useless.
//! [`similarity`] is SSIM on 8× box-downsampled grey levels (160×90 for a
//! 1280×720 slide, where glyph shapes blur into word blobs), averaged over the
//! 7×7 windows where either image has ink, maximised over global translations up
//! to ±2 downsampled px (±16 slide px). The translation absorbs the different
//! vertical placement of list text by the two renderers; per-glyph and font
//! hinting differences disappear in the downsampling.
//!
//! On the recorded previews (57/58: 6 golden images) the native previews of
//! the same slides score 0.89–1.00; a blank page scores ≤ 0.17 against every
//! golden, a different slide ≤ 0.72, and the same slide with another font
//! substituted (another upload of the deck) 0.77–0.83. [`THRESHOLD`] 0.85
//! accepts the first and rejects the others.

use std::collections::HashMap;
use std::io::Cursor;

use base64::Engine as _;
use sha2::Digest as _;

/// Scenarios the deviation covers.
pub const SCENARIOS: &[&str] = &["57-template-create", "58-mcp"];
/// Minimum [`similarity`] for a preview to count as the golden picture.
pub const THRESHOLD: f64 = 0.85;
const SCALE: usize = 8;
const WINDOW: usize = 7;
const MAX_SHIFT: isize = 2;
const DATA_URL_PNG: &str = "data:image/png;base64,";

#[must_use]
pub fn covers(scenario: &str) -> bool {
    SCENARIOS.contains(&scenario)
}

/// A decoded image as grey levels (0–255).
pub struct Gray {
    pub w: usize,
    pub h: usize,
    px: Vec<f64>,
}

/// Decode an 8-bit PNG (grey, grey+alpha, RGB, RGBA; alpha composited on white).
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<Gray> {
    let mut dec = png::Decoder::new(Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let ch = info.color_type.samples();
    let px = buf[..info.buffer_size()]
        .chunks_exact(ch)
        .map(|p| {
            let (v, a) = match ch {
                1 => (f64::from(p[0]), 255.0),
                2 => (f64::from(p[0]), f64::from(p[1])),
                3 => (0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]), 255.0),
                _ => (0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]), f64::from(p[3])),
            };
            v * a / 255.0 + 255.0 * (1.0 - a / 255.0)
        })
        .collect();
    Some(Gray { w, h, px })
}

/// PNG dimensions.
#[must_use]
pub fn dims(bytes: &[u8]) -> Option<(usize, usize)> {
    let reader = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
    let i = reader.info();
    Some((i.width as usize, i.height as usize))
}

fn downscale(g: &Gray) -> Gray {
    let (w, h) = ((g.w / SCALE).max(1), (g.h / SCALE).max(1));
    let mut px = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0.0;
            let mut n = 0.0;
            for yy in y * SCALE..((y + 1) * SCALE).min(g.h) {
                for xx in x * SCALE..((x + 1) * SCALE).min(g.w) {
                    sum += g.px[yy * g.w + xx];
                    n += 1.0;
                }
            }
            px[y * w + x] = if n > 0.0 { sum / n } else { 255.0 };
        }
    }
    Gray { w, h, px }
}

/// Content-masked windowed SSIM of `a` translated by (dx, dy) against `b`.
#[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss, clippy::cast_precision_loss, clippy::many_single_char_names)]
fn masked_ssim(a: &Gray, b: &Gray, dx: isize, dy: isize) -> f64 {
    const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
    const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);
    let at = |x: usize, y: usize| -> f64 {
        let (sx, sy) = (x as isize - dx, y as isize - dy);
        if sx < 0 || sy < 0 || sx >= a.w as isize || sy >= a.h as isize { 255.0 } else { a.px[sy as usize * a.w + sx as usize] }
    };
    // Images smaller than a window are compared as one window.
    let win = WINDOW.min(b.w).min(b.h).max(1);
    let n = (win * win) as f64;
    let (mut total, mut count) = (0.0, 0usize);
    for y in 0..=b.h.saturating_sub(win) {
        for x in 0..=b.w.saturating_sub(win) {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for yy in y..y + win {
                for xx in x..x + win {
                    let (p, q) = (at(xx, yy), b.px[yy * b.w + xx]);
                    sa += p;
                    sb += q;
                    saa += p * p;
                    sbb += q * q;
                    sab += p * q;
                }
            }
            let (ma, mb) = (sa / n, sb / n);
            let (va, vb, cov) = (saa / n - ma * ma, sbb / n - mb * mb, sab / n - ma * mb);
            if va <= 4.0 && vb <= 4.0 && ma >= 250.0 && mb >= 250.0 {
                continue;
            }
            total += ((2.0 * ma * mb + C1) * (2.0 * cov + C2)) / ((ma * ma + mb * mb + C1) * (va + vb + C2));
            count += 1;
        }
    }
    if count == 0 { 1.0 } else { total / count as f64 }
}

/// Perceptual similarity of two PNGs (module docs), `None` when either does not
/// decode or their dimensions differ.
#[must_use]
pub fn similarity(a: &[u8], b: &[u8]) -> Option<f64> {
    if a == b {
        return Some(1.0);
    }
    let (a, b) = (decode(a)?, decode(b)?);
    if (a.w, a.h) != (b.w, b.h) {
        return None;
    }
    let (a, b) = (downscale(&a), downscale(&b));
    let mut best = f64::MIN;
    for dy in -MAX_SHIFT..=MAX_SHIFT {
        for dx in -MAX_SHIFT..=MAX_SHIFT {
            best = best.max(masked_ssim(&a, &b, dx, dy));
        }
    }
    Some(best)
}

/// Whether `actual` passes as the golden preview `golden`.
#[must_use]
pub fn accepts(golden: &[u8], actual: &[u8]) -> bool {
    dims(golden) == dims(actual) && similarity(golden, actual).is_some_and(|s| s >= THRESHOLD)
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// The bytes of a `data:image/png;base64,` URL.
#[must_use]
pub fn data_url_png(s: &str) -> Option<Vec<u8>> {
    let b = base64::engine::general_purpose::STANDARD.decode(s.strip_prefix(DATA_URL_PNG)?).ok()?;
    b.starts_with(b"\x89PNG").then_some(b)
}

/// Replace every string that is exactly a PNG data URL with `<png WxH>`,
/// returning the images in document order.
pub fn mask_images(v: &mut serde_json::Value) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    mask_into(v, &mut out);
    out
}

fn mask_into(v: &mut serde_json::Value, out: &mut Vec<Vec<u8>>) {
    use serde_json::Value;
    match v {
        Value::String(s) => {
            if let Some(png) = data_url_png(s)
                && let Some((w, h)) = dims(&png)
            {
                *s = format!("<png {w}x{h}>");
                out.push(png);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| mask_into(x, out)),
        Value::Object(o) => o.values_mut().for_each(|x| mask_into(x, out)),
        _ => {}
    }
}

/// The golden preview images: every PNG data URL in the golden LLM requests of
/// [`SCENARIOS`], by sha256.
#[must_use]
pub fn golden_images(llm_lines: &[String], ranges: &[(usize, usize)]) -> HashMap<String, Vec<u8>> {
    let mut out = HashMap::new();
    for &(start, end) in ranges {
        for line in llm_lines.get(start..end.min(llm_lines.len())).unwrap_or_default() {
            let Ok(mut v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            for png in mask_images(&mut v) {
                out.insert(sha256_hex(&png), png);
            }
        }
    }
    out
}

/// Accept the deviation into a golden snapshot (`golden`, `actual`: step arrays):
/// a step whose golden body is a downloaded preview PNG (`{kind: image/png,
/// sha256}` with that sha256 among `images`) takes the actual body when the
/// actual PNG (`actual_files/<sha256>.png`) passes [`accepts`]. Returns whether
/// `golden` changed.
pub fn accept_snapshot(golden: &mut serde_json::Value, actual: &serde_json::Value, images: &HashMap<String, Vec<u8>>, actual_files: &std::path::Path) -> bool {
    use serde_json::Value;
    let (Some(gs), Some(acts)) = (golden.as_array_mut(), actual.as_array()) else { return false };
    let mut changed = false;
    for (g, a) in gs.iter_mut().zip(acts) {
        let png_sha = |v: &Value| -> Option<String> {
            (v.pointer("/body/kind")? == "image/png").then(|| v.pointer("/body/sha256")?.as_str().map(str::to_owned)).flatten()
        };
        let (Some(gsha), Some(asha)) = (png_sha(g), png_sha(a)) else { continue };
        if gsha == asha || g.get("path") != a.get("path") || g.get("status") != a.get("status") {
            continue;
        }
        let Some(golden_png) = images.get(&gsha) else { continue };
        let Ok(actual_png) = std::fs::read(actual_files.join(format!("{asha}.png"))) else { continue };
        if sha256_hex(&actual_png) == asha
            && accepts(golden_png, &actual_png)
            && let Some(body) = a.get("body")
        {
            g["body"] = body.clone();
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A white `w`×`h` RGB PNG with black rectangles.
    fn png(w: u32, h: u32, rects: &[(u32, u32, u32, u32)]) -> Vec<u8> {
        let mut data = vec![255u8; (w * h * 3) as usize];
        for &(x0, y0, rw, rh) in rects {
            for y in y0..(y0 + rh).min(h) {
                for x in x0..(x0 + rw).min(w) {
                    let i = ((y * w + x) * 3) as usize;
                    data[i..i + 3].copy_from_slice(&[0, 0, 0]);
                }
            }
        }
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header().expect("header");
            wr.write_image_data(&data).expect("data");
        }
        out
    }

    /// Text-like lines: thin stripes of "words".
    fn lines(dx: u32, dy: u32, n: u32) -> Vec<(u32, u32, u32, u32)> {
        let mut r = Vec::new();
        for l in 0..n {
            for word in 0..6 {
                r.push((60 + dx + word * 70, 160 + dy + l * 40, 55, 22));
            }
        }
        r
    }

    #[test]
    fn similar_pictures_pass_and_others_fail() {
        let golden = png(1280, 720, &lines(0, 0, 3));
        // Same picture, shifted by 9 px (list placement), and identical bytes.
        assert!(accepts(&golden, &png(1280, 720, &lines(0, 9, 3))));
        assert!(accepts(&golden, &golden));
        // Blank page, other content, other size: rejected.
        assert!(!accepts(&golden, &png(1280, 720, &[])));
        assert!(!accepts(&golden, &png(1280, 720, &lines(0, 300, 3))));
        assert!(!accepts(&golden, &png(1280, 720, &lines(0, 0, 1))));
        assert!(!accepts(&golden, &png(1280, 960, &lines(0, 0, 3))));
        assert!(!accepts(&golden, b"not a png"));
    }

    #[test]
    fn masks_only_exact_png_data_urls() {
        let img = png(16, 8, &[]);
        let url = format!("{DATA_URL_PNG}{}", base64::engine::general_purpose::STANDARD.encode(&img));
        let mut v = json!({"a": url, "b": format!("see {url}"), "c": "data:image/jpeg;base64,AAAA", "d": [url.clone()]});
        let images = mask_images(&mut v);
        assert_eq!(images.len(), 2);
        assert_eq!(v["a"], "<png 16x8>");
        assert_eq!(v["d"][0], "<png 16x8>");
        assert!(v["b"].as_str().is_some_and(|s| s.starts_with("see data:image/png")));
        assert_eq!(v["c"], "data:image/jpeg;base64,AAAA");
    }

    #[test]
    fn snapshot_acceptance_is_narrow() {
        let dir = std::env::temp_dir().join(format!("preview-accept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let golden_png = png(1280, 720, &lines(0, 0, 3));
        let good = png(1280, 720, &lines(0, 6, 3));
        let bad = png(1280, 720, &[]);
        for p in [&good, &bad] {
            std::fs::write(dir.join(format!("{}.png", sha256_hex(p))), p).expect("write");
        }
        let images: HashMap<String, Vec<u8>> = [(sha256_hex(&golden_png), golden_png.clone())].into();
        let step = |sha: &str, kind: &str| json!({"step": 4, "method": "GET", "path": "/app_data/${img0}", "status": 200, "body": {"bytes": 1, "kind": kind, "sha256": sha}});
        let gsha = sha256_hex(&golden_png);
        // Accepted: similar PNG.
        let mut g = json!([step(&gsha, "image/png")]);
        let a = json!([step(&sha256_hex(&good), "image/png")]);
        assert!(accept_snapshot(&mut g, &a, &images, &dir));
        assert_eq!(g, a);
        // Not accepted: blank PNG, a golden that is not a preview image, other kinds, other paths.
        for (golden_sha, actual_sha, kind) in [(gsha.as_str(), sha256_hex(&bad), "image/png"), ("0000", sha256_hex(&good), "image/png"), (gsha.as_str(), sha256_hex(&good), "image/jpeg")] {
            let mut g = json!([step(golden_sha, kind)]);
            let before = g.clone();
            assert!(!accept_snapshot(&mut g, &json!([step(&actual_sha, kind)]), &images, &dir));
            assert_eq!(g, before);
        }
        let mut g = json!([step(&gsha, "image/png")]);
        let mut a = json!([step(&sha256_hex(&good), "image/png")]);
        a[0]["path"] = json!("/app_data/other");
        assert!(!accept_snapshot(&mut g, &a, &images, &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
