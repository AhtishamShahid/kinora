//! The JavaScript this crate runs: the vendored libraries (gzipped, the same files the browser
//! route serves from `/vendor`) and the host code around them.

use std::io::Read as _;

use crate::Error;

pub const TAILWIND: &[u8] = include_bytes!("../js/vendor/tailwindcss-browser-4.3.3.js.gz");
pub const CHART: &[u8] = include_bytes!("../js/vendor/chart-4.5.1.umd.min.js.gz");
pub const DATALABELS: &[u8] = include_bytes!("../js/vendor/chartjs-plugin-datalabels-2.2.0.min.js.gz");

pub const KATEX: &[u8] = include_bytes!("../js/vendor/katex-0.18.10.min.js.gz");

pub const TAILWIND_HOST: &str = include_str!("../js/tailwind-host.js");
pub const INTL: &str = include_str!("../js/intl.js");
pub const DOM: &str = include_str!("../js/dom.js");
pub const CANVAS: &str = include_str!("../js/canvas.js");
pub const CHART_HOST: &str = include_str!("../js/chart-host.js");

/// Unpack one of the vendored libraries.
pub fn unpack(gz: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(gz.len() * 4);
    flate2::read::GzDecoder::new(gz).read_to_end(&mut out).map_err(|e| Error::Engine(e.to_string()))?;
    Ok(out)
}

/// Liberation Sans advance widths of U+0020–U+007E in 1/2048 em: what the browser route's
/// container measures `Helvetica Neue`, `Helvetica` and `Arial` canvas text with.
pub const LIBERATION_REGULAR: [u16; 95] = [
    569, 569, 727, 1139, 1139, 1821, 1366, 391, 682, 682, 797, 1196, 569, 682, 569, 569, 1139, 1139, 1139, 1139, 1139,
    1139, 1139, 1139, 1139, 1139, 569, 569, 1196, 1196, 1196, 1139, 2079, 1366, 1366, 1479, 1479, 1366, 1251, 1593,
    1479, 569, 1024, 1366, 1139, 1706, 1479, 1593, 1366, 1593, 1479, 1366, 1251, 1479, 1366, 1933, 1366, 1366, 1251,
    569, 569, 569, 961, 1139, 682, 1139, 1139, 1024, 1139, 1139, 569, 1139, 1139, 455, 455, 1024, 455, 1706, 1139,
    1139, 1139, 1139, 682, 1024, 569, 1139, 1024, 1479, 1024, 1024, 1024, 684, 532, 684, 1196,
];
pub const LIBERATION_BOLD: [u16; 95] = [
    569, 682, 971, 1139, 1139, 1821, 1479, 487, 682, 682, 797, 1196, 569, 682, 569, 569, 1139, 1139, 1139, 1139, 1139,
    1139, 1139, 1139, 1139, 1139, 682, 682, 1196, 1196, 1196, 1251, 1997, 1479, 1479, 1479, 1479, 1366, 1251, 1593,
    1479, 569, 1139, 1479, 1251, 1706, 1479, 1593, 1366, 1593, 1479, 1366, 1251, 1479, 1366, 1933, 1366, 1366, 1251,
    682, 569, 682, 1196, 1139, 682, 1139, 1251, 1139, 1251, 1139, 682, 1251, 1251, 569, 569, 1139, 569, 1821, 1251,
    1251, 1251, 1251, 797, 1139, 682, 1251, 1139, 1593, 1139, 1139, 1024, 797, 573, 797, 1196,
];
