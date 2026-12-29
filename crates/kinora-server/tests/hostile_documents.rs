//! Files made to end the program or to keep it busy for ever. Each is read on a thread with the
//! stack that tokio's have.
#![allow(clippy::expect_used)]

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::time::Duration;

use kinora_server::documents::extract_text;
use kinora_server::fonts::analyze_pptx;
use kinora_server::template_v2::pptx_edit::replace_fonts_in_pptx;

/// What `work` returns, if it does within a minute (debug builds are slow).
fn finishes<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::Builder::new().stack_size(2 << 20).spawn(move || send.send(work())).expect("thread");
    receive.recv_timeout(Duration::from_mins(1)).unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn text_of(name: &str, bytes: &[u8]) -> Result<String, String> {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).expect("file");
    finishes(name, move || {
        let _dir = dir;
        extract_text(&path, "eng").map_err(|e| format!("{e:?}"))
    })
}

fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).expect("entry");
        zip.write_all(text.as_bytes()).expect("write");
    }
    zip.finish().expect("zip").into_inner()
}

fn nested(tag: &str, inner: &str, times: usize) -> String {
    format!("{}{inner}{}", format!("<{tag}>").repeat(times), format!("</{tag}>").repeat(times))
}

fn docx(times: usize) -> Vec<u8> {
    let text = nested("w:p", "<w:t>inside</w:t>", times);
    zip(&[("word/document.xml", &format!("<w:document xmlns:w=\"urn:w\">{text}</w:document>"))])
}

fn pptx(times: usize) -> Vec<u8> {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const NS: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
                      xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
    let rels = |kind: &str, target: &str| {
        format!("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"r1\" Type=\"{REL}/{kind}\" Target=\"{target}\"/></Relationships>")
    };
    zip(&[
        ("[Content_Types].xml", "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>"),
        ("_rels/.rels", &rels("officeDocument", "ppt/presentation.xml")),
        ("ppt/presentation.xml", &format!("<p:presentation {NS}><p:sldIdLst><p:sldId id=\"256\" r:id=\"r1\"/></p:sldIdLst><p:sldSz cx=\"9144000\" cy=\"5143500\"/></p:presentation>")),
        ("ppt/_rels/presentation.xml.rels", &rels("slide", "slides/slide1.xml")),
        ("ppt/slides/slide1.xml", &format!("<p:sld {NS}><p:cSld><p:spTree>{}</p:spTree></p:cSld></p:sld>", nested("p:grpSp", "", times))),
    ])
}

#[test]
fn deeply_nested_office_files() {
    for times in [1000, 100_000] {
        let _ = text_of("a.docx", &docx(times));
        let _ = text_of("a.pptx", &pptx(times));
        let bytes = pptx(times);
        finishes("fonts of a template", move || {
            let _ = analyze_pptx(&bytes);
            let _ = replace_fonts_in_pptx(&bytes, &[("A".into(), "B".into())], &std::collections::HashMap::default());
            let dir = tempfile::tempdir().expect("directory");
            let file = dir.path().join("a.pptx");
            std::fs::write(&file, &bytes).expect("file");
            let _ = kinora_pptx::reader::convert_file(&file, &dir.path().join("out"));
        });
    }
    assert!(text_of("a.docx", &docx(200)).expect("text").contains("inside"));
}

struct Pdf(Vec<String>);

impl Pdf {
    /// One page that draws `F`, object 5.
    fn new() -> Self {
        let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R/Resources<</XObject<</F 5 0 R>>/Font<</T 6 0 R>>>>>>";
        let mut pdf = Self(["<</Type/Catalog/Pages 2 0 R>>", "<</Type/Pages/Kids[3 0 R]/Count 1>>", page].map(str::to_owned).to_vec());
        pdf.stream("", "BT /T 12 Tf 10 100 Td (before the form) Tj ET q 10 0 0 10 20 150 cm /F Do Q BT /T 12 Tf 10 50 Td (after the form) Tj ET");
        pdf
    }

    fn stream(&mut self, dict: &str, content: &str) {
        self.0.push(format!("<<{dict}/Length {}>>stream\n{content}\nendstream", content.len()));
    }

    /// A form that draws object `next` as `F`.
    fn form(&mut self, next: usize, content: &str) {
        self.stream(&format!("/Type/XObject/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</F {next} 0 R>>/Font<</T 6 0 R>>>>"), content);
    }

    fn image(&mut self, more: &str) {
        self.stream(&format!("/Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8{more}"), "abc");
    }

    fn font(&mut self) {
        self.0.push("<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_owned());
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = "%PDF-1.4\n".to_owned();
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", self.0.len() + 1);
        for (i, object) in self.0.iter().enumerate() {
            let _ = writeln!(table, "{:010} 00000 n ", out.len());
            let _ = write!(out, "{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let start = out.len();
        let _ = write!(out, "{table}trailer<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", self.0.len() + 1);
        out.into_bytes()
    }
}

fn assert_text(what: &str, pdf: &Pdf) -> String {
    let text = text_of(&format!("{what}.pdf"), &pdf.bytes()).expect("text");
    assert!(text.contains("before the form") && text.contains("after the form"), "{what}: {text}");
    text
}

/// `depth` forms, each drawing the next one `times` times.
fn forms(depth: usize, times: usize) -> Pdf {
    let mut pdf = Pdf::new();
    pdf.form(7, &"/F Do ".repeat(times));
    pdf.font();
    for i in 1..depth {
        pdf.form(7 + i, &if i + 1 == depth { "BT /T 1 Tf (innermost) Tj ET".to_owned() } else { "/F Do ".repeat(times) });
    }
    pdf
}

#[test]
fn forms_in_forms() {
    let few = assert_text("few", &forms(10, 1));
    assert!(few.contains("innermost"), "{few}");
    assert_text("deep", &forms(4000, 1));
    assert_text("many", &forms(24, 4));
}

#[test]
fn pictures_that_refer_to_themselves() {
    for (what, picture) in [("mask", "/ColorSpace/DeviceRGB/SMask 5 0 R"), ("masks", "/ColorSpace/DeviceRGB/SMask 7 0 R"), ("colours", "/ColorSpace 8 0 R")] {
        let mut pdf = Pdf::new();
        pdf.image(picture);
        pdf.font();
        pdf.image("/ColorSpace/DeviceRGB/SMask 5 0 R");
        pdf.0.push("[/Indexed 8 0 R 1 (abcdef)]".to_owned());
        assert_text(what, &pdf);
    }
    // Chains without a loop.
    let mut pdf = Pdf::new();
    pdf.image("/ColorSpace 7 0 R");
    pdf.font();
    for i in 0..20_000 {
        pdf.0.push(format!("[/Indexed {} 0 R 1 (abcdef)]", 8 + i));
    }
    pdf.0.push("/DeviceRGB".to_owned());
    assert_text("chain", &pdf);
}
