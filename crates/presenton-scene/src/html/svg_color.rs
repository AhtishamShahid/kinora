//! Port of `lib/svg-color.ts` `buildSvgUpdateUrl` (the part the renderer uses).

use std::sync::LazyLock;

use regex::Regex;
use url::Url;

use super::js;

pub const SVG_UPDATE_ROUTE: &str = "/api/update-svg";

pub(super) const KEYS: [&str; 9] = [
    "color",
    "stroke",
    "fill",
    "strokeWidth",
    "opacity",
    "strokeOpacity",
    "fillOpacity",
    "strokeLinecap",
    "strokeLinejoin",
];

static HEX_COLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$").expect("regex"));
static BARE_HEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$").expect("regex"));
static CSS_FN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color|color-mix|var|calc)\([^\n\r\x{2028}\x{2029}]+\)$").expect("regex")
});
static KEYWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z-]+$").expect("regex"));
static NUMBERISH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^-?(?:[0-9]+\.?[0-9]*|[0-9]*\.?[0-9]+)(?:%|px|em|rem|pt|pc|cm|mm|in)?$")
        .expect("regex")
});
static SCHEME_OR_SLASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[a-z][a-z0-9+.-]*:|/)").expect("regex"));

fn unsafe_chars(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '"' | '\'' | '<' | '>' | '`' | '{' | '}' | ';' | '\r' | '\n'
        )
    })
}

fn normalize_svg_color(v: Option<&str>) -> Option<String> {
    let t = js::trim(v?);
    if t.is_empty() || unsafe_chars(t) {
        return None;
    }
    let l = t.to_ascii_lowercase();
    if HEX_COLOR.is_match(&l) || CSS_FN.is_match(&l) || KEYWORD.is_match(&l) {
        return Some(t.to_owned());
    }
    if BARE_HEX.is_match(&l) {
        return Some(format!("#{t}"));
    }
    None
}

fn normalize_numberish(v: Option<&str>) -> Option<String> {
    let t = js::trim(v?);
    if t.is_empty() || unsafe_chars(t) {
        return None;
    }
    NUMBERISH
        .is_match(&t.to_ascii_lowercase())
        .then(|| t.to_owned())
}

fn normalize_set(v: Option<&str>, allowed: &[&str]) -> Option<String> {
    let n = js::trim(v?).to_lowercase();
    allowed.contains(&n.as_str()).then_some(n)
}

fn parse(raw: &str, base: &str) -> Option<Url> {
    let base = Url::parse(base).ok()?;
    base.join(raw).ok()
}

fn get_param(u: &Url, key: &str) -> Option<String> {
    u.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn unwrap_svg_update_url(raw: &str, base: &str) -> Option<String> {
    let mut current = js::trim(raw).to_owned();
    if current.is_empty() {
        return None;
    }
    for _ in 0..5 {
        let Some(parsed) = parse(&current, base) else {
            return Some(current);
        };
        if parsed.path() != SVG_UPDATE_ROUTE {
            return Some(current);
        }
        let nested = get_param(&parsed, "url").filter(|s| !s.is_empty())?;
        js::trim(&nested).clone_into(&mut current);
        if current.is_empty() {
            return None;
        }
    }
    None
}

/// The value of the parameter `KEYS[i]` if it is one.
pub(super) fn normalize(i: usize, value: Option<&str>) -> Option<String> {
    match i {
        0..=2 => normalize_svg_color(value),
        3..=6 => normalize_numberish(value),
        7 => normalize_set(value, &["butt", "round", "square", "inherit"]),
        _ => normalize_set(value, &["miter", "miter-clip", "round", "bevel", "arcs", "inherit"]),
    }
}

/// `buildSvgUpdateUrl(rawSource, baseUrl, { color })`.
#[must_use]
pub fn build_svg_update_url(raw: &str, base: &str, color: Option<&str>) -> Option<String> {
    let source = unwrap_svg_update_url(raw, base)?;
    let transport = if SCHEME_OR_SLASH.is_match(&source.to_ascii_lowercase()) {
        source
    } else {
        parse(&source, base).map_or(source, |u| u.to_string())
    };
    let existing: Vec<Option<String>> = match parse(raw, base) {
        Some(u) if u.path() == SVG_UPDATE_ROUTE => KEYS
            .iter()
            .map(|k| get_param(&u, k).filter(|v| !v.is_empty()))
            .collect(),
        _ => vec![None; KEYS.len()],
    };
    let merged = |i: usize| -> Option<String> {
        if i == 0 {
            color.map(str::to_owned)
        } else {
            existing[i].clone()
        }
    };
    let normalized: Vec<Option<String>> = (0..KEYS.len())
        .map(|i| {
            normalize(i, merged(i).as_deref())
        })
        .collect();
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    ser.append_pair("url", &transport);
    let mut has = false;
    for (i, k) in KEYS.iter().enumerate() {
        if let Some(v) = &normalized[i] {
            ser.append_pair(k, v);
            has = true;
        }
    }
    Some(if has {
        format!("{SVG_UPDATE_ROUTE}?{}", ser.finish())
    } else {
        transport
    })
}
