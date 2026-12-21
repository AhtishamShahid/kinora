# PPTX field map: what the current exporter writes

This is the black-box spec for `presenton-pptx`. It is derived **only** from export-core's public interface (`index.d.ts`) and from its output on the probe corpus. Its implementation was not read; it is obfuscated and unlicensed.

| | |
|---|---|
| Source | `@presenton/export-core` open-source edition **v1.1.2**, task `pptx-from-json` |
| Inputs | `goldens/pptx/probes/*.input.json` |
| Normalised outputs | `goldens/pptx/probes/*.json`, produced by `pptx-inspect`, so lengths are in CSS px |
| Regenerate | `node tools/goldens/export-core/probe.mjs --export-core <dir> --assets <upstream>/servers/fastapi/static --out <dir>` |

The output is deterministic: two full runs gave byte-identical normalised JSON.

## Package
- Parts:
  - one slide master, one slide layout
  - `theme1` (slide) and `theme2` (notes)
  - `notesMaster`, one `notesSlide` per slide
  - `tableStyles`, `presProps`, `viewProps`, `docProps/{app,core}`
- Slide size is 1280 × 720 px, so **1 px = 9,525 EMU**.
- Shape names: `Shape N`, `Presenton Shadow Shape N`, `Chart N`, `Connector N`. Media files are named `Presenton_Native_Image_N` or `Presenton_Raster_Image_N`.

## Units and enums
- **Font size** is converted from px to points (× 0.75): 24 px becomes `sz=1800`, i.e. 18 pt.
- **Letter spacing** is converted from px to 1/100 pt: 4 px becomes `spc=300` and −1 px becomes `spc=-75`.
- **`line_height`** is **absolute px**, not a multiplier. It becomes `a:lnSpc/a:spcPts` at px × 75; for example 20 px becomes `1500`.
- **Paragraph spacing** (`spacing.top`/`.bottom`, px) becomes `spcBef`/`spcAft` `spcPts` at px × 75.
- **`alignment`** is a numeric enum: `1` gives `l`, `2` gives `ctr`, `3` gives `r`, `4` gives `just`. Any other value gives `l`.
- **`vertical_alignment`** is a numeric enum: `2` gives `t`, `3` gives `ctr`, `4` gives `b`. Anything else gives `t`.
- **`font_weight`**: weights of 600 and above become `b=1`; 100–500 become `b=0`.
- **Rotation** is in degrees, written as `rot` × 60,000.
- **Shadow** (`radius`, `offset`, `angle`, `opacity`) becomes `a:outerShdw`:
  - `blurRad` = radius in px
  - `dist` = offset in px
  - `dir` = angle × 60,000, with 90° meaning down (5,400,000)
  - colour with `alpha` = opacity × 100,000
  - `rotWithShape=0`
- **Opacity** on fills, strokes and text becomes `alpha` = opacity × 100,000.

## Text boxes (`shape_type: "textbox"`)
- Written as `p:sp` with `prstGeom rect` and `noFill` unless a fill is given.
- `bodyPr`:
  - `wrap=square`, or `none` when `text_wrap: false`
  - insets come from `margin` (default 0)
  - `normAutofit`
  - `anchor` from `vertical_alignment`
- Each run gets `latin typeface` = the font name. Non-Latin scripts get **no** `ea`/`cs` typeface, which needs checking for CJK and Arabic rendering.
- Decorations: `underline` becomes `u=sng`; `strike` becomes `strike=sngStrike`; run `opacity` becomes fill alpha; text `gradient` becomes `a:gradFill` on the run, with `lin ang` = angle × 60,000.
- Bullets: `default` becomes `buChar •`, or the `char` given; `number` becomes `buAutoNum arabicPeriod`, or the `format` given; `level` becomes `lvl`. Paragraphs without a bullet get `buNone`.
- `rotation` becomes `xfrm rot`. Fill, stroke and shadow on a text box are honoured.

## Auto shapes (`shape_type: "autoshape"`)
- Always `prstGeom rect` in this edition. `border_radius` is **not** emitted (no `roundRect`). Unknown `type` strings fall back to `rect`.
- `corner_radii` (when they differ) becomes `a:custGeom` (one path, 8 commands).
- Fill:
  - `solid` with alpha
  - `gradient` becomes `a:gradFill` (`lin ang` for linear; radial uses `path`)
  - stop `opacity` becomes alpha per stop
- Stroke: `a:ln` with `w` = thickness in px; `dash` maps 1:1 to `prstDash` (`solid`, `dash`, `dashDot`, `lgDash`, `sysDot`, `sysDash`).

## Pictures (`shape_type: "picture"`)
There are two paths, chosen by whether the picture is styled.

1. **Native**, when it has no effects: the original image bytes go in as `p:pic` with `stretch`.
   - `object_fit.fit = cover` becomes a symmetric `a:srcRect` crop. `focus` is **ignored** in this edition (always centred).
   - `contain` shrinks and centres the `xfrm` box to the image's aspect ratio. No `srcRect`.
   - `fill` stretches the image to the box.
2. **Raster**, when it has border radius, opacity, invert/brightness, stroke, shadow or clip-path: the picture is re-rendered at **2× the box size** with the effects baked into a PNG, then placed as a plain `p:pic`.
   - In this edition `rotation` and `clip-path` alone also take the raster path.

**SVG icons** (`svg_fallback_path`/`svg_color`) are converted to **native vector shapes**: `p:sp` with `custGeom`, stroke in `svg_color`, `cap=rnd`. They are not embedded as images.

## Connectors (`shape_type: "connector"`)
- `p:cxnSp`, `prstGeom line`, `a:ln w` = thickness in px, colour with alpha.

## Tables (`shape_type: "table"`)
- `graphicFrame` → `a:tbl`.
- `tblGrid` comes from `col_widths` (default: width ÷ cols); `tr h` comes from `row_heights` (default 0).
- Cells:
  - zero insets by default, or `margin`
  - `fill` becomes `tcPr solidFill`
  - each border side becomes `lnL/lnR/lnT/lnB`; an unspecified side becomes `noFill`
  - `vertical_alignment` becomes `anchor`
  - `col_span` becomes `gridSpan`, with `hMerge=1` on the covered cells

## Charts (`shape_type: "chart"`)
Charts are native and editable: `graphicFrame` → `ppt/charts/chartN.xml` plus an embedded `Microsoft_Excel_ChartN.xlsx` workbook. Chart types use Chart.js names.

| model `type` (+ fields) | OOXML |
|---|---|
| `bar` | `barChart barDir=col grouping=clustered` |
| `bar` + `stacked: true` | `barChart col stacked` |
| `horizontalBar` (± `stacked`) | `barChart barDir=bar clustered / stacked` |
| `line` (± `stacked`) | `lineChart standard / stacked` |
| `area` (± `stacked`) | `areaChart standard / stacked` |
| `pie` | `pieChart` |
| `doughnut` | `doughnutChart holeSize=50`, or `hole_size` |
| `scatter` | `scatterChart scatterStyle=line`, with 2 `valAx` |
| `bubble` | `bubbleChart`, with 2 `valAx` |
| `radar` | `radarChart radarStyle=marker` |
| `polarArea`, or any unknown name | falls back to `barChart col clustered`. No native polar chart exists, so the browser `export` path must rasterise it. |

Other chart fields:
- Legend: `legend_position` becomes `legendPos` (`b`, …); `show_legend: false` removes the legend.
- Axes: `catAx`/`valAx` with `*_axis_title`, `*_major_gridlines`, `min`/`max`/`major_unit`.
- Per-point colours become `c:dPt`; data-label options become `c:dLbls`.

## Slides
- `background` becomes `p:bg/p:bgPr` (solid, or `gradFill` for a gradient).
- `note` becomes the notes slide text, with newlines preserved.

## Gaps in this edition, and what the Rust writer will do
| Free edition | Rust writer |
|---|---|
| `border_radius` is ignored | Emit `roundRect` with `adj` |
| `focus` is ignored for cover crops | Honour focus in `srcRect` |
| `type` variants other than rect are ignored | Emit preset geometries |
| Styled pictures are rasterised | Native effects wherever OOXML supports them (`a:alphaModFix`, `a:outerShdw`, rounded `prstGeom`), raster only for clip-path |
| No `ea`/`cs` typefaces for non-Latin text | Set `ea`/`cs` from the font catalogue |

Each improvement must be an explicit, documented deviation: golden tests compare against the output above, and the deviation list is kept in `parity/deviations.toml`.
