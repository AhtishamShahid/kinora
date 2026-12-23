//! Access to the bytes a slide references (images, fonts, SVG files).

use std::collections::HashMap;
use std::path::PathBuf;

/// Fetches the bytes behind a URL found in a snapshot (`currentSrc`, `url(...)`,
/// `@font-face` sources). `data:` URLs are decoded by the renderer itself and never reach
/// this trait. Implementations must not perform network I/O for untrusted origins.
pub trait Resources {
    fn fetch(&self, url: &str) -> Option<Vec<u8>>;
}

/// No external resources.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoResources;

impl Resources for NoResources {
    fn fetch(&self, _url: &str) -> Option<Vec<u8>> {
        None
    }
}

/// Maps URL path prefixes to directories (after stripping any `scheme://host` origin), like
/// the export page's asset routes (`/app_data/templates/` → templates dir, `/static/` → …).
/// The first matching prefix whose file exists wins.
#[derive(Debug, Default, Clone)]
pub struct DirResources {
    roots: Vec<(String, PathBuf)>,
    /// Extra in-memory entries by URL path.
    pub files: HashMap<String, Vec<u8>>,
}

impl DirResources {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Serve `prefix` (e.g. `/static/`) from `dir`.
    #[must_use]
    pub fn route(mut self, prefix: &str, dir: impl Into<PathBuf>) -> Self {
        self.roots.push((prefix.to_owned(), dir.into()));
        self
    }
}

/// The path of a URL (`http://host/a%20b.png?x` → `/a b.png`).
#[must_use]
pub fn url_path(url: &str) -> String {
    let rest = url.find("://").map_or(url, |i| {
        let after = &url[i + 3..];
        after.find('/').map_or("/", |j| &after[j..])
    });
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    percent_decode(rest)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Resources for DirResources {
    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        let p = url_path(url);
        if let Some(b) = self.files.get(&p) {
            return Some(b.clone());
        }
        for (prefix, dir) in &self.roots {
            let Some(rel) = p.strip_prefix(prefix.as_str()) else {
                continue;
            };
            if rel.split('/').any(|seg| seg == "..") {
                return None;
            }
            if let Ok(b) = std::fs::read(dir.join(rel)) {
                return Some(b);
            }
        }
        None
    }
}

/// Decode a `data:` URL (base64 or percent-encoded).
#[must_use]
pub fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if meta.ends_with(";base64") {
        base64_decode(data)
    } else {
        Some(percent_decode(data).into_bytes())
    }
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((acc >> bits) & 0xFF).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_data() {
        assert_eq!(
            url_path("http://presenton.export/static/a%20b.svg?x=1"),
            "/static/a b.svg"
        );
        assert_eq!(url_path("/vendor/x.ttf"), "/vendor/x.ttf");
        assert_eq!(
            decode_data_url("data:text/plain;base64,aGk=").as_deref(),
            Some(&b"hi"[..])
        );
        assert_eq!(
            decode_data_url("data:image/svg+xml,%3Csvg%3E").as_deref(),
            Some(&b"<svg>"[..])
        );
    }
}
