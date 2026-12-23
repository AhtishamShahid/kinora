//! The packaged font catalog (`templates/assets/fonts.json`) and the
//! common-system-font substitutes of `templates/pptx_font_utils.py`.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::names::normalize_font_family_name;
use crate::py::{py_casefold, py_strip};

/// Copy of upstream `templates/assets/fonts.json` (~12 KB).
const FONTS_JSON: &str = include_str!("../../data/fonts/fonts.json");

/// Common Office/OS fonts mapped to a packaged family of the same kind.
const SYSTEM_FONT_SUBSTITUTES: &[(&str, &str)] = &[
    ("Arial", "Roboto"),
    ("Arial MT", "Roboto"),
    ("Arial Nova", "Roboto"),
    ("Arial Unicode MS", "Roboto"),
    ("Helvetica", "Roboto"),
    ("Helvetica Neue", "Roboto"),
    ("Liberation Sans", "Roboto"),
    ("Arimo", "Roboto"),
    ("Nimbus Sans", "Roboto"),
    ("Nimbus Sans L", "Roboto"),
    ("Aptos", "Roboto"),
    ("Calibri", "Source Sans 3"),
    ("Carlito", "Source Sans 3"),
    ("Segoe UI", "Open Sans"),
    ("Verdana", "Open Sans"),
    ("Tahoma", "Open Sans"),
    ("Trebuchet MS", "Open Sans"),
    ("Lucida Sans", "Open Sans"),
    ("Lucida Sans Unicode", "Open Sans"),
    ("Lucida Grande", "Open Sans"),
    ("Gill Sans", "Open Sans"),
    ("Gill Sans MT", "Open Sans"),
    ("Corbel", "Open Sans"),
    ("Candara", "Open Sans"),
    ("Century Gothic", "Montserrat"),
    ("Futura", "Montserrat"),
    ("Avenir", "Montserrat"),
    ("Avenir Next", "Montserrat"),
    ("Impact", "Anton"),
    ("Times New Roman", "Newsreader"),
    ("Times", "Newsreader"),
    ("Liberation Serif", "Newsreader"),
    ("Tinos", "Newsreader"),
    ("Nimbus Roman", "Newsreader"),
    ("Cambria", "Source Serif 4"),
    ("Caladea", "Source Serif 4"),
    ("Constantia", "Source Serif 4"),
    ("Georgia", "Lora"),
    ("Garamond", "EB Garamond"),
    ("Book Antiqua", "EB Garamond"),
    ("Palatino", "EB Garamond"),
    ("Palatino Linotype", "EB Garamond"),
    ("Courier New", "Cutive Mono"),
    ("Courier", "Cutive Mono"),
    ("Liberation Mono", "Cutive Mono"),
    ("Cousine", "Cutive Mono"),
    ("Nimbus Mono", "Cutive Mono"),
    ("Consolas", "Inconsolata"),
    ("Lucida Console", "Source Code Pro"),
    ("Menlo", "Source Code Pro"),
    ("Monaco", "Source Code Pro"),
    ("Andale Mono", "Source Code Pro"),
    ("Comic Sans MS", "Coming Soon"),
];

fn lookup_key(font_name: &str) -> String {
    py_casefold(&normalize_font_family_name(font_name))
}

/// `get_static_font_catalog`: casefolded normalised family -> (family, url).
fn static_font_catalog() -> &'static HashMap<String, (String, String)> {
    static CATALOG: OnceLock<HashMap<String, (String, String)>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let raw: Vec<serde_json::Map<String, serde_json::Value>> =
            serde_json::from_str(FONTS_JSON).expect("bundled fonts.json is valid");
        let field = |item: &serde_json::Map<String, serde_json::Value>, key: &str| -> String {
            match item.get(key) {
                Some(serde_json::Value::String(s)) => py_strip(s).to_owned(),
                _ => String::new(),
            }
        };
        let mut catalog = HashMap::with_capacity(raw.len());
        for item in &raw {
            let family = field(item, "font_name");
            let url = field(item, "font_url");
            let normalized = lookup_key(&family);
            if !family.is_empty() && !url.is_empty() && !normalized.is_empty() {
                catalog.insert(normalized, (family, url));
            }
        }
        catalog
    })
}

fn substitute_lookup() -> &'static HashMap<String, &'static str> {
    static LOOKUP: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    LOOKUP.get_or_init(|| SYSTEM_FONT_SUBSTITUTES.iter().map(|(name, sub)| (lookup_key(name), *sub)).collect())
}

/// `get_static_font_url`: the packaged asset URL of a family, if bundled.
#[must_use]
pub fn static_font_url(font_name: &str) -> Option<&'static str> {
    static_font_catalog().get(&lookup_key(font_name)).map(|(_, url)| url.as_str())
}

/// `get_system_font_substitute`: packaged `(family, url)` standing in for a
/// common system font.
#[must_use]
pub fn system_font_substitute(font_name: &str) -> Option<(&'static str, &'static str)> {
    let substitute = substitute_lookup().get(&lookup_key(font_name))?;
    static_font_catalog().get(&lookup_key(substitute)).map(|(f, u)| (f.as_str(), u.as_str()))
}

/// `resolve_font_asset_url`: packaged URL, else the substitute's URL.
#[must_use]
pub fn resolve_font_asset_url(font_name: &str) -> Option<&'static str> {
    static_font_url(font_name).or_else(|| system_font_substitute(font_name).map(|(_, url)| url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_catalog_and_substitutes() {
        assert_eq!(
            resolve_font_asset_url("Calibri"),
            Some("/vendor/fonts/sans_serif/sourcesans3/SourceSans3[wght].ttf")
        );
        assert_eq!(
            resolve_font_asset_url("Liberation Serif"),
            Some("/vendor/fonts/serif/newsreader/Newsreader[opsz,wght].ttf")
        );
        assert_eq!(resolve_font_asset_url("Anton"), Some("/vendor/fonts/display/anton/Anton-Regular.ttf"));
        assert_eq!(resolve_font_asset_url("Parity Display"), None);
    }
}
