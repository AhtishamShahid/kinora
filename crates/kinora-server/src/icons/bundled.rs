//! Icons of the bundled templates that upstream's template files only link to, on its own storage
//! ([`ICON_HOST`]). Shipped here, so that no slide asks another server for them.

use std::borrow::Cow;

use crate::upstream::ICON_HOST;

/// Where they are, below `/static/`.
const DIRECTORY: &str = "icons/template/";

const ICONS: [(&str, &str); 9] = [
    ("Freeform_11-94f6da36e5b5.svg", include_str!("../../data/icons/template/Freeform_11-94f6da36e5b5.svg")),
    ("Freeform_13-d2779715da8f.svg", include_str!("../../data/icons/template/Freeform_13-d2779715da8f.svg")),
    ("Freeform_14-0130e2407a85.svg", include_str!("../../data/icons/template/Freeform_14-0130e2407a85.svg")),
    ("Freeform_15-0fb640d1e942.svg", include_str!("../../data/icons/template/Freeform_15-0fb640d1e942.svg")),
    ("Freeform_33-4d72f6b688bb.svg", include_str!("../../data/icons/template/Freeform_33-4d72f6b688bb.svg")),
    ("Freeform_41-ff4836cea453.svg", include_str!("../../data/icons/template/Freeform_41-ff4836cea453.svg")),
    ("Freeform_50-8990abaf9c79.svg", include_str!("../../data/icons/template/Freeform_50-8990abaf9c79.svg")),
    ("Freeform_51-d02eed507159.svg", include_str!("../../data/icons/template/Freeform_51-d02eed507159.svg")),
    ("Freeform_52-7ff6b0173467.svg", include_str!("../../data/icons/template/Freeform_52-7ff6b0173467.svg")),
];

/// The icon at `/static/<rel>`, if it is one of these.
pub fn icon(rel: &str) -> Option<&'static str> {
    let name = rel.strip_prefix(DIRECTORY)?;
    ICONS.iter().find(|(n, _)| *n == name).map(|(_, svg)| *svg)
}

/// The icon that `url`, an address of the original, names.
pub fn original(url: &str) -> Option<&'static str> {
    let path = url.strip_prefix(ICON_HOST)?;
    let name = path.split(['?', '#']).next()?.rsplit('/').next()?;
    ICONS.iter().find(|(n, _)| *n == name).map(|(_, svg)| *svg)
}

/// `text` (JSON) with links to the originals replaced by links to these.
pub fn relink(text: &str) -> Cow<'_, str> {
    if !text.contains(ICON_HOST) {
        return Cow::Borrowed(text);
    }
    let mut parts = text.split(ICON_HOST);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let path = part.split(['"', '\\', '?', '#']).next().unwrap_or_default();
        let name = path.rsplit('/').next().unwrap_or_default();
        if ICONS.iter().any(|(n, _)| *n == name) {
            out.extend(["/static/", DIRECTORY, name, &part[path.len()..]]);
        } else {
            out.extend([ICON_HOST, part]);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_point_here() {
        let (name, svg) = ICONS[0];
        let text = format!(r#"{{"é": "{ICON_HOST}users/1/{name}", "b": "{ICON_HOST}users/1/other.svg", "c": "{ICON_HOST}x/{name}"}}"#);
        assert_eq!(relink(&text), format!(r#"{{"é": "/static/icons/template/{name}", "b": "{ICON_HOST}users/1/other.svg", "c": "/static/icons/template/{name}"}}"#));
        assert_eq!(icon(&format!("icons/template/{name}")), Some(svg));
        assert_eq!(original(&format!("{ICON_HOST}users/1/{name}?x=/y")), Some(svg));
        assert_eq!(original(&format!("https://example.org/{name}")), None);
        assert_eq!(icon("icons/template/../bold/x.svg"), None);
        assert!(matches!(relink("{}"), Cow::Borrowed(_)));
    }
}
