//! Kinora slide scene.
//!
//! - [`html`]: exact port of upstream's Template V2 JSON→HTML renderer
//!   (`servers/nextjs/lib/template-v2-json-to-html.ts` and its dependencies) and the
//!   `/pdf-maker`-equivalent export deck document.
//! - [`layout`]: native (browser-free) layout of that document into the export `BoxSnapshot`.
//!
//! Pure library: no I/O, no server dependencies.

pub mod html;
pub mod layout;
pub mod upstream;
