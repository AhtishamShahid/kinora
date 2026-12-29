//! Native PPTX writer for Kinora's JSON presentation model.
//!
//! The input is the model export-core's `pptx-from-json` task accepts
//! ([`model::Presentation`]); the output is a `.pptx` package. The behaviour
//! is specified by `docs/pptx-field-map.md` and pinned by the probe goldens in
//! `goldens/pptx/probes`.
//!
//! ```no_run
//! let deck: kinora_pptx::Presentation = serde_json::from_str("{\"slides\":[{\"shapes\":[]}]}")?;
//! let file = std::fs::File::create("deck.pptx")?;
//! kinora_pptx::write(&deck, file)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

// Geometry and pixel code reads best with short coordinate names.
#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod chart;
mod dml;
pub mod model;
mod package;
pub mod percent;
pub mod raster;
pub mod reader;
mod slide;
mod svg;
mod text;

use std::io::{Seek, Write};
use std::path::PathBuf;

pub use model::{Presentation, Shape, Slide};

/// Writer errors. Missing or undecodable pictures are not errors: they are skipped.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error writing the package: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
}

/// Maps a picture source to a local file. Return `None` to skip the picture.
pub type PictureResolver = dyn Fn(&model::PictureSource) -> Option<PathBuf> + Send + Sync;

/// Writer options.
#[derive(Default)]
pub struct Options<'a> {
    /// `dc:creator` of the package; blank means `Kinora`.
    pub author: Option<&'a str>,
    /// Where picture files come from. The default reads local paths (and
    /// `file://` URLs) and skips network pictures (`is_network: true`):
    /// callers download those first and resolve them to the downloaded file.
    pub resolve_picture: Option<&'a PictureResolver>,
}

/// The default picture resolver: local paths only.
#[must_use]
pub fn resolve_local(p: &model::PictureSource) -> Option<PathBuf> {
    if p.is_network || p.path.is_empty() {
        return None;
    }
    let path = p.path.strip_prefix("file://").unwrap_or(&p.path);
    Some(PathBuf::from(path))
}

/// Write `deck` as a `.pptx` package with default options. Returns the writer.
pub fn write<W: Write + Seek>(deck: &Presentation, out: W) -> Result<W, Error> {
    write_with(deck, out, &Options::default())
}

/// Write `deck` as a `.pptx` package. Media is streamed into the archive as
/// it is met; only one slide's XML is held in memory at a time.
pub fn write_with<W: Write + Seek>(
    deck: &Presentation,
    out: W,
    options: &Options<'_>,
) -> Result<W, Error> {
    slide::Writer::new(out, options).write(deck)
}
