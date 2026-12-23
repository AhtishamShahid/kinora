//! The package writer: slides, shapes, media, charts, notes.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::dml::{self, emu, esc, int};
use crate::model::{
    AutoShape, Chart, Connector, Fill, PictureBox, Presentation, Shape, Table, TextBox,
};
use crate::package;
use crate::raster::{self, Effects, Fit};
use crate::{Error, Options, PictureResolver, svg, text};

/// Largest raster canvas side (px); larger boxes are rendered proportionally smaller.
const MAX_RASTER_SIDE: f64 = 4096.0;
/// Largest picture file read into memory for the raster or SVG paths.
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;

/// Shape name counters. They run across the whole deck, like the reference
/// writer's, so names are stable for a given input (see the field map).
#[derive(Default)]
struct Names {
    /// `Shape N` (text boxes, auto shapes, native icons); starts at 2.
    sp: u32,
    /// `Connector N`; starts at 2.
    cxn: u32,
    /// `Presenton Shadow Shape N`.
    shadow: u32,
    /// `Presenton Outline Shape N` and `Presenton Native Icon N`.
    vector: u32,
    /// `Presenton {Native,Raster,Native SVG} Image N`.
    image: u32,
    table: u32,
    chart: u32,
}

/// One slide being assembled.
struct SlideCtx {
    xml: String,
    rels: Vec<(String, &'static str, String)>,
    next_id: u32,
}

impl SlideCtx {
    fn id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn rel(&mut self, kind: &str, target: String) -> String {
        let id = format!("rId{}", self.rels.len() + 1);
        let ty: &'static str = match kind {
            "image" => "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image",
            "chart" => "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart",
            "notesSlide" => {
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide"
            }
            _ => "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout",
        };
        self.rels.push((id.clone(), ty, target));
        id
    }
}

pub struct Writer<'a, W: Write + Seek> {
    zip: ZipWriter<W>,
    author: String,
    resolve: &'a PictureResolver,
    names: Names,
    /// Source file -> media part file name, so a picture used twice is stored once.
    media: HashMap<PathBuf, String>,
    overrides: Vec<(String, &'static str)>,
}

fn xml_opts() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)
}

fn stored_opts() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
}

impl<'a, W: Write + Seek> Writer<'a, W> {
    pub fn new(out: W, options: &Options<'a>) -> Self {
        let author = options
            .author
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .unwrap_or("Presenton")
            .to_owned();
        Self {
            zip: ZipWriter::new(out),
            author,
            resolve: options.resolve_picture.unwrap_or(&crate::resolve_local),
            names: Names {
                sp: 2,
                cxn: 2,
                ..Names::default()
            },
            media: HashMap::new(),
            overrides: Vec::new(),
        }
    }

    fn part(&mut self, name: &str, body: &str) -> Result<(), Error> {
        self.zip.start_file(name, xml_opts())?;
        self.zip.write_all(body.as_bytes())?;
        Ok(())
    }

    pub fn write(mut self, deck: &Presentation) -> Result<W, Error> {
        let notes: Vec<Option<&str>> = deck
            .slides
            .iter()
            .map(|s| s.note.as_deref().filter(|n| !n.trim().is_empty()))
            .collect();
        let has_notes = notes.iter().any(Option::is_some);
        let mut notes_n = 0usize;
        for (i, slide) in deck.slides.iter().enumerate() {
            let bg = slide.background.as_ref().map(|f| {
                let mut s = String::new();
                dml::fill(&mut s, Some(f));
                s
            });
            let mut ctx = SlideCtx {
                xml: package::slide_head(bg.as_deref().unwrap_or("")),
                rels: Vec::new(),
                next_id: 2,
            };
            ctx.rel("slideLayout", "../slideLayouts/slideLayout1.xml".into());
            for shape in deck.shapes.iter().chain(&slide.shapes) {
                self.shape(&mut ctx, shape)?;
            }
            ctx.xml.push_str(package::SLIDE_TAIL);
            let n = i + 1;
            if let Some(note) = notes[i] {
                notes_n += 1;
                let part = format!("ppt/notesSlides/notesSlide{notes_n}.xml");
                self.part(&part, &package::notes_slide(note))?;
                self.part(
                    &format!("ppt/notesSlides/_rels/notesSlide{notes_n}.xml.rels"),
                    &package::notes_slide_rels(n),
                )?;
                self.overrides.push((format!("/{part}"), package::CT_NOTES));
                ctx.rel(
                    "notesSlide",
                    format!("../notesSlides/notesSlide{notes_n}.xml"),
                );
            }
            self.part(&format!("ppt/slides/slide{n}.xml"), &ctx.xml)?;
            self.part(
                &format!("ppt/slides/_rels/slide{n}.xml.rels"),
                &package::rels(&ctx.rels),
            )?;
            self.overrides
                .push((format!("/ppt/slides/slide{n}.xml"), package::CT_SLIDE));
        }

        let (pres, pres_rels) = package::presentation(deck.slides.len(), has_notes);
        self.part("ppt/presentation.xml", &pres)?;
        self.part("ppt/_rels/presentation.xml.rels", &pres_rels)?;
        self.part(
            "ppt/slideMasters/slideMaster1.xml",
            &package::slide_master(),
        )?;
        self.part(
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            &package::slide_master_rels(),
        )?;
        self.part(
            "ppt/slideLayouts/slideLayout1.xml",
            &package::slide_layout(),
        )?;
        self.part(
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            &package::slide_layout_rels(),
        )?;
        self.part("ppt/theme/theme1.xml", &package::theme("Presenton"))?;
        if has_notes {
            self.part(
                "ppt/notesMasters/notesMaster1.xml",
                &package::notes_master(),
            )?;
            self.part(
                "ppt/notesMasters/_rels/notesMaster1.xml.rels",
                &package::notes_master_rels(),
            )?;
            self.part("ppt/theme/theme2.xml", &package::theme("Presenton Notes"))?;
            self.overrides.push((
                "/ppt/notesMasters/notesMaster1.xml".into(),
                "application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml",
            ));
            self.overrides.push((
                "/ppt/theme/theme2.xml".into(),
                "application/vnd.openxmlformats-officedocument.theme+xml",
            ));
        }
        self.part("ppt/presProps.xml", &package::pres_props())?;
        self.part("ppt/viewProps.xml", &package::view_props())?;
        self.part("ppt/tableStyles.xml", &package::table_styles())?;
        let title = deck.name.clone().unwrap_or_default();
        self.part(
            "docProps/core.xml",
            &package::core_props(&title, &self.author),
        )?;
        self.part(
            "docProps/app.xml",
            &package::app_props(deck.slides.len(), notes_n),
        )?;
        self.part("_rels/.rels", &package::root_rels())?;
        let ct = package::content_types(&self.overrides);
        self.part("[Content_Types].xml", &ct)?;
        Ok(self.zip.finish()?)
    }

    fn shape(&mut self, ctx: &mut SlideCtx, shape: &Shape) -> Result<(), Error> {
        match shape {
            Shape::TextBox(t) => {
                self.text_box(ctx, t);
                Ok(())
            }
            Shape::AutoShape(a) => {
                self.auto_shape(ctx, a);
                Ok(())
            }
            Shape::Connector(c) => {
                self.connector(ctx, c);
                Ok(())
            }
            Shape::Table(t) => {
                self.table(ctx, t);
                Ok(())
            }
            Shape::Chart(c) => self.chart(ctx, c),
            Shape::Picture(p) => self.picture(ctx, p),
        }
    }

    /// Name for a text box / auto shape / icon: `Shape N`, or a shadow / outline name.
    fn sp_name(&mut self, shadow: bool, outline: bool) -> String {
        let n = self.names.sp;
        self.names.sp += 1;
        if shadow {
            self.names.shadow += 1;
            format!("Presenton Shadow Shape {}", self.names.shadow)
        } else if outline {
            self.names.vector += 1;
            format!("Presenton Outline Shape {}", self.names.vector)
        } else {
            format!("Shape {n}")
        }
    }

    fn sp_open(ctx: &mut SlideCtx, name: &str, text_box: bool) {
        let id = ctx.id();
        let _ = write!(
            ctx.xml,
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{}"/><p:cNvSpPr{}/><p:nvPr/></p:nvSpPr><p:spPr>"#,
            esc(name),
            if text_box { r#" txBox="1""# } else { "" }
        );
    }

    fn text_box(&mut self, ctx: &mut SlideCtx, t: &TextBox) {
        let name = self.sp_name(
            t.shadow.is_some(),
            dml::stroke_is_translucent(t.stroke.as_ref()),
        );
        Self::sp_open(ctx, &name, true);
        let p = t.position;
        dml::xfrm(
            &mut ctx.xml,
            "a:xfrm",
            p.left,
            p.top,
            p.width,
            p.height,
            t.rotation,
        );
        ctx.xml
            .push_str(r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#);
        dml::fill(&mut ctx.xml, t.fill.as_ref());
        if let Some(s) = &t.stroke {
            dml::line(&mut ctx.xml, s);
        }
        if let Some(s) = &t.shadow {
            dml::shadow(&mut ctx.xml, s);
        }
        ctx.xml.push_str("</p:spPr>");
        text::shape_body(
            &mut ctx.xml,
            &t.paragraphs,
            t.text_wrap.unwrap_or(true),
            t.vertical_alignment.as_ref(),
            t.margin.as_ref(),
        );
        ctx.xml.push_str("</p:sp>");
    }

    fn auto_shape(&mut self, ctx: &mut SlideCtx, a: &AutoShape) {
        let name = self.sp_name(
            a.shadow.is_some(),
            dml::stroke_is_translucent(a.stroke.as_ref()),
        );
        Self::sp_open(ctx, &name, false);
        let p = a.position;
        dml::xfrm(
            &mut ctx.xml,
            "a:xfrm",
            p.left,
            p.top,
            p.width,
            p.height,
            a.rotation,
        );
        match a.corner_radii.filter(|r| {
            r.iter().any(|v| *v > 0.0) && r.iter().any(|v| (v - r[0]).abs() > f64::EPSILON)
        }) {
            Some(r) => corner_geometry(&mut ctx.xml, p.width, p.height, r),
            None => preset_geometry(&mut ctx.xml, a),
        }
        dml::fill(&mut ctx.xml, a.fill.as_ref());
        if let Some(s) = &a.stroke {
            dml::line(&mut ctx.xml, s);
        }
        if let Some(s) = &a.shadow {
            dml::shadow(&mut ctx.xml, s);
        }
        ctx.xml.push_str("</p:spPr>");
        match &a.paragraphs {
            Some(ps) => text::shape_body(
                &mut ctx.xml,
                ps,
                a.text_wrap.unwrap_or(true),
                a.vertical_alignment.as_ref(),
                a.margin.as_ref(),
            ),
            None => ctx
                .xml
                .push_str("<p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody>"),
        }
        ctx.xml.push_str("</p:sp>");
    }

    fn connector(&mut self, ctx: &mut SlideCtx, c: &Connector) {
        let n = self.names.cxn;
        self.names.cxn += 1;
        let translucent = c.opacity.unwrap_or(1.0) * dml::parse_color(&c.color).alpha < 1.0;
        let name = if translucent {
            self.names.vector += 1;
            format!("Presenton Outline Shape {}", self.names.vector)
        } else {
            format!("Connector {n}")
        };
        let id = ctx.id();
        let _ = write!(
            ctx.xml,
            r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr>"#
        );
        let p = c.position;
        // Rotation is not applied (reference behaviour; see the field map).
        dml::xfrm(
            &mut ctx.xml,
            "a:xfrm",
            p.left,
            p.top,
            p.width,
            p.height,
            None,
        );
        let _ = write!(
            ctx.xml,
            r#"<a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="{}">"#,
            emu(c.thickness.max(0.0))
        );
        dml::solid_fill(&mut ctx.xml, &c.color, c.opacity);
        ctx.xml.push_str("</a:ln></p:spPr></p:cxnSp>");
    }

    fn table(&mut self, ctx: &mut SlideCtx, t: &Table) {
        let name = format!("Table {}", 1024 + self.names.table);
        self.names.table += 1;
        let (rows, cols) = (
            t.rows
                .max(t.cells.iter().map(|c| c.row + 1).max().unwrap_or(0)),
            t.cols
                .max(t.cells.iter().map(|c| c.col + 1).max().unwrap_or(0)),
        );
        if rows == 0 || cols == 0 {
            return;
        }
        let id = ctx.id();
        let _ = write!(
            ctx.xml,
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="{name}"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>"#
        );
        let p = t.position;
        dml::xfrm(
            &mut ctx.xml,
            "p:xfrm",
            p.left,
            p.top,
            p.width,
            p.height,
            None,
        );
        ctx.xml.push_str(r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid>"#);
        #[allow(clippy::cast_precision_loss)]
        let default_w = p.width / cols as f64;
        for c in 0..cols {
            let w = t
                .col_widths
                .as_ref()
                .filter(|w| w.len() == cols)
                .map_or(default_w, |w| w[c]);
            let _ = write!(ctx.xml, r#"<a:gridCol w="{}"/>"#, emu(w.max(0.0)));
        }
        ctx.xml.push_str("</a:tblGrid>");
        // Origin cells and the cells their spans cover.
        let mut origin: HashMap<(usize, usize), usize> = HashMap::new();
        let mut covered: HashMap<(usize, usize), (bool, bool)> = HashMap::new();
        for (i, c) in t.cells.iter().enumerate() {
            origin.entry((c.row, c.col)).or_insert(i);
        }
        for c in &t.cells {
            let (rs, cs) = (
                c.row_span.unwrap_or(1).max(1),
                c.col_span.unwrap_or(1).max(1),
            );
            for r in c.row..(c.row + rs).min(rows) {
                for k in c.col..(c.col + cs).min(cols) {
                    if (r, k) != (c.row, c.col) {
                        covered.insert((r, k), (k > c.col, r > c.row));
                    }
                }
            }
        }
        for r in 0..rows {
            let h = t
                .row_heights
                .as_ref()
                .and_then(|h| h.get(r))
                .copied()
                .unwrap_or(0.0);
            let _ = write!(ctx.xml, r#"<a:tr h="{}">"#, emu(h.max(0.0)));
            for k in 0..cols {
                let merge = covered.get(&(r, k)).copied();
                if let Some(cell) = origin
                    .get(&(r, k))
                    .filter(|_| merge.is_none())
                    .map(|i| &t.cells[*i])
                {
                    ctx.xml.push_str("<a:tc");
                    let (rs, cs) = (
                        cell.row_span.unwrap_or(1).clamp(1, rows - r),
                        cell.col_span.unwrap_or(1).clamp(1, cols - k),
                    );
                    if cs > 1 {
                        let _ = write!(ctx.xml, r#" gridSpan="{cs}""#);
                    }
                    if rs > 1 {
                        let _ = write!(ctx.xml, r#" rowSpan="{rs}""#);
                    }
                    ctx.xml.push_str("><a:txBody><a:bodyPr");
                    text::insets(&mut ctx.xml, cell.margin.as_ref());
                    ctx.xml.push_str("/><a:lstStyle/>");
                    text::paragraphs_xml(&mut ctx.xml, &cell.paragraphs);
                    let m = cell.margin.unwrap_or_default();
                    let _ = write!(
                        ctx.xml,
                        r#"</a:txBody><a:tcPr marL="{}" marR="{}" marT="{}" marB="{}" anchor="{}">"#,
                        emu(m.left.max(0.0)),
                        emu(m.right.max(0.0)),
                        emu(m.top.max(0.0)),
                        emu(m.bottom.max(0.0)),
                        text::anchor(cell.vertical_alignment.as_ref())
                    );
                    let b = cell.borders.as_ref();
                    for (tag, side) in [
                        ("lnL", b.and_then(|b| b.left.as_ref())),
                        ("lnR", b.and_then(|b| b.right.as_ref())),
                        ("lnT", b.and_then(|b| b.top.as_ref())),
                        ("lnB", b.and_then(|b| b.bottom.as_ref())),
                    ] {
                        match side.filter(|s| s.thickness.unwrap_or(1.0) > 0.0) {
                            Some(s) => {
                                let _ = write!(
                                    ctx.xml,
                                    r#"<a:{tag} w="{}">"#,
                                    emu(s.thickness.unwrap_or(1.0))
                                );
                                dml::solid_fill(
                                    &mut ctx.xml,
                                    s.color.as_deref().unwrap_or("#000000"),
                                    s.opacity,
                                );
                                let _ = write!(ctx.xml, "</a:{tag}>");
                            }
                            None => {
                                let _ = write!(ctx.xml, "<a:{tag}><a:noFill/></a:{tag}>");
                            }
                        }
                    }
                    dml::fill(&mut ctx.xml, cell.fill.as_ref().map(solid_only).as_ref());
                    ctx.xml.push_str("</a:tcPr></a:tc>");
                } else {
                    ctx.xml.push_str("<a:tc");
                    if let Some((h_merge, v_merge)) = merge {
                        if h_merge {
                            ctx.xml.push_str(r#" hMerge="1""#);
                        }
                        if v_merge {
                            ctx.xml.push_str(r#" vMerge="1""#);
                        }
                    }
                    ctx.xml.push_str(
                        r#"><a:txBody><a:bodyPr tIns="0" bIns="0" lIns="0" rIns="0"/><a:lstStyle/><a:p><a:endParaRPr lang="en-US"/></a:p></a:txBody><a:tcPr><a:lnL><a:noFill/></a:lnL><a:lnR><a:noFill/></a:lnR><a:lnT><a:noFill/></a:lnT><a:lnB><a:noFill/></a:lnB><a:noFill/></a:tcPr></a:tc>"#,
                    );
                }
            }
            ctx.xml.push_str("</a:tr>");
        }
        ctx.xml
            .push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
    }

    fn chart(&mut self, ctx: &mut SlideCtx, c: &Chart) -> Result<(), Error> {
        let k = self.names.chart + 1;
        let name = format!("Chart {}", 2048 + self.names.chart);
        self.names.chart += 1;
        let part = format!("ppt/charts/chart{k}.xml");
        self.part(&part, &crate::chart::chart_xml(c))?;
        let book = format!("Microsoft_Excel_Worksheet{k}.xlsx");
        self.zip
            .start_file(format!("ppt/embeddings/{book}"), stored_opts())?;
        self.zip.write_all(&crate::chart::workbook(c)?)?;
        self.part(
            &format!("ppt/charts/_rels/chart{k}.xml.rels"),
            &package::rels(&[(
                "rId1".into(),
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/package",
                format!("../embeddings/{book}"),
            )]),
        )?;
        self.overrides.push((format!("/{part}"), package::CT_CHART));
        let rid = ctx.rel("chart", format!("../charts/chart{k}.xml"));
        let id = ctx.id();
        let _ = write!(
            ctx.xml,
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="{name}"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>"#
        );
        let p = c.position;
        dml::xfrm(
            &mut ctx.xml,
            "p:xfrm",
            p.left,
            p.top,
            p.width,
            p.height,
            None,
        );
        let _ = write!(
            ctx.xml,
            r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="{rid}"/></a:graphicData></a:graphic></p:graphicFrame>"#
        );
        Ok(())
    }

    fn picture(&mut self, ctx: &mut SlideCtx, p: &PictureBox) -> Result<(), Error> {
        let Some(path) = (self.resolve)(&p.picture) else {
            return Ok(());
        };
        let Ok(file) = File::open(&path) else {
            return Ok(());
        };
        let mut reader = BufReader::new(file);
        let mut head = [0u8; 512];
        let n = read_up_to(&mut reader, &mut head)?;
        let head = &head[..n];
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        if ext.as_deref() == Some("svg") || looks_like_svg(head) {
            return self.svg_picture(ctx, p, &path);
        }
        let Ok(kind) = imagesize::image_type(head) else {
            return Ok(());
        };
        let media_ext = match kind {
            imagesize::ImageType::Png => "png",
            imagesize::ImageType::Jpeg => {
                if ext.as_deref() == Some("jpeg") {
                    "jpeg"
                } else {
                    "jpg"
                }
            }
            imagesize::ImageType::Gif => "gif",
            imagesize::ImageType::Bmp => "bmp",
            imagesize::ImageType::Tiff => "tiff",
            _ => return Ok(()),
        };
        reader.rewind()?;
        let Ok(size) = imagesize::reader_size(&mut reader) else {
            return Ok(());
        };
        #[allow(clippy::cast_precision_loss)]
        let (iw, ih) = (size.width as f64, size.height as f64);
        if iw <= 0.0 || ih <= 0.0 {
            return Ok(());
        }
        let fit = match p.object_fit.as_ref().and_then(|f| f.fit.as_deref()) {
            Some("contain") => Fit::Contain,
            Some("fill" | "none" | "scale-down") => Fit::Fill,
            _ => Fit::Cover,
        };
        let (fx, fy) = object_position(p.object_fit.as_ref().and_then(|f| f.position.as_deref()));
        if needs_raster(p) && matches!(kind, imagesize::ImageType::Png | imagesize::ImageType::Jpeg)
        {
            reader.rewind()?;
            if let Some(img) = read_limited(&mut reader)?.and_then(|b| raster::decode(&b)) {
                return self.raster_picture(ctx, p, &img, fit);
            }
        }

        self.names.image += 1;
        let k = self.names.image;
        let media = if let Some(m) = self.media.get(&path) {
            m.clone()
        } else {
            let m = format!("Presenton_Native_Image_{k}.{media_ext}");
            reader.rewind()?;
            self.zip
                .start_file(format!("ppt/media/{m}"), stored_opts())?;
            std::io::copy(&mut reader, &mut self.zip)?;
            self.media.insert(path.clone(), m.clone());
            m
        };
        let rid = ctx.rel("image", format!("../media/{media}"));
        let pos = p.position;
        let (mut x, mut y, mut w, mut h) = (pos.left, pos.top, pos.width, pos.height);
        let mut src_rect = String::new();
        if w > 0.0 && h > 0.0 {
            let (box_ar, img_ar) = (w / h, iw / ih);
            match fit {
                Fit::Cover => {
                    // The excess is cropped as `object-position` places the image.
                    if img_ar > box_ar {
                        let excess = 1.0 - box_ar / img_ar;
                        if int(excess / 2.0 * 100_000.0) > 0 {
                            let (l, r) = (int(fx * excess * 100_000.0), int((1.0 - fx) * excess * 100_000.0));
                            let _ = write!(src_rect, r#"<a:srcRect l="{l}" r="{r}"/>"#);
                        }
                    } else {
                        let excess = 1.0 - img_ar / box_ar;
                        if int(excess / 2.0 * 100_000.0) > 0 {
                            let (t, b) = (int(fy * excess * 100_000.0), int((1.0 - fy) * excess * 100_000.0));
                            let _ = write!(src_rect, r#"<a:srcRect t="{t}" b="{b}"/>"#);
                        }
                    }
                }
                Fit::Contain => {
                    if img_ar > box_ar {
                        let nh = w / img_ar;
                        y += (h - nh) * fy;
                        h = nh;
                    } else {
                        let nw = h * img_ar;
                        x += (w - nw) * fx;
                        w = nw;
                    }
                }
                Fit::Fill => {}
            }
        }
        Self::pic_xml(
            ctx,
            &format!("Presenton Native Image {k}"),
            &format!(r#"<a:blip r:embed="{rid}"/>{src_rect}"#),
            (x, y, w, h),
        );
        Ok(())
    }

    fn pic_xml(ctx: &mut SlideCtx, name: &str, blip: &str, (x, y, w, h): (f64, f64, f64, f64)) {
        let id = ctx.id();
        let _ = write!(
            ctx.xml,
            r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="{name}" descr=""/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill>{blip}<a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>"#
        );
        dml::xfrm(&mut ctx.xml, "a:xfrm", x, y, w, h, None);
        ctx.xml
            .push_str(r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#);
    }

    fn raster_picture(
        &mut self,
        ctx: &mut SlideCtx,
        p: &PictureBox,
        img: &raster::Rgba,
        fit: Fit,
    ) -> Result<(), Error> {
        let pos = p.position;
        let scale = (2.0f64)
            .min(MAX_RASTER_SIDE / pos.width.max(1.0))
            .min(MAX_RASTER_SIDE / pos.height.max(1.0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (cw, ch) = (
            (pos.width * scale).round().max(1.0) as usize,
            (pos.height * scale).round().max(1.0) as usize,
        );
        let radii = match p.border_radius.as_deref() {
            Some([r]) => [*r; 4],
            Some([a, b, c, d, ..]) => [*a, *b, *c, *d],
            _ => [0.0; 4],
        }
        .map(|r| r.max(0.0) * scale);
        let fx = Effects {
            opacity: p.opacity.unwrap_or(1.0),
            invert: p.invert == Some(true),
            brightness: p.brightness.unwrap_or(1.0),
            radii,
            stroke: p.stroke.as_ref().map(|s| {
                (
                    s.color.clone(),
                    s.opacity.unwrap_or(1.0),
                    s.thickness.max(0.0) * scale,
                )
            }),
        };
        let out = raster::render(img, cw, ch, fit, &fx);
        self.names.image += 1;
        let k = self.names.image;
        let media = format!("Presenton_Raster_Image_{k}.png");
        self.zip
            .start_file(format!("ppt/media/{media}"), stored_opts())?;
        raster::encode_png(&out, &mut self.zip)?;
        let rid = ctx.rel("image", format!("../media/{media}"));
        Self::pic_xml(
            ctx,
            &format!("Presenton Raster Image {k}"),
            &format!(r#"<a:blip r:embed="{rid}"/>"#),
            (pos.left, pos.top, pos.width, pos.height),
        );
        Ok(())
    }

    fn svg_picture(
        &mut self,
        ctx: &mut SlideCtx,
        p: &PictureBox,
        path: &Path,
    ) -> Result<(), Error> {
        let Ok(file) = File::open(path) else {
            return Ok(());
        };
        let Some(bytes) = read_limited(&mut BufReader::new(file))? else {
            return Ok(());
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(());
        };
        let color = p.picture.svg_color.as_deref();
        let pos = p.position;
        if let Some(icon) = svg::convert(&text, color) {
            // Contain the viewBox in the box, centred.
            let (bw, bh) = (pos.width.max(0.0), pos.height.max(0.0));
            let ar = icon.view_w / icon.view_h;
            let (w, h) = if icon.stretch {
                (bw, bh)
            } else if bw / bh.max(1e-9) > ar {
                (bh * ar, bh)
            } else {
                (bw, bw / ar)
            };
            let (x, y) = (pos.left + (bw - w) / 2.0, pos.top + (bh - h) / 2.0);
            self.names.sp += 1;
            self.names.vector += 1;
            let name = format!("Presenton Native Icon {}", self.names.vector);
            Self::sp_open(ctx, &name, false);
            dml::xfrm(&mut ctx.xml, "a:xfrm", x, y, w, h, p.rotation);
            let _ = write!(
                ctx.xml,
                "<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l=\"0\" t=\"0\" r=\"r\" b=\"b\"/><a:pathLst>{}</a:pathLst></a:custGeom>",
                icon.paths_xml
            );
            match &icon.fill {
                Some(f) => dml::solid_fill(&mut ctx.xml, &format!("#{f}"), Some(icon.fill_alpha)),
                None => ctx.xml.push_str("<a:noFill/>"),
            }
            if let Some((c, sw)) = &icon.stroke {
                let width = sw / icon.view_w * w;
                let cap = icon.cap.or(icon.round_cap.then_some("rnd"));
                let _ = write!(
                    ctx.xml,
                    r#"<a:ln w="{}"{}>"#,
                    emu(width),
                    cap.map(|c| format!(r#" cap="{c}""#)).unwrap_or_default()
                );
                dml::solid_fill(&mut ctx.xml, &format!("#{c}"), Some(icon.stroke_alpha));
                ctx.xml.push_str("<a:round/></a:ln>");
            }
            ctx.xml
                .push_str("</p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp>");
            return Ok(());
        }
        // Not convertible: embed the (recoloured) SVG as an image.
        self.names.image += 1;
        let k = self.names.image;
        let media = format!("Presenton_Native_SVG_Image_{k}.svg");
        self.zip
            .start_file(format!("ppt/media/{media}"), xml_opts())?;
        self.zip.write_all(svg::recolor(&text, color).as_bytes())?;
        let rid = ctx.rel("image", format!("../media/{media}"));
        let blip = format!(
            r#"<a:blip><a:extLst><a:ext uri="{{96DAC541-7B7A-43D3-8B79-37D633B846F1}}"><asvg:svgBlip xmlns:asvg="http://schemas.microsoft.com/office/drawing/2016/SVG/main" r:embed="{rid}"/></a:ext></a:extLst></a:blip>"#
        );
        Self::pic_xml(
            ctx,
            &format!("Presenton Native SVG Image {k}"),
            &blip,
            (pos.left, pos.top, pos.width, pos.height),
        );
        Ok(())
    }
}

/// Table cells only take solid fills.
fn solid_only(f: &Fill) -> Fill {
    Fill {
        color: f.color.clone(),
        opacity: f.opacity,
        gradient: None,
    }
}

/// Whether a picture takes the raster path (effects baked into a PNG).
fn needs_raster(p: &PictureBox) -> bool {
    p.border_radius
        .as_ref()
        .is_some_and(|r| r.iter().any(|v| *v > 0.0))
        || p.opacity.is_some_and(|o| o < 1.0)
        || p.invert == Some(true)
        || p.brightness.is_some_and(|b| (b - 1.0).abs() > f64::EPSILON)
        || p.stroke.as_ref().is_some_and(|s| s.thickness > 0.0)
        || p.shadow.is_some()
        || p.clip_path
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty() && c.trim() != "none")
        || p.rotation.is_some_and(|r| r.rem_euclid(360.0) != 0.0)
}

/// `object-position` as fractions of the free space (keywords and
/// percentages; anything else is centred).
fn object_position(v: Option<&str>) -> (f64, f64) {
    let Some(v) = v else { return (0.5, 0.5) };
    let frac = |t: &str| match t {
        "left" | "top" => Some(0.0),
        "center" => Some(0.5),
        "right" | "bottom" => Some(1.0),
        _ => t.strip_suffix('%').and_then(|n| n.trim().parse::<f64>().ok()).map(|p| p / 100.0),
    };
    let parts: Vec<&str> = v.split_whitespace().collect();
    match parts.as_slice() {
        [a] => match *a {
            "top" | "bottom" => (0.5, frac(a).unwrap_or(0.5)),
            _ => (frac(a).unwrap_or(0.5), 0.5),
        },
        [a, b, ..] => {
            let (a, b) = if matches!(*a, "top" | "bottom") || matches!(*b, "left" | "right") { (b, a) } else { (a, b) };
            (frac(a).unwrap_or(0.5), frac(b).unwrap_or(0.5))
        }
        [] => (0.5, 0.5),
    }
}

fn looks_like_svg(head: &[u8]) -> bool {
    let s = String::from_utf8_lossy(head);
    let s = s.trim_start_matches('\u{feff}').trim_start();
    s.starts_with("<svg") || (s.starts_with("<?xml") && s.contains("<svg"))
}

fn read_up_to<R: Read>(r: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

fn read_limited<R: Read>(r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    r.take(MAX_DECODE_BYTES + 1).read_to_end(&mut buf)?;
    Ok((buf.len() as u64 <= MAX_DECODE_BYTES).then_some(buf))
}

/// `a:prstGeom` for an auto shape's numeric `type` (the MSO shape enum):
/// 5 is a rounded rectangle whose `adj` comes from `border_radius`, 9 an
/// ellipse; every other value is a rectangle.
fn preset_geometry(out: &mut String, a: &AutoShape) {
    let kind = a.kind.as_ref().and_then(serde_json::Value::as_f64).map(int);
    match kind {
        Some(5) => {
            let p = a.position;
            match a.border_radius {
                Some(r) => {
                    let min = p.width.min(p.height);
                    let adj = if min > 0.0 { int(r / min * 100_000.0).clamp(0, 50_000) } else { 0 };
                    let _ = write!(
                        out,
                        r#"<a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val {adj}"/></a:avLst></a:prstGeom>"#
                    );
                }
                None => out.push_str(r#"<a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom>"#),
            }
        }
        Some(9) => out.push_str(r#"<a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>"#),
        _ => out.push_str(r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#),
    }
}

/// `a:custGeom` for a rectangle with per-corner radii (top-left, top-right,
/// bottom-right, bottom-left), in a path of 100 units per px.
fn corner_geometry(out: &mut String, w: f64, h: f64, r: [f64; 4]) {
    const KAPPA: f64 = 0.552_284_749_8;
    let (pw, ph) = (int(w.max(0.0) * 100.0), int(h.max(0.0) * 100.0));
    let max = (pw.min(ph) / 2).max(0);
    let [tl, tr, br, bl] = r.map(|v| int(v.max(0.0) * 100.0).min(max));
    #[allow(clippy::cast_precision_loss)]
    let k = |v: i64| int(v as f64 * (1.0 - KAPPA));
    let mut s = String::new();
    let pt = |s: &mut String, x: i64, y: i64| {
        let _ = write!(s, r#"<a:pt x="{x}" y="{y}"/>"#);
    };
    s.push_str("<a:moveTo>");
    pt(&mut s, tl, 0);
    s.push_str("</a:moveTo><a:lnTo>");
    pt(&mut s, pw - tr, 0);
    s.push_str("</a:lnTo>");
    if tr > 0 {
        s.push_str("<a:cubicBezTo>");
        pt(&mut s, pw - k(tr), 0);
        pt(&mut s, pw, k(tr));
        pt(&mut s, pw, tr);
        s.push_str("</a:cubicBezTo>");
    }
    s.push_str("<a:lnTo>");
    pt(&mut s, pw, ph - br);
    s.push_str("</a:lnTo>");
    if br > 0 {
        s.push_str("<a:cubicBezTo>");
        pt(&mut s, pw, ph - k(br));
        pt(&mut s, pw - k(br), ph);
        pt(&mut s, pw - br, ph);
        s.push_str("</a:cubicBezTo>");
    }
    s.push_str("<a:lnTo>");
    pt(&mut s, bl, ph);
    s.push_str("</a:lnTo>");
    if bl > 0 {
        s.push_str("<a:cubicBezTo>");
        pt(&mut s, k(bl), ph);
        pt(&mut s, 0, ph - k(bl));
        pt(&mut s, 0, ph - bl);
        s.push_str("</a:cubicBezTo>");
    }
    s.push_str("<a:lnTo>");
    pt(&mut s, 0, tl);
    s.push_str("</a:lnTo>");
    if tl > 0 {
        s.push_str("<a:cubicBezTo>");
        pt(&mut s, 0, k(tl));
        pt(&mut s, k(tl), 0);
        pt(&mut s, tl, 0);
        s.push_str("</a:cubicBezTo>");
    }
    s.push_str("<a:close/>");
    let _ = write!(
        out,
        r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst><a:path w="{pw}" h="{ph}">{s}</a:path></a:pathLst></a:custGeom>"#
    );
}
