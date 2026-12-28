# Smart slide corpus

207 "Smart" slides (free-form HTML with Tailwind classes and Chart.js) in 41 decks, with what
Chromium makes of them, to judge layout engines that should replace it for exports. Batch 1 has
96 slides in 17 decks; batch 2, written later, has 111 in 24.

## Where the slides come from

Batch 1:

- **14 decks, 78 slides, written by an LLM agent following the prompt**
  (`SMART_DIRECT_HTML_PROMPT`). These are **not real user decks**. One agent wrote all of them, so
  they share habits a different model would not have. They cover business, teaching, travel,
  technical and scientific subjects, and English, Arabic, Japanese and Hindi. All companies,
  people and figures are invented; images are local fixtures.
- **3 reused decks, 18 slides** (`reused-*`): the mock answers of parity scenario 54, the 12
  synthetic slides of the survey in `docs/rust-alternatives.md`, and upstream's own test
  fixtures. Several are trivial, which flatters the averages. The recorded community designs hold
  no Smart slide (only a one-line `<div>`), so there is none here.

Batch 2 (`"batch": 2` in the brief): 24 decks, 111 slides, again **written by one LLM agent
following the prompt, not real user decks**. Each deck has its own brief and "designer persona"
(`persona`), chosen to differ from batch 1 in structure, class idioms, fonts, density and language: 8 decks in
English, 16 in as many other languages, two of them right to left. Three are deliberately sloppy. The author had
not read the engine's code, but knew that the second held-out set would test it. The decks were
typed in a shorthand with repeated components expanded by a script, so the copies of a card are
more regular than a model's. After a first recording one class was removed (`animate-bounce`,
different in every screenshot); a slide with a forbidden `<style>` block shows its rules as text,
as upstream's sanitiser leaves it.

`decks/NAME/response.html` is the raw answer; `brief.json` has the request, the provenance and
`imperfect`: flaws left in on purpose, by slide index (from 0). `author:` is the kind of mistake
an LLM makes, `renderer:` is what the export page itself does to a sound slide. Every slide passes
upstream's validators; the reused ones are exempt from the pixel-box check.

Two things in the export page look like bugs, but they are what users get, so a replacement
engine has to reproduce them:

- The app's Tailwind 3 stylesheet and the runtime's Tailwind 4 both apply. `-translate-x-1/2` or
  `rotate-180` therefore acts twice (`transform` plus `translate` / `rotate`).
- The app's stylesheet makes `thead` and `tr` tables of their own, so header columns do not line up
  with the body.

## The splits

Batch 2, `split-2.json`: 69 development slides, 42 held out, whole decks, seed 20261224, drawn
once with `split.py 2` before any engine was scored on it.

Batch 1, `split.json`: 64 development slides, 32 held out. Whole decks were drawn at random
(`split.py 1`, seed 20261223, drawn once, before any engine was scored) because slides of one deck
share their components. Reused decks were forced into development: the native engine had already
been changed against some of them. The held-out slides therefore all come from new decks, and the
two sets differ in difficulty; compare a set with itself over time, not one with the other.

Rules:

1. Work on layout with development slides only. Do not open, diff or list the causes of held-out
   slides. `score.py` prints only totals for them. `diff-snapshots.py` run on the whole
   directory does not know the rule; pass it `--only`.
2. Report every batch and set; never add them up. A gain in development that is missing in held-out is overfitting.
3. Never redraw or move decks. New decks get their own draw.
4. A held-out set that had to be looked into is used up: say so, and write new decks.

The authors saw every Chromium screenshot while validating, and batch 1's author unfiltered whole-corpus mismatch
summaries while building the tools. No engine was changed on that basis.

## References

`references/NAME.json.xz` (BoxSnapshot, generated Tailwind CSS, resolved chart settings, CSS
features, overflow findings) and `references/NAME/slide-N.webp` (screenshot, lossless), 8.1 MB.
Text depends on the machine's system fonts (emoji, Arabic, Devanagari, Japanese fallbacks), so
`check` before trusting a new recording on another machine.

`features.json`, `features-2.json`: CSS features with [slides, uses], development only.

## Commands

`UP` is a checkout of the upstream sources, `W` a work directory. Everything runs offline.
`build.py` needs the Python packages of upstream's server; the browser is Playwright's.

    T=tools/smart-corpus
    cargo build --release -p presenton-scene --example deck-document --example layout-snapshot
    cargo build --release -p presenton-render --example render_corpus
    B=target/release/examples

    # record and compare with the committed references
    python3 $T/build.py --upstream $UP --out $W --deck-document $B/deck-document
    NODE_PATH=$(npm root -g) node $T/record.mjs --upstream $UP --templates $UP/templates \
        --in $W/html --out $W/chromium
    python3 $T/references.py check $W/chromium        # or: pack / unpack; [--only a,b]

    # score the whole native path: CSS and chart scripts resolved by the engine itself
    $B/layout-snapshot --upstream $UP --templates $UP/templates --in $W/html --out $W/native
    $T/visual.sh $B/render_corpus $W/native $W/chromium/png $W/html $UP $W/visual
    python3 $T/score.py --refs $W/chromium --native $W/native --ssim $W/visual/ssim.jsonl \
        [--batch 2 --set development --slides --causes]

    # or the layout alone, on static documents with Chromium's CSS and chart sizes put in
    # (no chart settings in them: charts are not painted, so SSIM is lower)
    python3 $T/static.py --in $W/html --refs $W/chromium --out $W/static [--flatten]
    $B/layout-snapshot --upstream $UP --templates $UP/templates --in $W/static --out $W/native

`layout-snapshot` prints the coverage gaps of every slide: filter them for held-out decks.
`--flatten` rewrites the generated stylesheet as plain rules, to separate missing layout
features from missing CSS syntax (`@scope`, nesting, `@property`).

Controls, all in Chromium: recording the static documents gives 100.0% of boxes, text and styles;
the flattened ones 99.6% of boxes (one development slide is 1 px off) and 99.9% of styles.
Batch 2: static 100.0% too; flattened 98.8% (development) and 99.5% (held out) of boxes. Two
recordings of batch 2 were identical, and batch 1 recorded again matched its references.

Score columns: boxes within 0.5 px / exact, text nodes breaking into the same lines, text lines
within 0.5 px, elements whose recorded styles are all equal, slides with every box and line
within 0.5 px, mean and lowest SSIM. SSIM includes the painter's own differences; run `visual.sh` on
Chromium's snapshots for the ceiling.

## Baseline (layout of commit 50709a8, painter of 0214cc9)

|  | slides | boxes <=0.5px | exact | same wraps | text lines | styles | perfect | SSIM |
|---|---|---|---|---|---|---|---|---|
| CSS as generated, development | 64 | 28.0 | 28.0 | 88.5 | 0.0 | 21.9 | 1 | 0.612 |
| CSS as generated, held out | 32 | 28.4 | 27.5 | 88.6 | 1.4 | 28.5 | 0 | 0.712 |
| flattened, development | 64 | 72.9 | 64.6 | 97.0 | 59.9 | 60.3 | 25 | 0.853 |
| flattened, held out | 32 | 76.3 | 68.0 | 98.6 | 71.6 | 79.2 | 10 | 0.935 |
| painter ceiling, development | 64 | 100 | 100 | 100 | 100 | 100 | 64 | 0.974 |
| painter ceiling, held out | 32 | 100 | 100 | 100 | 100 | 100 | 32 | 0.977 |

## After commit 0c14f47 (CSS engine reads the generated sheet; no layout features added yet)

|  | slides | boxes <=0.5px | exact | same wraps | text lines | styles | perfect | SSIM |
|---|---|---|---|---|---|---|---|---|
| CSS as generated, development | 64 | 80.8 | 71.9 | 98.2 | 71.4 | 81.5 | 30 | 0.946 |
| CSS as generated, held out | 32 | 82.3 | 72.2 | 98.6 | 76.5 | 87.0 | 14 | 0.956 |

## Own layout and painter extended (after 62f326a)

|  | slides | boxes <=0.5px | exact | same wraps | text lines | styles | perfect | SSIM |
|---|---|---|---|---|---|---|---|---|
| CSS as generated, development | 64 | 100.0 | 88.4 | 100.0 | 100.0 | 91.2 | 64 | 0.993 |
| CSS as generated, held out | 32 | 88.9 | 83.4 | 98.4 | 85.3 | 90.0 | 27 | 0.982 |

Lowest SSIM 0.963 and 0.854. The painter changed too, so the ceilings above no longer hold.
Slides with a coverage gap besides `Smart`: development 2 (`text-wrap: pretty`,
`backdrop-filter`), held out 1.

## Both batches at commit 7588a88

|  | slides | boxes <=0.5px | exact | same wraps | text lines | styles | perfect | SSIM | lowest | with a gap |
|---|---|---|---|---|---|---|---|---|---|---|
| batch 1, development | 64 | 100.0 | 88.4 | 100.0 | 100.0 | 91.2 | 64 | 0.993 | 0.963 | 2 |
| batch 1, held out | 32 | 88.9 | 83.4 | 98.4 | 85.3 | 90.0 | 27 | 0.982 | 0.854 | 1 |
| batch 2, development | 69 | 96.7 | 87.0 | 99.0 | 94.7 | 92.2 | 57 | 0.972 | 0.545 | 5 |
| batch 2, held out | 42 | 97.1 | 88.9 | 99.8 | 96.0 | 94.9 | 37 | 0.992 | 0.945 | 5 |

## Both batches after the fixes of branch `smart-fixes`

|  | slides | boxes <=0.5px | exact | same wraps | text lines | styles | perfect | SSIM | lowest | with a gap |
|---|---|---|---|---|---|---|---|---|---|---|
| batch 1, development | 64 | 100.0 | 88.4 | 100.0 | 100.0 | 91.2 | 64 | 0.993 | 0.965 | 1 |
| batch 1, held out | 32 | 96.1 | 90.6 | 100.0 | 91.8 | 90.0 | 30 | 0.988 | 0.950 | 1 |
| the same, merged with the formula work (font sizes cut to 1/100 px) | 32 | 99.9 | 94.4 | 100.0 | 99.8 | 90.0 | 31 | 0.989 | 0.952 | 1 |
| batch 2, development | 69 | 99.7 | 89.5 | 99.7 | 97.8 | 92.2 | 65 | 0.993 | 0.944 | 5 |
| batch 2, held out | 42 | 100.0 | 89.3 | 99.8 | 99.4 | 95.0 | 39 | 0.994 | 0.961 | 5 |

The other three sets are the same after that merge.

What remains in development: vertical Japanese (Chromium squashes it by WenQuanYi's broken vertical
metrics), `hyphens: auto` (a gap: the patterns would be too large) and charts in the default font. The
reference machine's fontconfig turns `Helvetica Neue`, the first family of Chart.js, into Inter
(`56-prefer-inter.conf`); the Docker image has no such rule and shows Liberation Sans, as the native
painter does. Recorded without that file, these slides are 0.01-0.03 closer.
