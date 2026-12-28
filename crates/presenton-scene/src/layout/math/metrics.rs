//! The font measurements formulas are built with: constants of the MATH table, or what MathML
//! Core and Chromium use in fonts without one.

use read_fonts::TableProvider;
use read_fonts::tables::math::{Math, MathConstant};

use super::super::engine::{Engine, Lu, lu};
use super::super::font::Face;

/// Size of a script without a MATH table.
const SCRIPT: f32 = 0.71;

/// One element's first font at its size.
#[derive(Debug, Clone, Copy, Default)]
pub struct Metrics {
    pub face: Option<usize>,
    /// Computed font size, and the size the font is used at.
    pub font_size: f32,
    pub size: f32,
    pub x_height: f32,
    /// Default thickness of lines.
    pub rule: f32,
    has_table: bool,
}

pub fn table<'a>(face: &'a Face) -> Option<Math<'a>> {
    face.font()?.math().ok()
}

impl Metrics {
    pub fn of(e: &mut Engine<'_>, i: usize) -> Self {
        let Some(s) = &e.styles[i] else { return Self::default() };
        let (families, weight, italic, font_size, size) = (s.families(), s.font_weight(), s.italic(), s.font_size, s.used_size());
        let Some(&face) = e.fonts.stack(&families, weight, italic).first() else { return Self { font_size, size, ..Self::default() } };
        let font = &e.fonts.faces[face];
        Self { face: Some(face), font_size, size, x_height: font.metrics(size).x_height, rule: font.underline(size), has_table: table(font).is_some() }
    }

    /// Font size in whole pixels, as some of Chromium's fallbacks are computed: with integers.
    pub fn whole(&self) -> i64 {
        self.font_size.round() as i64
    }

    pub fn font<'e>(&self, e: &'e Engine<'_>) -> Option<&'e Face> {
        self.face.map(|f| &e.fonts.faces[f])
    }

    pub fn glyph(&self, e: &Engine<'_>, c: char) -> Option<u32> {
        self.font(e)?.glyph(c)
    }

    /// A constant of the MATH table in px, else `fallback`.
    pub fn constant(&self, e: &Engine<'_>, which: MathConstant, fallback: f32) -> f32 {
        if !self.has_table {
            return fallback;
        }
        let Some(font) = self.font(e) else { return fallback };
        let value = table(font).and_then(|t| Some(t.math_constants().ok()?.constant(which) as f32));
        let percent = matches!(which, MathConstant::RadicalDegreeBottomRaisePercent);
        value.map_or(fallback, |v| if percent { v / 100.0 } else { v * self.size / font.upem() })
    }

    pub fn length(&self, e: &Engine<'_>, which: MathConstant, fallback: f32) -> Lu {
        lu(self.constant(e, which, fallback))
    }

    /// Height of the axis fractions and operators are centred on.
    pub fn axis(&self, e: &Engine<'_>) -> Lu {
        self.length(e, MathConstant::AxisHeight, self.x_height / 2.0)
    }
}

/// Sizes of scripts and of scripts in scripts, from the MATH table.
pub fn script_sizes(face: &Face) -> Option<(f32, f32)> {
    let constants = table(face)?.math_constants().ok()?;
    let percent = |which, fallback: f32| match constants.constant(which) {
        0 => fallback,
        v => v as f32 / 100.0,
    };
    Some((percent(MathConstant::ScriptPercentScaleDown, SCRIPT), percent(MathConstant::ScriptScriptPercentScaleDown, SCRIPT * SCRIPT)))
}

/// `font-size: math`: what the font size is multiplied by as `math-depth` goes from `before` to
/// `after`. `sizes` are those of the inherited font, if it has a MATH table.
pub fn script_scale(before: i32, after: i32, sizes: Option<(f32, f32)>) -> f32 {
    let (low, high) = (before.min(after), before.max(after));
    let mut steps = high - low;
    let mut scale = 1.0;
    if let Some((script, second)) = sizes {
        if low <= 0 && high >= 2 {
            scale = second;
            steps -= 2;
        } else if low == 1 {
            scale = second / script;
            steps -= 1;
        } else if high == 1 {
            scale = script;
            steps -= 1;
        }
    }
    scale *= f64::from(SCRIPT).powi(steps) as f32;
    if after < before { 1.0 / scale } else { scale }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact products
mod tests {
    use super::script_scale;

    #[test]
    fn scripts_shrink_by_depth() {
        assert_eq!(script_scale(0, 1, None), 0.71);
        assert!((script_scale(0, 2, None) - 0.5041).abs() < 1e-6);
        assert!((script_scale(1, 0, None) - 1.0 / 0.71).abs() < 1e-6);
        let sizes = Some((0.7, 0.5));
        assert_eq!(script_scale(0, 1, sizes), 0.7);
        assert_eq!(script_scale(0, 2, sizes), 0.5);
        assert!((script_scale(1, 2, sizes) - 0.5 / 0.7).abs() < 1e-6);
        assert!((script_scale(0, 3, sizes) - 0.355).abs() < 1e-6);
        assert!(script_scale(i32::from(i16::MIN), i32::from(i16::MAX), None) >= 0.0);
    }
}
