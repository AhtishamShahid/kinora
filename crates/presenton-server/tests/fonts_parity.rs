//! Differential tests for `presenton_server::fonts` against outputs of the
//! upstream Python (`get_font_details`, `extract_font_name_from_file`,
//! `get_font_upload_variant`, `check_fonts_in_pptx_handler`).
//!
//! The expected JSON lives in `tests/fixtures/fonts/`; font and PPTX inputs
//! are referenced by path and skipped when absent. Set `FONTS_REF_JSON` /
//! `PPTX_REF_JSON` to compare against a larger reference dump instead.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use presenton_server::fonts;
use serde_json::{Value, json};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fonts").join(name)
}

fn load(env: &str, default: &str) -> Vec<Value> {
    let path = std::env::var_os(env).map_or_else(|| fixture(default), PathBuf::from);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).expect("reference JSON")
}

fn rust_font_entry(path: &Path) -> Value {
    let detail = match fonts::font_details(path) {
        Ok(detail) => detail,
        Err(e) => return json!({ "path": path.to_string_lossy(), "raise": e.to_string() }),
    };
    let filename = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let variant = fonts::font_upload_variant(
        detail.subfamily_name.as_deref(),
        detail.full_name.as_deref(),
        detail.postscript_name.as_deref(),
        Some(&filename),
        detail.weight_class.map(i64::from),
    );
    let build = match fonts::upload_family_names(&detail, path, &filename) {
        Ok((family_name, normalized)) => {
            json!({ "family_name": family_name, "normalized_family_name": normalized })
        }
        Err(error) => json!({ "error": error }),
    };
    json!({
        "path": path.to_string_lossy(),
        "detail": serde_json::to_value(&detail).expect("detail json"),
        "font_name": fonts::extract_font_name_from_file(path),
        "variant": variant,
        "extras": Value::Object(detail.extras()),
        "build": build,
    })
}

#[test]
fn fonts_details_match_python() {
    let reference = load("FONTS_REF_JSON", "font_details.json");
    let (mut compared, mut mismatches) = (0, Vec::new());
    for expected in &reference {
        let listed = expected["path"].as_str().expect("path");
        let path = if Path::new(listed).is_absolute() { PathBuf::from(listed) } else { fixture(listed) };
        if !path.exists() {
            continue;
        }
        compared += 1;
        let mut actual = rust_font_entry(&path);
        // `file` echoes the path as given; fixtures store it relative.
        if let Some(file) = actual.pointer_mut("/detail/file") {
            *file = Value::from(listed);
        }
        if expected.get("raise").is_some() {
            if actual.get("raise").is_none() {
                mismatches.push(format!("{}: python raised, rust did not", path.display()));
            }
            continue;
        }
        for key in ["detail", "font_name", "variant", "extras", "build"] {
            if expected.get(key).is_some() && actual[key] != expected[key] {
                mismatches.push(format!(
                    "{} [{key}]\n  python: {}\n  rust:   {}",
                    path.display(),
                    expected[key],
                    actual[key]
                ));
            }
        }
    }
    eprintln!("compared {compared} font files");
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

fn uploaded_map(value: &Value) -> HashMap<String, HashMap<String, String>> {
    serde_json::from_value(value.clone()).unwrap_or_default()
}

#[test]
fn fonts_pptx_checks_match_python() {
    let reference = load("PPTX_REF_JSON", "pptx_checks.json");
    let (mut compared, mut mismatches) = (0, Vec::new());
    for expected in &reference {
        let path = expected["path"].as_str().expect("path");
        let path = if Path::new(path).is_absolute() { PathBuf::from(path) } else { fixture(path) };
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        compared += 1;
        let filename = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let actual = match fonts::check_upload_filename(&filename).and_then(|()| fonts::analyze_pptx(&bytes)) {
            Err(e) => json!({ "status": e.status, "detail": e.detail }),
            Ok(analysis) => {
                let uploaded = uploaded_map(&expected["uploaded"]);
                json!({
                    "lookup_names": analysis.upload_lookup_names(),
                    "response": fonts::check_response(&analysis, &uploaded),
                })
            }
        };
        for key in ["status", "detail", "lookup_names", "response"] {
            if expected.get(key).is_some() && actual.get(key) != expected.get(key) {
                mismatches.push(format!(
                    "{} [{key}]\n  python: {}\n  rust:   {}",
                    path.display(),
                    expected[key],
                    actual.get(key).unwrap_or(&Value::Null)
                ));
            }
        }
    }
    eprintln!("compared {compared} pptx files");
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

/// Step 5 of `goldens/contract/42-fonts.json` (deck.pptx, one uploaded font
/// "Liberation Serif").
#[test]
fn fonts_deck_matches_contract_golden() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let Ok(deck) = std::fs::read(root.join("parity/fixtures/deck.pptx")) else {
        return;
    };
    let Ok(golden) = std::fs::read_to_string(root.join("goldens/contract/42-fonts.json")) else {
        return;
    };
    let steps: Vec<Value> = serde_json::from_str(&golden).expect("golden");
    let expected = steps.iter().find(|s| s["step"] == 5).expect("step 5")["body"].clone();

    let analysis = fonts::analyze_pptx(&deck).expect("deck is valid");
    // The uploaded font is "Liberation Serif" (ParityDisplay-Regular.ttf).
    let names = analysis.upload_lookup_names();
    let rows = vec![(
        "Liberation Serif".to_owned(),
        fonts::font_upload_variant(
            Some("Regular"),
            Some("Liberation Serif"),
            Some("LiberationSerif"),
            Some("ParityDisplay-Regular_0123abcd.ttf"),
            Some(400),
        ),
        "/app_data/fonts/ParityDisplay-Regular_0123abcd.ttf".to_owned(),
    )];
    let uploaded = fonts::match_uploads_by_variant(&names, rows);
    assert_eq!(fonts::check_response(&analysis, &uploaded), expected);
}

/// Name heuristics on font names seen in the reference font set plus edge cases.
#[test]
fn fonts_names_match_python() {
    let reference = load("NAMES_REF_JSON", "names.json");
    let mut mismatches = Vec::new();
    for expected in &reference {
        let name = expected["name"].as_str().expect("name");
        let actual = json!({
            "name": name,
            "normalized": fonts::normalize_font_family_name(name),
            "family_key": fonts::family_key(name),
            "weight": fonts::extract_weight_from_name(name),
            "asset_url": fonts::resolve_font_asset_url(name),
            "static_url": fonts::static_font_url(name),
            "display": fonts::font_variant_display_name(name, "semi_bold"),
        });
        if &actual != expected {
            mismatches.push(format!("python: {expected}\n  rust: {actual}"));
        }
    }
    eprintln!("compared {} names", reference.len());
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}
