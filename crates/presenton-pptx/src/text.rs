//! Text bodies: `a:bodyPr`, paragraphs and runs.

use std::fmt::Write as _;

use serde_json::Value;

use crate::dml::{emu, esc, grad_fill, int, solid_fill, srgb};
use crate::model::{Font, Paragraph, Spacing};

/// Paragraph alignment enum: 1 left, 2 center, 3 right, 4 justify; else left.
#[must_use]
pub fn alignment(v: Option<&Value>) -> &'static str {
    match v.and_then(Value::as_f64).map(int) {
        Some(2) => "ctr",
        Some(3) => "r",
        Some(4) => "just",
        _ => "l",
    }
}

/// Vertical alignment enum: 2 top, 3 middle, 4 bottom; else top.
#[must_use]
pub fn anchor(v: Option<&Value>) -> &'static str {
    match v.and_then(Value::as_f64).map(int) {
        Some(3) => "ctr",
        Some(4) => "b",
        _ => "t",
    }
}

/// Insets as `tIns/bIns/lIns/rIns` attributes.
pub fn insets(out: &mut String, m: Option<&Spacing>) {
    let m = m.copied().unwrap_or_default();
    let _ = write!(
        out,
        r#" tIns="{}" bIns="{}" lIns="{}" rIns="{}""#,
        emu(m.top.max(0.0)),
        emu(m.bottom.max(0.0)),
        emu(m.left.max(0.0)),
        emu(m.right.max(0.0))
    );
}

/// A shape's `p:txBody` with a full `bodyPr` (anchor, wrap, insets, autofit).
pub fn shape_body(
    out: &mut String,
    paragraphs: &[Paragraph],
    wrap: bool,
    vertical: Option<&Value>,
    margin: Option<&Spacing>,
) {
    let _ = write!(
        out,
        r#"<p:txBody><a:bodyPr anchor="{}" wrap="{}""#,
        anchor(vertical),
        if wrap { "square" } else { "none" }
    );
    insets(out, margin);
    out.push_str("><a:normAutofit/></a:bodyPr><a:lstStyle/>");
    paragraphs_xml(out, paragraphs);
    out.push_str("</p:txBody>");
}

/// Paragraphs, or a single empty `a:p` when there are none.
pub fn paragraphs_xml(out: &mut String, paragraphs: &[Paragraph]) {
    if paragraphs.is_empty() {
        out.push_str("<a:p/>");
    }
    for p in paragraphs {
        paragraph(out, p);
    }
}

fn paragraph(out: &mut String, p: &Paragraph) {
    let level = p.level.map_or(0, int).clamp(0, 8);
    let _ = write!(
        out,
        r#"<a:p><a:pPr algn="{}""#,
        alignment(p.alignment.as_ref())
    );
    // pptx-from-json writes `lvl` whenever `level` is given, 0 included.
    if p.level.is_some() {
        let _ = write!(out, r#" lvl="{level}""#);
    }
    if p.bullet.is_some() {
        let _ = write!(
            out,
            r#" marL="{}" indent="-247650""#,
            285_750 + level * 209_550
        );
    }
    out.push('>');
    if let Some(lh) = p.line_height.filter(|v| *v > 0.0) {
        let _ = write!(
            out,
            r#"<a:lnSpc><a:spcPts val="{}"/></a:lnSpc>"#,
            int(lh * 0.75 * 100.0)
        );
    }
    // Both spacings are written whenever `spacing` is given, zeros included.
    if let Some(s) = &p.spacing {
        if s.top >= 0.0 {
            let _ = write!(
                out,
                r#"<a:spcBef><a:spcPts val="{}"/></a:spcBef>"#,
                int(s.top * 0.75 * 100.0)
            );
        }
        if s.bottom >= 0.0 {
            let _ = write!(
                out,
                r#"<a:spcAft><a:spcPts val="{}"/></a:spcAft>"#,
                int(s.bottom * 0.75 * 100.0)
            );
        }
    }

    // Runs: `text_runs`, else `text` in the paragraph font.
    let runs: Vec<(&str, Option<&Font>, Option<f64>)> = match (&p.text_runs, &p.text) {
        (Some(rs), _) if !rs.is_empty() || p.text.is_none() => rs
            .iter()
            .map(|r| {
                (
                    r.text.as_str(),
                    r.font.as_ref().or(p.font.as_ref()),
                    r.letter_spacing.or(p.letter_spacing),
                )
            })
            .collect(),
        (_, Some(t)) => vec![(t.as_str(), p.font.as_ref(), p.letter_spacing)],
        _ => Vec::new(),
    };

    match &p.bullet {
        Some(b) => {
            out.push_str("<a:buClr>");
            let color = b
                .color
                .as_deref()
                .or_else(|| runs.iter().find_map(|r| r.1.map(|f| f.color.as_str())));
            srgb(out, color.unwrap_or("#000000"), None);
            out.push_str(r#"</a:buClr><a:buFont typeface="Arial" panose="020B0604020202020204" pitchFamily="34" charset="0"/>"#);
            if b.kind.as_deref() == Some("number") {
                let scheme = b
                    .format
                    .as_deref()
                    .filter(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_alphanumeric()));
                let _ = write!(
                    out,
                    r#"<a:buAutoNum type="{}"/>"#,
                    scheme.unwrap_or("arabicPeriod")
                );
            } else {
                let ch = b
                    .char
                    .as_deref()
                    .filter(|c| !c.is_empty())
                    .unwrap_or("\u{2022}");
                let _ = write!(out, r#"<a:buChar char="{}"/>"#, esc(ch));
            }
        }
        None => out.push_str("<a:buNone/>"),
    }
    out.push_str("</a:pPr>");

    if runs.is_empty() {
        out.push_str("<a:r><a:t></a:t></a:r>");
    }
    for (text, font, spacing) in runs {
        let mut rpr = String::new();
        if let Some(f) = font {
            run_props(&mut rpr, f, spacing);
        }
        // A newline is a line break (`a:br`) carrying the run's properties.
        for (i, piece) in text.split('\n').enumerate() {
            if i > 0 {
                let _ = write!(out, "<a:br>{rpr}</a:br>");
            }
            if piece.is_empty() && i > 0 {
                continue;
            }
            out.push_str("<a:r>");
            out.push_str(&rpr);
            let piece = piece.strip_suffix('\r').unwrap_or(piece);
            if piece.starts_with(char::is_whitespace) || piece.ends_with(char::is_whitespace) {
                let _ = write!(
                    out,
                    r#"<a:t xml:space="preserve">{}</a:t></a:r>"#,
                    esc(piece)
                );
            } else {
                let _ = write!(out, "<a:t>{}</a:t></a:r>", esc(piece));
            }
        }
    }
    out.push_str(r#"<a:endParaRPr lang="en-US"/></a:p>"#);
}

/// px → hundredths of a point is computed as `px * 0.75 * 100` (in that
/// order, as pptx-from-json does; it decides how halves round).
///
/// `a:rPr` for a font: size in pt, weight, style, decorations, letter spacing,
/// colour or gradient, and the typeface for Latin, East Asian and complex scripts.
pub fn run_props(out: &mut String, f: &Font, letter_spacing: Option<f64>) {
    let bold = f.font_weight.unwrap_or(400.0) >= 600.0;
    let _ = write!(
        out,
        r#"<a:rPr sz="{}" b="{}" i="{}""#,
        int(f.size.max(1.0) * 0.75 * 100.0).clamp(100, 400_000),
        u8::from(bold),
        u8::from(f.italic.unwrap_or(false))
    );
    if f.underline == Some(true) {
        out.push_str(r#" u="sng""#);
    }
    if f.strike == Some(true) {
        out.push_str(r#" strike="sngStrike""#);
    }
    if let Some(ls) = letter_spacing.filter(|v| *v != 0.0 && v.is_finite()) {
        let _ = write!(out, r#" spc="{}""#, int(ls * 0.75 * 100.0).clamp(-400_000, 400_000));
    }
    out.push('>');
    match &f.gradient {
        Some(g) if !g.stops.is_empty() => grad_fill(out, g, f.opacity.filter(|o| *o < 1.0)),
        _ => solid_fill(out, &f.color, f.opacity),
    }
    if f.underline == Some(true)
        && let Some(uc) = f.underline_color.as_deref()
    {
        out.push_str("<a:uFill>");
        solid_fill(out, uc, None);
        out.push_str("</a:uFill>");
    }
    if !f.name.is_empty() {
        let name = esc(&f.name);
        let _ = write!(
            out,
            r#"<a:latin typeface="{name}"/><a:ea typeface="{name}"/><a:cs typeface="{name}"/>"#
        );
    }
    out.push_str("</a:rPr>");
}
