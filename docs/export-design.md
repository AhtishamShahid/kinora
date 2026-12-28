# Phase 3b design: PPTX/PDF export, template previews and PPTX import

Status: design proposal, backed by the experiments in `tools/export-design/` (E1–E6 below).
Scope: everything the old stack does with `@presenton/export-core` (pinned in `/UPSTREAM`,
open-source edition v1.1.2). Export-core is treated as a black box: only its `index.d.ts`,
its README and its outputs were used.

## 0. Summary

- **What the browser does today.** Every export starts Node and a full Chromium. Chromium
  loads `/pdf-maker`, which runs the whole React app. Export-core then walks the DOM into its
  PPTX JSON model, or prints the page to PDF. This costs **670–960 MB PSS and 1.3–1.6 GB RSS
  for 6–15 s**, even for a single slide (E1).
- **What the goldens pin.** The pins are narrower than "pixels":
  - PPTX: shape structure, names, geometry (0.01 px), text properties and notes. Picture
    bytes are not compared.
  - PDF: page count and media box only.
  - Preview PNGs: exact bytes. These cannot be reproduced without the identical Chromium
    build and fonts, so that is a question for the user (§8).
- **Template V2 slides need little layout.** Over the 383 built-in layouts:
  - The renderer already precomputes almost every box. 8,760 elements are absolutely placed
    and match their inline box, and 2,798 flex children have explicit sizes.
  - The browser adds simple flex/grid alignment and **text line breaking**.
  - A pure-Rust text stack (parley) gives the same line count as Chromium for **99.4 %** of
    3,406 text boxes, and single-line advances within 0.5 px for **98.8 %**. It does this in
    67 ms total and 18 MB RSS (E3).
  - So template decks can be exported **without a browser**.
- **Smart slides need a browser.** They are LLM-written HTML with the Tailwind runtime and
  Chart.js scripts.
  - Blitz (Stylo + Taffy + Parley) lays out the golden HTML in 9 ms per slide and 23 MB. About
    98 % of boxes land within 0.5 px, excluding transform artefacts (E5).
  - That is not yet exact, and Blitz has no JavaScript, so there is no Tailwind runtime and
    no Chart.js.
  - Recommendation: a **lazily started, idle-killed `chrome-headless-shell`**, driven over CDP
    by Rust. It costs **344–426 MB PSS for about 1 s** (E4), about half of today's cost. Blitz
    stays a later, gated optimisation.
- **One mapping layer for both paths.** Both the native layout and the browser produce the
  same **box snapshot** (boxes, computed styles, text lines). A single clean-room Rust mapper
  turns a snapshot into `presenton_pptx::Presentation`, which the existing `presenton-pptx`
  writer serialises. The mapper's rules are derived from black-box `html-to-any` probes (E6).
  The browser path is therefore also the oracle for the native path.
- **The other export-core tasks need no browser in the new design.**
  - `pptx-to-json` uses no browser even today (Node only, 0.5 s).
  - It becomes a native reader in `presenton-pptx`.
  - `json-to-image(s)` (template previews and the PreviewSlide tool) becomes the native scene
    renderer with a CPU rasteriser.
- **Runtime after Phase 3b.**
  - No Node and no export-core.
  - Chromium is optional: required only for Smart-slide export, and fetched or launched
    lazily.
  - Template decks, PDF, previews and PPTX import are in-process.

## 1. Upstream flow

```
 UI "Export" ─┐                                API: POST /api/v1/ppt/presentation/{id}/export
              ▼                                     POST /api/v1/ppt/presentation/generate (export_as)
 POST /api/export-presentation (Next route)          async tasks / webhooks / MCP
   format, id, title; cookie                              │ utils/export_utils.export_presentation
              │                                           │ services/export_task_service.export_from_url
              ▼ lib/run-bundled-presentation-export.ts    ▼
        node presentation-export/runner.mjs task.json   (same runner, spawned by FastAPI)
              │  task = {type:"export", url:"<NEXT_PUBLIC_URL>/pdf-maker?id=..#exportCookie=..",
              │          format:"pptx"|"pdf", title}
              ▼
        @presenton/export-core runTask ──► Puppeteer launches Chromium (per task)
              │
              ▼  Chromium loads /pdf-maker (full Next/React app):
        PdfMakerPage: GET /api/export-presentation-data/{id} (x-export-cookie) → FastAPI presentation
          #presentation-slides-wrapper > .main-slide[data-speaker-note] > .slide-export-inner.font-syne >
            ├─ v2 slide (slide.ui):  TemplateV2HtmlSlidePreview = templateV2UiToHtmlFragment(ui, fonts)
            │                        + fitTemplateV2HtmlText (autofit) + Chart.js canvases
            ├─ Smart slide:          html_content + Tailwind browser runtime + useSmartChartInjection
            └─ other (blank/V1):     SlideScale/V1ContentRender
          + useFontLoader(presentation.fonts), applyPresentationThemeToElement (CSS vars), PDF_PRINT_STYLE
              │
              ▼  export-core (closed):
        PPTX: DOM walk → PptxPresentationModel (text boxes, shapes, SVG→custGeom "Native Icon",
              <img>/<canvas>/styled pictures → PNG pictures) → OOXML writer
        PDF:  page.pdf (vector, text kept), 1280×720 px pages = 960×540 pt
              │
              ▼ response.json → path → moved to exports/users/<uid>/ → returned / served by
                /app_data/exports/... (FastAPI path) or /api/export-presentation/file?name= (Next)

 Template from PPTX:  POST /template/fonts-upload-and-slides-preview[/async], /template/mcp-upload
   python-pptx font rewrite → export-core "pptx-to-json" (Node only, no browser)
   → export-core "json-to-images" (Chromium; export-core's OWN JSON→HTML renderer, not the TS one)
   → slide_N.png (sent to the LLM as vision input by /template/layouts/create etc.)
 Template creation tool:  PreviewSlideTool (templates/v2/tools.py) → "json-to-image" → PNG to the LLM
 /template/init, /template/async: "pptx-to-json" again → raw_layouts (stored, and put in LLM prompts)
```

Export-core tasks the old stack uses: `export` (pptx, pdf), `pptx-to-json`, `json-to-images`
and `json-to-image`. It does not use `html-to-any`, `html-to-image(s)`, `pptx-to-html` or
`pptx-from-json`. The Rust server's `template_v2/export_task.rs` already delegates
`pptx-to-json` and `json-to-images` to the same Node runner. Export itself is not ported yet.

Observations that matter for parity (black box):

- **PPTX output of the open-source edition:**
  - Charts (`<canvas>`) and `<img>` icons become **PNG pictures**, not native charts.
  - Divs with backgrounds and SVGs become `custGeom` "Presenton Native Icon" shapes.
  - Text becomes text boxes:
    - geometry is the element's rendered rect, with the width + 2 px;
    - `wrap=none` when the text is on a single line, `square` otherwise;
    - `lnSpcPts` comes from the computed line-height.
  - `border-radius` on a div becomes `roundRect`.
  - Speaker notes come from `data-speaker-note`.
  - No fonts are embedded (`pptx_font_sources` is never passed).
- **`.slide-export-inner` carries the class `font-syne`.** Smart slides that set no font
  therefore export as **Syne** (golden 54).
- **Template V2 HTML depends on the host page.**
  - `/pdf-maker` renders `templateV2UiToHtmlFragment` inside the app's global CSS, with the
    Tailwind preflight, theme variables and the fonts from `useFontLoader`.
  - The standalone documents in `goldens/templates` are close but not identical hosts.
- **Font fallback is environment-specific.** In the golden environment, 200 of 3,623 template
  text boxes fall back to system fonts, because the family is not supplied (e.g. `"Albert
  Sans"`): 122 of them render in Liberation Serif. The old Docker image would use its own
  fontconfig fallback.

## 2. What "parity" means per output

| Output | Pinned by | Compared as | Parity target for the rewrite |
|---|---|---|---|
| Export HTTP responses (paths, errors, 401/400/422) | 51 steps 10, 15, 17, 19, 20, 22, 24–27; 52; 53; 54 steps 8, 10, 15, 18; 80 | masked JSON, exact | exact |
| PPTX (all exports) | 51 steps 16, 23; 52 steps 2, 7, 13; 53 step 5; 54 steps 11, 19; 56 step 1 path | `pptx-inspect` normalised structure, exact: shape order, kind, **name**, `xfrm` to 0.01 px, geometry kind/command count, fills/lines, text body (wrap, anchor, insets, autofit), paragraphs (algn, bullet, lnSpc, spcBef/Aft), runs (text, b/i, sz, colour, latin font), notes, background. **Picture bytes are not compared** (only `media_ext`/`stretch`) | exact. Geometry needs Chromium-identical layout, including LayoutUnit (1/64 px) rounding |
| PDF | 51 steps 18, 21; 52 steps 5, 15; 54 steps 9, 16 | page count + set of MediaBoxes (`0 0 960 540`), via regex over the raw file | exact. **Page objects must not be inside object streams**, or the harness regex counts 0 pages. Visual fidelity: rendered-page diff (§7) |
| Template preview PNGs | 57 step 4 (sha256), and the base64 PNGs in 57/58 LLM requests (45 image parts) | **byte-exact** | not reproducible by any renderer other than the identical Chromium build with identical fonts. Proposed deviation: compare dimensions and perceptual similarity (§8 Q2) |
| `pptx-to-json` output | 57 steps 0–2, 5–17 and 58 (raw layouts in the LLM prompts, template records) | exact JSON | exact. Pure parsing, deterministic |
| Template render HTML | `goldens/templates/*/*.html` (383) | exact HTML after whitespace normalisation | exact |
| Template render PNG | `goldens/templates/manifest.json` sha256 | byte hash (Chromium) | Chromium path: hash-identical (reproduced 382/383, see E2). Native raster: SSIM ≥ 0.98 per the plan |

## 3. Experiments (all reproducible; scripts in `tools/export-design/`)

The machine is x86_64 with 4 vCPU. Chromium 1243 (Playwright build) is at
`/opt/pw-browsers`, in two variants: full `chrome` and `chrome-headless-shell`. Memory is the
sum over the process tree, sampled every 50 ms from `/proc/*/smaps_rollup`. PSS is the fair
number, because Chromium processes share pages.

### E1: today's export runtime (`measure-export.mjs`)

The deck is built from golden layouts in the `#presentation-slides-wrapper > .main-slide` DOM
contract. It is run through `node presentation-export/runner.mjs`, exactly as FastAPI does
(task `html-to-any`, or the given task file).

| Task | Slides | Browser | Time | Peak tree PSS | Peak tree RSS | Node RSS |
|---|---|---|---|---|---|---|
| pptx | 1 | full chrome | 6.5 s | **674 MB** | 1,347 MB | 153 MB |
| pptx | 5 (incl. chart) | full chrome | 9.6–15.3 s | **922–957 MB** | 1,600–1,631 MB | 218–252 MB |
| pptx | 5 | headless-shell | 9.3 s | 766 MB | 1,101 MB | 235 MB |
| pdf | 1 | full chrome | 6.0 s | 715 MB | 1,466 MB | 141 MB |
| pdf | 5 | full chrome | 7.6 s | 729 MB | 1,482 MB | 139 MB |
| pdf | 5 | headless-shell | 6.8 s | 514 MB | 807 MB | 146 MB |
| json-to-images (template preview) | 3 | full chrome | 1.5 s | 480 MB | 1,307 MB | 101 MB |
| pptx-to-json | 3 | **none** | 0.47 s | 90 MB | 117 MB | 117 MB |

The real export path loads the full Next.js app in `/pdf-maker`, so it is at least this heavy.
Disk use:

| Component | Unpacked |
|---|---|
| export-core `node_modules` | 106 MB |
| Node runtime | about 100 MB |
| full Chromium | 392 MB |
| headless-shell | 283 MB (115 MB as tar.gz) |

### E2: what the browser contributes to a Template V2 slide (`measure-layout.mjs`)

All 383 golden layout HTMLs were loaded with the same asset routing as the golden recorder
(`serve-assets.mjs`, offline, no backend).

**Screenshots: 382/383 are hash-identical to `manifest.json`.** The exception,
`nova/01-editorial_title_summary_with_rotated_photo_collage_1302`, is not deterministic. This
validates the harness as a Chromium oracle.

Element boxes, over 22,148 elements:

| Kind | Count | Notes |
|---|---|---|
| Absolutely placed, rendered box equal to the inline box | 8,760 | |
| Absolutely placed, rendered box different | 300 | all rotated or transformed elements (the AABB differs) |
| Flex/grid children | 6,907 | 2,798 divs and 35 imgs have explicit sizes. 3,842 are text spans |
| In-flow | 6,181 | mostly text spans, SVG internals and list items |

Text boxes, 3,623 in total:

- 65 % one line, 18 % two lines, and up to 10+ lines.
- All are `white-space: pre-wrap`.
- Alignment: 67 % left, 25 % center, 6 % right, 1 % justify.
- **Autofit shrinks only 13 boxes, in 11 layouts.**
- 32 boxes use more than one platform font. 200 use system fallback fonts.

Other content: 80 layouts have Chart.js canvases. There are 762 SVGs and 1,955 `<img>`
elements, and 6 layouts with infographics. No layout contains math, but user content can
contain LaTeX runs.

**Conclusion.** Template V2 geometry is the TS renderer's own arithmetic (ported from
`flowLayout.ts`), plus flex/grid alignment of fixed-size boxes, plus text layout. It is not
general CSS.

### E3: a pure-Rust text stack against Chromium (`text-exp/`, parley 0.14 = harfrust + ICU4X line breaking)

The input is 3,406 text boxes, each with one custom font and a uniform style. Each case gives
the text, the font file, weight, size, letter spacing, absolute line height and content width,
together with Chromium's line count and single-line advance.

**Results:**

| Measure | Result |
|---|---|
| Same line count | **99.38 %** (3,385 of 3,406) |
| Single-line advance error (1,424 left-aligned cases) | within 0.1 px for 90.8 %, within 0.5 px for 98.8 %, within 1 px for 99.5 %. Median +0.004 px |
| Cost | 67 ms for all cases, 18 MB peak RSS, 3 MB binary |

**Remaining differences, all explainable:**

- **DMSans variable font:** the opsz axis is not set. Chromium applies
  `font-optical-sizing: auto`.
- **Trailing `\n` in pre-wrap.** In parley it adds an empty line; Chromium adds none.
- **Breaks at the boundary.** The experiment used integer `clientWidth`, while Chromium uses
  LayoutUnit widths.

The first attempt registered faces under their internal family names. That made weight
matching pick sibling faces and broke Bold aliases. The lesson: register every `@font-face`
under its CSS alias, exactly as the HTML declares it.

### E4: a lean browser fallback (`measure-browser.mjs`)

Lean means `chrome-headless-shell` driven over CDP. This is what the new design needs from a
browser: load the deck, then `printToPDF` (1280×720 px pages), one DOM snapshot, and one PNG
per slide. The client's own process is not counted: in production it is the Rust server.

| Browser / flags | Deck | Steps | Load | PDF | Snapshot | PNGs | Peak PSS | Peak RSS |
|---|---|---|---|---|---|---|---|---|
| full chrome, default | 5 | pdf + snapshot + png | 0.83 s | 0.22 s | 17 ms | 0.50 s | 545 MB | 1,028 MB |
| full chrome, lean flags | 5 | same | 0.83 s | 0.16 s | 14 ms | 0.40 s | 514 MB | 931 MB |
| headless-shell, default | 5 | same | 0.84 s | 0.14 s | 13 ms | 0.59 s | 433 MB | 680 MB |
| **headless-shell, lean flags** | 5 | same | 0.81 s | 0.15 s | 15 ms | 0.54 s | **426 MB** | **673 MB** |
| headless-shell, lean flags | 1 | pdf + snapshot | 0.81 s | | | | **344 MB** | 586 MB |

That is half of today's PSS. There is no Node, and the run is about 1 s instead of 6–15 s.
The snapshot (every element's box, 24 computed properties, text line rects) is 50 KB per
slide.

### E5: Blitz as a native HTML/CSS engine (`blitz-exp/`, blitz-dom/html 0.3.0-beta.8)

Blitz laid out 371 golden layouts. The 11 layouts with autofit shrink were skipped, because
autofit is JavaScript. `@font-face` rules were registered into Parley under their CSS names,
and there was no network.

**Results:**

| Measure | Result |
|---|---|
| Element count identical to Chromium | in every layout |
| Divs, max-edge error ≤ 0.5 px | 95.4 % raw. **98.3 %** after removing 403 cases where Chromium's `getBoundingClientRect` returns the transformed AABB and Blitz does not |
| Imgs | 89 % raw, 94.4 % adjusted |
| Text spans, horizontal extent within 0.5 px | 94.5 %. Vertical extents differ by definition: inline-box height is content area vs line box |
| No layout | is within 1 px for every element |
| Cost | 3.4 s for 371 layouts (9 ms each), **23 MB** peak RSS |
| Build | +17 MB binary (Stylo), 1 min 50 s release build |

**Conclusion.** Blitz is promising for Smart slides once Tailwind is compiled natively and
chart scripts are captured. It is not exact enough today to reproduce golden geometry at
0.01 px. For Template V2, a dedicated subset engine (E2/E3) is both smaller and more
controllable.

### E6: export-core's DOM→PPTX rules can be probed black-box (`html-to-any`)

The task `html-to-any` takes an HTML probe and returns a PPTX. One probe deck (9 elements)
gave rules like these:

| HTML | PPTX |
|---|---|
| plain div with a background | `rect` with a solid fill |
| `border-radius:12px` | `roundRect adj 24000` |
| `border:2px` | line `w=2`, with `xfrm` including the border |
| single-line text in a 600 px box | `w = text width + 2`, `wrap=none` |
| wrapped text | `w = box + 2`, `wrap=square` |
| text in a flex-centred span | the span's own rect (806.64, 188.5) |
| `<svg>` | "Presenton Native Icon" `custGeom` |
| `<ul>` | `buChar •` paragraphs |

This is the same method that produced `docs/pptx-field-map.md` for `pptx-from-json`.

## 4. Which parts need a browser

| Content | Needs a layout engine? | Native feasibility |
|---|---|---|
| Template V2 element boxes | no: the TS renderer computes them (port `flowLayout.ts`, `htmlElementSize`, `flexExpandedSize`) | high |
| Flex/grid alignment of fixed-size children | trivial subset (justify, align, gap, wrap, `grid-template-columns: repeat`) | high |
| Text wrapping, line boxes, single-line `wrap=none` decision, autofit | yes, as text layout: shaping + UAX#14 + CSS pre-wrap rules + 1/64 px LayoutUnit | high (E3 99.4 % before any tuning) |
| Images (object-fit, focus, flip, radius, clip-path) | no: geometry from the JSON; pixels by our rasteriser (pixels are not pinned in PPTX) | high |
| Icons (SVG via `/api/update-svg` recolouring) | no: `usvg` paths become custGeom, raster via resvg | high |
| Charts (Chart.js 4.5.1 + datalabels on `<canvas>`) | only the canvas rect matters for the PPTX golden. The chart becomes a PNG picture whose pixels are not compared | rect: high. Pixels: medium (a native Chart.js look-alike, or render the chart in the lazy browser) |
| Infographics (27 kinds) | renderer arithmetic + SVG | high, large surface |
| LaTeX runs (KaTeX MathML) | yes (MathML layout) | medium. Done, see §13 |
| Smart slides (LLM HTML + Tailwind runtime + `<script>` charts) | **yes**: arbitrary CSS and JS | browser now. Blitz + native Tailwind + QuickJS later |

## 5. Recommended architecture

```
                      presentation (DB)
                           │
         ┌─────────────────┴──────────────────┐
  v2 slide (ui JSON)                    Smart slide (html_content)        PPTX upload
         │                                     │                               │
  presenton-scene::html  (port of the TS       │                       presenton-pptx::reader
  renderer, exact HTML = goldens/templates)    │                       (pptx-to-json, native,
         │                                     │                        exact JSON)
  presenton-scene::layout (native)      presenton-browser (lazy CDP)          │
  renderer arithmetic + flex/grid subset  ─ export page = /pdf-maker DOM     ▼
  + parley text + autofit port              contract built by Rust      raw layouts → scene
         │                                  ─ injected snapshot.js             │
         └──────────────┬──────────────────────┘                               │
                        ▼                                                      │
                 BoxSnapshot (per slide: boxes, computed styles, text lines,   │
                 images/canvases/SVG refs, notes)                              │
                        │                                                      │
         ┌──────────────┼───────────────────────────┐                          │
         ▼              ▼                           ▼                          ▼
  snapshot→PPTX mapper  presenton-render::pdf  presenton-render::raster ◄── template previews
  (clean-room rules     (krilla; vector text,  (vello_cpu/tiny-skia +      (json-to-image(s)),
   from html-to-any     subset fonts)          resvg; PNG pictures,        PreviewSlide tool
   probes)              or CDP printToPDF      chart PNGs, previews)
         ▼              for browser slides
  presenton-pptx::write (existing)
```

### 5.1 The key decision: `BoxSnapshot` as the single intermediate

- **What it is.** A per-slide list of rendered boxes in paint order. Each box carries its
  border-box rect, transform, the computed style subset export-core's rules use, text line
  fragments (runs with font, size, weight, colour, letter spacing, line height) and replaced
  content (image source and fit, canvas, SVG). This is what export-core reads from the DOM.
  Its schema is ours.
- **Two producers:**
  1. `snapshot.js` in Chromium. This is our own clean-room script, not export-core's.
  2. `presenton-scene::layout` (native).
- **One consumer chain.** The Rust mapper (rules from E6-style probes) feeds the existing
  `presenton-pptx` writer.
- **The browser path becomes the oracle.** For any slide, native and browser snapshots can be
  diffed box by box, at 0.01 px, with no export-core involved. Native coverage can grow
  safely: a slide is exported natively only if its feature set is covered. Otherwise it goes
  to the browser, per slide.

### 5.2 PDF

- **Native (template slides).** `krilla` draws from the snapshot or display list:
  - glyph runs with subset embedded fonts, so text is selectable;
  - vector shapes and SVG paths;
  - images;
  - charts drawn natively.
  - Pages are 960×540 pt. Page dictionaries are kept out of object streams (harness
    requirement, §2).
- **Browser slides.** CDP `Page.printToPDF` per slide (or for the deck), with the same
  `@page` CSS as `PDF_PRINT_STYLE`.
- **Mixed decks.** Pages are merged with `lopdf` (or krilla's PDF embedding), without
  re-rasterising.
- **Alternative considered: always print through the browser.**
  - Pro: lowest fidelity risk.
  - Con: costs 344–426 MB per export.
  - Rejected for template decks: only page count and media box are pinned, and a visual
    diff gate (§7) covers fidelity.

### 5.3 Raster (template previews, PreviewSlide tool, PNG pictures in PPTX)

- `presenton-render::raster`, using `vello_cpu` (already in the workspace's registry cache)
  or `tiny-skia`, plus `resvg`.
- `json-to-image(s)` used export-core's own JSON renderer. We render the same JSON with
  `presenton-scene`, which the editor and the export also use. The output is visually
  equivalent, not byte-equal (§8 Q2).
- PNG pictures inside a PPTX (styled images, chart canvases, icons) are not pinned by
  goldens. They are rendered natively at 2×, as `presenton-pptx` already does for styled
  pictures.

### 5.4 Smart slides

- **Default: `presenton-browser`.**
  - `chromiumoxide` (CDP) with `PUPPETEER_EXECUTABLE_PATH` or a system Chromium.
  - Otherwise a pinned `chrome-headless-shell`, fetched to `$APP_DATA/cache/chromium` on
    first use (115 MB download, 283 MB unpacked).
  - One browser with one page, lean flags, killed after 60 s idle. A semaphore bounds
    concurrent exports.
- **The export page.** The Rust server builds it as a self-contained document reproducing the
  `/pdf-maker` DOM contract:
  - `PDF_PRINT_STYLE`, the `.main-slide`/`.slide-export-inner.font-syne` wrappers, theme CSS
    variables, `@font-face` rules for the presentation fonts;
  - the vendored Tailwind browser runtime and Chart.js;
  - a port of `useSmartChartInjection` (128 lines, open source).
  - It is delivered with `Page.setDocumentContent` or an internal one-shot URL. No Next.js is
    involved.
- **Then:** wait for fonts, charts and a quiet DOM, run `snapshot.js` (PPTX) or `printToPDF`
  (PDF).
- **Later (gated).** Blitz, plus Tailwind compiled in Rust, plus QuickJS capturing Chart.js
  configs (scripts and styles done, see §11). A slide is enabled natively only when its snapshot matches the browser's on a
  Smart-slide corpus (E5 shows 98 % of boxes today). Until then Chromium stays the only
  external runtime, and only Smart-mode users pay for it.

### 5.5 PPTX import (`pptx-to-json`)

- A native reader in `presenton-pptx`: zip + quick-xml.
- The spec is black-box: outputs on a probe corpus of PPTX files (qa-assist fixtures, parity
  `deck.pptx`, `python-pptx`-generated probes per feature), recorded like
  `goldens/pptx/probes`.
- It writes `presentation.json` plus the `fonts/` and `images/` directories in the same
  layout.
- No browser and no layout: it is pure parsing.

### 5.6 Alternatives considered

| Option | Fidelity risk | RAM per export | Disk | Size of work | Verdict |
|---|---|---|---|---|---|
| A. Keep export-core + Node + Chromium (status quo, delegated) | none | 670–960 MB PSS, 6–15 s | Node + 106 MB + Chromium 392 MB | small | interim only (§6 S1) |
| B. Rust + lean headless-shell for **every** slide, our snapshot mapper | low (Chromium layout) | 344–426 MB, about 1 s | Chromium 283 MB (lazy) | medium | fallback / oracle |
| **C. Native scene for v2 + B for Smart slides (recommended)** | medium on text (E3: 99.4 % before tuning). Gated by the B oracle | < 120 MB target, < 0.3 s per deck | 0 for v2. Chromium lazy for Smart | large | **recommended** |
| D. Blitz for everything (v2 and Smart) | medium-high today (E5) + no JS | about 25–60 MB | +17 MB binary | medium + Tailwind/QuickJS | later, for Smart, gated |
| E. Native PDF only, PPTX via browser | — | browser on every PPTX | — | — | no: PPTX is the common format |

## 6. Work breakdown (independent streams)

S1 unblocks the scenarios. S2–S4 build the native template path, S5 the browser path, S6–S8
the rest.

| Stream | Content | Depends on | Acceptance |
|---|---|---|---|
| **S1 Export surface + interim backend** | Routes:<br>• `POST /api/v1/ppt/presentation/{id}/export`<br>• `POST /api/export-presentation`<br>• `GET /api/export-presentation/file` (name validation, owner dirs)<br>• `GET /api/export-presentation-data/{id}` (401 without `x-export-cookie`)<br>• `export_as` in generate / edit / derive / async / webhooks / MCP<br>• filenames (`safe_export_basename`), `exports/users/<uid>/`<br>An `Exporter` trait. The interim backend serves a server-rendered `/pdf-maker` deck page (from S2) and runs the existing Node runner (`export` task), like `template_v2/export_task.rs` | S2 for v2 HTML | 51 steps 10, 15–27; 52; 53; 54 steps 8–11, 15–19; 80 HTTP snapshots identical. PPTX/PDF bodies identical when the same export-core and Chromium are used |
| **S2 `presenton-scene::html`** | Port of `template-v2-json-to-html.ts` and its dependencies (`flowLayout.ts` 713 lines, chart config, 27 infographics, `svg-color`, math markup, autofit script inlining). Also the `/pdf-maker`-equivalent deck document: wrapper, print CSS, fonts, theme variables | — | `goldens/templates` 383 HTML exact. Deck screenshots hash-identical in pinned Chromium (`tools/export-design/measure-layout.mjs`: 382/383 baseline) |
| **S3 Snapshot + DOM→PPTX mapper (clean-room)** | `snapshot.js` and its JSON schema. A probe corpus `goldens/pptx/html-probes/*.html` + export-core `html-to-any` outputs (normalised), with a recorder like `tools/goldens/export-core/probe.mjs`. `docs/html-pptx-map.md` (rules). The Rust mapper feeding `presenton-pptx` | S2 (for the deck corpus) | Every HTML probe, all 383 layouts as one-slide decks, and the scenario decks: `pptx-inspect` output identical to export-core's on the same Chromium |
| **S4 `presenton-scene::layout` (native)** | Renderer arithmetic, the flex/grid subset, the text engine (parley; CSS pre-wrap and trailing-newline rules; LayoutUnit 1/64 px; opsz/variable axes; `@font-face` alias registration; deterministic fallback fonts), the autofit port, images/SVG/canvas boxes, transforms. Emits a `BoxSnapshot` | S2, S3 | Native snapshot equals the browser snapshot (S5) at 0.01 px for all boxes on the 383 layouts + a generated-content corpus (text-length sweeps, all fonts, autofit edge cases, RTL/CJK). 51/52/53 PPTX goldens identical with no browser. Peak RSS ≤ 120 MB, ≤ 300 ms for a 10-slide deck |
| **S5 `presenton-browser`** | chromiumoxide, discovery + pinned headless-shell fetcher, lazy launch, 60 s idle kill, crash recovery, concurrency limit, `Page.setDocumentContent`, waits (fonts, charts, quiet DOM), `printToPDF`, snapshot, PNG capture. Smart export page (Tailwind runtime, chart injection port) | S3 | 54 steps 8–11, 15–19 PPTX/PDF identical. Browser PSS ≤ 450 MB during export and 0 when idle after 60 s. Works with `PUPPETEER_EXECUTABLE_PATH` and the system `chromium` |
| **S6 `presenton-render`** (pdf, raster) | krilla PDF (fonts subset, CJK/RTL shaping through parley), vello_cpu/tiny-skia raster, resvg, a Chart.js-compatible chart painter (bar/line/area/pie/doughnut/radar/polar/scatter/bubble + datalabels), page merge with browser PDFs | S4 | PDF page count + media box goldens. Visual: rasterised PDF pages vs Chromium PDF, SSIM ≥ 0.98 on the 383 layouts. Chart PNG SSIM ≥ 0.95 vs Chart.js on a chart corpus |
| **S7 `presenton-pptx::reader`** (pptx-to-json) | Native reader + fonts/images extraction; outputs scoped like `_scope_conversion_artifacts` | — | Black-box corpus identical to export-core `pptx-to-json` (exact JSON, same files). 57/58 template-creation prompts identical (the raw-layouts part) |
| **S8 Native previews** | `json-to-image(s)` → scene + raster. PreviewSlideTool, `fonts-upload-and-slides-preview` | S4, S6, S7 | 57/58 green under the approved PNG deviation (§8 Q2). Perceptual similarity vs export-core previews ≥ threshold. Removes Node from the image |
| **S9 Removal + budgets** | Remove the Node runner paths (keep env vars as accepted and ignored). Docker `latest` (with headless-shell + Noto) / `slim` (lazy fetch). Baseline measurement | all | `baseline/measure.py`: v2 export ≤ 120 MB peak, no Chromium process. Smart export ≤ 450 MB, killed when idle. Image budget |

Each stream ships with its fixture tests (`cargo test`), and with the relevant parity
scenarios added to `tools/new-stack/passing.txt` once they are identical.

## 7. Runtime dependencies

| Dependency | Needed for | Required? |
|---|---|---|
| Rust crates: `parley` (harfrust, skrifa, ICU4X segmenter), `krilla`, `vello_cpu` or `tiny-skia`, `resvg`/`usvg`, `lopdf` (merge), `chromiumoxide` (feature `browser`) | everything | compiled in. Estimated +6–10 MB binary without Blitz. Blitz would add about 17 MB (E5) |
| Font files: template fonts (app data), vendored Google Fonts, a **deterministic fallback set** (Liberation Sans/Serif or Noto Sans/Serif; Noto CJK/Arabic fetched lazily) | text layout, PDF, previews | required: small base set, CJK lazy |
| Chromium (`chrome-headless-shell` pinned, system Chromium, or `PUPPETEER_EXECUTABLE_PATH`) | Smart-slide export (PPTX/PDF). Optional native-path fallback for unsupported features (exotic charts, §12) | **optional, lazy**, idle-killed. In `presenton:latest`, fetched on first use in `slim` |
| Node, export-core, Puppeteer | — | removed after S8/S9 (S1 interim only) |

## 8. Decisions (2026-12-22)

| # | Question | Decision |
|---|---|---|
| 1 | Chromium for Smart slides | `chrome-headless-shell`, started on demand and stopped when idle; **bundled in the Docker image** (+~115 MB compressed). Desktop builds may use a system Chromium. No Node. |
| 2 | Template preview PNGs | **Native rasteriser.** Deviation `export-preview-raster`: compared by dimensions + perceptual similarity; base64 image parts masked as `<png WxH>` in LLM request diffs. |
| 3 | PPTX geometry | **~0.5 px tolerance** accepted (deviation `export-geometry-tolerance`); every standard slide stays native. |
| 4 | Missing font families | Fixed, documented fallback chain reproducing the golden environment's result (no visible change, no deviation). Decided by the implementer, not asked. |
| 5 | Charts in PPTX | **Native editable charts** with embedded workbook (deviation `export-native-charts`). |
| 6 | Interim Node/export-core backend (S1) | **Dropped.** Export routes land directly on the native and on-demand Chromium paths; no release ships the unlicensed export-core. Decided by the implementer, not asked. |

The original questions follow for reference.

## 8a. Open questions (as asked)

1. **A lazily launched Chromium for Smart slides.**
   - Proposal: allow it, as `chrome-headless-shell`, fetched or bundled. The cost is
     344–426 MB for about 1 s per export, and 0 when idle.
   - Smart slides are arbitrary HTML with Tailwind and scripts, so no native engine
     reproduces them exactly today.
   - Should the default Docker image bundle it (+115 MB compressed), or fetch it on first
     Smart export?
2. **Template preview PNG parity** (57 step 4 sha256, and 45 image parts in the 57/58 LLM
   requests).
   - Byte equality is only possible with export-core's renderer on the identical Chromium
     build and fonts.
   - Proposal: an approved deviation. The harness compares downloaded PNGs by dimensions plus
     perceptual similarity, and the request diff replaces base64 image parts with
     `<png WxH>` plus a perceptual check.
   - Alternative: keep browser rendering for previews, with Chromium required for template
     creation.
3. **PPTX geometry tolerance.**
   - Goldens compare `xfrm` at 0.01 px and font sizes exactly. The native path aims for exact
     results: it emulates LayoutUnit and the same text rules.
   - Accept a tolerance (e.g. 0.5 px for position and size) as a deviation, so a few boxes
     whose wrap point differs by sub-pixel amounts do not block native export? Or require
     exactness and send such slides to the browser?
4. **Font fallback.**
   - In the old stack, families that are referenced but not supplied fall back to whatever
     fontconfig resolves: Liberation Serif in the golden environment, other fonts in Docker.
     An example is `"Albert Sans"` in the swift template.
   - Proposal: a fixed, documented fallback chain (same in Docker and desktop), or resolve
     such families through the vendored or Google Fonts (a visible improvement, needs a
     deviation).
5. **Charts in PPTX.**
   - The open-source export-core writes charts as PNG pictures. `presenton-pptx` can already
     write native, editable charts (with an embedded workbook).
   - Keep PNG (parity), or switch to native charts (a deviation that changes the 51/52 PPTX
     structure)?
6. **Interim S1.** Is it acceptable that the first Rust export release still shells out to
   Node + export-core (as the template pipeline does today) until S3–S5 land?

## 9. Risks

- **Exact text geometry.** E3 shows the approach works. The last 0.6 % needs CSS pre-wrap
  edge cases, LayoutUnit rounding and variable-font axes. The S4 acceptance gate is the
  snapshot oracle, not hand inspection.
- **Export-core rule coverage (S3).** The mapping is heuristic: names, +2 px widths,
  raster-vs-native decisions. The probe corpus must cover every CSS feature the renderer and
  Smart slides emit. Each rule is recorded in `docs/html-pptx-map.md` with its probe.
- **Host-page differences.** `/pdf-maker` applies Tailwind preflight, theme variables and
  `font-syne`. S2's deck document must reproduce them. This is verified by screenshot hashes
  against the real `/pdf-maker` from the old stack (record once with `tools/old-stack`).
- **Chromium drift.** Pin the headless-shell revision. Goldens for the browser path are tied
  to it.

## 10. Experiment scripts

All live in `tools/export-design/`:

| Script | Role |
|---|---|
| `serve-assets.mjs` | offline asset routing identical to the template golden recorder |
| `measure-layout.mjs` | E2: Chromium boxes, text metrics and platform fonts per layout; screenshot hash check |
| `measure-export.mjs` | E1: export-core black-box runs with process-tree PSS/RSS sampling (`html-to-any`, or any task file such as `pptx-to-json` / `json-to-images`). Also used for E6 probes (`--html`) |
| `measure-browser.mjs` | E4: lean headless browser cost (PDF, snapshot, PNG) |
| `extract-text-cases.py` | E3 input: text cases from the E2 dump |
| `text-exp/` | E3: standalone cargo project, `cargo run --release -- <text-cases.json>` |
| `blitz-exp/` | E5: standalone cargo project, `cargo run --release -- goldens/templates <layout-dump> <templates> <nextjs/public>` |

Commands used, where S is the scratch directory and src is the upstream checkout:

```
NODE_PATH=$(npm root -g) node tools/export-design/measure-layout.mjs --upstream $S/src --templates $S/src/templates --goldens goldens/templates --out $S/exd/layout
node tools/export-design/measure-export.mjs --upstream $S/src --templates $S/src/templates --goldens goldens/templates --work $S/exd/e1 --format pptx --layouts <5 golden layouts> [--chromium <headless-shell>]
NODE_PATH=$(npm root -g) node tools/export-design/measure-browser.mjs --deck $S/exd/e1/deck.html --exe <chrome> --flags lean --steps pdf,snapshot,png --upstream $S/src --templates $S/src/templates
```

The text cases for E3 are extracted from the E2 dump. The extraction maps each Chromium
platform font to its file by PostScript name with fontTools, and keeps single-font,
uniform-style, unshrunk boxes. The extraction is `extract-text-cases.py <upstream> <layout-dump> <out.json>`, run with the measure venv, which has fontTools.

## 9. Obscura as a Chromium replacement (evaluated 2026-12, not adopted)

[Obscura](https://github.com/h4ckf0r0day/obscura) 0.2.9 (Rust + V8, Apache-2.0) has its own
layout engine and speaks CDP. 37 MB compressed against 105 MB for chrome-headless-shell.
Same decks, same CDP commands and `snapshot.js`, compared with chrome-headless-shell:

- `smart-54` (Tailwind browser runtime, the case Chromium is kept for): utility classes had
  no effect and the first slide rendered blank white. Cause not investigated; the harness
  waited for the deck's ready flag, not for Tailwind specifically.
- 19 decks that completed: 80% of boxes within 0.5 px, 21% of text nodes (wrong
  `getClientRects` lines on 263 of 433 text nodes, although screenshots wrap alike).
- `getComputedStyle` returned an empty string for many properties the mapper reads
  (background-image, box-shadow, filter, clip-path, ...).
- `gen-autofit` hung; `gen-variants`, `tpl-civic` and `tpl-dynamic` never became ready
  within about 15 s (Chromium: 0.4-1.3 s). The run hit its time limit there, so the other
  14 template decks and Obscura's memory use were not measured.
- Its PDF output is raster only.

Worth another look when Tailwind's browser build and computed styles work.

## 11. Smart slides without a browser: scripts and styles (2026-12)

Step 1 of dropping Chromium for Smart slides. `presenton-smart` computes what the page's
scripts do before layout; `presenton_scene::layout` puts the result into the document and lays
it out. Off by default: Smart slides still go to Chromium. `PRESENTON_EXPORT_BACKEND=native`
takes the new route, and slides whose scripts need a browser (`Gap::SmartScript`) still fall
back one by one.

- **Same JavaScript, no page.** The vendored Tailwind browser build, Chart.js and
  chartjs-plugin-datalabels (146 KB compressed in the binary) run in QuickJS-NG (`rquickjs`).
  Tailwind gets the class names and returns the style sheet, byte for byte Chromium's. The slide
  scripts run against the real Chart.js on a small DOM (`js/dom.js`), an `en-US` number formatter
  (`js/intl.js`) and a canvas that records drawing calls (`js/canvas.js`). A stub `Chart` would
  have to imitate scriptable options, tick callbacks and plugins; the real one just runs them.
- **Two results per chart.** The `ChartSnapshot` the in-page walker takes, for the native PPTX
  chart, and `ChartSnapshot::drawing`, the recorded canvas calls, which
  `presenton_render::chart::replay` paints for PDF and pictures.
- **CSS.** The layout's CSS engine reads the generated sheet directly: nesting, `@scope`,
  `@layer` order, `@supports`, `@property`, non-inherited custom properties, math functions,
  `oklch()` / `oklab()` / `color-mix()`, logical properties, gradients `in oklab`.
- **Isolation.** The scripts are model-written and QuickJS is C, so they run in a child process:
  this binary started again with an empty environment, JSON on stdin and stdout, two at a time.
  In the engine: 1 s per slide, 5 s for all scripts, 5 s for Tailwind, 64 MB heap per realm, bounded
  stack, drawing and output. Around it: `setrlimit` (1 GB address space, 20 s CPU, no files
  written, no core dumps) and a 15 s kill. A slide that hits an engine limit goes to the browser
  alone; when the process dies, all Smart slides of that deck do. Against the same work in
  process the child costs about 8 ms and 7 MB more, and it is needed: some QuickJS built-ins
  (`Array.prototype.sort` on `{length: 2**32 - 1}`) never check the deadline, and the release
  profile aborts on panic.
- **Markup is untrusted too.** Layout runs in the server process, so slides nested deeper than 64
  elements or with more than 20,000 nodes or 200 KB of text, and decks needing over 100,000 box
  layouts (the development set needs at most 846), are left to the browser.

Per deck of `parity/smart-corpus` (17 decks, 96 slides): 65-284 ms, median 128 ms, 15-19 MB peak
in the child. CSS is identical for 17 of 17 decks, chart settings for 26 of 26 charts, and no
slide has a script gap.

Script gaps (the slide goes to the browser): changing the slide's content, classes or ids;
reading layout, computed styles or media queries; delayed or repeating timers; network, storage
and other browser objects; locales other than `en-US` and date formatting; canvas shadows,
patterns, pictures, pixel access, outlined or gradient text, conic gradients and unusual
blending; drawing on a canvas without Chart.js.

Canvas text is measured in the font it is painted in, which only the server has: the child writes a
question per text on stdout (at most 20,000 per deck, 1,000 bytes each, remembered) and reads the width
on stdin. Without an answer Liberation Sans is assumed. Waiting does not count as the script's time.

Regenerating fixtures: `presenton-scene`'s `smart-request` example writes the request of a deck
document, `presenton-smart`'s `resolve` runs it, and `layout-snapshot` accepts documents with
Smart slides as they are.

## 12. Smart slides without a browser: layout and painting (2026-12)

Step 2. The default is unchanged (§11). Results: `parity/smart-corpus/README.md`.

- **Structure.** `layout/boxes.rs` builds a box tree from the document (anonymous boxes, markers,
  pseudo-elements, table fix-up), `sizing.rs` sizes boxes and keeps what it has measured, and there
  is a module per formatting context: `block.rs` (with floats), `flex.rs`, `grid.rs`, `table.rs`,
  `columns.rs`, `abs.rs`, `text.rs` with `para.rs`. `vertical.rs` turns horizontal results for
  vertical and sideways writing modes. `ua.css` and `hints.rs` hold the browser's default styles and
  the presentational attributes.
- **Speed.** Intrinsic sizes and layouts are cached per box, so nested flex and grid containers take
  linear time: 14 levels 2-4 ms, 120 levels under 30 ms (before: 2.9 s for 14).
- **Lengths** are 1/64 px in 64-bit integers: Chromium saturates at 32 bits, here inputs are cut to
  size and sums cannot overflow. Selector matching prunes failures as Blink does, so chains of
  combinators cannot multiply the work.
- **Gaps.** `SlideCoverage::native` accepts only `Chart` and `ImageSize`; all others send a template
  slide to the browser: `Math` (what of it, see §13), `GridPlacement` (`subgrid`, `masonry`), `AtomicInline` (blocks in
  inline boxes that have edges or text beside them), `WritingMode` (upright characters or horizontal boxes in vertical
  text), `GeneratedContent` (counters, pictures), `Columns`, `FormControl`, `Display` (ruby, MathML,
  `zoom`, `shape-outside`, container queries, `lh` units, ...), `TextFeature` (`text-wrap: pretty`,
  `hyphens: auto`, tabs, `::first-line`, Thai, Lao, Khmer and Burmese, whose line breaks need a
  dictionary), `Effect` (shapes and filters by `url()`, picture borders, `foreignObject`, `textPath`,
  animation, turbulence and lighting in SVG) and `Backdrop`. Floats and tables are no longer gaps.
- **Snapshot.** The native producer adds what the painter needs and `snapshot.js` does not record:
  geometry and text of `::before`, `::after` and list markers, and the pieces of wrapped inline
  boxes. All optional, so recorded snapshots stay valid.
- **Painter.** `gradient.rs`: linear, radial, conic and repeating gradients, premultiplied and in
  Oklab, tiled. `effects.rs`: `filter` functions and colour emoji. Also gradient `mask-image`,
  `background-clip: text`, `mix-blend-mode`, dashed, dotted and double borders, vertical text,
  ellipses, inherited text decorations. Filters, conic gradients and dense patterns are pictures in
  PDF. Not painted: `backdrop-filter`. `shapes.rs`: `clip-path` with `calc()`; what is not
  understood does not clip. `strokes.rs`: outlines, column rules, text strokes and decorations.
  Stacking contexts are painted in the order of CSS 2.1 appendix E.
- **SVG.** `layout/svg.rs` writes what style sheets, `var()` and CSS transforms say about inline SVG
  elements into the markup. `svgtext.rs` replaces `<text>` by outlines in the slide's fonts, so it
  cannot be selected in the PDF; `svgeffects.rs` paints patterns, masks and filters (`filtra`, the
  latter two as pictures in PDF). Linked pictures come from the export's resources only: usvg by itself
  would read local files. PPTX embeds the markup, and PowerPoint sets its text in its own fonts.
- **Fonts.** Characters missing from a family list go to the files `fc-match` gives Chromium on the
  reference machine, in its order (`CHAR_FALLBACK`). `fonts-freefont` and `fonts-tlwg`, which it has for
  Devanagari and Thai, are not in the Docker image; there the next font with the character is used.
- **Tests.** `crates/presenton-scene/tests/css_layout.rs` compares 392 small pages with Chromium's
  geometry (`tools/scene-layout/css-layout.py` records them) and has 23 that must raise a gap, `tests/smart.rs` has the hostile
  markup, `presenton-render/tests/effects.rs` the painting.

## 13. Formulas without a browser, and a work budget for the painter (2026-12)

- **What Chromium shows.** `deck-runtime.js` fills each `span[data-presenton-math]` of a Template V2
  slide with KaTeX's MathML. The generic family `math` gives Liberation Serif on the reference
  machine and in the Docker image. It has no MATH table, so brackets, roots and arrows are not
  stretched, sizes come from the fallbacks of MathML Core, and characters it lacks (Greek italics,
  letters of other alphabets) come from the fallback chain. `\boxed` and `\cancel` show no box and
  no stroke. The native path reproduces that, not better typesetting.
- **Markup.** The same KaTeX as in the page runs in the child process of §11 (`presenton-smart`,
  `formulas.rs`): 500 ms and 32 MB per formula, 3 s per deck. katex-rs was measured too, and
  dropped: a recursive macro takes all memory (the release profile aborts), titles of error messages
  differ, and it adds 1.3 MB while KaTeX and QuickJS are in the binary anyway.
- **Layout** (`presenton-scene/src/layout/math`). MathML Core as Blink does it: one file per
  algorithm, `operators.rs` with the operator dictionary, `rules.rs` with the user agent style sheet.
  Boxes are as high as their ink, in whole pixels per glyph. Fonts are now used at sizes cut to
  1/100 px on every slide, as Blink does (`Style::used_size`).
- **Snapshot.** `Node.math` holds what is drawn but is not text: fraction and root bars, glyphs of
  operators, accents without a width. The mapper ignores it: as with the browser, each token is a
  text box in PPTX, and bars and root signs are missing there.
- **Gaps.** `Gap::Math` remains for: formulas KaTeX did not finish or whose markup is nested deeper
  than 80 or has over 5,000 nodes; a first font with a MATH table (stretching is written, but still
  up to 2.3 px off); emoji; characters Chromium composes or takes from fonts outside the chain
  (`verified.rs`); right-to-left formulas; and `mmultiscripts`, `rowspan`, `columnspan`, margins and
  `ch` lengths, none of which KaTeX writes.
- **Painter budget** (`presenton-render/src/budget.rs`). Work is counted in units of about a
  nanosecond: pixels of layers, clips, blurs and pictures, points of paths, characters. A picture or
  page may take 6e9, a renderer ten times that, open layers 240 MB, stacking contexts 200 levels.
  Beyond it the renderer returns `Error::TooMuchWork`; the export then uses the browser, or fails
  where there is none.
- **Tests.** `tests/fixtures/css-layout/math.json` (Chromium's geometry), `tests/formulas.rs` in
  `presenton-scene` and `presenton-smart`, `presenton-render/tests/budget.rs`.

## 14. Chromium becomes optional (2026-12)

`auto` now takes the native path for Smart slides too. The browser gets only slides with a gap
(§12, §13) and only if one is installed; without one those features are approximated and logged as
a warning. An export fails instead of losing content in two cases: the scripts of a deck could not
be run at all, or a Smart slide is too large to lay out (`Gap::TooLarge`). The default container image has no
Chromium; `--target with-chromium` builds the one that does (docker/README.md).

In `parity/smart-corpus` 12 of 207 slides have a gap. The causes in the development sets: vertical
Japanese (3 slides), `hyphens: auto`, `shape-outside` and `backdrop-filter` (1 each).
