# Action list

From a code review of commit `9201e16` with 48 findings, each checked again on 29 December 2026.

**All 48 are real.** Two were rated too low (15, 16), one too high (27), and one is already solved (46). The check found about 20
more, marked "new". C13 was reported separately on the same day. **Fixed so far: everything critical, high and medium (A1 to A3, B1 to B16, C1 to C13), and
all low items (D1 to D11)**. 46 needed nothing.

- **Checked:** "run" means the fault was seen, against a running server or in a test of the function. "read" means it follows from
  the code only. The programs were debug builds; limits on depth are higher in a release build, and times shorter.
- **Ends the server:** a stack overflow or failed allocation ends every build. An ordinary crash is a 500 in a debug build, but
  ends a release build, which has `panic = "abort"`.
- **Size:** S is a small change in one place, M touches several files or needs a decision.
- With `DISABLE_AUTH`, "any signed-in user" is anybody who can reach the server.

Where a limit is set, it must be above what real files and the recordings contain.

## Critical: anybody who can reach the server, no login

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| ~~**A1**~~ **Fixed.** Bodies: 16 KB for `/api/v1/auth/*`, 1 MB for settings and other short requests, 16 MB for other JSON; files as before. 401 before the body is read | One login request of 20 MB took the server to 1.2 GB; bodies up to 110 MB were accepted. Now refused at 73 MB | new | run | S |
| ~~**A2**~~ **Fixed.** At most 2 passwords and 2 API keys are checked at once, the others wait (`auth/password.rs`) | Each login attempt takes 64 MB; 16 at once took 1.1 GB, now 201 MB. The same for a valid API key | 17, new | run | S |
| ~~**A3**~~ **Fixed** (`auth/guard.rs`). Without login, only `localhost`, IP addresses, the public address and `KINORA_ALLOWED_HOSTS` are answered. Everywhere, changes from pages of other sites are refused, and JSON without a JSON content type | With `DISABLE_AUTH`, a request with a foreign `Host` and `Origin` got the provider keys in clear | 18 | run | M |

## High: any signed-in user, or a file or text somebody gives them

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| ~~**B1**~~ **Fixed** (`app_data::readable_file`). One path resolver that knows the owner and the allowed folders, used by template creation and both export engines | `slide_image_urls: ["/app_data/userConfig.json"]` sent the server's settings, with its secret and all provider keys, to the AI provider. Other users' pictures leak the same way and into exports. The original checks this, we lost it | 24, 21, new | run | M |
| ~~**B2**~~ **Fixed** (`ui/lib/safe-html.ts`; no template slide looks different). Clean the HTML that the web UI puts in the page (DOMPurify, already a dependency), and escape font names and text colours | A deck title, a chat answer, a font name or an `svg` element can run script. As admin, that script reads the provider keys. Outlines and five infographic types have the same hole | 19, 20, new | run (outlines: read) | S–M |
| ~~**B3**~~ **Fixed.** Depth limit of 256 in all four XML parsers | A 3 KB `.docx` or 9 KB `.pptx` ends the server | 1 | run | S–M |
| ~~**B4**~~ **Fixed.** PDF: 32 nested forms, 64 MB of forms per page; masks and colour spaces one level deep. Text beyond that is left out | A 600 KB PDF ends the server; a 4 KB one keeps a thread busy without end | 4, new | run | S |
| ~~**B5**~~ **Fixed** (100 million pixels; very large PDF pages get OCR at a lower resolution). Check picture sizes before memory is taken: uploads, PDF pages for OCR, export, previews | A 66-byte PNG or a 411-byte PDF ends the server | 7, 8, new | run (from a slide: read) | S–M |
| ~~**B6**~~ **Fixed** (`kinora_pptx::percent`). One safe percent-decoder instead of three copies | `%` before a non-ASCII letter in a `.pptx`, a picture link or an SVG crashes | 11, new | run | S |
| ~~**B7**~~ **Fixed.** Refuse or bound odd values: BMP and TIFF bit depths, planar TIFF, chart point counts, list start numbers, GIF frames outside the picture | Tiny files crash the server or fill its memory | 15 (raised from medium), new | run | S |
| ~~**B8**~~ **Fixed** (100 levels, 200,000 elements). Limit depth and number of elements where slide HTML and SVG are parsed; own limits in the Smart-slide walkers and in SVG text | A slide with 500 nested `<div>` in an `svg` element, or 1,000 nested `<tspan>` or `<g>`, ends the server | 2, 5, 16 (raised from medium), new | run | S–M |
| ~~**B9**~~ **Fixed** (500 repeated items, 200 rows or columns, 5,000 table cells). Limit counts, rows, columns and spans from slides, and the elements they make in total | `"count": 1e15` in a slide ends the server; so do `columns` and `rowSpan` | 6, new | run (chat edit: read) | S–M |
| ~~**B10**~~ **Fixed.** No regular expressions that can give up on slide text; forbid the unsafe call in clippy | 1,000 spaces in a Smart slide crash its processing, **which ordinary model output can contain by accident**. `<canvas ` 500 times keeps a core busy for ever | 9, 10, new | run (memory: read) | S |
| ~~**B11**~~ **Fixed.** Safe slicing in CSS, SVG, MathML and in the Google and Anthropic clients | Typographic quotes in a size, a full-width bracket in a gradient, an odd `nth-child`, or a tool answer of only spaces crash | 12, 13, 14 | run (Anthropic: function only) | S |
| ~~**B12**~~ **Fixed.** Depth limit in the lenient JSON parser; loops instead of recursion for `url(…)`, `calc(…)`, outline tables; one size calculation per level in Smart slides | Deep or repeated input from the model or a slide ends the server; 24 nested full-size boxes (under 1 KB) take more than 30 s | 3, new | run | S–M |
| ~~**B13**~~ **Fixed.** A step that has begun is finished, no other follows. Stop really stops: check for a closed connection between chat steps, then reload the deck | After Stop, the assistant went on for 6 more model calls and changed the deck. This costs tokens, and the UI shows an old deck. By its code, the original stops | 34 | run | S–M |
| ~~**B14**~~ **Fixed** (`mergeDeck.ts`). When the assistant and the user changed the same slide, the assistant's version is shown; Undo brings back the other. Editor, one design: put open text away before a slide change, reload or refetch; merge instead of replacing the deck after a chat step | Work is lost silently: an edit made while the chat works; text typed on slide 1 saved to slide 2; typed text gone on reload | 30, 31, 32 | run | M |
| ~~**B15**~~ **Fixed.** Compare user names in Rust, exact match first | A first admin called "Éva" can never sign in, and the set-up cannot be repeated | 28 | run | S |
| ~~**B16**~~ **Fixed.** Deletes use the same owner rule as reads (six places), and new slides keep the deck's owner | With `DISABLE_AUTH` on a database that had users: saving gives 500, editing doubles slides | 29 | run | S |

Left from A1: a signed-in user can still send 16 MB of JSON made to take much memory when parsed (about 1 GB). A lower limit could refuse
large decks. Counts and depth are limited with B8 and B9.

## Medium

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| ~~**C1**~~ **Fixed.** One client for addresses that users give: time limit, checked redirects, no private addresses unless allowed; no frames, plug-ins or web sockets in exports (`foreign.rs`; `KINORA_PRIVATE_HOSTS` allows) | Exports fetch internal addresses and can show their content; with Chromium also text, which is **high** on a cloud machine. Webhooks follow redirects and never time out | 22, 26 | run | M |
| ~~**C2**~~ **Fixed.** Replace slides in one transaction, one helper for all places (`presentations::Change`) | A failure halfway leaves the deck without slides | 38 | run (one place) | M |
| ~~**C3**~~ **Fixed.** Save only the columns that an operation changes. The row is read again when it is saved, and only the change is made to it | Notes and titles written while the AI works are overwritten | 36 | run | M |
| ~~**C4**~~ **Fixed.** Settings: refuse a save based on old values (409), as the original does. Chat memory and ChatGPT sign-in: `BEGIN IMMEDIATE` | 21 of 21 parallel saves answered 200, 7 were lost. "database is locked" under load | 44, 40 | run | S |
| ~~**C5**~~ **Fixed.** Backspace deletes a whole character (`lib/characters.ts`) | Half an emoji is left, and every later save of that slide fails | 35 | run | S |
| ~~**C6**~~ **Fixed.** Reset "streaming" when a generation page is left | The next deck cannot be edited or exported until a reload | 33 | run | S |
| ~~**C7**~~ **Fixed.** Drop `..` in names inside an uploaded `.pptx` | Files ending in `.fntdata` are written outside the temporary folder | 23 | run | S |
| ~~**C8**~~ **Fixed.** Limit unpacked size of `.docx` and `.pptx` parts. At most 256 MB more than the file itself, and one million elements in a part (two million in documents) | 70 KB unpacks to 1.2 GB of memory | new | run | S–M |
| ~~**C9**~~ **Fixed.** quick-xml 0.43. Each parser has a test with `&amp;` and `&#233;`, and one reads 40,000 attributes. `cargo audit` also reports zip 2, SQLite and rsa, all in parts that are not used here: `.cargo/audit.toml` has the reasons | 40,000 attributes: 2.2 s in a release build (not 36 s). **Risky:** in 0.41 `&amp;` and `&#233;` arrive separately and are easily lost; every parser needs a test for that | 42 | run | M |
| ~~**C10**~~ **Fixed.** MCP accepts keys that begin with `sk-presenton-` | They work in the API but not in MCP, though the docs promise it | 25 | run | S |
| ~~**C11**~~ **Fixed.** Log a warning when variables differ from saved settings; correct both READMEs | Variables count at the first start only, silently. The original does the same | 37 | run | S |
| ~~**C12**~~ **Fixed.** CI: also run `tsc`, `eslint`, the UI's unit tests and an advisory check (`cargo audit` and `npm audit`) | CI only builds the UI and runs the browser suite. `cargo fmt --check` would fail today: the code does not follow its defaults | 43 | read, fmt run | S |
| ~~**C13**~~ **Fixed.** Smart editor: follow the outlines only while something is hovered or selected ([details](#c13-the-smart-editor-is-never-idle)) | An open Smart deck that nobody touches took 8 to 9 % of a CPU core. Nothing looks wrong | reported separately | run | S |

## Low

| Do | What is wrong | Findings | Checked | Size |
|---|---|---|---|---|
| ~~**D1**~~ **Fixed.** Send the Open WebUI key only to its own server | If its answer names another host, that host gets the key. The original does the same | 27 (was medium) | run | S |
| ~~**D2**~~ **Fixed.** Chat history: check the deck's owner | Who knows both random ids of somebody's chat can read it. The original does the same | 41 | run | S |
| ~~**D3**~~ **Fixed.** Keep one backup per failed migration; a database that changed since gets another | Each failed start leaves a full copy of the database | 39 | run | S |
| ~~**D4**~~ **Fixed.** Say that only SQLite is supported, and do not print the address | The docs say `DATABASE_URL` works as before. The error prints a Postgres address with its password | 45, new | read | S |
| ~~**D5**~~ **Fixed.** Remove U+FFFE and U+FFFF from exported text | They make the XML of the `.pptx` invalid | 48 | run | S |
| ~~**D6**~~ **Fixed.** Bring `parity/parity.toml` up to date. `tools/inventory/link_scenarios.py` derives it from the tests now: 264 verified against the old stack, 117 ported without such a test, 21 dropped with a reason | 222 entries say "todo", many of them done | 47 | counted | M |
| ~~**D7**~~ **Fixed.** Regenerating a deck: drop a save that is still waiting | On a busy machine, the slides of the old version are saved while the new one is made. Seen in the browser suite under load, also before the fixes above | new | run | S |
| ~~**D8**~~ **Fixed.** `AUTH_USERNAME`, `AUTH_PASSWORD`, `RESET_AUTH` and `AUTH_OVERRIDE_FROM_ENV`, and the login of installations from before accounts | They did nothing: no unattended set-up, no way back after a lost password, and old installations had to begin with a new account that did not own their decks. Found through D6 | new | run | M |
| ~~**D9**~~ **Fixed.** Exports of the administrator: use pictures from before accounts | They were left out, though the page shows them | new | read | S |
| ~~**D10**~~ **Fixed.** At most one million values in a JSON request. A full 16 MB deck has about as many | 16 MB of tiny values took about 1 GB of memory; now at most 280 MB | new | run | S |
| ~~**D11**~~ **Fixed.** `--help` does not print the value of `DATABASE_URL` | It may have a password | new | read | S |
| None | `LLM=presenton` was treated differently with and without other variables. Solved: Presenton Cloud is gone and that setting is cleared | 46 | run | – |

## Details

### C13: the Smart editor was never idle

Two `requestAnimationFrame` loops ran about 60 times a second while "Select to edit" was on, and it is on when a deck opens:
`trackRects` in the frame of the slide (`smart-frame/runtime.js`) and `PlacedOverlay` in the page (`SmartHtmlEditor.tsx`).

**Reported** (desktop app, M1 Pro, 8 slides, no input, five samples of 6 s): 8.3 to 8.9 % of a core and 153 to 162 wakeups a second; on
the start page 0 to 0.1 % and 1 to 11. An idle template deck took 0 to 1 %.

**Fixed:** both run only while something is hovered or selected, and never twice at once (switching quickly had left up to four loops
in the slide). While there is an outline they look at every frame, as scripts and animations of a slide can move elements without any event.

A test in a browser (`ui/tests/browser/smart-frame.test.mjs`) counts 0 callbacks when nothing is hovered or selected, also after quick
switching, and checks that the outlines follow an element moved by a script and a change of the window, and go away. It fails with the
old code.

**Still to measure:** the CPU of the idle desktop app on a Mac, and the battery. Not covered by the test: the outline while the assistant panel
opens and while zooming.

## Decisions needed

- **C1:** decided as proposed: private addresses are refused unless `KINORA_PRIVATE_HOSTS` names them. The desktop app allows all, as its
  user owns the machine.
- **All crashes:** unwinding instead of `panic = "abort"` would turn ordinary crashes into a 500 for one request, for a somewhat larger
  program. It does not help against stack overflow or full memory, so the fixes are needed anyway.
