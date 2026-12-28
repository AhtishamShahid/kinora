# Replacing the web UI

Phase 4. The features to keep are in [ui-inventory.md](ui-inventory.md), the desktop app in
[desktop.md](desktop.md). Status: step 1 is done
(`ui/`, checked against upstream by `tools/ui-suite`), step 2 is in progress, step 3 is not decided.

## Starting point

Upstream's UI is 117,226 lines of TypeScript with 295 features, 140 of them in the slide editor.
Node runs it: 61 MB compressed, 177 MB unpacked, 100–137 MB of memory while in use. The fonts and
pictures of `public/` (53/91 MB) are a separate layer that native export needs too.

## Measured

Same machine, headless Chromium with software rendering, same deck, medians of 6 runs. The Rust
columns are slices (dashboard and a small editor: select, drag, snap, resize, text, undo); the
others are the whole UI, so **sizes and load times do not compare directly**.

| | Node (today) | A1: Next static export | A2: Vite | B: Leptos slice | C: Dioxus slice |
|---|---|---|---|---|---|
| Server memory (PSS) | 13 + 101–137 MB | 13 MB | 12 MB | 11 MB | 11 MB |
| Files without `public/`, raw / brotli | | 7.52 / 2.45 MB | 5.08 / 1.84 MB | 2.11 / 0.62 MB | 2.06 / 0.61 MB |
| Script or wasm, brotli | | 1.31 MB | 0.94 MB | 0.57 MB | 0.56 MB |
| Browser memory, dashboard / editor | 186 / 265 MB | 185 / 265 MB | 186 / 265 MB | 154 / 176 MB | 154 / 177 MB |
| Cold load at 10 Mbit/s, dashboard / editor | 1.57 / 1.63 s | 1.74 / 1.73 s | 1.49 / 1.66 s | 0.96 / 0.89 s | 0.97 / 0.89 s |
| Dashboard to editor | 0.36 s | 0.34 s | 0.57 s | 0.09 s | 0.10 s |
| Dragging, input to frame | 13.8 ms | 13.2 ms | 13.9 ms | 1.6 ms | 1.8 ms |
| Pages differing from today, pixels | | ≤ 0.022 % | ≤ 0.011 %; upload 1.2 %, community 1.3 % (not explained) | | |
| Lines | | +229 to upstream's files | another +232 | 1,240 | 1,253 |

* An empty page takes 52 MB. A graphics card should narrow the gap in dragging.
* A complete Rust UI would be **larger** to download than today's, by a weak extrapolation:
  40–58 bytes of brotli per line of Rust give 2–4 MB against 0.94 MB. What Rust gains is browser
  memory (up to a third, on a slice without panels), speed, and one language.
* Text editing on `contenteditable` from Rust fails at bold-then-type and at undo. ProseMirror
  behind a thin interface (57 kB, loaded when editing starts) works.
* Radix's menus and dialogs have no mature Rust counterpart.

## Proposal

1. **Take Node out (A2).** The UI becomes static files, compressed at build time and served by the
   Rust binary. Expected image: about 276 MB compressed and 462 MB unpacked (now 335 and 634).
   Vite rather than Next's export because it is smaller, builds in seconds and leaves no framework
   that a later Rust screen would have to work around; if its slower in-app navigation cannot be
   fixed, A1 is the fallback.
   * Moves to the server: `/api/update-svg`, `/vendor` and the other public files, page guards,
     generation mode and community flags, locale from `Accept-Language`.
   * Fixed on the way: export saves pending edits first; failed autosaves are shown; Smart slides'
     scripts run only in sandboxed frames; a cancelled export is not an error; Mixpanel is removed.
   * Trimmed: KaTeX's older font formats, uncompressed fonts, unused media (`loading.gif`, 7.6 MB).
   * Checked by one browser suite that runs against upstream's UI and ours: the inventory's
     features, saved JSON, screenshots.
2. **Finish the desktop app** on the static UI: about 211 MB `.deb`, 325 MB installed. Test the UI
   in WebKit, which macOS and Linux use.
3. **Rust screens (Leptos), whole pages at a time**, both UIs served side by side:
   dashboard, login, settings, admin, templates, community; then upload and outline; the editor
   last. Each page replaces its original only when the shared suite passes. No Rust islands inside
   React's editor: selection and undo would live twice.
   Leptos over Dioxus: more releases and components, and it has the input events editing needs.
   Sizes and speed are the same.

## Decision

How far step 3 goes:

| | Result | Cost |
|---|---|---|
| Stop after step 2 | Nearly all savings on the server and disk; same UI as upstream, easy to update from it | 112,000 lines of TypeScript stay, built with Node (not shipped) |
| Also the simple pages | Faster start pages in Rust | Two UI toolkits; the editor's memory stays as it is |
| Everything, the editor included | All Rust; up to a third less browser memory | By far the largest piece of the project; probably a larger download; every upstream change ported by hand |

Recommended: steps 1 and 2 now, then decide with the real numbers.
