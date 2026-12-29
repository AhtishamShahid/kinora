//! Probe driver: OP=<op> FILE=<path> runs one untrusted-file entry point on a 2 MiB thread (tokio's default).
#[test]
#[ignore = "manual probe"]
fn probe() {
    let op = std::env::var("OP").expect("OP");
    let file = std::path::PathBuf::from(std::env::var("FILE").expect("FILE"));
    let t0 = std::time::Instant::now();
    let r = std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
        let b = std::fs::read(&file).expect("read");
        let s = match op.as_str() {
            "doc" => format!("{:?}", kinora_server::documents::extract_text(&file, "eng")),
            "fonts" => format!("{:?}", kinora_server::fonts::analyze_pptx(&b).map(|_| "analysis")),
            "edit" => format!("{:?}", kinora_server::template_v2::pptx_edit::replace_fonts_in_pptx(&b, &[("A".into(), "B".into())], &Default::default()).map(|v| v.len())),
            "scan" => format!("{:?}", kinora_server::fonts::pptx::preview_scan(&b).map(|s| s.embedded.into_iter().map(|e| e.0).collect::<Vec<_>>())),
            "read" => match kinora_pptx::reader::convert_file(&file, &std::env::temp_dir().join(format!("vd{}", std::process::id()))) { Ok(p) => std::fs::read_to_string(p).unwrap(), Err(e) => format!("ERR {e}") },
            "svg" => format!("{:?}", kinora_pptx::svg::convert(std::str::from_utf8(&b).unwrap(), None).is_some()),
            "url" => format!("{:?}", kinora_render::resources::decode_data_url(std::str::from_utf8(&b).unwrap().trim()).map(|v| v.len())),
            "rimg" => format!("{:?}", kinora_render::image::decode_pixels(&b, if b.starts_with(b"GIF") { kinora_render::paint::ImageFormat::Gif } else { kinora_render::paint::ImageFormat::Png }).map(|v| v.len())),
            "esc" => { let s = kinora_pptx::dml::esc("a\u{fffe}b\u{ffff}c\u{1}d").into_owned(); format!("{s:?} roxml={:?}", s.contains('\u{ffff}')) }
            _ => panic!("op"),
        };
        println!("RESULT {}", s.chars().take(300).collect::<String>());
    }).unwrap().join();
    println!("TIME {:.2}s {}", t0.elapsed().as_secs_f64(), if r.is_err() { "PANICKED" } else { "returned" });
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") { for l in s.lines().filter(|l| l.starts_with("VmHWM")) { println!("{l}"); } }
}
