//! `utils/api.ts`: `resolveBackendAssetUrl` and `normalizeBackendAssetUrls`.

use serde_json::Value;
use url::Url;

use super::AssetEnv;

const DEFAULT_FASTAPI: &str = "http://127.0.0.1:5001";

fn is_absolute_http_url(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() >= 7 && b[..7].eq_ignore_ascii_case(b"http://"))
        || (b.len() >= 8 && b[..8].eq_ignore_ascii_case(b"https://"))
}

fn with_leading_slash(path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

fn http_origin(value: Option<&str>) -> Option<String> {
    let parsed = Url::parse(value?).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.origin().ascii_serialization())
}

impl AssetEnv {
    fn configured(&self) -> Option<&str> {
        match self {
            Self::Server {
                configured_fastapi_url,
            }
            | Self::Browser {
                configured_fastapi_url,
                ..
            } => configured_fastapi_url.as_deref().filter(|s| !s.is_empty()),
        }
    }

    /// `getFastAPIUrl`.
    fn fastapi_url(&self) -> String {
        match self {
            Self::Server { .. } => self.configured().unwrap_or(DEFAULT_FASTAPI).to_owned(),
            Self::Browser { page_origin, .. } => page_origin.clone(),
        }
    }

    /// `resolveBackendPathForRuntime`.
    fn path_for_runtime(&self, path: &str) -> String {
        let normalized = with_leading_slash(path);
        match self {
            Self::Browser { .. } => normalized,
            Self::Server { .. } => format!("{}{normalized}", self.fastapi_url()),
        }
    }

    /// `isLocalBackendOrigin`.
    fn is_local_origin(&self, origin: &str) -> bool {
        let mut origins = Vec::new();
        origins.extend(http_origin(self.configured()));
        origins.extend(http_origin(Some(&self.fastapi_url())));
        if let Self::Browser { page_origin, .. } = self {
            origins.push(page_origin.clone());
        }
        origins.iter().any(|o| o == origin)
    }

    /// `resolveBackendAssetUrl`.
    #[must_use]
    pub fn resolve(&self, path: &str) -> String {
        let trimmed = super::js::trim(path);
        if trimmed.is_empty() {
            return String::new();
        }
        if trimmed.starts_with("data:") || trimmed.starts_with("blob:") {
            return trimmed.to_owned();
        }
        if trimmed.starts_with("file:") {
            let Ok(parsed) = Url::parse(trimmed) else {
                return trimmed.to_owned();
            };
            let Some(decoded) = decode_uri_component(parsed.path()) else {
                return trimmed.to_owned();
            };
            let served = to_backend_served_path(&decoded);
            return if has_backend_asset_prefix(&served) {
                self.path_for_runtime(&served)
            } else {
                trimmed.to_owned()
            };
        }
        if is_absolute_http_url(trimmed) {
            let Ok(parsed) = Url::parse(trimmed) else {
                return trimmed.to_owned();
            };
            if !self.is_local_origin(&parsed.origin().ascii_serialization()) {
                return trimmed.to_owned();
            }
            let served = to_backend_served_path(parsed.path());
            if has_backend_asset_prefix(&served) {
                let search = parsed
                    .query()
                    .filter(|q| !q.is_empty())
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default();
                let hash = parsed
                    .fragment()
                    .filter(|f| !f.is_empty())
                    .map(|f| format!("#{f}"))
                    .unwrap_or_default();
                return self.path_for_runtime(&format!("{served}{search}{hash}"));
            }
            return trimmed.to_owned();
        }
        let (path_part, suffix) = split_path_and_suffix(trimmed);
        let served = to_backend_served_path(&with_leading_slash(path_part));
        if has_backend_asset_prefix(&served) {
            return self.path_for_runtime(&format!("{served}{suffix}"));
        }
        trimmed.to_owned()
    }

    /// `normalizeBackendAssetUrls`: resolve every asset-like string in a JSON tree.
    #[must_use]
    pub fn normalize_tree(&self, input: &Value) -> Value {
        match input {
            Value::Array(a) => Value::Array(a.iter().map(|x| self.normalize_tree(x)).collect()),
            Value::Object(m) => Value::Object(
                m.iter()
                    .map(|(k, v)| {
                        let nv = match v {
                            Value::String(s) if is_asset_like_string(s) => {
                                Value::String(self.resolve(s))
                            }
                            Value::String(_) => v.clone(),
                            other => self.normalize_tree(other),
                        };
                        (k.clone(), nv)
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

fn has_backend_asset_prefix(path: &str) -> bool {
    path.starts_with("/static/") || path.starts_with("/app_data/")
}

fn to_backend_served_path(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with("/_next/static/") || normalized.starts_with("/vendor/fonts/") {
        return normalized;
    }
    if let Some(i) = normalized.find("/app_data/") {
        return normalized[i..].to_owned();
    }
    if let Some(i) = normalized.find("/static/") {
        return normalized[i..].to_owned();
    }
    for seg in ["/images/", "/uploads/", "/fonts/"] {
        if let Some(i) = normalized.rfind(seg) {
            return format!("/app_data{}", &normalized[i..]);
        }
    }
    normalized
}

fn split_path_and_suffix(value: &str) -> (&str, &str) {
    match value.find(['#', '?']) {
        Some(i) => (&value[..i], &value[i..]),
        None => (value, ""),
    }
}

fn is_asset_like_string(value: &str) -> bool {
    let candidate = super::js::trim(value);
    if candidate.is_empty() {
        return false;
    }
    let lower: String = candidate
        .chars()
        .take(6)
        .collect::<String>()
        .to_ascii_lowercase();
    if lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
        || lower.starts_with("file:")
    {
        return true;
    }
    let (path, _) = split_path_and_suffix(candidate);
    let normalized = path.replace('\\', "/");
    let b = normalized.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/';
    let starts_like_path = normalized.starts_with('/')
        || normalized.starts_with("./")
        || normalized.starts_with("../")
        || drive
        || ["static/", "app_data/", "images/", "uploads/", "fonts/"]
            .iter()
            .any(|p| normalized.starts_with(p));
    if !starts_like_path {
        return false;
    }
    has_backend_asset_prefix(&to_backend_served_path(&with_leading_slash(&normalized)))
}

/// `decodeURIComponent` (None where it would throw).
#[must_use]
pub fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}
