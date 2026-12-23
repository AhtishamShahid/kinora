//! Every layout of `goldens/templates` renders byte-identical to upstream's
//! `templateV2UiToHtml` output.

use std::fs;
use std::io::Read as _;
use std::path::Path;

use presenton_scene::html::{RenderOptions, template_v2_ui_to_html};
use serde_json::Value;

fn inputs() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/template-inputs.json.gz");
    let mut text = String::new();
    flate2::read::GzDecoder::new(fs::File::open(path).expect("fixture"))
        .read_to_string(&mut text)
        .expect("gunzip");
    serde_json::from_str(&text).expect("json")
}

#[test]
fn goldens_templates_are_byte_identical() {
    let goldens = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../goldens/templates");
    let inputs = inputs();
    let mut same = 0;
    let mut different = Vec::new();
    for template in inputs.as_array().expect("array") {
        let name = template["template"].as_str().expect("name");
        let dir = goldens.join(name);
        let mut files: Vec<String> = fs::read_dir(&dir)
            .expect("golden dir")
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|f| {
                std::path::Path::new(f)
                    .extension()
                    .is_some_and(|e| e == "html")
            })
            .collect();
        files.sort();
        let opts = RenderOptions {
            fonts: template.get("fonts"),
            ..RenderOptions::default()
        };
        for (i, layout) in template["layouts"]
            .as_array()
            .expect("layouts")
            .iter()
            .enumerate()
        {
            let prefix = format!("{i:02}-");
            let file = files
                .iter()
                .find(|f| f.starts_with(&prefix))
                .expect("golden file");
            let golden = fs::read_to_string(dir.join(file)).expect("golden");
            let html = template_v2_ui_to_html(layout, &opts).unwrap_or_default();
            if html == golden {
                same += 1;
            } else {
                if let Ok(out) = std::env::var("SCENE_DIFF_DIR") {
                    let out = Path::new(&out).join(name);
                    fs::create_dir_all(&out).expect("diff dir");
                    fs::write(out.join(file), &html).expect("write");
                }
                different.push(format!("{name}/{file}"));
            }
        }
    }
    assert!(
        different.is_empty(),
        "{same} identical, {} different:\n{}",
        different.len(),
        different.join("\n")
    );
    assert_eq!(same, 383);
}
