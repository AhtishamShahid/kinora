//! Export pipeline pieces shared by the browser and native paths:
//!
//! * [`snapshot`]: the `BoxSnapshot` schema and the in-browser walker
//!   ([`snapshot::SNAPSHOT_JS`]);
//! * [`mapper`]: `BoxSnapshot` → `kinora_pptx::Presentation`, following the
//!   rules in `docs/html-pptx-map.md`.

// Geometry code reads best with x/y/w/h-style names.
#![allow(clippy::many_single_char_names)]

pub mod emoji;
pub mod mapper;
pub mod math;
pub mod snapshot;
pub mod variations;
pub mod vertical;

pub use kinora_pptx::{percent, raster};
pub use mapper::{MapOptions, Mapped, RasterMode, RasterRequest, map_deck};
pub use snapshot::{DeckSnapshot, SlideSnapshot};
