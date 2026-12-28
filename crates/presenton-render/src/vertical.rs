//! Characters that stand upright in vertical text. The line is painted as a horizontal one
//! turned a quarter to the right; these are turned back in their place.

use presenton_export::vertical::{Stance, stance};
use tiny_skia::Transform;

use crate::paint::{Canvas, GlyphRun, Paint};
use crate::text::ShapedLine;

/// Glyphs of a line and how they are turned in it.
pub(crate) struct Piece {
    run: GlyphRun,
    turn: Option<Transform>,
}

impl From<GlyphRun> for Piece {
    fn from(run: GlyphRun) -> Self {
        Self { run, turn: None }
    }
}

impl Piece {
    fn turned(&self, canvas: &mut dyn Canvas, paint: &Paint, draw: impl FnOnce(&mut dyn Canvas, &Paint)) {
        let Some(turn) = self.turn else {
            return draw(canvas, paint);
        };
        canvas.push_transform(turn);
        let back = turn.invert().unwrap_or_default();
        draw(canvas, &crate::scene::transform_paint(paint, back));
        canvas.pop();
    }

    pub fn draw_glyphs(&self, canvas: &mut dyn Canvas, paint: &Paint) {
        self.turned(canvas, paint, |canvas, paint| canvas.draw_glyphs(&self.run, paint));
    }

    pub fn stroke(&self, canvas: &mut dyn Canvas, width: f32, paint: &Paint) {
        self.turned(canvas, paint, |canvas, paint| crate::strokes::stroke_glyphs(canvas, &self.run, width, paint));
    }

    /// Glyphs that are pictures only with `pictures`.
    pub fn draw(&self, canvas: &mut dyn Canvas, paint: &Paint, pictures: bool) {
        self.turned(canvas, paint, |canvas, paint| draw_run(canvas, &self.run, paint, pictures));
    }
}

/// The runs of `line`, which was shaped with the glyphs for vertical text (`plain` without
/// them): those that go with the line, and single glyphs with the transforms that put them
/// upright.
pub(crate) fn split(line: &ShapedLine, plain: &ShapedLine) -> Vec<Piece> {
    let same = |glyph: &crate::paint::PositionedGlyph, run: usize| {
        let there = plain.runs.get(run).into_iter().flat_map(|r| &r.glyphs);
        there.clone().any(|g| g.id == glyph.id && g.text == glyph.text)
    };
    let mut out = Vec::new();
    // The middle of the line, which upright characters are centred on.
    let middle = -(line.ascent - line.descent) / 2.0;
    for (k, run) in line.runs.iter().enumerate() {
        let mut rest = GlyphRun { glyphs: Vec::new(), ..run.clone() };
        let (up, _) = crate::chart::em_box(&run.font, run.size, (line.ascent, line.descent));
        for g in &run.glyphs {
            let c = run.text.get(g.text.clone()).and_then(|t| t.chars().next()).unwrap_or(' ');
            let stands = match stance(c) {
                Stance::Upright => true,
                Stance::Substituted => !same(g, k),
                Stance::Sideways => false,
            };
            if !stands {
                rest.glyphs.push(g.clone());
                continue;
            }
            let mut single = GlyphRun { glyphs: vec![g.clone()], ..run.clone() };
            single.glyphs[0].x = 0.0;
            single.glyphs[0].y = 0.0;
            // Characters narrower than the em are centred, too.
            let wide = g.advance.min(run.size);
            let turn = Transform::from_row(0.0, -1.0, 1.0, 0.0, g.x + up, middle + wide / 2.0);
            out.push(Piece { run: single, turn: Some(turn) });
        }
        if !rest.glyphs.is_empty() {
            out.push(Piece::from(rest));
        }
    }
    out
}

fn draw_run(canvas: &mut dyn Canvas, run: &GlyphRun, paint: &Paint, pictures: bool) {
    match crate::effects::bitmap_glyphs(run) {
        Some(_) if !pictures => {}
        Some(images) => {
            for (img, [x, y, w, h]) in images {
                canvas.push_transform(Transform::from_translate(x, y));
                canvas.draw_image(&img, w, h);
                canvas.pop();
            }
        }
        None => canvas.draw_glyphs(run, paint),
    }
}
