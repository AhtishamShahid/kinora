# PPTX field map: what the current exporter writes

This is the black-box spec for `presenton-pptx`. It is derived **only** from export-core's public interface (`index.d.ts`, README) and from its output on the probe corpus. Its implementation was not read; it is obfuscated and unlicensed.

| | |
|---|---|
| Source | `@presenton/export-core` open-source edition **v1.1.2**, task `pptx-from-json` |
| Inputs | `goldens/pptx/probes/*.input.json` (99 probes) |
| Normalised outputs | `goldens/pptx/probes/*.json`, produced by `pptx-inspect --no-parts`, so lengths are in CSS px |
| Assets the probes use | `goldens/pptx/assets/` (copies of upstream `servers/fastapi/static` files; the inputs keep the absolute paths they were recorded with, and tests map `…/static/<x>` to `goldens/pptx/assets/<x>`) |
| Regenerate | `node tools/goldens/export-core/probe.mjs --export-core <dir> --assets <upstream>/servers/fastapi/static --out <dir> [--only a,b]`, then `pptx-inspect --no-parts <x>.pptx > <x>.json` |
| Verified by | `cargo test -p presenton-pptx` (every probe must normalise identically) |

The output is deterministic per input. Some of export-core's name counters are **process-global** (the first recording ran every probe in one process, so names depended on probe order); `probe.mjs` therefore runs each probe in a fresh child process.

`pptx-inspect` folds `a:br` into the run text as `"\n"` and merges adjacent runs with identical properties, and joins notes paragraphs with `"\n"`. Export-core writes literal newlines inside `a:t`; the Rust writer writes `a:br` / one paragraph per line. Both normalise the same.

## Package
- Parts:
  - one slide master, one slide layout, `theme1`
  - only when at least one slide has a non-empty `note`: `notesMaster` + `theme2`, and one `notesSlide` per slide **that has a note** (not per slide)
  - `tableStyles`, `presProps`, `viewProps`, `docProps/{app,core}`
  - charts: `ppt/charts/chartN.xml` + an embedded `.xlsx` (relationship type `package`)
- Slide size is 1280 × 720 px, so **1 px = 9,525 EMU**.
- Deck-level `shapes` (`PptxPresentationModel.shapes`) are drawn on **every** slide, before the slide's own shapes, each copy named like a fresh shape.
- `name` → `dc:title`; the task's `author` → `dc:creator` (blank → `Presenton`).

### Shape names
Names are cosmetic but pinned by the goldens. Counters run across the whole deck:

| Shape | Name |
|---|---|
| text box / auto shape | `Shape N`, N from a counter starting at **2** shared by text boxes, auto shapes and native icons |
| … with a `shadow` | `Presenton Shadow Shape K` (own counter from 1); still consumes a `Shape` number |
| … with a translucent stroke (stroke opacity < 1) | `Presenton Outline Shape K` (counter shared with native icons); still consumes a `Shape` number |
| connector | `Connector N`, own counter starting at 2; with opacity < 1 `Presenton Outline Shape K` (still consumes N) |
| native icon (converted SVG) | `Presenton Native Icon K` (outline/icon counter); consumes a `Shape` number |
| picture | `Presenton Native Image K` / `Presenton Raster Image K` / `Presenton Native SVG Image K`, one counter from 1 |
| table | `Table 1024+i` |
| chart | `Chart 2048+i` |

Shape ids (`cNvPr id`) are not part of the spec; the Rust writer numbers them per slide from 2.

## Units and enums
- **Font size** is converted from px to points (× 0.75): 24 px becomes `sz=1800`, i.e. 18 pt.
- **Letter spacing** is converted from px to 1/100 pt: 4 px becomes `spc=300` and −1 px becomes `spc=-75`. A run's `letter_spacing` wins over the paragraph's.
- **`line_height`** is **absolute px**, not a multiplier. It becomes `a:lnSpc/a:spcPts` at px × 75; for example 20 px becomes `1500`.
- **Paragraph spacing** (`spacing.top`/`.bottom`, px) becomes `spcBef`/`spcAft` `spcPts` at px × 75.
- **`alignment`** is a numeric enum: `1` gives `l`, `2` gives `ctr`, `3` gives `r`, `4` gives `just`. Any other value (including strings such as `"center"`) gives `l`.
- **`vertical_alignment`** is a numeric enum: `2` gives `t`, `3` gives `ctr`, `4` gives `b`. Anything else gives `t`.
- **`font_weight`**: weights of 600 and above become `b=1`; 100–500 become `b=0`.
- **Rotation** is in degrees, written as `rot` × 60,000 (text boxes and auto shapes only, see below).
- **Shadow** (`radius`, `offset`, `angle`, `opacity`) becomes `a:outerShdw`:
  - `blurRad` = radius in px
  - `dist` = offset in px
  - `dir` = angle × 60,000, with 90° meaning down (5,400,000)
  - colour with `alpha` = opacity × 100,000
  - `rotWithShape=0`
- **Opacity** on fills, strokes and text becomes `alpha` = opacity × 100,000.
- **Gradients** (`fill.gradient`, `font.gradient`): stops at `pos` = position × 1000 with per-stop `alpha`. Linear: `a:lin ang` = angle × 60,000, `scaled=1`. Radial (`kind: "radial"`): `gradFill rotWithShape=1` + `a:path path=circle` with `fillToRect l=cx t=cy r=100−cx b=100−cy` (thousandths of a percent, from `center`).

## Text boxes (`shape_type: "textbox"`)
- Written as `p:sp` with `prstGeom rect` and `noFill` unless a fill is given.
- `bodyPr`:
  - `wrap=square`, or `none` when `text_wrap: false`
  - insets come from `margin` (default 0)
  - `normAutofit`
  - `anchor` from `vertical_alignment`
- Each run with a font gets `latin` **and `ea`** typeface = the font name (correction: the first version of this map said no `ea`). No `cs`. The Rust writer also sets `cs` (complex scripts: Arabic, Devanagari); this is not visible to the normaliser.
- Fonts: a run's `font` wins; a run without one uses the paragraph `font`; with neither the run has no `rPr` at all. A paragraph with `text` (no `text_runs`) is one run in the paragraph font. `text_runs: []` gives one empty run. An empty `paragraphs` list gives one empty `a:p`.
- Decorations: `underline` becomes `u=sng` (plus `a:uFill` from `underline_color`); `strike` becomes `strike=sngStrike`; run `opacity` becomes fill alpha; text `gradient` becomes `a:gradFill` on the run.
- Bullets: `default` becomes `buChar •`, or the `char` given; `number` becomes `buAutoNum arabicPeriod`, or the `format` given; `level` becomes `lvl` (only when > 0). Bulleted paragraphs get `marL` = 285,750 + level × 209,550, `indent=-247650`, `buFont Arial`, and `buClr` = bullet `color` (export-core: black otherwise; the Rust writer uses the first run's colour). Paragraphs without a bullet get `buNone`.
- Line spacing / `spcBef` / `spcAft` are only written for positive values.
- `rotation` becomes `xfrm rot`. Fill, stroke and shadow on a text box are honoured.

## Auto shapes (`shape_type: "autoshape"`)
- Always `prstGeom rect` in this edition. `border_radius` is **not** emitted (no `roundRect`). `type` (ellipse, triangle, …) is ignored.
- `corner_radii` (when they differ) becomes `a:custGeom`: one path with `w`/`h` = size in px × 100, clockwise from the top-left corner, a `cubicBezTo` (κ = 0.5523) per non-zero corner and `lnTo` otherwise, then `close` (8 commands for two rounded corners).
- Fill:
  - `solid` with alpha
  - `gradient` becomes `a:gradFill` (see above)
  - no fill → `noFill`
- Stroke: `a:ln` with `w` = thickness in px; `dash` maps 1:1 to `prstDash` (`dash`, `dashDot`, `lgDash`, `sysDot`, `sysDash`); `solid` writes no `prstDash`.
- Without `paragraphs` the text body is empty (`<a:bodyPr/>` with no attributes, one empty `a:p`); with `paragraphs` it is a full text body as for text boxes (wrap, margin, vertical alignment).

## Pictures (`shape_type: "picture"`)
The picture file is `picture.path` (local paths; network pictures are fetched by the caller). A missing or unreadable picture is **skipped silently**. `svg_fallback_path` is ignored. The picture `shape` (e.g. `ellipse`), `margin`, `source_position` and `clip` are ignored.

There are two raster paths, chosen by whether the picture is styled.

1. **Native**, when it has no effects: the original image bytes go in as `p:pic` with `stretch`, `descr=""`, media `Presenton_Native_Image_K.<ext>` (`png`; JPEG keeps `jpg`/`jpeg` from the file name). The same source file used twice is stored once.
   - `object_fit.fit` defaults to **`cover`** (correction: not stated before): a symmetric `a:srcRect` crop (`t/b` or `l/r`, thousandths of a percent). `focus` is **ignored** in this edition (always centred).
   - `contain` shrinks and centres the `xfrm` box to the image's aspect ratio. No `srcRect`.
   - `fill` stretches the image to the box.
2. **Raster**, when it has border radius > 0, opacity < 1, invert, brightness ≠ 1, a stroke, a shadow, a clip-path or a rotation: the picture is re-rendered at **2× the box size** into `Presenton_Raster_Image_K.png` and placed as a plain `p:pic` at the box (no `srcRect`, no `rot`).
   - Baked in: the object fit (cover by default), brightness, invert, opacity, anti-aliased rounded corners (radius × 2), and the stroke drawn inside the edge.
   - **Not** applied (correction): `rotation` (the picture is placed unrotated), `clip_path` (the bitmap is not clipped) and the shadow (nothing outside the box). They only force the raster path.

**SVG sources** (path ending in `.svg`) are converted to **native vector shapes**: `p:sp` with `custGeom` (one `a:path` on a 100,000 × 100,000 grid over the `viewBox`), placed by containing the viewBox in the box (centred). Elements: `path` (all commands; arcs become one `cubicBezTo` per ≤ 90°), `line`, `polyline`, `polygon`, `rect`, `circle`, `ellipse`; an unfilled, unstroked `rect` is dropped.
- Stroked icons: path `fill=none`, shape `noFill` + `a:ln cap=rnd` (for round caps) with `w` = stroke-width / viewBox width × placed width, `a:round` join.
- Filled icons: path `stroke=false`, shape `solidFill`.
- Colour: `currentColor` becomes `svg_color` (black when unset). Other colours are kept: **filled Phosphor icons have no `currentColor` and stay black even with `svg_color`** (correction).
- SVGs the converter does not handle (here: an element with `opacity`, i.e. duotone icons) are embedded as an SVG picture: `p:pic` named `Presenton Native SVG Image K` whose `a:blip` has only the `asvg:svgBlip` extension (no PNG fallback, no `r:embed`), media = the SVG with `currentColor` replaced.

## Connectors (`shape_type: "connector"`)
- `p:cxnSp`, `prstGeom line`, `a:ln w` = thickness in px, colour with alpha.
- `rotation` is **ignored** (correction).

## Tables (`shape_type: "table"`)
- `graphicFrame` → `a:tbl` with an empty `tblPr`.
- `tblGrid` comes from `col_widths` (default: width ÷ cols); `tr h` comes from `row_heights` (default 0).
- Cells:
  - insets are written on the cell's `a:bodyPr` (`tIns/bIns/lIns/rIns`, zero by default, or `margin`). PowerPoint ignores those for table cells, so the Rust writer also writes `tcPr marL/marR/marT/marB` (not visible to the normaliser).
  - `fill` becomes `tcPr solidFill`, otherwise `noFill`
  - each border side becomes `lnL/lnR/lnT/lnB`; an unspecified side becomes `noFill`
  - `vertical_alignment` becomes `tcPr anchor`
  - `col_span` becomes `gridSpan`, with `hMerge=1` on the covered cells; covered cells have an empty paragraph, zero insets, no `anchor`, `noFill` borders and fill. (`row_span` → `rowSpan` / `vMerge` in the Rust writer; not probed.)

## Charts (`shape_type: "chart"`)
Charts are native and editable: `graphicFrame` → `ppt/charts/chartN.xml` plus an embedded workbook. Chart types use Chart.js names.

| model `type` (+ fields) | OOXML |
|---|---|
| `bar` | `barChart barDir=col grouping=clustered` |
| `bar` + `stacked: true` | `barChart col stacked`, `overlap 100` |
| `horizontalBar` (± `stacked`) | `barChart barDir=bar clustered / stacked`; `catAx` at `l`, `valAx` at `b` |
| `line` (± `stacked`) | `lineChart standard / stacked` |
| `area` (± `stacked`) | `areaChart standard / stacked` |
| `pie` | `pieChart varyColors=1`, no axes |
| `doughnut` | `doughnutChart varyColors=1 holeSize=50`, or `hole_size`; no axes |
| `scatter` | `scatterChart scatterStyle=line`, with 2 `valAx`, **both `axPos=l`** |
| `bubble` | `bubbleChart varyColors=1`, with 2 `valAx` (both `l`), `bubbleSize` from `bubble_sizes` |
| `radar` | `radarChart radarStyle=marker`, `catAx` + `valAx` |
| `polarArea`, or any unknown name | falls back to `barChart col clustered`. No native polar chart exists, so the browser `export` path must rasterise it. |

`varyColors` is only written for pie, doughnut and bubble; `gapWidth` only when `bar_gap_width` is given; `smooth` only when `smooth: true`.

Series:
- Name from `name`; colour from `color`, else the palette `7C3AED, 06B6D4, F97316, EC4899, 22C55E, EAB308, 3B82F6, A855F7` (cycled by series index).
- Bar / area / pie / doughnut / bubble: series fill = `fill_color` ‖ colour (with `fill_opacity`), outline = colour with `color_opacity`, `w` = `border_width` (default 2 px).
- Line / scatter / radar: `noFill`, the line as above; `marker symbol=circle` (`none` when `show_markers: false`), `size` = `marker_size` × 2 (default 8).
- Every value is written (`null` becomes `0`), so each series caches 1 name + n categories (or x values) + n values (+ n sizes).
- `point_colors` become `c:dPt` (fill per point, no outline).
- Data labels: any of `data_label_show_value/percentage/category_name/series_name` (or `data_label_texts`) gives a `c:dLbls`.

Chart fields:
- `title` → `c:title` in `title_color` (default `475569`); no title → `autoTitleDeleted=1`.
- Legend: `legend_position` `top`/`left`/`right` → `t`/`l`/`r`, anything else `b`; `show_legend: false` removes the legend; `hide_legend_entry` → `legendEntry delete`.
- Axes: `catAx`/`valAx` with `delete=0` always; `*_axis_major_gridlines` (default on); `y_axis_min/max/major_unit` → `scaling min/max`, `majorUnit`; label colours from `*_axis_label_color`. `*_axis_labels_visible: false` → `tickLblPos none`. `*_axis_visible: false` keeps the axis (`delete=0`); the Rust writer hides its line and labels.
- **Axis titles (`*_axis_title`) are not emitted** in this edition (correction: the first version of this map listed them).
- `background_color` (default white) on chart and plot area; `transparent_background` → `noFill`.

## Slides
- `background` becomes `p:bg/p:bgPr` (solid with alpha from `opacity`, or `gradFill` for a gradient).
- `note` becomes the notes slide text, with newlines preserved (one paragraph per line in the Rust writer).

## Gaps in this edition, and what the Rust writer could do
The Rust writer matches the reference output on every probe. These are known weaknesses of that output; each improvement must be an explicit, documented deviation (golden tests compare against the output above; deviations go in `parity/deviations.toml`).

| Free edition | Possible improvement |
|---|---|
| `border_radius` is ignored | Emit `roundRect` with `adj` |
| auto shape `type` variants are ignored | Emit preset geometries |
| `focus` is ignored for cover crops | Honour focus in `srcRect` |
| picture/connector `rotation` is dropped; `clip_path` is not applied | `xfrm rot`; clip in the raster |
| Styled pictures are rasterised | Native effects where OOXML supports them (`a:alphaModFix`, `a:outerShdw`, rounded `prstGeom`) |
| axis titles are dropped | `c:title` on the axes |
| `null` chart values become 0 | omit the point (gap) |
| unconvertible SVGs have no PNG fallback | needs an SVG rasteriser |
| XY charts put both value axes at `l` | `b` for the X axis |
| line series omit `c:smooth` (left to the consumer's default) | explicit `smooth val=0` |
