//! Font-name heuristics from `templates/pptx_font_utils.py`,
//! `utils/font_uploads.py` and `templates/fonts_and_slides_preview.py`:
//! family normalisation, weight keywords, run/upload style variants and the
//! embedded-font matcher.

use std::sync::OnceLock;

use super::sfnt::FontDetail;

/// Python `str.isspace` (Rust's `White_Space` plus the ASCII separators).
pub(crate) fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Python `str.strip()` with no arguments.
pub(crate) fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

/// Python `re.sub(r"\s+", " ", s)` (no strip).
fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_space = false;
    for c in s.chars() {
        if py_isspace(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// Python `str.casefold()` for the cases that matter for font names: full
/// lowercase plus the special full case folds that differ from it.
#[must_use]
pub fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            'ŉ' => out.push_str("ʼn"),
            'ſ' => out.push('s'),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

const STYLE_TOKENS: &[&str] = &[
    "italic",
    "italics",
    "ital",
    "oblique",
    "roman",
    "gras",
    "bolditalic",
    "bolditalics",
    "thin",
    "hairline",
    "extralight",
    "ultralight",
    "light",
    "demilight",
    "semilight",
    "book",
    "regular",
    "normal",
    "medium",
    "semibold",
    "demibold",
    "bold",
    "extrabold",
    "ultrabold",
    "black",
    "extrablack",
    "ultrablack",
    "heavy",
];
const STYLE_MODIFIERS: &[&str] = &["semi", "demi", "extra", "ultra"];
/// Family names whose last word is also a style token; keep that word.
const FAMILIES_ENDING_IN_STYLE_WORD: &[&str] = &["times new roman"];

fn is_style_word(token: &str) -> bool {
    STYLE_TOKENS.contains(&token) || STYLE_MODIFIERS.contains(&token)
}

/// Port of `normalize_font_family_name`: trims weight/style tokens from a raw
/// family label ("OpenSans-BoldItalic" -> "Open Sans").
#[must_use]
pub fn normalize_font_family_name(raw_name: &str) -> String {
    if raw_name.is_empty() {
        return String::new();
    }
    let replaced: Vec<char> = raw_name.chars().map(|c| if c == '_' || c == '-' { ' ' } else { c }).collect();
    // (?<=[a-z0-9])([A-Z]) -> " \1"
    let mut split_camel: Vec<char> = Vec::with_capacity(replaced.len() + 8);
    for (i, &c) in replaced.iter().enumerate() {
        if c.is_ascii_uppercase() && i > 0 && (replaced[i - 1].is_ascii_lowercase() || replaced[i - 1].is_ascii_digit())
        {
            split_camel.push(' ');
        }
        split_camel.push(c);
    }
    // (?<=[A-Z])(?=[A-Z][a-z]) -> " "
    let mut split_acronym: Vec<char> = Vec::with_capacity(split_camel.len() + 4);
    for (i, &c) in split_camel.iter().enumerate() {
        if i > 0
            && split_camel[i - 1].is_ascii_uppercase()
            && c.is_ascii_uppercase()
            && split_camel.get(i + 1).is_some_and(char::is_ascii_lowercase)
        {
            split_acronym.push(' ');
        }
        split_acronym.push(c);
    }
    let joined: String = split_acronym.into_iter().collect();
    let mut name: Vec<char> = py_strip(&collapse_whitespace(&joined)).chars().collect();
    let lower_str: String = name.iter().collect::<String>().to_lowercase();
    for family in FAMILIES_ENDING_IN_STYLE_WORD {
        let prefix = format!("{family} ");
        if lower_str == *family
            || (lower_str.starts_with(&prefix)
                && lower_str[family.len()..].split(py_isspace).filter(|t| !t.is_empty()).all(is_style_word))
        {
            return name.iter().take(family.chars().count()).collect();
        }
    }
    let mut by_length: Vec<&str> = STYLE_TOKENS.to_vec();
    by_length.sort_by_key(|s| std::cmp::Reverse(s.len()));
    for style in by_length {
        let suffix = format!(" {style}");
        if lower_str.ends_with(&suffix) {
            let cut = style.len() + 1;
            name.truncate(name.len().saturating_sub(cut));
            break;
        }
    }
    let name: String = name.into_iter().collect();
    let tokens_original: Vec<&str> = name.split(' ').collect();
    let mut tokens_filtered: Vec<&str> = Vec::with_capacity(tokens_original.len());
    for (index, tok) in tokens_original.iter().enumerate() {
        if index == 0 {
            tokens_filtered.push(tok);
            continue;
        }
        if is_style_word(&tok.to_lowercase()) {
            continue;
        }
        tokens_filtered.push(tok);
    }
    if tokens_filtered.is_empty() {
        tokens_filtered = tokens_original;
    }
    let normalized = tokens_filtered.join(" ");
    collapse_whitespace(py_strip(&normalized))
}

const WEIGHT_KEYWORDS: &[(&str, &[&str])] = &[
    ("thin", &["thin", "hairline"]),
    ("extra_light", &["extra light", "extra-light", "extralight", "ultra light", "ultra-light", "ultralight"]),
    ("light", &["light"]),
    ("regular", &["regular", "normal", "book"]),
    ("medium", &["medium"]),
    ("semibold", &["semi bold", "semi-bold", "semibold", "demi bold", "demi-bold", "demibold"]),
    ("bold", &["bold"]),
    ("extra_bold", &["extra bold", "extra-bold", "extrabold", "ultra bold", "ultra-bold", "ultrabold"]),
    ("black", &["black", "heavy"]),
    (
        "extra_black",
        &[
            "extra black",
            "extra-black",
            "extrablack",
            "ultra black",
            "ultra-black",
            "ultrablack",
            "super black",
            "super-black",
            "superblack",
        ],
    ),
];

const STYLE_KEYWORDS: &[&str] = &["italic", "oblique"];

const WEIGHT_CLASS_BUCKETS: &[(&str, u32, u32)] = &[
    ("thin", 0, 149),
    ("extra_light", 150, 249),
    ("light", 250, 349),
    ("regular", 350, 449),
    ("medium", 450, 549),
    ("semibold", 550, 649),
    ("bold", 650, 749),
    ("extra_bold", 750, 849),
    ("black", 850, 925),
    ("extra_black", 926, 1000),
];

/// `_normalize_text`: lowercase, runs of non `[a-z0-9]` become one space.
fn normalize_text(value: &str) -> String {
    let lowered = value.to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut pending_space = false;
    for c in lowered.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else {
            pending_space = true;
        }
    }
    out
}

/// `_normalize_compact`: lowercase with everything but `[a-z0-9]` removed.
pub(crate) fn normalize_compact(value: &str) -> String {
    value.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

struct WeightEntry {
    normalized: String,
    compact: String,
    canonical: &'static str,
}

fn weight_keyword_index() -> &'static [WeightEntry] {
    static INDEX: OnceLock<Vec<WeightEntry>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut entries: Vec<WeightEntry> = WEIGHT_KEYWORDS
            .iter()
            .flat_map(|(canonical, phrases)| {
                phrases.iter().map(move |phrase| WeightEntry {
                    normalized: normalize_text(phrase),
                    compact: normalize_compact(phrase),
                    canonical,
                })
            })
            .filter(|e| !e.normalized.is_empty())
            .collect();
        // Python's sort is stable, as is `sort_by_key`.
        entries.sort_by_key(|e| std::cmp::Reverse(e.normalized.len()));
        entries
    })
}

fn removal_keywords() -> &'static [String] {
    static KEYWORDS: OnceLock<Vec<String>> = OnceLock::new();
    KEYWORDS.get_or_init(|| {
        let mut keywords: Vec<String> = weight_keyword_index().iter().map(|e| e.normalized.clone()).collect();
        keywords.extend(STYLE_KEYWORDS.iter().map(|s| normalize_text(s)));
        keywords.sort();
        keywords.dedup();
        keywords.sort_by_key(|k| std::cmp::Reverse(k.len()));
        keywords
    })
}

/// `re.sub(r"\bKEYWORD\b", " ", text)` on `_normalize_text` output (ASCII
/// alphanumerics and single spaces only).
fn remove_word(text: &str, keyword: &str) -> String {
    let bytes = text.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if text[i..].starts_with(keyword) {
            let end = i + keyword.len();
            let before_ok = i == 0 || !is_word(bytes[i - 1]);
            let after_ok = end == bytes.len() || !is_word(bytes[end]);
            let starts_word = is_word(bytes[i]);
            let ends_word = is_word(bytes[end - 1]);
            if before_ok == starts_word && after_ok == ends_word {
                out.push(' ');
                i = end;
                continue;
            }
        }
        out.push(char::from(bytes[i]));
        i += 1;
    }
    out
}

/// `_family_key`: the family with weight/style keywords and spaces removed.
#[must_use]
pub fn family_key(value: &str) -> String {
    let normalized = normalize_text(value);
    if normalized.is_empty() {
        return String::new();
    }
    let mut cleaned = normalized.clone();
    for keyword in removal_keywords() {
        cleaned = remove_word(&cleaned, keyword);
    }
    let cleaned = collapse_whitespace(&cleaned);
    let cleaned = py_strip(&cleaned);
    let target = if cleaned.is_empty() { normalized.as_str() } else { cleaned };
    target.chars().filter(|c| !py_isspace(*c)).collect()
}

/// `_extract_weight_from_name`: canonical weight keyword in a font name.
#[must_use]
pub fn extract_weight_from_name(value: &str) -> Option<&'static str> {
    let normalized = normalize_text(value);
    if normalized.is_empty() {
        return None;
    }
    let compact = normalize_compact(value);
    let padded = format!(" {normalized} ");
    for entry in weight_keyword_index() {
        if padded.contains(&format!(" {} ", entry.normalized)) {
            return Some(entry.canonical);
        }
        if !entry.compact.is_empty() && compact.contains(&entry.compact) {
            return Some(entry.canonical);
        }
    }
    None
}

fn weight_from_class(weight_class: Option<u16>) -> Option<&'static str> {
    let weight = u32::from(weight_class?);
    WEIGHT_CLASS_BUCKETS.iter().find(|(_, lo, hi)| *lo <= weight && weight <= *hi).map(|(c, _, _)| *c)
}

fn extract_weight_from_detail(detail: &FontDetail) -> Option<&'static str> {
    weight_from_class(detail.weight_class).or_else(|| {
        [&detail.subfamily_name, &detail.full_name, &detail.postscript_name]
            .into_iter()
            .flatten()
            .find_map(|candidate| extract_weight_from_name(candidate))
    })
}

fn weight_value_from_canonical(weight_key: Option<&str>) -> Option<u32> {
    let key = weight_key?;
    WEIGHT_CLASS_BUCKETS.iter().find(|(c, _, _)| *c == key).map(|(_, lo, hi)| (lo + hi) / 2)
}

fn weight_value_from_detail(detail: &FontDetail) -> Option<u32> {
    if let Some(midpoint) = weight_value_from_canonical(extract_weight_from_detail(detail)) {
        return Some(midpoint);
    }
    let weight = u32::from(detail.weight_class?);
    WEIGHT_CLASS_BUCKETS.iter().find(|(_, lo, hi)| *lo <= weight && weight <= *hi).map(|(_, lo, hi)| (lo + hi) / 2)
}

/// Port of `get_index_of_matching_font_detail_or_none`: the font detail whose
/// family matches `font_name`, preferring the requested (or regular) weight.
#[must_use]
pub fn matching_font_detail_index(font_name: &str, details: &[FontDetail]) -> Option<usize> {
    if font_name.is_empty() || details.is_empty() {
        return None;
    }
    let key = family_key(font_name);
    if key.is_empty() {
        return None;
    }
    let expected_weight = extract_weight_from_name(font_name).unwrap_or("regular");
    let expected_value = weight_value_from_canonical(Some(expected_weight)).unwrap_or(400);

    let mut best: Option<usize> = None;
    let mut best_score = -1;
    let mut fallback: Option<usize> = None;
    let mut fallback_diff = u32::MAX;
    for (index, detail) in details.iter().enumerate() {
        let matches = [&detail.full_name, &detail.postscript_name, &detail.family_name, &detail.subfamily_name]
            .into_iter()
            .flatten()
            .map(|v| family_key(v))
            .any(|k| !k.is_empty() && k == key);
        if !matches {
            continue;
        }
        let detail_weight = extract_weight_from_detail(detail);
        let detail_value = weight_value_from_detail(detail).unwrap_or(expected_value);
        let score = if detail_weight == Some(expected_weight) {
            3
        } else if detail_weight.is_none() && expected_weight == "regular" {
            2
        } else {
            1
        };
        if score > best_score {
            best = Some(index);
            best_score = score;
        }
        let diff = detail_value.abs_diff(expected_value);
        if diff < fallback_diff {
            fallback = Some(index);
            fallback_diff = diff;
        }
    }
    if best_score >= 2 { best } else { fallback }
}

/// `_is_truthy_ooxml_flag`.
pub(crate) fn is_truthy_ooxml_flag(value: &str) -> bool {
    matches!(value.to_lowercase().as_str(), "1" | "true" | "on")
}

pub(crate) fn variant_name(bold: bool, italic: bool) -> &'static str {
    match (bold, italic) {
        (true, true) => "bold_italic",
        (true, false) => "bold",
        (false, true) => "italic",
        (false, false) => "regular",
    }
}

/// Port of `get_font_upload_variant` (identical to `_font_detail_variant`):
/// `"regular" | "bold" | "italic" | "bold_italic" | "unsupported"` for an
/// uploaded font row. Only weight 400 and 700 are supported.
#[must_use]
pub fn font_upload_variant(
    subfamily_name: Option<&str>,
    full_name: Option<&str>,
    postscript_name: Option<&str>,
    filename: Option<&str>,
    weight_class: Option<i64>,
) -> &'static str {
    let joined =
        [subfamily_name, full_name, postscript_name, filename].map(|v| v.unwrap_or("")).join(" ").to_lowercase();
    let compact: String = joined.chars().filter(|c| c.is_alphanumeric()).collect();
    let italic = compact.contains("italic") || compact.contains("oblique");
    let bold = if let Some(weight) = weight_class {
        match weight {
            700 => true,
            400 => false,
            _ => return "unsupported",
        }
    } else {
        let bold = compact.contains("bold") || compact.contains("gras");
        let unsupported = ["semibold", "demibold", "medium", "extrabold", "black"].iter().any(|t| compact.contains(t));
        if unsupported && !bold {
            return "unsupported";
        }
        bold
    };
    variant_name(bold, italic)
}

/// `normalize_font_variants`: dedupe into the fixed order, `["regular"]` when
/// empty.
#[must_use]
pub fn normalize_font_variants<'a>(variants: impl IntoIterator<Item = &'a str>) -> Vec<&'static str> {
    const ORDER: [&str; 4] = ["regular", "bold", "italic", "bold_italic"];
    let set: Vec<&str> = variants.into_iter().collect();
    if set.is_empty() {
        return vec!["regular"];
    }
    ORDER.into_iter().filter(|v| set.contains(v)).collect()
}

/// `_font_variant_display_name`.
#[must_use]
pub fn font_variant_display_name(font_name: &str, variant: &str) -> String {
    let label = match variant {
        "regular" => "Regular".to_owned(),
        "bold" => "Bold".to_owned(),
        "italic" => "Italic".to_owned(),
        "bold_italic" => "Bold Italic".to_owned(),
        other => py_title(&other.replace('_', " ")),
    };
    format!("{font_name} {label}")
}

/// Python `str.title()` for the variant labels (ASCII words).
fn py_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_cased = false;
    for c in s.chars() {
        if prev_cased {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        prev_cased = c.is_alphabetic();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_family_names() {
        let cases = [
            ("OpenSans-BoldItalic", "Open Sans"),
            ("Times New Roman Bold", "Times New Roman"),
            ("Times New Roman", "Times New Roman"),
            ("Roboto_Semi_Bold", "Roboto"),
            ("HTMLFont", "HTML Font"),
            ("Bold", "Bold"),
            ("", ""),
            ("  Arial   Black ", "Arial"),
            ("Source Sans 3", "Source Sans 3"),
            ("Montserrat ExtraBold", "Montserrat"),
            ("Semi Bold", "Semi"),
        ];
        for (raw, expected) in cases {
            assert_eq!(normalize_font_family_name(raw), expected, "{raw}");
        }
    }

    #[test]
    fn family_keys_and_weights() {
        assert_eq!(family_key("Open Sans Bold Italic"), "opensans");
        assert_eq!(family_key("Bold"), "bold");
        assert_eq!(extract_weight_from_name("Inter SemiBold"), Some("semibold"));
        assert_eq!(extract_weight_from_name("Inter"), None);
        assert_eq!(extract_weight_from_name("Arial Black"), Some("black"));
    }

    #[test]
    fn upload_variants() {
        assert_eq!(font_upload_variant(Some("Regular"), None, None, None, Some(400)), "regular");
        assert_eq!(font_upload_variant(Some("Bold Italic"), None, None, None, Some(700)), "bold_italic");
        assert_eq!(font_upload_variant(Some("Medium"), None, None, None, Some(500)), "unsupported");
        assert_eq!(font_upload_variant(None, None, None, Some("x-SemiBold.ttf"), None), "bold");
        assert_eq!(font_upload_variant(None, None, None, Some("x-Medium.ttf"), None), "unsupported");
        assert_eq!(font_upload_variant(None, None, None, Some("x-Bold.ttf"), None), "bold");
        assert_eq!(font_variant_display_name("X", "semi_bold"), "X Semi Bold");
    }
}
