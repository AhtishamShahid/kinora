//! Compare the mapper with recorded export-core output.
//!
//! `cargo run -p presenton-export --example html_probe_compare -- <dir> [--root <url-prefix>=<dir>]... [--only a,b] [-v]`
//!
//! `<dir>` holds `<name>.snapshot.json` and export-core's `<name>.json`
//! (see `tools/goldens/html-probes/record.mjs`).

#[path = "../tests/support/compare.rs"]
mod compare;

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut dir = None;
    let goldens = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../goldens/pptx"));
    let mut roots = vec![
        ("/static/".to_owned(), goldens.join("assets")),
        ("/static/".to_owned(), goldens.join("html-probes/static")),
    ];
    let mut only: Option<Vec<String>> = None;
    let mut verbose = false;
    let mut dump: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => {
                let spec = args.next().expect("--root <prefix>=<dir>");
                let (prefix, dir) = spec.split_once('=').expect("--root <prefix>=<dir>");
                roots.push((prefix.to_owned(), dir.into()));
            }
            "--only" => only = Some(args.next().expect("--only a,b").split(',').map(str::to_owned).collect()),
            "-v" => verbose = true,
            "--dump" => dump = Some(args.next().expect("--dump <file>").into()),
            _ => dir = Some(PathBuf::from(a)),
        }
    }
    let dir = dir.expect("usage: html_probe_compare <dir>");
    let roots = compare::Roots { roots };
    let work = std::env::temp_dir().join(format!("html-probe-compare-{}", std::process::id()));
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".snapshot.json").map(str::to_owned))
        .collect();
    names.sort();
    let (mut equal, mut total) = (0, 0);
    for name in names {
        if only.as_ref().is_some_and(|o| !o.iter().any(|x| name.contains(x.as_str()))) {
            continue;
        }
        let theirs_path = dir.join(format!("{name}.json"));
        let Ok(theirs) = std::fs::read_to_string(&theirs_path) else { continue };
        let theirs: serde_json::Value = serde_json::from_str(&theirs).expect("json");
        total += 1;
        match compare::ours(&dir.join(format!("{name}.snapshot.json")), &roots, &work.join(&name)) {
            Ok(ours) => {
                if let Some(path) = &dump {
                    std::fs::write(path, serde_json::to_string_pretty(&ours).expect("json")).expect("write dump");
                }
                let d = compare::diff(&ours, &theirs);
                if d.is_empty() {
                    equal += 1;
                    if verbose {
                        println!("OK   {name}");
                    }
                } else {
                    println!("DIFF {name} ({} differences)", d.len());
                    for line in d.iter().take(if verbose { usize::MAX } else { 12 }) {
                        println!("     {line}");
                    }
                }
            }
            Err(e) => println!("ERR  {name}: {e}"),
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    println!("{equal}/{total} equal");
}
