//! LiteParse's `convertToPdf` external conversion for office formats:
//! LibreOffice, found and invoked with the same command, arguments, timeout
//! and error messages (`@llamaindex/liteparse` 1.5.2
//! `conversion/convertToPdf.js`). It is an optional runtime dependency:
//! without it the upstream "is not installed" error is returned. Images,
//! which LiteParse gave to ImageMagick, are handled natively (see
//! `image::decode_like_imagemagick` and `pdf::parse_image_pages`); only
//! their error messages live here.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const LIBREOFFICE_MISSING: &str = "LibreOffice is not installed. Please install LibreOffice to convert office documents. On macOS: brew install --cask libreoffice, On Ubuntu: apt-get install libreoffice, On Windows: choco install libreoffice-fresh";
/// LiteParse's answer for `.svg` (ImageMagick needs Ghostscript for it, and
/// the upstream image ships without it).
pub const SVG_UNSUPPORTED: &str = "Ghostscript is required to convert SVG files but is not installed. On macOS: brew install ghostscript, On Ubuntu: apt-get install ghostscript, On Windows: choco install ghostscript";

/// The failure for an image file that cannot be decoded (ImageMagick's
/// exit status 1; its stderr wording is not reproduced).
#[must_use]
pub fn image_undecodable(ext: &str) -> String {
    format!("Command failed with code 1: the {} image could not be decoded", ext.trim_start_matches('.').to_uppercase())
}

/// `getTmpDir`: `LITEPARSE_TMPDIR`, else the OS temp dir.
fn tmp_root() -> PathBuf {
    std::env::var_os("LITEPARSE_TMPDIR").filter(|v| !v.is_empty()).map_or_else(std::env::temp_dir, PathBuf::from)
}

/// A `liteparse-XXXXXX` directory removed on drop (`cleanupConversionFiles`).
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> std::io::Result<Self> {
        let root = tmp_root();
        for _ in 0..16 {
            let suffix: String = uuid::Uuid::new_v4().simple().to_string().chars().take(6).collect();
            let dir = root.join(format!("liteparse-{suffix}"));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("could not create a temporary directory"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `executeCommand`: stdout on exit code 0, else Node's error message.
fn execute(command: &Path, args: &[&std::ffi::OsStr], timeout_ms: u64) -> Result<String, String> {
    let mut child = crate::child_process::hide_window(&mut Command::new(command))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let code = match e.kind() {
                std::io::ErrorKind::NotFound => "ENOENT",
                std::io::ErrorKind::PermissionDenied => "EACCES",
                _ => "EUNKNOWN",
            };
            format!("spawn {} {code}", command.display())
        })?;
    let drain = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let out = child.stdout.take().map(|s| drain(Box::new(s)));
    let err = child.stderr.take().map(|s| drain(Box::new(s)));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() >= Duration::from_millis(timeout_ms) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Command timeout after {timeout_ms}ms"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let stdout = out.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err.and_then(|h| h.join().ok()).unwrap_or_default();
    if status.success() {
        Ok(stdout)
    } else {
        let code = status.code().map_or_else(|| "null".to_owned(), |c| c.to_string());
        Err(format!("Command failed with code {code}: {stderr}"))
    }
}

/// `which <command>`: the first executable on `PATH`.
fn which(command: &str) -> Option<PathBuf> {
    let file = format!("{command}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&file)).find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// `findLibreOfficeCommand`.
fn find_libreoffice() -> Option<PathBuf> {
    for c in ["libreoffice", "soffice"] {
        if which(c).is_some() {
            return Some(PathBuf::from(c));
        }
    }
    [
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        "/Applications/LibreOffice.app/Contents/MacOS/libreoffice",
        "C:\\Program Files\\Libreoffice\\program\\soffice.exe",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| is_executable(p))
}

fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `convertOfficeDocument` into `out_dir`.
pub fn office_to_pdf(file: &Path, out_dir: &Path) -> Result<PathBuf, String> {
    let lo = find_libreoffice().ok_or_else(|| LIBREOFFICE_MISSING.to_owned())?;
    let args: [&std::ffi::OsStr; 7] =
        ["--headless".as_ref(), "--invisible".as_ref(), "--convert-to".as_ref(), "pdf".as_ref(), "--outdir".as_ref(), out_dir.as_os_str(), file.as_os_str()];
    execute(&lo, &args, 120_000)?;
    let pdf = out_dir.join(format!("{}.pdf", stem(file)));
    if pdf.exists() { Ok(pdf) } else { Err("LibreOffice conversion succeeded but output PDF not found".to_owned()) }
}
