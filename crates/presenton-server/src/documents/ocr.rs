//! LiteParse's OCR engine (`engines/ocr/tesseract.js`, tesseract.js with
//! `createWorker(lang, OEM.LSTM_ONLY)` and its default single-block page
//! segmentation) through the system `tesseract` CLI: same engine mode, same
//! segmentation, word boxes from the TSV output. Runtime dependency:
//! `tesseract` (5.x) plus `<lang>.traineddata` under `TESSDATA_PREFIX` /
//! `LITEPARSE_TESSDATA_PATH`. A missing binary or language behaves like a
//! tesseract.js failure upstream: the page simply gets no OCR words.
//! The desktop app brings its own `tesseract` with English ([`bundled`]).
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::float_cmp)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use super::image::Rgb;
use super::js;

/// One recognized word: pixel bbox `[x0, y0, x1, y1]`, confidence in 0..1.
#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub bbox: [f64; 4],
    pub confidence: f64,
}

/// `TesseractEngine.normalizeLanguage`.
fn normalize_language(lang: &str) -> String {
    let l = js::trim(lang).to_lowercase();
    match l.as_str() {
        "en" => "eng",
        "fr" => "fra",
        "de" => "deu",
        "es" => "spa",
        "it" => "ita",
        "pt" => "por",
        "ru" => "rus",
        "zh" | "zh-cn" => "chi_sim",
        "zh-tw" => "chi_tra",
        "ja" => "jpn",
        "ko" => "kor",
        "ar" => "ara",
        "hi" => "hin",
        "th" => "tha",
        "vi" => "vie",
        _ => return l,
    }
    .to_owned()
}

static BUNDLED: OnceLock<PathBuf> = OnceLock::new();

/// Use the `tesseract` in `dir`, for the languages whose data is there too.
pub fn bundled(dir: PathBuf) {
    if dir.join(PROGRAM).is_file() {
        let _ = BUNDLED.set(dir);
    }
}

const PROGRAM: &str = if cfg!(windows) { "tesseract.exe" } else { "tesseract" };

fn has_languages(dir: &Path, lang: &str) -> bool {
    lang.split('+').all(|l| dir.join(format!("{l}.traineddata")).is_file())
}

fn tessdata_dir() -> Option<String> {
    ["LITEPARSE_TESSDATA_PATH", "TESSDATA_PREFIX"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

/// Runs OCR on an RGB raster rendered at `dpi`; words with confidence > 0.3 (tesseract.js' filter).
#[must_use]
pub fn recognize(img: &Rgb, dpi: u32, lang: &str) -> Vec<Word> {
    match run_tesseract(img, dpi, &normalize_language(lang)) {
        Ok(words) => words,
        Err(e) => {
            tracing::warn!("OCR failed: {e:#}");
            Vec::new()
        }
    }
}

fn run_tesseract(img: &Rgb, dpi: u32, lang: &str) -> anyhow::Result<Vec<Word>> {
    let dir = tempfile_dir()?;
    let path = dir.join("page.ppm");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&path)?);
        write!(f, "P6\n{} {}\n255\n", img.width, img.height)?;
        f.write_all(&img.data)?;
        f.flush()?;
    }
    let bundled = BUNDLED.get().filter(|dir| has_languages(dir, lang));
    let mut cmd = bundled.map_or_else(|| Command::new("tesseract"), |dir| Command::new(dir.join(PROGRAM)));
    crate::child_process::hide_window(&mut cmd);
    cmd.arg(&path).arg("stdout").args(["--oem", "1", "--psm", "6", "--dpi", &dpi.to_string(), "-l", lang]);
    if let Some(d) = bundled.map(|dir| dir.clone().into_os_string()).or_else(|| tessdata_dir().map(Into::into)) {
        cmd.arg("--tessdata-dir").arg(d);
    }
    // OpenMP threading makes tesseract 5 dramatically slower on small pages.
    cmd.env("OMP_THREAD_LIMIT", "1");
    let out = cmd.arg("tsv").stdin(Stdio::null()).stderr(Stdio::piped()).output();
    let _ = std::fs::remove_dir_all(&dir);
    let out = out?;
    if !out.status.success() {
        anyhow::bail!("tesseract exited with {}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(parse_tsv(&String::from_utf8_lossy(&out.stdout)))
}

fn tempfile_dir() -> anyhow::Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("presenton-ocr-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Word rows (level 5) of tesseract's TSV output.
fn parse_tsv(tsv: &str) -> Vec<Word> {
    let mut words = Vec::new();
    for line in tsv.lines().skip(1) {
        let cols: Vec<&str> = line.splitn(12, '\t').collect();
        if cols.len() < 12 || cols[0] != "5" {
            continue;
        }
        let n = |i: usize| cols[i].trim().parse::<f64>().unwrap_or(0.0);
        let (left, top, width, height, conf) = (n(6), n(7), n(8), n(9), n(10));
        let confidence = conf / 100.0;
        if confidence <= 0.3 {
            continue;
        }
        words.push(Word { text: cols[11].to_owned(), bbox: [left, top, left + width, top + height], confidence });
    }
    words
}

/// `cleanOcrTableArtifacts`.
#[must_use]
pub fn clean_table_artifacts(text: &str) -> String {
    let border = |c: char| matches!(c, '|' | '[' | ']' | '(' | ')' | '{' | '}');
    let cleaned = js::trim(text);
    let without = cleaned.trim_start_matches(border).trim_end_matches(border);
    if !without.is_empty() {
        let w = js::trim(without);
        if is_numericish(w) {
            return w.to_owned();
        }
    }
    cleaned.to_owned()
}

/// `/^[*+-]?[\d,.\s]+[%]?$|^[*]?-?[\d,.\s]+$|^[ZN]\/A$|^[Z-]$/`.
fn is_numericish(s: &str) -> bool {
    let body = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == ',' || c == '.' || js::is_space(c));
    let a = {
        let t = s.strip_prefix(['*', '+', '-']).unwrap_or(s);
        let t = t.strip_suffix('%').unwrap_or(t);
        body(t) || (s.ends_with('%') && body(s.strip_prefix(['*', '+', '-']).unwrap_or(s)))
    };
    let b = {
        let t = s.strip_prefix('*').unwrap_or(s);
        let t = t.strip_prefix('-').unwrap_or(t);
        body(t)
    };
    a || b || matches!(s, "Z/A" | "N/A" | "Z" | "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_artifacts() {
        assert_eq!(clean_table_artifacts("|12.5%|"), "12.5%");
        assert_eq!(clean_table_artifacts("(note)"), "(note)");
        assert_eq!(clean_table_artifacts(" [42 "), "42");
        assert_eq!(clean_table_artifacts("|"), "|");
    }

    #[test]
    fn tsv_words() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t10\t20\t30\t40\t96.5\tHello\n5\t1\t1\t1\t1\t2\t50\t20\t10\t40\t12\tx\n";
        let w = parse_tsv(tsv);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].bbox, [10.0, 20.0, 40.0, 60.0]);
    }
}
