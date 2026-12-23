# HTML → PPTX mapping (export of rendered slides)

How `crates/presenton-export` turns a rendered slide (a `BoxSnapshot` taken by
`assets/snapshot.js` in Chromium) into the `presenton-pptx` model. The rules
were derived **black-box**: every rule below comes from running export-core's
`html-to-any` on an HTML probe (`goldens/pptx/html-probes/*.html`) or a golden
layout and reading the result with `pptx-inspect`. No export-core source was
read. Recorder: `tools/goldens/html-probes/record.mjs` (see its header).

Acceptance status (same Chromium, 0.5 px tolerance, compare tool
`examples/html_probe_compare.rs`, test `tests/html_probes.rs`):

* HTML probes: 49 / 52 equal (3 documented differences, see the end).
* Golden layouts as one-slide decks: 371 / 383 equal (see the end).
* Scenario decks (presenton-scene deck documents of the contract scenarios'
  presentations, compared with the PPTX the old stack exported in
  `goldens/contract`): 51 (steps 16, 23), 52 (step 2), 54 (step 11) equal
  (`tests/scenario_decks.rs`). S5 reports 52, 53, 54 (step 19), 56 and 58
  equal through the real exporter.
* Charts: native charts by decision `export-native-charts` (export-core makes
  a picture). Compared by data, series, type and colours (`tests/native_charts.rs`);
  the compare tool accepts our `graphicFrame` in place of their picture.

## Pipeline

1. `snapshot.js` (Chromium, `page.evaluate`) → `DeckSnapshot` (schema in
   `src/snapshot.rs`): nodes in DOM order with border-box AABB (`rect`),
   untransformed `size`, accumulated linear `matrix`, a computed-style subset
   (only non-default values), text nodes with line fragments, content
   (`img` / inline `svg` with used paint baked in as attributes / `canvas` with
   the Chart.js config from `Chart.getChart` / embeds), `font` (first available
   family) and the speaker note.
2. `map_deck` → presenton-pptx model JSON + raster requests + assets.
3. The caller (S5's CDP client) captures the raster requests, then
   `Mapped::write` writes the PPTX.

## Units and numbers

* Model positions are CSS px; the writer converts to EMU.
* Font size, letter spacing, line spacing, paragraph spacing:
  `px × 0.75 × 100`, then JavaScript `Math.round` (`floor(v + 0.5)`).
* Translucent colours (`rgba`) go through an 8-bit premultiplied round trip:
  `a8 = round(a·255)`, `c' = round(round(c·a8/255)·255/a8)`.
  (`rgba(29,36,45,.92)` → `1D242C`.)

## Paint order

Per stacking context: the context's own box first, then its items stably
sorted by z. Descendants outside nested contexts are z = 0 items in DOM order;
a nested context is one item at its z-index. Contexts: positioned or
flex/grid-item elements with a z-index, fixed/sticky, opacity < 1, filter,
clip-path, mix-blend-mode — **not** transforms (`signal__05`, `landmark__24`).
A run of sibling contexts at the same non-zero z paints all their own boxes
first, then each one's contents (rings of a timeline: all outer circles, then
all inner circles).

A shape can be *deferred*: an owner of loose text beside block children is
drawn after its whole subtree (see Text).

## Slide background

* Colour = the top-most box (excluding the root) covering the whole slide
  that paints a background (solid colour, or a gradient's first stop);
  otherwise the root's solid colour (a root gradient gives no colour).
* Leading full-slide solid-only boxes in paint order (skipping boxes that
  draw nothing) are removed — the slide background replaces them.
* A root gradient becomes a full-slide background raster.

## Boxes

Checks in order, per node:

1. `display: contents` → nothing.
2. `<table>`, vertical `writing-mode` → whole subtree as one raster.
3. **SVG backdrop card**: a box with a child `div` holding only an `<svg>`
   that fills the box, and text anywhere below → the whole box as one
   picture (Element raster). (Found on 20 layouts; no passing layout has the
   pattern.)
4. Image/SVG content under transformed ancestors → the outermost transformed
   ancestor as one Element raster.
5. Content (img/svg/canvas/embed) partly outside the slide or its nearest
   overflow-clipping ancestor (0.5 px tolerance) → Element raster of the
   visible part.
6. img / svg / canvas / embed (below); `<hr>` → connector; `ul`/`ol` → list
   text box; a text owner → text box; otherwise a box shape.

Box shape:

* Partly clipped and drawing something → Background raster of the visible part.
* `clip-path` / `mask-image` on a drawing box → Background raster.
* `filter` with a background → raster grown by 3 × blur.
* `background-image: url(…)` → picture, fill, with the box radii.
* Inset shadow, a gradient the model cannot express, or borders needing a
  picture → raster.
* Else an auto shape: fill (gradient if expressible — opaque stops; linear
  angle − 90°; radial only for a centred circle; else colour with alpha =
  opacity when < 1, else the colour alpha), stroke (uniform border; dashed →
  `dash`, dotted → `sysDot`; colour alpha only), shadow (first outer layer:
  radius = blur + spread, offset = hypot, angle = atan2, colour alpha),
  geometry (uniform radius → round rect, square with r ≥ w/2 → ellipse,
  unequal corners → per-corner radii). Non-uniform borders → one connector
  per side at the edge ± width/2.
* Rotation only from `transform` (export-core ignores the individual
  `rotate` property and uses the bounding box). A pure rotation keeps the
  untransformed size, centred on the AABB, angle rounded to whole degrees.

## Text

* A text owner has a meaningful text child (JS `\s` whitespace), a text
  child of spaces preserved by `white-space: pre|pre-wrap|break-spaces`
  (written as `" "`), or inline children with text. Pseudo-element content
  is ignored.
* Whitespace: normal → spans collapse; a span containing a newline becomes
  `\n`. `pre*`: newlines kept, spaces right after a newline dropped. Blank
  text → `" "`. `&nbsp;` → space.
* Trimming: ASCII whitespace at the paragraph's start and end — but only of
  the owner's own text nodes; preserved (`pre-wrap`) spaces and newlines
  inside inline children survive. A trailing `<br>` survives.
* Line breaks (from text or `<br>`) are separate runs in the **owner's**
  font, wherever they sit.
* Run font: family (first available, fallback chain `sans-serif`/
  `system-ui`/`cursive`/`fantasy` → Noto Sans, `serif` → Noto Serif,
  `monospace` → Noto Sans Mono, none → Times New Roman), size, weight,
  italic, colour from `color` (never `-webkit-text-fill-color`) with its
  alpha as opacity, underline/strike inherited from ancestors,
  `text-transform`. `background-clip: text` → gradient run fill, the box is
  not filled.
* Inline children that draw a box (or have content) become spacer
  characters (U+2003 … U+200A, greedy, at the parent font size) of their
  width, and are drawn as their own shapes.
* Adjacent runs with equal fonts merge.
* Paragraph: alignment from `text-align` (`start`/`end` honour `rtl`), else
  flex main-axis / grid `justify-items` centring → centre, else left; line
  height when not `normal`; letter spacing.
* Text box: width = border box + 2 px (the untransformed size for a rotated
  box, the bounding box under any other transform; fonts stay unscaled),
  left edge pinned at ≥ 0; insets = padding; wrap off for a
  single line of plain text; anchor middle for flex/grid centring,
  `vertical-align: middle`, inline-block/inline-flex.
* Owner with a radius or a box needing a picture → box drawn separately, text
  box without fill. Else the text box carries fill/stroke/shadow.
* Clipped owner: by an overflow ancestor and drawing a box, or rotated and
  cut by the slide → the visible part as one Element raster, no text shape.
  Cut by the slide only → box raster plus the full text box.
* Loose text beside block children → the text box sits at the last text
  node's lines, wraps, and is drawn after the children.

### Lists

`ul`/`ol` → one text box (x = list x − font size, width + font size), one
paragraph per `li` with level (nested lists +1), space before = the `li`'s
top margin, space after = the gap to the next `li` (margins or flex/grid
`gap`; the last item: its bottom margin),
bullet: `disc` •, `circle` ○, `square` ▪; `ol` → arabicPeriod, alphaLc/Uc,
romanLc/Uc; `none` → no bullet — unless the item starts with a typed bullet
glyph (`<span>•</span>…`), which becomes the bullet character (spaces after
it that `white-space` preserves stay in the text).

## Images

* Empty `src`, `data:image/svg` and broken images (natural size 0) → nothing.
* A `.svg` image lying (±1 px) exactly over an earlier image whose parent has
  a `clip-path` (a tint over a clipped photo frame) → nothing.
* `.svg` file with opacity < 1 → Element raster; see *Unfaded captures*.
* Outer box shadow → raster of the image plus the shadow extent.
* Rotated with `object-fit: cover|contain` → picture with the rotation, at
  the untransformed size centred on the AABB, top-left pinned inside the
  slide; the writer then draws it through its styled-picture path (export-core
  drops the rotation there).
* Other transforms, `filter`, own or ancestor `clip-path` → Element raster.
* A box partly clipped by an overflow ancestor inside a scaled/skewed
  ancestor → Element raster of its visible part with its contents (without a
  transform: its own box only, Background raster).
* Else picture: object-fit cover/contain/fill (+ `object-position`, lengths
  converted to percentages), radii (own, or a clipping ancestor's that the
  image fills), opacity, border stroke. URLs ending `.jpeg` are stored as
  `.jpg`.

### Unfaded captures (`RasterRequest::unfaded`, for the raster capturer)

export-core draws a `.svg` image with its **own** `opacity` < 1 through its
styled-picture path when the SVG uses filters, clip paths, masks, patterns
or embedded images (picture named "Raster Image", the writer bakes the
opacity), and as a plain picture otherwise ("Native Image", opacity baked
into the capture). Only an ancestor's opacity → plain capture.

The mapper therefore emits such an image as a raster request with
`unfaded: true` and a picture carrying `opacity` (the cumulative one). The
capturer must:

1. set `opacity: 1` on the target node **and all its ancestors** for the
   capture (the model's opacity is cumulative);
2. remove the target's own `transform` (`transform: none`): a rotated faded
   SVG is drawn unrotated in its own box — the request's `clip` is then the
   untransformed box (the writer's styled path drops rotation);
3. otherwise capture as for any Element request (node alone, transparent
   background, 2×).

`Mapped::faded_svgs` lists (raster key, SVG URL) of these requests;
`Mapped::write` reads the SVG (through the `url` resolver), and when it is
plain, multiplies the capture's alpha by the opacity, drops the picture's
opacity and writes the baked PNG as a plain picture. S5's capture
(`crates/presenton-server/src/export/exporter.rs`, `RASTER_BEGIN_JS`)
implements 1–2 via a `data-presenton-raster-unfade` attribute.

## Inline SVG

Markup (with baked paint) → `.svg` asset picture, fit contain, `svg_color` =
the element's `color`; the writer turns simple SVGs into native icons (uniform
opacity, fill/stroke alpha, line caps — default `flat` for strokes — and
`preserveAspectRatio="none"` stretch), and embeds the rest (dashes, markers,
fully transparent paint, mixed opacity, transforms…) as SVG images. A rotated
SVG → raster with its rotation.

## Charts (native)

Chart.js config → `shape_type: chart`: bar (`indexAxis: y` →
horizontalBar), line/area (by `fill`), pie/polarArea → pie, doughnut (cutout →
hole size), radar, scatter, bubble; per-dataset type when mixed. Categories,
values, xy/bubble data, resolved colours (per-point colours for circular or
varying bars), smooth from `tension`, border widths, legend
(visible/position/colour), title, axes (visibility, grid lines, labels,
title, min/max, step → major unit, stacked). `MapOptions { native_charts:
false }` rasterises canvases instead.

## Known differences

Probes:

* `img-fit-position`: `object-position` in px — export-core rasterises; we
  crop natively by percentage.
* `text-blocks`: loose text beside a block child — export-core's box is 2 px
  taller.
* `text-empty`: export-core writes the literal markup `<span></span>` of an
  element whose inline children are empty.

Layouts (12 of 383), by cause — candidate deviations, measured on the
golden layouts:

* SVG `<img>`s export-core turns into a PNG where we write a native vector
  icon of the same box (5: `signal__06`, `signal__13`, `nova__22`,
  `verdant__12`, `horizon__24`). The SVGs are plain
  single-path shapes that convert natively elsewhere; the trigger is
  contextual (several contain a chart canvas) and was not identified.
  Impact: one picture vs one vector shape, same position and paint.
* `verdant__17`: export-core drops an SVG background panel that sits
  exactly under a chart canvas (its chart PNG is transparent); we keep the
  panel. Impact: we draw a panel the browser also draws.
* `mosaic__28`: a container holding an SVG image and a `clip-path`ped
  image is captured whole by export-core; we write the parts.
* `horizon__27`: one picture lands at a different box (theirs 0,0
  579.75×720, ours 631.33,0 648.67×365.39); the other 209 diffs follow from
  the shifted numbering. Not investigated further.
* `pulse__09`: autofit text in a rotated card — box sizes differ by 2–25 px.
* `civic__23`: one icon path has 106 vs 107 commands (one degenerate
  segment).
* `momentum__25`, `pulse__06`: icon stroke widths differ by 0.01 pt
  (float rounding).

Scenario decks: none.

## Reproducing

```sh
# probes (committed): HTML, export-core result (.json), our snapshot (.snapshot.json)
cargo test -p presenton-export --test html_probes
# scenario decks (committed snapshots in html-probes/scenarios; goldens in goldens/contract)
cargo test -p presenton-export --test scenario_decks
# re-snapshot one: build the deck document, snapshot (record.mjs waits for
# data-presenton-deck="ready"), compare
cargo run -p presenton-scene --example deck-document -- http://127.0.0.1:5001 pres.json deck.html
NODE_PATH=$(npm root -g) node tools/goldens/html-probes/record.mjs --upstream <src> \
  --templates <src>/templates --html deck.html --out $W/scen --skip-export
cargo run -p presenton-export --example html_probe_compare -- goldens/pptx/html-probes

# golden layouts (21 MB, not committed): build decks, record, compare
node tools/goldens/html-probes/layout-decks.mjs --goldens goldens/templates --out $W/decks
NODE_PATH=$(npm root -g) node tools/goldens/html-probes/record.mjs --export-core <dir> \
  --upstream <src> --templates <src>/templates --inspect target/release/pptx-inspect \
  --probes $W/decks --out $W/rec --jobs 4
cargo run -p presenton-export --example html_probe_compare -- $W/rec \
  --root /static/=<src>/servers/fastapi/static --root /app_data/templates/=<src>/templates
```

export-core is run as a black box only; the recorder keeps its exit status,
never its output streams.
