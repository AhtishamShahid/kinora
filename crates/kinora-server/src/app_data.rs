//! Who may read which `/app_data/...` asset (`api/v1/auth/assets.py`).
//!
//! Shared roots (`fonts`, `templates`) are public. Private roots hold
//! per-user data under `users/<user id>/...`; anything else in a private
//! root predates multi-user support and belongs to the admin.

use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;

use crate::auth::principal::Owner;
use crate::config::Config;

pub const PRIVATE_ROOTS: &[&str] = &["images", "exports", "uploads", "pptx-to-html", "pptx-to-json"];
pub const SHARED_ROOTS: &[&str] = &["fonts", "templates"];
const FONT_EXTENSIONS: &[&str] = &["eot", "fntdata", "otf", "ttc", "ttf", "woff", "woff2"];

/// Traversal-safe path segments after `/app_data/`, decoding repeatedly so
/// double-encoded `..` cannot slip through.
#[must_use]
pub fn normalized_parts(path_or_uri: &str) -> Option<Vec<String>> {
    let mut path = path_or_uri.split(['?', '#']).next()?.to_owned();
    if let Some(rest) = path.strip_prefix("http://").or_else(|| path.strip_prefix("https://")) {
        path = rest.find('/').map_or_else(String::new, |i| rest[i..].to_owned());
    }
    let mut stable = false;
    for _ in 0..8 {
        let decoded = percent_decode_str(&path).decode_utf8_lossy().into_owned();
        if decoded == path {
            stable = true;
            break;
        }
        path = decoded;
    }
    if !stable && percent_decode_str(&path).decode_utf8_lossy() != path {
        return None;
    }
    if path.contains('\0') || path.contains('\\') || !path.starts_with("/app_data/") {
        return None;
    }
    let parts: Vec<String> = path.split('/').skip(2).map(str::to_owned).collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty() || p == "." || p == ".." || p.contains(crate::temp_files::is_path_syntax)) {
        return None;
    }
    Some(parts)
}

fn namespace_authorized(parts: &[String], user_id: uuid::Uuid, is_admin: bool) -> bool {
    let root = parts[0].as_str();
    if SHARED_ROOTS.contains(&root) {
        return true;
    }
    if !PRIVATE_ROOTS.contains(&root) || parts.len() < 2 {
        return false;
    }
    let rel = &parts[1..];
    if rel[0] == "users" {
        return rel.len() >= 3 && rel[1] == user_id.hyphenated().to_string();
    }
    is_admin
}

/// Lexically resolve `..`/symlinks where possible (like `os.path.realpath`).
fn realpath(p: &Path) -> PathBuf {
    if let Ok(c) = crate::temp_files::canonicalize(p) {
        return c;
    }
    // Missing target: canonicalise the longest existing ancestor.
    let mut existing = p.to_path_buf();
    let mut tail = Vec::new();
    while !existing.exists() {
        match (existing.file_name().map(ToOwned::to_owned), existing.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut out = crate::temp_files::canonicalize(&existing).unwrap_or(existing);
    for name in tail.into_iter().rev() {
        out.push(name);
    }
    out
}

/// May this principal read the asset at `path_or_uri`? Checks both the URL
/// namespace and the canonical file it resolves to under `app_data_dir`.
#[must_use]
pub fn is_authorized(path_or_uri: &str, app_data_dir: &Path, user_id: uuid::Uuid, is_admin: bool) -> bool {
    let Some(parts) = normalized_parts(path_or_uri) else { return false };
    if !namespace_authorized(&parts, user_id, is_admin) {
        return false;
    }
    let root = realpath(&app_data_dir.join(&parts[0]));
    let target = realpath(&parts.iter().fold(app_data_dir.to_path_buf(), |p, s| p.join(s)));
    let Ok(rel) = target.strip_prefix(&root) else { return false };
    let mut canonical = vec![parts[0].clone()];
    canonical.extend(rel.components().filter_map(|c| match c {
        Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
        _ => None,
    }));
    if canonical.len() == 1 {
        canonical.push(String::new());
    }
    namespace_authorized(&canonical, user_id, is_admin)
}

/// Whether a request of `owner` may use this file of the app data directory: a shared one or one of
/// their own, for the administrator also what was made before there were accounts. Without accounts,
/// everything but the server's own files (settings, database).
fn is_readable(config: &Config, parts: &[String], owner: Owner) -> bool {
    match owner.0 {
        Some(user) => namespace_authorized(parts, user, config.admin.get() == Some(&user)),
        None => parts.len() > 1 && (SHARED_ROOTS.contains(&parts[0].as_str()) || PRIVATE_ROOTS.contains(&parts[0].as_str())),
    }
}

/// The file at `path`, with links followed, if a request of `owner` may use it: in the app data
/// directory, the owner's temporary files or the bundled static files.
#[must_use]
pub fn readable_file(config: &Config, owner: Owner, path: &Path) -> Option<PathBuf> {
    let real = |p: &Path| crate::temp_files::canonicalize(crate::temp_files::abspath(p)).ok();
    let file = real(path).filter(|f| f.is_file())?;
    let app_data = real(&config.app_data_dir)?;
    let temp = match owner.0 {
        Some(user) => real(&config.temp_dir.join(user.hyphenated().to_string())),
        None => real(&config.temp_dir),
    };
    // The temporary directory can be the app data directory, or in it.
    if temp.is_some_and(|dir| file.starts_with(&dir) && !app_data.starts_with(&dir)) {
        return Some(file);
    }
    if let Ok(relative) = file.strip_prefix(&app_data) {
        let parts: Vec<String> = relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        return is_readable(config, &parts, owner).then_some(file);
    }
    real(&config.static_dir).is_some_and(|dir| file.starts_with(dir)).then_some(file)
}

/// The file behind `/app_data/...`, if a request of `owner` may use it.
#[must_use]
pub fn readable_asset(config: &Config, owner: Owner, url: &str) -> Option<PathBuf> {
    let parts = normalized_parts(url).filter(|parts| is_readable(config, parts, owner))?;
    let file = readable_file(config, owner, &parts.iter().fold(config.app_data_dir.clone(), |dir, part| dir.join(part)))?;
    // A link must not lead from one kind of files to another.
    let root = crate::temp_files::canonicalize(config.app_data_dir.join(&parts[0])).ok()?;
    file.starts_with(root).then_some(file)
}

/// Public preview font (served cross-origin without auth).
#[must_use]
pub fn is_public_font(parts: &[String]) -> bool {
    match parts.first().map(String::as_str) {
        Some("fonts") => true,
        Some("templates") => parts
            .last()
            .and_then(|f| f.rsplit_once('.'))
            .is_some_and(|(_, ext)| FONT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())),
        _ => false,
    }
}

/// `_owned_directory`: `<app_data>/<root>[/users/<owner>]`, created on demand.
pub fn owned_dir(app_data: &Path, root: &str, owner: Owner) -> std::io::Result<std::path::PathBuf> {
    let mut d = app_data.join(root);
    if let Some(id) = owner.0 {
        d = d.join("users").join(id.hyphenated().to_string());
    }
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces() {
        let dir = tempfile::tempdir().expect("tempdir");
        let me = uuid::Uuid::new_v4();
        let other = uuid::Uuid::nil();
        let mine = format!("/app_data/exports/users/{me}/x.pdf");
        assert!(is_authorized(&mine, dir.path(), me, false));
        assert!(!is_authorized(&format!("/app_data/exports/users/{other}/x.pdf"), dir.path(), me, true));
        assert!(is_authorized("/app_data/fonts/a.ttf", dir.path(), me, false));
        assert!(!is_authorized("/app_data/exports/legacy.pdf", dir.path(), me, false));
        assert!(is_authorized("/app_data/exports/legacy.pdf", dir.path(), me, true));
        assert!(!is_authorized("/app_data/exports/%252e%252e/x", dir.path(), me, true));
        assert!(!is_authorized("/app_data/secrets.db", dir.path(), me, true));
    }

    #[test]
    fn readable_files() {
        use clap::Parser as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let (me, other) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let root = crate::temp_files::canonicalize(dir.path()).expect("root");
        let make = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            std::fs::write(&path, "x").expect("file");
            path
        };
        let config = |temp: &str| Config::parse_from(["kinora".to_owned(), format!("--app-data-dir={}/data", root.display()), format!("--temp-dir={}/{temp}", root.display()), format!("--static-dir={}/static", root.display())]);
        let mine = [make(&format!("data/images/users/{me}/a.png")), make("data/fonts/a.ttf"), make(&format!("data/{me}/slide.png")), make(&format!("temp/{me}/slide.png")), make("static/icon.svg")];
        let theirs = [make(&format!("data/images/users/{other}/a.png")), make(&format!("temp/{other}/slide.png")), make("data/images/old.png")];
        let secret = [make("data/userConfig.json"), make("data/fastapi.db"), make("data/memory/a.json"), make("other.txt")];
        for temp in ["temp", "data"] {
            let config = config(temp);
            let read = |owner, path: &Path| readable_file(&config, Owner(owner), path).is_some();
            for path in mine.iter().filter(|p| temp == "data" && !p.starts_with(root.join("temp")) || temp == "temp" && !p.ends_with(format!("data/{me}/slide.png"))) {
                assert!(read(Some(me), path), "{temp} {}", path.display());
            }
            for path in &theirs {
                assert!(!read(Some(me), path), "{temp} {}", path.display());
            }
            for path in &secret {
                assert!(!read(Some(me), path) && !read(None, path), "{temp} {}", path.display());
            }
            assert!(read(None, &theirs[0]) && read(None, &theirs[2]));
            let asset = |owner, url: &str| readable_asset(&config, Owner(owner), url).is_some();
            assert!(asset(Some(me), &format!("/app_data/images/users/{me}/a.png")));
            assert!(!asset(Some(me), &format!("/app_data/images/users/{other}/a.png")));
            for url in ["/app_data/userConfig.json", "/app_data/fonts/../userConfig.json", "/app_data/fonts/%2e%2e/userConfig.json"] {
                assert!(!asset(None, url) && !asset(Some(me), url), "{url}");
            }
            #[cfg(unix)]
            {
                let link = root.join("data/fonts/link.ttf");
                let _ = std::os::unix::fs::symlink(&secret[0], &link);
                assert!(!asset(None, "/app_data/fonts/link.ttf"));
                assert!(!read(Some(me), &link));
            }
        }
    }
}
