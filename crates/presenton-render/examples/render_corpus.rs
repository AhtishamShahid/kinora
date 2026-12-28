//! Render recorded deck snapshots natively and compare them with the Chromium reference
//! written by `tools/render/reference.mjs`.
//!
//! ```text
//! cargo run --release -p presenton-render --example render_corpus -- \
//!     --ref <reference dir> --decks <dir of NAME.html> --upstream <upstream src> \
//!     --templates <templates dir> --out <out dir> [--only a,b] [--no-pdf] [--no-png] [--scale 1] [--fonts <dir>]
//! ```
//!
//! Per deck NAME it writes `<out>/NAME/slide-N.png`, `<out>/NAME/chart-N-M.png` and
//! `<out>/NAME.pdf`, and prints one JSON line per slide with the SSIM of the native PNG
//! against the Chromium screenshot (`ssim`) and of each chart against Chart.js
//! (`charts`). Rasterised-PDF SSIM is computed by `tools/render/compare-pdf.sh`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::expect_used,
    clippy::too_many_lines
)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use presenton_export::snapshot::{Content, DeckSnapshot};
use presenton_render::{DirResources, FontLibrary, PdfPage, Renderer};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn load_png(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let d = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0u8; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        _ => return None,
    };
    Some((info.width, info.height, rgba))
}

/// Luma of straight-alpha RGBA composited over white.
fn luma(rgba: &[u8]) -> Vec<f32> {
    rgba.chunks_exact(4)
        .map(|p| {
            let a = f32::from(p[3]) / 255.0;
            let c = |v: u8| f32::from(v) * a + 255.0 * (1.0 - a);
            0.299 * c(p[0]) + 0.587 * c(p[1]) + 0.114 * c(p[2])
        })
        .collect()
}

fn gauss(img: &[f32], w: usize, h: usize) -> Vec<f32> {
    let k: Vec<f32> = (-5..=5)
        .map(|i: i32| (-((i * i) as f32) / (2.0 * 1.5 * 1.5)).exp())
        .collect();
    let s: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|v| v / s).collect();
    let mut tmp = vec![0f32; img.len()];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let xx = (x as i32 + j as i32 - 5).clamp(0, w as i32 - 1) as usize;
                acc += img[y * w + xx] * kv;
            }
            tmp[y * w + x] = acc;
        }
    }
    let mut out = vec![0f32; img.len()];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let yy = (y as i32 + j as i32 - 5).clamp(0, h as i32 - 1) as usize;
                acc += tmp[yy * w + x] * kv;
            }
            out[y * w + x] = acc;
        }
    }
    out
}

/// Mean SSIM (Wang et al., Gaussian window 11/1.5) of two equally sized RGBA images.
#[must_use]
pub fn ssim(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
    let (x, y) = (luma(a), luma(b));
    let mul = |p: &[f32], q: &[f32]| p.iter().zip(q).map(|(u, v)| u * v).collect::<Vec<_>>();
    let (mx, my) = (gauss(&x, w, h), gauss(&y, w, h));
    let (sxx, syy, sxy) = (
        gauss(&mul(&x, &x), w, h),
        gauss(&mul(&y, &y), w, h),
        gauss(&mul(&x, &y), w, h),
    );
    let (c1, c2) = ((0.01f32 * 255.0).powi(2), (0.03f32 * 255.0).powi(2));
    let mut total = 0f64;
    for i in 0..x.len() {
        let (ux, uy) = (mx[i], my[i]);
        let vx = sxx[i] - ux * ux;
        let vy = syy[i] - uy * uy;
        let cxy = sxy[i] - ux * uy;
        let s =
            ((2.0 * ux * uy + c1) * (2.0 * cxy + c2)) / ((ux * ux + uy * uy + c1) * (vx + vy + c2));
        total += f64::from(s);
    }
    total / x.len() as f64
}

fn compare(a: &Path, b: &Path) -> Option<f64> {
    let (aw, ah, ap) = load_png(a)?;
    let (bw, bh, bp) = load_png(b)?;
    // Element screenshots round fractional boxes outwards: compare the common area.
    if aw.abs_diff(bw) > 2 || ah.abs_diff(bh) > 2 {
        return None;
    }
    let (w, h) = (aw.min(bw) as usize, ah.min(bh) as usize);
    let crop = |p: &[u8], pw: u32| -> Vec<u8> {
        (0..h)
            .flat_map(|y| {
                p[y * pw as usize * 4..(y * pw as usize + w) * 4]
                    .iter()
                    .copied()
            })
            .collect()
    };
    Some(ssim(&crop(&ap, aw), &crop(&bp, bw), w, h))
}

fn unpremultiplied_png(pm: &tiny_skia::Pixmap) -> Vec<u8> {
    pm.encode_png().unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 && args[1] == "ssim" {
        // ssim <a.png> <b.png>
        let s = compare(Path::new(&args[2]), Path::new(&args[3]));
        println!("{}", s.map_or("null".to_owned(), |s| format!("{s:.5}")));
        return;
    }
    let refdir = PathBuf::from(arg(&args, "--ref").expect("--ref"));
    let decks = arg(&args, "--decks").map(PathBuf::from);
    let upstream = PathBuf::from(arg(&args, "--upstream").expect("--upstream"));
    let templates = PathBuf::from(arg(&args, "--templates").expect("--templates"));
    let out = PathBuf::from(arg(&args, "--out").expect("--out"));
    let only: Option<Vec<String>> =
        arg(&args, "--only").map(|s| s.split(',').map(str::to_owned).collect());
    let scale: f32 = arg(&args, "--scale")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1.0);
    let font_dirs: Vec<PathBuf> = arg(&args, "--fonts").map(PathBuf::from).into_iter().collect();
    let no_pdf = args.iter().any(|a| a == "--no-pdf");
    let no_png = args.iter().any(|a| a == "--no-png");
    let res = DirResources::new()
        .route("/app_data/templates/", &templates)
        .route("/static/", upstream.join("servers/fastapi/static"))
        .route("/vendor/", upstream.join("servers/nextjs/public/vendor"))
        .route("/", upstream.join("servers/nextjs/public"));
    let mut names: Vec<String> = std::fs::read_dir(&refdir)
        .expect("ref dir")
        .filter_map(|e| {
            e.ok()?
                .file_name()
                .to_str()?
                .strip_suffix(".json")
                .map(str::to_owned)
        })
        .collect();
    names.sort();
    if let Some(o) = &only {
        names.retain(|n| o.contains(n));
    }
    std::fs::create_dir_all(&out).expect("out dir");
    for name in names {
        let snap: DeckSnapshot = serde_json::from_str(
            &std::fs::read_to_string(refdir.join(format!("{name}.json"))).expect("snapshot"),
        )
        .expect("parse");
        let mut fonts = FontLibrary::with_default_chain(&font_dirs);
        if let Some(d) = &decks
            && let Ok(html) = std::fs::read_to_string(d.join(format!("{name}.html")))
        {
            fonts.add_css(&html);
        }
        let mut r = Renderer::new(fonts, &res);
        let dir = out.join(&name);
        std::fs::create_dir_all(&dir).expect("deck dir");
        if !no_png {
            for (i, slide) in snap.slides.iter().enumerate() {
                let t0 = Instant::now();
                let pm = r.render_pixmap(slide, scale).expect("render");
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                let p = dir.join(format!("slide-{i}.png"));
                std::fs::write(&p, unpremultiplied_png(&pm)).expect("write png");
                let s = compare(&p, &refdir.join(&name).join(format!("slide-{i}.png")));
                // Charts: Chart.js canvases are screenshotted with whatever lies behind them,
                // so the native counterpart is the same area cropped from the native slide.
                let mut charts = Vec::new();
                let mut j = 0;
                for n in &slide.nodes {
                    if let Some(Content::Canvas { chart: Some(c), .. }) = &n.content {
                        let refp = refdir.join(&name).join(format!("chart-{i}-{j}.png"));
                        let s = load_png(&refp).and_then(|(rw, rh, rp)| {
                            let (x0, y0) = (
                                n.rect.x.floor().max(0.0) as u32,
                                n.rect.y.floor().max(0.0) as u32,
                            );
                            let crop = pm.clone_rect(tiny_skia::IntRect::from_xywh(
                                x0 as i32, y0 as i32, rw, rh,
                            )?)?;
                            let png = unpremultiplied_png(&crop);
                            let cp = dir.join(format!("chart-{i}-{j}.png"));
                            std::fs::write(&cp, &png).ok()?;
                            let (_, _, cpx) = load_png(&cp)?;
                            Some(ssim(&cpx, &rp, rw as usize, rh as usize))
                        });
                        charts.push(serde_json::json!({"kind": c.kind, "ssim": s}));
                        j += 1;
                    }
                }
                println!(
                    "{}",
                    serde_json::json!({"deck": name, "slide": i, "ssim": s, "ms": ms, "work": r.last_work(), "charts": charts})
                );
            }
        }
        if !no_pdf {
            let pages: Vec<PdfPage<'_>> = snap.slides.iter().map(PdfPage::Slide).collect();
            let t0 = Instant::now();
            let bytes = r.render_pdf(&pages).expect("pdf");
            eprintln!(
                "{name}: pdf {} bytes in {:.0} ms",
                bytes.len(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
            std::fs::write(out.join(format!("{name}.pdf")), bytes).expect("write pdf");
        }
    }
}
