//! Who may read which `/app_data/...` asset (`api/v1/auth/assets.py`).
//!
//! Shared roots (`fonts`, `templates`) are public. Private roots hold
//! per-user data under `users/<user id>/...`; anything else in a private
//! root predates multi-user support and belongs to the admin.

use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;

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
pub fn owned_dir(app_data: &Path, root: &str, owner: crate::auth::principal::Owner) -> std::io::Result<std::path::PathBuf> {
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
}
