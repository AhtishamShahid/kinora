# Web UI

The web UI as static files, built with Vite and served by the `kinora` binary.
Node.js is needed only to build it.

```sh
npm ci
npm run build                  # dist/, with a .br and .gz beside each file that gets smaller
npx tsc --noEmit && npx eslint .
npm test                       # KINORA_NEXTJS_PUBLIC_DIR=<upstream>/servers/nextjs/public runs all of it
npm run test:browser           # after a build; needs that variable and Playwright (PLAYWRIGHT_FROM=<node_modules>/)
```

Run it with `KINORA_UI_DIR=ui/dist` and `KINORA_NEXTJS_PUBLIC_DIR=<upstream>/servers/nextjs/public`.

## Origin and licence

From `servers/nextjs` of [presenton/presenton](https://github.com/presenton/presenton) at
`0c983877a45c32d2f18e1aa55d58bbbdf7ea5d83` (also in [`/UPSTREAM`](../UPSTREAM)). Copyright 2025 presenton,
Apache License 2.0 ([`LICENSE`](../LICENSE), [`NOTICE`](../NOTICE)). The files were changed as described
below; `tools/merge-upstream.sh` shows how to find each change. `app/fonts` holds Manrope and Syne
converted to WOFF2, under the SIL Open Font License beside them. The licences of the bundled npm
packages are written to `dist/THIRD-PARTY-LICENSES.md`.

`public/` (92 MB) is not in this repository: the image build takes it from the upstream checkout,
without the files in `public-unused.txt`. `node tools/unused-public.mjs <upstream>` finds those.

## How it differs from upstream

Files keep upstream's paths. There is no `next` package: `web/next/` holds small replacements for
`next/link`, `navigation`, `image` and `script`, `web/router.tsx` the routes. `next-intl` is an alias of
`use-intl`. Not taken over: files nothing imported, Cypress tests, the export page (`/pdf-maker`) and
all server code (the `kinora` binary does that work).

Deliberate changes of behaviour:

- **Name and logo.** The app is called Kinora. `lib/brand.ts` has its name, logo and header links
  (none yet: GitHub and chat links stay hidden), `app/brand` its artwork, `messages/` its texts.
  `lib/upstream.ts` has what keeps the name Presenton: fields in saved decks and its public gallery (the
  server has the same in `src/upstream.rs`).
- **No analytics.** Mixpanel, its settings page, its consent and `/api/telemetry-status` are gone.
  `utils/mixpanel.ts` is an empty stand-in, so that calls in upstream's files can stay.
- **Start.** The splash screen stays as long as loading takes, not at least 3 seconds. Only the chosen
  language is loaded.
- **Autosave** (`presentation/utils/autoSaver.ts`). A failed save is shown ("Not saved") and retried;
  leaving the site with unsaved changes warns. Changes are saved when the editor is left and when the
  tab is hidden. Edits made during a chat answer are saved after it; upstream lost them.
  After each step of the assistant the deck is merged (`mergeDeck.ts`): a slide that both changed is the
  assistant's, with the user's version in the history. Text that is being typed goes into its own slide
  before the slide changes, on a reload and before every save (`lib/commit-edits.ts`).
- **HTML from slides, outlines and chat answers** is cleaned before it is put in the page
  (`lib/safe-html.ts`). Upstream runs scripts in it.
- **Export, presenting and chat** save pending changes first. An export or a chat message fails visibly
  if that is not possible. Presenting goes ahead: it shows the open deck.
- **The title** is also saved by clicking elsewhere when the edit before ended with Enter or Escape.
- **A cancelled export** in the desktop app is not reported as an error.
- **Smart slides** always run in a sandboxed frame, also in the editor and on Linux (below). There,
  upstream drew them inside the page, where slides without a font of their own took the app's (Syne);
  they now have the system font that upstream's thumbnails have.

## Smart slides: threat model

A Smart slide is HTML with scripts, written by a language model from the user's prompt, documents and
web pages, or by a stranger (Community). So a slide can be hostile. It must not read or change
anything outside itself: the session, the API, other decks, the page around it. Nor should it send
its own text to anyone.

**Isolation.** `components/smart-frame/` shows a slide in `<iframe sandbox="allow-scripts" srcdoc>`,
without `allow-same-origin`: it has an opaque origin, no cookies and no storage. A policy in the
frame document limits what it loads:

```
default-src 'none'; script-src 'unsafe-inline' <the three /vendor scripts>; style-src 'unsafe-inline';
font-src <origin> data:; img-src <origin> data: blob: <photo hosts>; media-src <origin> data: blob:;
connect-src 'none'; frame-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'
```

The photo hosts are those of the server's picture search; pictures from elsewhere are not shown. Public
Community previews may load pictures from any https site: they hold nothing private. `frame-src 'none'` in
`index.html` keeps a slide from navigating its own frame to another site. Pictures that need the login
are fetched by the page and handed to the frame.

**Editing.** The frame reports edits by message. The page accepts them only from that frame's window,
in the few forms of `messages.ts`, with limits on size and rate, and only while the user is in the
frame. An edit names a text by number; its HTML is reduced to inline text formatting (DOMPurify)
and put into the page's own, inert copy of the slide. The frame's DOM is never saved.

**What remains possible:**

- `<link rel="preconnect">` opens a connection to any host, and no policy covers it. A slide can hide
  some of its own text in the host name. Seen in WebKitGTK 2.52; not measurable in our Chromium setup.
- A slide can request pictures from this server, without the session. A photo host sees the
  addresses requested from it.
- While the user edits a slide, its script can change the text of that slide.
- A script in an endless loop can freeze the tab.

`tests/browser/smart-frame.test.mjs` tries the attacks: reading the page and the session, calling the API,
sending data by picture, style, font, form, link, frame and navigation, forged and very many messages.

## Taking over a new upstream version

```sh
git clone https://github.com/presenton/presenton new && git -C new worktree add ../old <commit above>
ui/tools/merge-upstream.sh old new     # three-way merge of every file; lists conflicts and the rest
```

Then resolve the conflicts, copy new files that are used, add new pages to `web/router.tsx`, compare
`package.json` by hand, run the checks above, run `tools/unused-public.mjs`, and change the commit here and in `/UPSTREAM`.
