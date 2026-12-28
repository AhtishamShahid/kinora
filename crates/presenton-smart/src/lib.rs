//! What a browser computes with JavaScript before layout, without a browser: Smart slides, and
//! the formulas of all slides ([`Formula`], with the KaTeX build the browser route uses).
//!
//! A Smart slide is model-written HTML with Tailwind classes and inline Chart.js scripts. This
//! crate runs the same vendored JavaScript the browser route loads (the Tailwind browser build,
//! Chart.js, chartjs-plugin-datalabels) in QuickJS and returns static data:
//!
//! * [`Response::css`]: the style sheet the Tailwind runtime would put into the page, byte for
//!   byte;
//! * per chart canvas the `ChartSnapshot` the in-page walker captures (for the native PPTX
//!   chart) plus the recorded canvas drawing (for PDF and images);
//! * per slide the attributes its scripts changed, and [`SlideResult::gaps`]: whatever the
//!   scripts needed that only a browser has. A slide with gaps belongs in the browser.
//!
//! The scripts are untrusted. They see no host objects, run under time, memory, stack and output
//! limits ([`Limits`]), and are meant to run in a short-lived child process: [`child::main`] is
//! that process, [`resolve`] the work itself.

mod assets;
pub mod child;
mod engine;
mod formulas;
mod measure;

use presenton_export::snapshot::ChartSnapshot;
use serde::{Deserialize, Serialize};

pub use assets::KATEX;
pub use engine::{resolve, resolve_measured};
pub use measure::Question;

/// One element or text of a slide, in document order. The first node of a slide is the element
/// the slide is mounted in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Node {
    Element {
        /// Index of the parent within the slide (`None` for the mount element).
        #[serde(rename = "p")]
        parent: Option<usize>,
        /// Lower-case tag name.
        #[serde(rename = "t")]
        tag: String,
        #[serde(rename = "a")]
        attrs: Vec<(String, String)>,
    },
    Text {
        #[serde(rename = "p")]
        parent: Option<usize>,
        #[serde(rename = "x")]
        text: String,
    },
}

/// The sources of the page's `text/tailwindcss` style sheets and the class names of its
/// elements, in document order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tailwind {
    pub styles: Vec<String>,
    pub classes: Vec<String>,
}

/// One Smart slide.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Slide {
    pub nodes: Vec<Node>,
    /// Inline scripts, in document order.
    pub scripts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub tailwind: Tailwind,
    pub slides: Vec<Slide>,
    #[serde(default)]
    pub formulas: Vec<Formula>,
}

/// LaTeX to be rendered as KaTeX's MathML.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Formula {
    pub latex: String,
    /// On a line of its own.
    pub display: bool,
}

/// Attributes scripts set on one node ([`Slide::nodes`] index).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub node: usize,
    pub attrs: Vec<(String, String)>,
}

/// A canvas with a chart.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Canvas {
    pub node: usize,
    pub width: f64,
    pub height: f64,
    pub chart: ChartSnapshot,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlideResult {
    pub changes: Vec<Change>,
    pub canvases: Vec<Canvas>,
    /// Why this slide needs the browser; empty when the result is complete.
    pub gaps: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub css: String,
    pub slides: Vec<SlideResult>,
    /// Markup of each formula, `None` where there is no result within the limits.
    #[serde(default)]
    pub formulas: Vec<Option<String>>,
}

/// Bounds on one [`resolve`] call.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The Tailwind build.
    pub tailwind_ms: u64,
    /// All of one slide's scripts.
    pub slide_ms: u64,
    /// All scripts of the deck.
    pub scripts_ms: u64,
    /// Heap of each JavaScript realm.
    pub memory: usize,
    /// Native stack scripts may use.
    pub stack: usize,
    /// Nodes of one deck, class names, script bytes.
    pub nodes: usize,
    pub classes: usize,
    pub script_bytes: usize,
    /// Recorded drawing numbers of one deck, and of one slide.
    pub drawing: usize,
    pub slide_drawing: usize,
    /// Bytes of one slide's result, and of the style sheet.
    pub output: usize,
    /// One formula, and all of the deck.
    pub formula_ms: u64,
    pub formulas_ms: u64,
    pub formula_memory: usize,
    /// Formulas of one deck, bytes of markup of one formula.
    pub formulas: usize,
    pub formula_output: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            tailwind_ms: 5_000,
            slide_ms: 1_000,
            scripts_ms: 5_000,
            memory: 64 << 20,
            stack: 1 << 20,
            nodes: 100_000,
            classes: 50_000,
            script_bytes: 4 << 20,
            drawing: 1_000_000,
            slide_drawing: 250_000,
            output: 8 << 20,
            formula_ms: 500,
            formulas_ms: 3_000,
            formula_memory: 32 << 20,
            formulas: 5_000,
            formula_output: 512 << 10,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Smart slides are too large to resolve natively: {0}")]
    TooLarge(&'static str),
    #[error("embedded JavaScript engine: {0}")]
    Engine(String),
    #[error("Tailwind CSS build failed: {0}")]
    Tailwind(String),
}
