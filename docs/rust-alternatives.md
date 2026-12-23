# Rust alternatives for presenton-rs's third-party runtime parts (2026-12-23)

Discovery only. "Measured" = run here. "Docs" = the repo's docs/resources.md.
"Claimed" = someone else's figure. "Untested" = not run.

## Conditions
- x86_64, 4 vCPU, 15 GB RAM, Linux 6.18.44, cargo 1.97.1. Release, fat LTO, 1 CGU, stripped, `-j4`.
- Final timings: median of 5 runs at load about 1 (`scripts/time5.py`). Earlier engine micro-timings: one run at load about 4.
- gz = `gzip -9` of a standalone test binary. A shared-dependency saving inside `presenton` was not measured,
  so Blitz/anydoc sizes are upper bounds.
- **Corpus limit:** the existing decks contain one real Smart deck (smart-54, 2 slides). The other 12 are synthetic
  slides I wrote from the prompt rules in `generation/smart.rs`. 340 boxes, 152 text nodes. Percentages on it are
  indicative, not a parity result.
- Box match = every edge within 0.5 px of Chromium (`tools/scene-layout/diff-snapshots.py`).

## 1. Chromium
Present cost (docs): 104.8 MB compressed / 232.8 MB, about 14 MB of shared libraries, Smart export peak 650 MB RSS / 406 PSS.
It is needed for Smart slides, and for template slides with maths or the other gaps of docs/export-design.md §12.

### 1a. Tailwind and scripts without a browser (measured)
| Candidate | Raw / gz | 14 decks | Peak RSS | Result |
|---|---|---|---|---|
| rquickjs 0.15.0 (MIT; QuickJS is C) running real tailwindcss 4.3.3 | 3.64 / 1.44 MB (+0.76 gz over base) | 468 ms | 16 MB | CSS byte-identical to the browser runtime, 14/14 |
| boa_engine 0.22.0 (pure Rust) | 10.66 / 3.89 MB (+3.2 gz) | 1687 ms | 47 MB | also 14/14 |
| encre-css 0.21.1 (MIT, pure Rust generator) | 2.43 / 0.87 MB (+0.19 gz) | ~0.1 ms/deck | 11 MB | in Chromium: 93.8% of boxes; colours, fonts and table borders differ. Control with real CSS: 100% |
| blenderui-tailwind 0.6.0 | - | - | - | rejected: GPL-3.0-or-later |

Chart.js configs captured through a stub `Chart` matched id/type/labels/data on 4/4 chart decks. Function-valued options
(formatters, tick callbacks) are lost in JSON capture and would have to be evaluated in the engine.

### 1b. Layout (measured, same 13 Smart decks)
| Engine | Boxes within 0.5 px | Exact | Notes |
|---|---|---|---|
| Own engine, unmodified, CSS as generated | 57.6% (this run also included smart-51) | - | drops `@scope` |
| Own engine, unmodified, CSS flattened first | 64.4% | - | |
| Own engine, prototype fixes (scratch copy) | 80.3% | 75.0% | text nodes 71.7% |
| Blitz 0.3.0-beta.8, CSS as generated | 29.7% | 29.1% | Stylo pref `layout.css.at-scope.enabled` is off |
| Blitz 0.3.0-beta.8, `@scope` unwrapped | **87.9%** | 66.8% | 10 of 13 decks >=96%, 8 at 100% |

- The prototype layout fixes were developed against this same corpus, so 80.3% is optimistic. The flattening was mine too.
- Blitz had no layout tuning, only the `@scope` unwrap.
- Blitz misses: table slide 22% (the app stylesheet puts `display: table` on `thead`/`tr`; Blitz gives them no box),
  process flow 83%. The own engine misses the same two (19%), and has no table layout.
- Blitz cost: 13.6 / 6.76 MB binary, 346 ms for 14 decks, 33 ms cold single slide, 26 MB peak.
- Blitz text-node geometry was not compared (the harness does not export text nodes), nor was painting, PDF or PPTX output.

**Old "98%" figure rechecked.** E5's definition is divs only, no transformed elements, no autofit slides: 98.3% then,
99.84% now, but over 130 of 471 slides and a different deck set, so this is not proof of improvement. Counting every
box on all slides gives 77.8%: autofit is JavaScript, transforms are not in Blitz's rects, and spans match only 49%
(72% horizontally; E5 already noted inline height is defined differently). The own engine scores 99.95% on these decks.
Blitz is therefore no replacement for the template path.

On the larger `parity/smart-corpus` (96 slides, boxes within 0.5 px), `@scope` unwrapped for Blitz only:

| | development (64) | held out (32) |
|---|---|---|
| Blitz 0.3.0-beta.8 | 89.2% | 82.2% |
| Own engine, 50709a8, CSS flattened | 72.9% | 76.3% |
| Own engine, 0c14f47, CSS as generated | 80.8% | 82.3% |
| Own engine, layout extended | 100.0% | 88.9% |

**Decision: extend the own engine for Smart slides.** It draws level on held-out slides before any
layout feature was added, and text geometry, painting, PDF and PPTX already work on its output;
for Blitz they would have to be built. If layout work does not take it clearly past 82.2% on
held-out slides, this is to be reconsidered.

It did: 88.9% on held-out slides (docs/export-design.md §12). The gap to development shows how much
of that set's result comes from having seen it.

### 1c. Others
- Servo 0.9.0 (MPL-2.0): untested. Too large for the 8 GB free-disk limit; GitHub releases were blocked. No published
  size or memory figure found. It would bring a full JS engine (SpiderMonkey, C++).
- cef 158: still Chromium. litehtml 0.2.6: C++ bindings; not tested. Obscura: evaluated earlier, not repeated.
- System browser / OS webview (desktop): untested. Accuracy would vary by OS because WebKit is not Chromium.
- Download on demand: untested; saves image size only, not memory.

## 2. Maths (measured, 24 formulas)
- katex-rs 0.4.1 (MIT, pure Rust): MathML equal to KaTeX 0.18.10 on 24/24 after ignoring attribute order; 0.9 ms total.
  This replaces the KaTeX JS, but MathML still needs a layout engine: Chromium does that today.
- ratex 0.1.16 (MIT): lays out all 24 in 5 ms, 7.5 MB RSS. Not a match for Chromium's MathML: median width off by 11.4%,
  height by 9 px at 32 px. It uses KaTeX fonts, Chromium used the system maths font. Looks would change.
- typst, pulldown-latex, math-core: untested.

## 3. OCR (measured)
Character error rate. Tesseract 5.3.4, `--oem 1 --psm 6`, language given. RTen 0.28 + PP-OCRv6 small through my own simple harness.
"scan" = rotated 0.6 degrees, 55% size, blur and noise. One image per cell; small synthetic set.

| | eng | deu | rus | jpn | chi_sim | ara |
|---|---|---|---|---|---|---|
| Tesseract clean / scan | 0 / 0 | 0 / 0 | 0 / 0 | 1.5 / 7.4 | 0 / 0 | 0 / 1.0 |
| PP-OCRv6 clean / scan | 0 / 0 | 0 / 0.5 | 97 / 96 | 0 / 4.4 | 0 / 0 | 100 / 100 |

- Both read memo.png and scanned.pdf perfectly.
- Tesseract 215 ms, 37-58 MB. PP-OCRv6 about 590 ms for two passes, up to 183 MB; binary 4.8 / 2.1 MB + 31 MB of models.
- The PP-OCRv6 dictionary has no Cyrillic, Arabic, Hangul, Thai or Devanagari. Separate per-script models exist upstream; untested.
- Non-English Tesseract data came from the tesseract.js npm packages (best_int), not the Debian packages the image uses.
- ocrs 0.14: untested, its model host answered 403.
- oar-ocr 0.12: not run; defaults to ONNX Runtime binaries (C++).

## 4. Office files (measured on 6 fixtures)
- anydoc 0.2.5 (MIT, 2026-11-18): read doc, ppt, xls, odt, odp, ods, tables and notes included; <=7 ms, <=9 MB. 9.47 / 4.41 MB binary (includes PDF and others).
- office_oxide 0.1.17 (MIT/Apache): doc, ppt, xls only; <1 ms; 2.95 / 1.46 MB.
- LibreOffice is not shipped, and the current "is not installed" answer matches upstream, so this is a gain over upstream,
  not a parity need. Output differs from the LibreOffice-to-PDF route. One simple fixture per format.

## 5. Not benchmarked
- Node + Next.js (61 MB compressed, +125 MB RSS): no wasm test; the wasm32 target is not installed and the toolchain is shared.
  Leptos stable 0.8.23 (0.9.0-rc2), Dioxus stable 0.7.10 (0.8 alpha). Blog claims favour Leptos on size (86 vs 210 KB gz) with no
  method given. The hard part is the editor (Tiptap, Konva, dnd-kit). Serving the present UI as static files would drop Node
  without a rewrite; but upstream's pages are server components, so it needs a fork (docs/resources.md).
- Icon model: another agent has it.
- SQLite: turso is 0.9.0-pre.10. Keep SQLite.
- ring 0.17: graviola 0.4.6 and rustls-rustcrypto (pre-release) exist; no size or memory problem to solve. Keep.
- jemalloc, fonts: keep.
- Desktop: Tauri stable 2.13.1. Windows uses WebView2 (preinstalled on 11, the installer adds it on older), macOS the
  system WebKit, Linux webkit2gtk from the distribution. https://v2.tauri.app/reference/webview-versions/
  Upstream's Electron app also bundles a Chromium for export, so section 1 pays off there too.

## 6. Bugs found on the way (fixed)
`border-width`/`-style`/`-color` shorthands were ignored, `em` lengths failed to parse, and
`display: table` and vertical writing modes were not reported as coverage gaps.

## 7. Not reachable here
Servo release downloads, the ocrs models and Hugging Face.
