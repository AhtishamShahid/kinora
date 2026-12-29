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

fn relation(kind: &str, target: &str) -> String {
    format!(
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"r1\" \
         Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}\" Target=\"{target}\"/></Relationships>"
    )
}

/// A presentation with one slide that has `shape`.
fn pptx_files(shape: &str) -> Vec<(String, String)> {
    const NS: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
                      xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
    [
        ("[Content_Types].xml", "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>".to_owned()),
        ("_rels/.rels", relation("officeDocument", "ppt/presentation.xml")),
        (
            "ppt/presentation.xml",
            format!("<p:presentation {NS}><p:sldIdLst><p:sldId id=\"256\" r:id=\"r1\"/></p:sldIdLst><p:sldSz cx=\"9144000\" cy=\"5143500\"/></p:presentation>"),
        ),
        ("ppt/_rels/presentation.xml.rels", relation("slide", "slides/slide1.xml")),
        ("ppt/slides/slide1.xml", format!("<p:sld {NS}><p:cSld><p:spTree>{shape}</p:spTree></p:cSld></p:sld>")),
    ]
    .map(|(name, text)| (name.to_owned(), text))
    .into()
}

fn pptx(times: usize) -> Vec<u8> {
    zip(&pptx_files(&nested("p:grpSp", "", times)).iter().map(|(n, t)| (n.as_str(), t.as_str())).collect::<Vec<_>>())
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

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend(u32::try_from(data.len()).expect("short").to_be_bytes());
        let body = [kind, data].concat();
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    };
    let size = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
    chunk(b"IHDR", &size);
    // zlib: one stored block with the filter byte and one black pixel.
    chunk(b"IDAT", &[0x78, 1, 1, 4, 0, 0xfb, 0xff, 0, 0, 0, 0, 0, 4, 0, 1]);
    chunk(b"IEND", b"");
    out
}

fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, b| (0..8).fold(crc ^ u32::from(*b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }))
}

/// A GIF with one frame of `frame` (left, top, width, height).
fn gif(width: u16, height: u16, frame: [u16; 4]) -> Vec<u8> {
    let mut out = b"GIF89a".to_vec();
    out.extend([width, height].iter().flat_map(|v| v.to_le_bytes()));
    out.extend(b"\x80\0\0\0\0\0\xff\xff\xff,");
    out.extend(frame.iter().flat_map(|v| v.to_le_bytes()));
    out.extend(b"\0\x02\x02\x44\x01\0;");
    out
}

fn bmp(bits: u16, side: u32, compression: u32) -> Vec<u8> {
    let mut out = b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
    out.extend([side, side].iter().flat_map(|v| v.to_le_bytes()));
    out.extend([1, bits].iter().flat_map(|v: &u16| v.to_le_bytes()));
    out.extend(compression.to_le_bytes());
    out.extend([0; 40]);
    out
}

/// 4 by 4 pixels of `samples` samples, one plane for each if `planar`.
fn tiff(bits: u16, photometric: u16, samples: u16, planar: bool, colors: bool) -> Vec<u8> {
    let plane = 2 * u32::from(bits);
    let mut data = Vec::new();
    let mut tags: Vec<(u16, u16, u32, u32)> = vec![(256, 3, 1, 4), (257, 3, 1, 4)];
    // Tables follow the 11 or 12 entries.
    let at = 8 + 2 + 12 * if colors { 12 } else { 11 } + 4;
    let table = |data: &mut Vec<u8>, values: &[u32], wide: bool| {
        let here = at + u32::try_from(data.len()).expect("short");
        for v in values {
            data.extend(&v.to_le_bytes()[..if wide { 4 } else { 2 }]);
        }
        here
    };
    let n = u32::from(samples);
    tags.push((258, 3, n, if n > 2 { table(&mut data, &vec![u32::from(bits); usize::from(samples)], false) } else { u32::from(bits) }));
    tags.extend([(259, 3, 1, 1), (262, 3, 1, u32::from(photometric))]);
    let planes = if planar { n } else { 1 };
    let pixels = at + 1000;
    let offsets: Vec<u32> = (0..planes).map(|i| pixels + i * plane).collect();
    let sizes = vec![plane * n / planes; planes as usize];
    tags.push((273, 4, planes, if planes > 1 { table(&mut data, &offsets, true) } else { pixels }));
    tags.extend([(277, 3, 1, n), (278, 3, 1, 4)]);
    tags.push((279, 4, planes, if planes > 1 { table(&mut data, &sizes, true) } else { sizes[0] }));
    tags.extend([(282, 3, 1, 1), (284, 3, 1, if planar { 2 } else { 1 })]);
    if colors {
        tags.push((320, 3, 48, table(&mut data, &[0; 48], false)));
    }
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend(u16::try_from(tags.len()).expect("few").to_le_bytes());
    for (tag, kind, count, value) in tags {
        out.extend([tag, kind].iter().flat_map(|v| v.to_le_bytes()));
        out.extend([count, value].iter().flat_map(|v| v.to_le_bytes()));
    }
    out.extend([0; 4]);
    out.extend(data);
    out.resize(pixels as usize, 0);
    out.resize((pixels + plane * n) as usize, 0x10);
    out
}

/// What reads pictures from documents, slides and templates.
fn read_picture(name: &str, bytes: &[u8]) -> bool {
    use kinora_render::paint::ImageFormat;
    let read = text_of(name, bytes).is_ok();
    // Without an extension the kind is found by content, and every frame is read.
    assert_eq!(text_of("upload", bytes).is_ok(), read, "{name}");
    let copy = bytes.to_vec();
    finishes(name, move || {
        let _ = kinora_pptx::raster::decode(&copy);
        for format in [ImageFormat::Png, ImageFormat::Gif, ImageFormat::Jpeg, ImageFormat::Webp] {
            let _ = kinora_render::image::decode_pixels(&copy, format);
        }
    });
    read
}

#[test]
fn pictures_with_odd_sizes() {
    assert!(read_picture("a.png", &png(1, 1)));
    assert!(!read_picture("a.png", &png(100_000, 2_147_483_647)));
    assert!(!read_picture("a.png", &png(60_000, 60_000)));
    assert!(read_picture("a.gif", &gif(4, 4, [0, 0, 1, 1])));
    for frame in [[60, 3, 1, 1], [3, 3, 9, 9], [0, 60, 1, 1], [0, 0, 0, 1]] {
        let _ = read_picture("a.gif", &gif(4, 4, frame));
    }
    // ImageMagick takes the frame alone, but its page is as large as the picture.
    assert!(text_of("a.gif", &gif(65_535, 65_535, [0, 0, 1, 1])).is_err());
    assert!(text_of("upload", &gif(65_535, 65_535, [0, 0, 1, 1])).is_ok());
    assert!(read_picture("a.bmp", &bmp(24, 1, 0)));
    for bits in [0, 3, 5, 7, 65_535] {
        assert!(!read_picture("a.bmp", &bmp(bits, 1, 0)), "{bits} bits");
    }
    assert!(!read_picture("a.bmp", &bmp(8, 16_384, 1)));
    assert!(read_picture("a.tif", &tiff(8, 2, 3, false, false)));
    assert!(read_picture("a.tif", &tiff(4, 3, 1, false, true)));
    assert!(!read_picture("a.tif", &tiff(8, 2, 3, true, false)));
    assert!(!read_picture("a.tif", &tiff(16, 3, 1, false, true)));
}

#[test]
fn pages_of_any_size() {
    for side in [14_400, 2_000_000, 200_000_000] {
        let mut pdf = Pdf::new();
        pdf.form(5, "");
        pdf.font();
        pdf.0[2] = pdf.0[2].replace("[0 0 200 200]", &format!("[0 0 {side} {side}]"));
        assert_text("page", &pdf);
        pdf.0[2] = pdf.0[2].replace(&format!(" {side}]"), " 200]");
        assert_text("wide page", &pdf);
    }
}

/// The slide of a template that has `shape`, and `files` besides.
fn converted(shape: &str, files: &[(&str, &str)]) -> String {
    let mut all = pptx_files(shape);
    all.extend(files.iter().map(|(n, t)| ((*n).to_owned(), (*t).to_owned())));
    let bytes = zip(&all.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect::<Vec<_>>());
    finishes("template", move || {
        let dir = tempfile::tempdir().expect("directory");
        let file = dir.path().join("a.pptx");
        std::fs::write(&file, &bytes).expect("file");
        std::fs::read_to_string(kinora_pptx::reader::convert_file(&file, &dir.path().join("out")).expect("slides")).expect("JSON")
    })
}

#[test]
fn numbers_of_lists_and_charts() {
    const PLACE: &str = "<a:off x=\"0\" y=\"0\"/><a:ext cx=\"3000000\" cy=\"3000000\"/>";
    let list = |scheme: &str, start: &str| {
        converted(
            &format!(
                "<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"t\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm>{PLACE}</a:xfrm><a:prstGeom prst=\"rect\"/></p:spPr>\
                 <p:txBody><a:bodyPr/>{}</p:txBody></p:sp>",
                format!("<a:p><a:pPr><a:buAutoNum type=\"{scheme}\" startAt=\"{start}\"/></a:pPr><a:r><a:t>point</a:t></a:r></a:p>").repeat(2)
            ),
            &[],
        )
    };
    assert!(list("romanUcPeriod", "4").contains("iv. point"));
    assert!(list("romanUcPeriod", "9000000000000000").contains("point"));
    for start in [i64::MIN, i64::MAX] {
        assert!(list("alphaLcPeriod", &start.to_string()).contains("point"));
    }
    let chart = |count: u64| {
        converted(
            &format!(
                "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"4\" name=\"c\"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm>{PLACE}</p:xfrm><a:graphic>\
                 <a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/chart\"><c:chart xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" r:id=\"r1\"/>\
                 </a:graphicData></a:graphic></p:graphicFrame>"
            ),
            &[
                ("ppt/slides/_rels/slide1.xml.rels", &relation("chart", "../charts/chart1.xml")),
                (
                    "ppt/charts/chart1.xml",
                    &format!(
                        "<c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\"><c:chart><c:plotArea><c:barChart><c:ser><c:cat><c:strRef><c:strCache>\
                         <c:ptCount val=\"{count}\"/><c:pt idx=\"0\"><c:v>first category</c:v></c:pt></c:strCache></c:strRef></c:cat><c:val><c:numRef><c:numCache><c:ptCount val=\"2\"/>\
                         <c:pt idx=\"0\"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>"
                    ),
                ),
            ],
        )
    };
    for count in [2, 50_000_000, 9_000_000_000_000_000_000] {
        assert!(chart(count).contains("first category"), "{count} points");
    }
}

#[test]
fn files_that_unpack_to_much_more() {
    let word = |inner: &str| zip(&[("word/document.xml", &format!("<w:document xmlns:w=\"urn:w\"><w:p>{inner}</w:p></w:document>"))]);
    let text = word(&format!("<w:t>{}</w:t>", "a".repeat(260 << 20)));
    assert!(text.len() < 1 << 20);
    let error = text_of("a.docx", &text).expect_err("too large");
    assert!(error.contains("too large"), "{error}");
    assert!(text_of("a.docx", &word(&"<w:b/>".repeat(2_100_000))).is_err());
    assert_eq!(text_of("a.docx", &word(&format!("{}<w:t>end</w:t>", "<w:b/>".repeat(100_000)))).expect("text"), "end");
    drop(text);

    let same = zip(&pptx_files(&format!("<p:x{}/>", " a=\"\"".repeat(1_100_000))).iter().map(|(n, t)| (n.as_str(), t.as_str())).collect::<Vec<_>>());
    let slide = finishes("many attributes", move || kinora_pptx::reader::convert(Cursor::new(same)));
    assert!(slide.is_err() || slide.is_ok_and(|s| s.document["slides"].as_array().is_none_or(Vec::is_empty)));

    let mut files = pptx_files(&"<p:x/>".repeat(1_100_000));
    let deck = |files: &[(String, String)]| zip(&files.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect::<Vec<_>>());
    let many = deck(&files);
    finishes("many elements", move || {
        let _ = analyze_pptx(&many);
        let _ = replace_fonts_in_pptx(&many, &[("A".into(), "B".into())], &std::collections::HashMap::new());
        let _ = kinora_pptx::reader::convert(Cursor::new(many));
    });
    files[4].1 = " ".repeat(260 << 20);
    let large = deck(&files);
    finishes("large part", move || {
        assert!(analyze_pptx(&large).is_err());
        assert!(replace_fonts_in_pptx(&large, &[], &std::collections::HashMap::new()).is_err());
        assert!(kinora_pptx::reader::convert(Cursor::new(large)).is_err());
    });
}

#[test]
fn elements_with_many_attributes() {
    let attributes = |of: &str| (0..40_000).fold(String::new(), |mut s, i| {
        write!(s, " {of}{i}=\"x\"").expect("text");
        s
    });
    let document = zip(&[("word/document.xml", &format!("<w:document xmlns:w=\"urn:w\"><w:p{}><w:t>end</w:t></w:p></w:document>", attributes("a")))]);
    let started = std::time::Instant::now();
    assert_eq!(text_of("a.docx", &document).expect("text"), "end");
    let decks = ["a", "xmlns:a"].map(|of| pptx_files(&format!("<p:sp{}/>", attributes(of)))).map(|f| zip(&f.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect::<Vec<_>>()));
    finishes("attributes", move || {
        for deck in decks {
            let _ = analyze_pptx(&deck);
            let _ = replace_fonts_in_pptx(&deck, &[("A".into(), "B".into())], &std::collections::HashMap::new());
            let _ = kinora_pptx::reader::convert(Cursor::new(deck));
        }
    });
    // Comparing each with all others takes minutes in a debug build.
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
}
