//! `GET /api/update-svg` (`app/api/update-svg/route.ts`): an icon of `/static/icons` painted
//! anew. The editor's pictures and exported decks refer to it.

use std::io::Read as _;
use std::path::{Component, Path};

use kinora_scene::html::Paint;

const PREFIX: &str = "/static/icons/";
const MAX_BYTES: u64 = 5 * 1024 * 1024;

/// Status and message of a refusal.
pub type Refusal = (u16, &'static str);

/// The icon and paint named by the query string `query`.
pub fn repaint(static_dir: &Path, query: &str) -> Result<String, Refusal> {
    let get = |key: &str| url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    let source = get("url").filter(|u| !u.is_empty()).ok_or((400, "url is required"))?;
    let svg = read_icon(static_dir, &source)?;
    // `/<svg\b/i`
    let is_svg = svg.as_bytes().windows(4).enumerate().any(|(i, w)| {
        w.eq_ignore_ascii_case(b"<svg") && !svg.as_bytes().get(i + 4).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    });
    if !is_svg {
        return Err((400, "Invalid SVG markup"));
    }
    Ok(Paint::from_query(get).apply(&svg))
}

/// The host of `source` does not matter: community decks name their own.
fn read_icon(static_dir: &Path, source: &str) -> Result<String, Refusal> {
    const FOREIGN: Refusal = (400, "Only /static/icons SVG sources are supported");
    const INVALID: Refusal = (400, "Invalid local SVG path");
    const MISSING: Refusal = (404, "SVG file not found");
    const FAILED: Refusal = (500, "Error processing SVG");

    // Decks can name an original inside the address of a repainted icon.
    if let Some(svg) = super::bundled::original(source) {
        return Ok(svg.to_owned());
    }
    let url = url::Url::parse("http://localhost").ok().and_then(|base| base.join(source).ok()).ok_or(FOREIGN)?;
    let path = percent_encoding::percent_decode_str(url.path()).decode_utf8().map_err(|_| FOREIGN)?;
    let icon = Path::new(path.strip_prefix(PREFIX).ok_or(FOREIGN)?);
    let is_svg = icon.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    let is_plain = |c: Component<'_>| matches!(c, Component::Normal(n) if !n.to_string_lossy().contains(|c| c == '\0' || crate::temp_files::is_path_syntax(c)));
    if !is_svg || !icon.components().all(is_plain) {
        return Err(INVALID);
    }
    if let Some(svg) = path.strip_prefix("/static/").and_then(super::bundled::icon) {
        return Ok(svg.to_owned());
    }
    let root = crate::temp_files::canonicalize(static_dir.join("icons")).map_err(|_| (500, "Static icon directory is unavailable"))?;
    let file = crate::temp_files::canonicalize(root.join(icon)).map_err(|_| MISSING)?;
    if !file.starts_with(&root) {
        return Err(INVALID);
    }
    if !file.is_file() {
        return Err(MISSING);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file).map_err(|_| MISSING)?.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|_| FAILED)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err((413, "SVG file is too large"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAFE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\"><path fill=\"#000000\" d=\"M0 0h10v10z\"/></svg>";

    fn icons() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("directory");
        std::fs::create_dir_all(dir.path().join("icons/folder.svg")).expect("directory");
        std::fs::write(dir.path().join("icons/demo.svg"), SAFE).expect("icon");
        std::fs::write(dir.path().join("icons/text.svg"), "<svgs>").expect("icon");
        std::fs::write(dir.path().join("outside.svg"), SAFE).expect("icon");
        std::fs::write(dir.path().join("icons/large.svg"), vec![b'x'; 5 * 1024 * 1024 + 1]).expect("icon");
        dir
    }

    fn ask(dir: &tempfile::TempDir, source: &str, color: &str) -> Result<String, Refusal> {
        let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("url", source).append_pair("color", color).finish();
        repaint(dir.path(), &query)
    }

    #[test]
    fn paints_local_icons_of_any_host() {
        let dir = icons();
        for source in ["/static/icons/demo.svg", "https://community.example/static/icons/demo.svg?x=1"] {
            assert!(ask(&dir, source, "#FF0000").expect("icon").contains("<path fill=\"#FF0000\""));
        }
        assert_eq!(ask(&dir, "/static/icons/demo.svg", "\" onload=\"x()").expect("icon"), SAFE);
    }

    #[test]
    fn refuses_everything_else() {
        let dir = icons();
        let status = |source: &str| ask(&dir, source, "red").map_or_else(|(status, _)| status, |_| 200);
        for (source, expected) in [
            ("", 400),
            ("/static/images/a.svg", 400),
            ("https://example.com/a.svg", 400),
            ("/static/icons/demo.png", 400),
            ("/static/icons/..%2foutside.svg", 400),
            ("/static/icons/%2fetc%2fpasswd.svg", 400),
            ("/static/icons/none.svg", 404),
            ("/static/icons/folder.svg", 404),
            ("/static/icons/text.svg", 400),
            ("/static/icons/large.svg", 413),
        ] {
            assert_eq!(status(source), expected, "{source}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("outside.svg"), dir.path().join("icons/link.svg")).expect("link");
            assert_eq!(status("/static/icons/link.svg"), 400);
        }
    }
}
