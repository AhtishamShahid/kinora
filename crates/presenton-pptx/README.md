# presenton-pptx

Native PPTX writer for Presenton's JSON presentation model — the Rust
replacement for export-core's `pptx-from-json` task. Clean-room: built from
export-core's public types and black-box probe output only
(`docs/pptx-field-map.md` is the spec).

Not yet wired into the server's export endpoints.

## API

```rust
use presenton_pptx::{Options, Presentation};

// The same JSON export-core's `pptx-from-json` accepts (`data` of the task).
let deck: Presentation = serde_json::from_slice(&json)?;

// Default options: local picture paths only, author "Presenton".
let file = std::fs::File::create("deck.pptx")?;
presenton_pptx::write(&deck, file)?;

// With options.
let resolve = |p: &presenton_pptx::model::PictureSource| -> Option<std::path::PathBuf> {
    // Map network pictures to files downloaded beforehand; None skips the picture.
    if p.is_network { downloads.get(&p.path).cloned() } else { presenton_pptx::resolve_local(p) }
};
let opts = Options { author: Some("Jane"), resolve_picture: Some(&resolve) };
let out = presenton_pptx::write_with(&deck, std::io::Cursor::new(Vec::new()), &opts)?.into_inner();
```

- `write` / `write_with` take any `Write + Seek` and return it when done.
- `model::*` are the input types (`Presentation`, `Slide`, `Shape` = text box /
  auto shape / picture / connector / table / chart, and their parts). Every
  field is optional on the wire; unknown fields and unknown `shape_type`s are
  ignored; a shape that does not deserialize is dropped.
- `Error` is only I/O or zip failure. Missing or undecodable pictures are
  skipped, as export-core does.
- The writer does no network I/O: pictures come through `resolve_picture`
  (default `resolve_local`: plain paths and `file://` URLs, network pictures
  skipped). A caller exporting network images downloads them to temporary
  files first.

## Behaviour

See `docs/pptx-field-map.md`. In short: text boxes and auto shapes become
`p:sp` with full text bodies; pictures are embedded natively (cover / contain /
fill) or, when styled (radius, opacity, invert, brightness, stroke, shadow,
clip-path, rotation), re-rendered at 2× into a PNG with the effects baked in;
SVG icons become native `custGeom` vector shapes (unsupported SVGs are embedded
as `svgBlip` pictures); connectors, tables and native editable charts (with an
embedded workbook) follow the reference output; notes become notes slides.

## Memory

Media is streamed: native pictures are copied file → archive entry, never
held whole. Only one slide's XML is in memory at a time. The raster path
decodes one picture (capped at 128 MiB of input) and one canvas of at most
4096 × 4096 px. Charts build their small workbook in memory.

## Dependencies

`zip` (deflate via `flate2`'s pure-Rust backend), `quick-xml`, `imagesize`,
`png`, `zune-jpeg`, `serde`/`serde_json`, `thiserror` — all already used in the
workspace.

## Tests

`cargo test -p presenton-pptx`:

- `tests/probes.rs::probes_match_goldens` writes every
  `goldens/pptx/probes/*.input.json`, normalises the result with `pptx-inspect`
  and compares it with the export-core golden `*.json`. Set
  `PPTX_PROBE_OUT=<dir>` to keep the generated files (plus `*.got.json` for
  mismatches).
- `packages_are_well_formed` checks every part parses, has a content type, and
  every relationship target exists.

Generated packages were also loaded with python-pptx (shapes, text, tables,
chart data, image blobs, notes) and converted by LibreOffice without errors.
