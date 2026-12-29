# Action list

From a code review of commit `9201e16` with 48 findings, each checked again on 29 December 2026.

**All 48 are real.** Two were rated too low (15, 16), one too high (27), and one is already solved (46). The check found about 20
more, marked "new". C13 was reported separately on the same day. Nothing below is fixed yet, except 46.

- **Checked:** "run" means the fault was seen, against a running server or in a test of the function. "read" means it follows from
  the code only. The programs were debug builds; limits on depth are higher in a release build, and times shorter.
- **Ends the server:** a stack overflow or failed allocation ends every build. An ordinary crash is a 500 in a debug build, but
  ends a release build, which has `panic = "abort"`.
- **Size:** S is a small change in one place, M touches several files or needs a decision.
- With `DISABLE_AUTH`, "any signed-in user" is anybody who can reach the server.

Order: A1 and A2 first, then B1, B2 and the quick crash fixes. B14 is one job, not three: saving on reload alone can lose other
edits. Where a limit is set, it must be above what real files and the recordings contain.

## Critical: anybody who can reach the server, no login

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| **A1** Small body limit on `/api/v1/auth/*` (about 16 KB), smaller limits on other plain JSON routes, 401 before the body is read | One login request of 20 MB takes the server to 1.2 GB; bodies up to 110 MB are accepted | new | run | S |
| **A2** One semaphore (2 to 4) around every Argon2 use: login, setup, API keys, passwords | Each login attempt takes 64 MB; 16 at once took 1.1 GB. A valid API key can do the same | 17, new | run | S |
| **A3** Without login: check `Host` against loopback, IP addresses and a configurable list. Everywhere: refuse changes from a foreign `Origin`, and JSON without a JSON content type | With `DISABLE_AUTH`, a request with a foreign `Host` and `Origin` got the provider keys in clear. Not run in a browser. With login, only the cookie's `SameSite` protects | 18 | run | M |

## High: any signed-in user, or a file or text somebody gives them

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| **B1** One path resolver that knows the owner and the allowed folders, used by template creation and both export engines | `slide_image_urls: ["/app_data/userConfig.json"]` sends the server's settings, with its secret and all provider keys, to the AI provider. Other users' pictures leak the same way and into exports. The original checks this, we lost it | 24, 21, new | run | M |
| **B2** Clean the HTML that the web UI puts in the page (DOMPurify, already a dependency), and escape font names and text colours | A deck title, a chat answer, a font name or an `svg` element can run script. As admin, that script reads the provider keys. Outlines and five infographic types have the same hole | 19, 20, new | run (outlines: read) | S–M |
| **B3** Depth limit of about 200 in all four XML parsers | A 3 KB `.docx` or 9 KB `.pptx` ends the server | 1 | run | S–M |
| **B4** PDF: limit on nested forms **and** on total work per page; masks and colour spaces one level deep | A 600 KB PDF ends the server; a 4 KB one keeps a thread busy without end | 4, new | run | S |
| **B5** Check picture sizes before memory is taken: uploads, PDF pages for OCR, export, previews | A 66-byte PNG or a 411-byte PDF ends the server | 7, 8, new | run (from a slide: read) | S–M |
| **B6** One safe percent-decoder instead of three copies | `%` before a non-ASCII letter in a `.pptx`, a picture link or an SVG crashes | 11, new | run | S |
| **B7** Refuse or bound odd values: BMP and TIFF bit depths, planar TIFF, chart point counts, list start numbers, GIF frames outside the picture | Tiny files crash the server or fill its memory | 15 (raised from medium), new | run | S |
| **B8** Limit depth and number of elements where slide HTML and SVG are parsed; own limits in the Smart-slide walkers and in SVG text | A slide with 500 nested `<div>` in an `svg` element, or 1,000 nested `<tspan>` or `<g>`, ends the server | 2, 5, 16 (raised from medium), new | run | S–M |
| **B9** Limit counts, rows, columns and spans from slides, and the elements they make in total | `"count": 1e15` in a slide ends the server; so do `columns` and `rowSpan` | 6, new | run (chat edit: read) | S–M |
| **B10** No regular expressions that can give up on slide text; forbid the unsafe call in clippy | 1,000 spaces in a Smart slide crash its processing, **which ordinary model output can contain by accident**. `<canvas ` 500 times keeps a core busy for ever | 9, 10, new | run (memory: read) | S |
| **B11** Safe slicing in CSS, SVG, MathML and in the Google and Anthropic clients | Typographic quotes in a size, a full-width bracket in a gradient, an odd `nth-child`, or a tool answer of only spaces crash | 12, 13, 14 | run (Anthropic: function only) | S |
| **B12** Depth limit in the lenient JSON parser; loops instead of recursion for `url(…)`, `calc(…)`, outline tables; one size calculation per level in Smart slides | Deep or repeated input from the model or a slide ends the server; 24 nested full-size boxes (under 1 KB) take more than 30 s | 3, new | run | S–M |
| **B13** Stop really stops: check for a closed connection between chat steps, then reload the deck | After Stop, the assistant went on for 6 more model calls and changed the deck. This costs tokens, and the UI shows an old deck. By its code, the original stops | 34 | run | S–M |
| **B14** Editor, one design: put open text away before a slide change, reload or refetch; merge instead of replacing the deck after a chat step | Work is lost silently: an edit made while the chat works; text typed on slide 1 saved to slide 2; typed text gone on reload | 30, 31, 32 | run | M |
| **B15** Compare user names in Rust, exact match first | A first admin called "Éva" can never sign in, and the set-up cannot be repeated | 28 | run | S |
| **B16** Deletes use the same owner rule as reads (six places), and new slides keep the deck's owner | With `DISABLE_AUTH` on a database that had users: saving gives 500, editing doubles slides | 29 | run | S |

## Medium

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| **C1** One client for addresses that users give: time limit, checked redirects, no private addresses unless allowed; no frames in exports | Exports fetch internal addresses and can show their content; with Chromium also text, which is **high** on a cloud machine. Webhooks follow redirects and never time out | 22, 26 | run | M |
| **C2** Replace slides in one transaction, one helper for all places | A failure halfway leaves the deck without slides | 38 | run (one place) | M |
| **C3** Save only the columns that an operation changes | Notes and titles written while the AI works are overwritten | 36 | run | M |
| **C4** Settings: refuse a save based on old values (409), as the original does. Chat memory and ChatGPT sign-in: `BEGIN IMMEDIATE` | 21 of 21 parallel saves answered 200, 7 were lost. "database is locked" under load | 44, 40 | run | S |
| **C5** Backspace deletes a whole character | Half an emoji is left, and every later save of that slide fails | 35 | run | S |
| **C6** Reset "streaming" when a generation page is left | The next deck cannot be edited or exported until a reload | 33 | run | S |
| **C7** Drop `..` in names inside an uploaded `.pptx` | Files ending in `.fntdata` are written outside the temporary folder | 23 | run | S |
| **C8** Limit unpacked size of `.docx` and `.pptx` parts | 70 KB unpacks to 1.2 GB of memory | new | run | S–M |
| **C9** quick-xml 0.41 | 40,000 attributes: 2.2 s in a release build (not 36 s). **Risky:** in 0.41 `&amp;` and `&#233;` arrive separately and are easily lost; every parser needs a test for that | 42 | run | M |
| **C10** MCP accepts keys that begin with `sk-presenton-` | They work in the API but not in MCP, though the docs promise it | 25 | run | S |
| **C11** Log a warning when variables differ from saved settings; correct both READMEs | Variables count at the first start only, silently. The original does the same | 37 | run | S |
| **C12** CI: also run `tsc`, `eslint`, the UI's unit tests and an advisory check | CI only builds the UI and runs the browser suite. `cargo fmt --check` would fail today: the code does not follow its defaults | 43 | read, fmt run | S |
| **C13** Smart editor: follow the outlines only while something is hovered or selected ([details](#c13-the-smart-editor-is-never-idle)) | An open Smart deck that nobody touches takes 8 to 9 % of a CPU core. Nothing looks wrong | reported separately | run | S |

## Low

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| **D1** Send the Open WebUI key only to its own server | If its answer names another host, that host gets the key. The original does the same | 27 (was medium) | run | S |
| **D2** Chat history: check the deck's owner | Who knows both random ids of somebody's chat can read it. The original does the same | 41 | run | S |
| **D3** Keep one backup per failed migration | Each failed start leaves a full copy of the database | 39 | run | S |
| **D4** Say that only SQLite is supported, and do not print the address | The docs say `DATABASE_URL` works as before. The error prints a Postgres address with its password | 45, new | read | S |
| **D5** Remove U+FFFE and U+FFFF from exported text | They make the XML of the `.pptx` invalid | 48 | run | S |
| **D6** Bring `parity/parity.toml` up to date | 222 entries say "todo", many of them done | 47 | counted | M |
| None | `LLM=presenton` was treated differently with and without other variables. Solved: Presenton Cloud is gone and that setting is cleared | 46 | run | – |

## Details

### C13: the Smart editor is never idle

Two `requestAnimationFrame` loops run about 60 times a second while "Select to edit" is on, and it is on when a deck opens. They
run even with nothing hovered or selected. Both are in `ui/app/(presentation-generator)/components/`:

- `smart-frame/runtime.js:75`, `trackRects`, in the frame of the slide: tells the page where the hovered and selected elements are. It
  sends only changes, but always asks for the next frame.
- `SmartHtmlEditor.tsx:343`, `PlacedOverlay`, in the page: puts the outlines there. It follows the slide because the assistant panel moves
  and scales it without a resize event. That is needed only while there is an outline.

**Measured by the reporter** (desktop app, M1 Pro, 8 slides, no input, five samples of 6 s): 8.3 to 8.9 % of a core and 153 to 162 wakeups a
second; on the start page 0 to 0.1 % and 1 to 11. An idle template deck took 0 to 1 %.

**Checked here** (Chromium, callbacks a second):

| Select to edit | Page | Active slide | Other slides |
|---|---|---|---|
| On, as opened | 63 | 63 | 0 |
| Off | 0 | 0 | 0 |
| On again | 63 | 63 | 0 |
| Switched 6 times within one frame | 62 | 250 | 0 |

The last line is a second, small fault: switched off and on before the next frame, the old loop goes on beside the new one. Only a
script did this here; people click more slowly.

**Fix** (not made yet):

1. `SmartHtmlEditor.tsx`: ask for the next frame only if `rects.hover || rects.selected`. `place()` must still run once with empty rects,
   which clears the old outline.
2. `runtime.js`: go on only while the hovered or selected element is still in the slide; start again where either is set (pointer
   handlers and the `selector` message). Send the empty rects once before stopping. One "is running" flag, so that there is never a second loop.

The loops still run while something is selected. Events instead (ResizeObserver, scroll, end of transitions) would save that too, but scripts
and animations of a slide can move elements without any event.

**Test after the fix:**

- Nothing hovered or selected: 0 callbacks a second in both, also after quick switching.
- The hover outline appears, follows the pointer and goes away with it.
- The selection outline stays in place when the assistant panel opens or closes, on resize, zoom and scroll, and when a script or
  animation moves the element.
- No outline is left after a change of slide or after switching "Select to edit" off.
- CPU of the idle desktop app before and after. Not measured so far: the desktop app with "Select to edit" off, and the battery.

## Decisions needed

- **C1:** pictures and webhooks on private addresses (a LAN picture server, n8n on the same host) are used legitimately. Proposal: refuse
  them by default, with a setting to allow them.
- **A3:** behind a reverse proxy or under a LAN name, the host name must be configured. Proposal: a setting, and a clear message.
- **All crashes:** unwinding instead of `panic = "abort"` would turn ordinary crashes into a 500 for one request, for a somewhat larger
  program. It does not help against stack overflow or full memory, so the fixes are needed anyway.

The inputs and scripts that show the faults are in [`tools/review-probes/`](../tools/review-probes/README.md). They are meant to become tests
with the fixes.
