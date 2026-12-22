//! LiteParse's `convertToPdf` external conversions: LibreOffice for office
//! formats and ImageMagick for images, found and invoked with the same
//! commands, arguments, timeouts and error messages
//! (`@llamaindex/liteparse` 1.5.2 `conversion/convertToPdf.js`). Both
//! programs are optional runtime dependencies: without them the upstream
//! "is not installed" errors are returned.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const IMAGEMAGICK_MISSING: &str = "ImageMagick is not installed. Please install ImageMagick to convert images. On macOS: brew install imagemagick, On Ubuntu: apt-get install imagemagick, On Windows: choco install imagemagick.app";
const LIBREOFFICE_MISSING: &str = "LibreOffice is not installed. Please install LibreOffice to convert office documents. On macOS: brew install --cask libreoffice, On Ubuntu: apt-get install libreoffice, On Windows: choco install libreoffice-fresh";
const GHOSTSCRIPT_HINT: &str = "On macOS: brew install ghostscript, On Ubuntu: apt-get install ghostscript, On Windows: choco install ghostscript";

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
    let mut child = Command::new(command)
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
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(command)).find(|p| is_executable(p))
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

/// `findImageMagickCommand`: `magick`, then `convert`, each verified with `-version`.
fn find_imagemagick() -> Option<PathBuf> {
    ["magick", "convert"].into_iter().find_map(|c| {
        let path = which(c)?;
        let out = execute(&path, &["-version".as_ref()], 5000).ok()?;
        out.to_lowercase().contains("imagemagick").then_some(path)
    })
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

/// `convertImageToPdf` into `out_dir`; the error is LiteParse's message.
pub fn image_to_pdf(file: &Path, out_dir: &Path) -> Result<PathBuf, String> {
    let magick = find_imagemagick().ok_or_else(|| IMAGEMAGICK_MISSING.to_owned())?;
    let ext = super::office::suffix_lower(file);
    let label = ext.trim_start_matches('.').to_uppercase();
    if [".svg", ".eps", ".ps", ".ai"].contains(&ext.as_str()) && which("gs").is_none() {
        return Err(format!("Ghostscript is required to convert {label} files but is not installed. {GHOSTSCRIPT_HINT}"));
    }
    let pdf = out_dir.join(format!("{}.pdf", stem(file)));
    let args: [&std::ffi::OsStr; 6] = [file.as_os_str(), "-density".as_ref(), "150".as_ref(), "-units".as_ref(), "PixelsPerInch".as_ref(), pdf.as_os_str()];
    execute(&magick, &args, 60_000).map_err(|msg| {
        if msg.contains("gs") && msg.contains("command not found") {
            format!("Ghostscript is required to convert {label} files but is not installed. {GHOSTSCRIPT_HINT}")
        } else if msg.contains("FailedToExecuteCommand") && msg.contains("gs") {
            format!("Ghostscript failed during {label} conversion. Ensure Ghostscript is properly installed: brew install ghostscript")
        } else {
            msg
        }
    })?;
    Ok(pdf)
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
