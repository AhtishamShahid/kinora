//! `TempFileService`: per-owner scratch space under `TEMP_DIRECTORY`.

use std::path::{Component, Path, PathBuf};

use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};

/// `os.path.abspath`: absolute and lexically normalised (no symlink lookup).
#[must_use]
pub fn abspath(p: &Path) -> PathBuf {
    let joined = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) };
    let mut out = PathBuf::from("/");
    for c in joined.components() {
        match c {
            // Windows only: `C:`.
            Component::Prefix(p) => out = [Path::new(p.as_os_str()), Path::new("/")].iter().collect(),
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    out
}

/// `std::fs::canonicalize`, without the `\\?\` prefix Windows puts before the result: such paths
/// do not compare equal to ordinary ones and do not accept `/`.
pub fn canonicalize(p: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    dunce::canonicalize(p)
}

/// The path in a `file://` address. On Windows `file:///C:/a` and `file://C:\a` are both `C:\a`.
#[must_use]
pub fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?.split(['?', '#']).next()?;
    let rest = if cfg!(windows) { rest.trim_start_matches('/') } else { &rest[rest.find('/')?..] };
    Some(PathBuf::from(percent_encoding::percent_decode_str(rest).decode_utf8_lossy().into_owned()))
}

/// Characters that end a path component: `/`; on Windows also `\` and the `:` of a drive, which
/// make [`Path::join`] leave the directory it starts from.
#[must_use]
pub fn is_path_syntax(c: char) -> bool {
    std::path::is_separator(c) || (cfg!(windows) && c == ':')
}

/// `os.path.realpath`: resolve symlinks for the longest existing prefix.
fn realpath(p: &Path) -> PathBuf {
    let p = abspath(p);
    if let Ok(c) = canonicalize(&p) {
        return c;
    }
    let mut tail = Vec::new();
    let mut cur = p.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_owned());
        }
        if let Ok(c) = canonicalize(parent) {
            let mut out = c;
            for n in tail.iter().rev() {
                out.push(n);
            }
            return out;
        }
        cur = parent;
    }
    p
}

/// The owner's base directory (created on demand).
pub fn owner_dir(base: &Path, owner: Owner) -> ApiResult<PathBuf> {
    let root = realpath(base);
    let Some(id) = owner.0 else {
        std::fs::create_dir_all(&root).map_err(|e| ApiError::Internal(e.into()))?;
        return Ok(root);
    };
    let dir = realpath(&root.join(id.hyphenated().to_string()));
    if !dir.starts_with(&root) || dir == root {
        return Err(ApiError::http(400, "Directory path must stay within the temp directory"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| ApiError::Internal(e.into()))?;
    Ok(dir)
}

/// `resolve_temp_path`.
pub fn resolve(base: &Path, owner: Owner, file_path: &str, must_exist: bool) -> ApiResult<PathBuf> {
    if file_path.trim().is_empty() {
        return Err(ApiError::http(400, "Invalid file path"));
    }
    let resolved = realpath(Path::new(file_path));
    let dir = owner_dir(base, owner)?;
    if !resolved.starts_with(&dir) {
        return Err(ApiError::http(400, "File path must stay within the temp directory"));
    }
    if must_exist && !resolved.exists() {
        return Err(ApiError::http(404, "File not found"));
    }
    Ok(resolved)
}

/// `resolve_existing_temp_paths`.
pub fn resolve_existing(base: &Path, owner: Owner, paths: &[String]) -> ApiResult<Vec<String>> {
    paths.iter().map(|p| resolve(base, owner, p, true).map(|p| p.to_string_lossy().into_owned())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_addresses() {
        let path = |url: &str| file_url_path(url).map(|p| p.display().to_string());
        assert_eq!(path("https://a/b"), None);
        #[cfg(windows)]
        for url in ["file:///C:/a%20b", "file://C:/a%20b?v=1", "file://C%3A/a%20b#x"] {
            assert_eq!(path(url).as_deref(), Some("C:/a b"), "{url}");
        }
        #[cfg(not(windows))]
        for url in ["file:///a%20b/c", "file://localhost/a%20b/c?v=1", "file:///a%20b/c#x"] {
            assert_eq!(path(url).as_deref(), Some("/a b/c"), "{url}");
        }
    }

    #[test]
    fn stays_inside_the_owner_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let owner = Owner(Some(uuid::Uuid::new_v4()));
        let dir = owner_dir(tmp.path(), owner).expect("dir");
        std::fs::write(dir.join("a.txt"), "x").expect("write");
        let ok = resolve(tmp.path(), owner, &dir.join("a.txt").to_string_lossy(), true).expect("inside");
        assert!(ok.ends_with("a.txt"));
        let escape = format!("{}/../x", dir.display());
        assert!(resolve(tmp.path(), owner, &escape, false).is_err());
        assert!(resolve(tmp.path(), owner, &dir.join("missing").to_string_lossy(), true).is_err());
    }
}
