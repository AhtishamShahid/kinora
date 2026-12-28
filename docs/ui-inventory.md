# UI inventory (upstream Next.js UI)

Checklist for the replacement UI. Paths are relative to upstream `servers/nextjs`; `(pg)` = `app/(presentation-generator)`, `SE` = `components/slide-editor`.
Evidence depth per area: **R** = behaviour read in code, **S** = skimmed (handlers, labels, message keys only). An S item says the feature exists; its edge cases are unverified.

## 1. Screens, guards, server-side work

### 1.1 Routes (13 pages)

| Id | Route | Guard | Notes |
|---|---|---|---|
| RT-01 | `/` | none | Auth disabled or signed in: admin gets onboarding, non-admin goes to `/upload`. Otherwise login or first-run setup |
| RT-02 | `/dashboard` | session | `/` if backend unavailable or login not set up; `/?reason=unauthorized` if signed out |
| RT-03 | `/templates` | session | Redirects to `/dashboard` when `PRESENTATION_GENERATION_MODE=smart` |
| RT-04 | `/community` | session | 404 when `PRESENTON_COMMUNITY_ENABLED` is 0/false/no/off (default on) |
| RT-05 | `/settings` | session | Admin or auth disabled: full settings. User: account view only |
| RT-06 | `/admin` | admin | Auth disabled: `/settings`. Signed out: `/?reason=unauthorized`. Non-admin: `/dashboard` |
| RT-07 | `/upload` | session | Receives community flag and generation mode (`standard`, `smart`, `both`); accepts a community reference by query |
| RT-08 | `/outline` | session | Query `template` suggests a template |
| RT-09 | `/documents-preview` | session | Works on state left by `/upload` |
| RT-10 | `/presentation` | session | `id`, `stream=true`, `type=smart`, `editor=v2`, `mode=present&slide=n`. No id: "No presentation id found" |
| RT-11 | `/custom-template` | session | Redirects to `/dashboard` in smart-only mode |
| RT-12 | `/template-preview` | session | `templateV2Id`. Same redirect |
| RT-13 | `/pdf-maker` | export cookie | Export rendering only, not a user screen |

Plus a 404 page, `global-error`, and 8 `loading.tsx` skeletons (root, presentation, documents-preview, upload, outline, templates, settings, dashboard).

### 1.2 Work done on the Next server

| Work | Source | In Rust? |
|---|---|---|
| Session/role lookup for guards | `(pg)/layout.tsx`, `lib/server-auth-role.ts`, page files | Data yes (`/api/v1/auth/status`); the page redirects are Next only |
| Locale: `NEXT_LOCALE` cookie, then `Accept-Language` with q-weights and base tag, then `en`; sets `lang` and `dir` | `app/layout.tsx`, `i18n/` | **Next only** |
| Generation mode and community flags passed to pages | page files | Rust reads both env vars internally (`mcp/tools.rs`, `community.rs`, `routes/ppt.rs`) but no endpoint was found that exposes them to a UI. **Gap** |
| `GET /api/update-svg` (recolour `/static/icons/*.svg`, 5 MB cap, no-store) | `app/api/update-svg` | **Next only.** The transform exists in `crates/presenton-scene/src/html/svg_color.rs`; there is no route |
| `/api/runtime-config`, `user-config`, `has-required-key`, `telemetry-status`, `github-stars`, `upload-image` | `app/api/*` | Yes, `routes/next_api.rs` |
| `/api/read-file` | `app/api/read-file` | Yes, `routes/documents.rs` |
| `/api/export-presentation`, `/file`, `/api/export-presentation-data/{id}` | `app/api/*` | Yes, `routes/export.rs` |
| Proxying `/api/v1`, `/api/v2`, `/app_data`, `/static` | `proxy.ts` | Not needed; Rust serves them |
| API auth 428 (setup required) / 401 / API-key scope 403 | `proxy.ts` | 428 and 401 present in Rust. Not compared: the 403 when an `sk-presenton-` key calls a former Next route |
| Electron desktop guard (`PRESENTON_ELECTRON`, `PRESENTON_DESKTOP_TOKEN`, `PRESENTON_DESKTOP_ORIGINS`; cookie `presenton_desktop_session`, header `x-presenton-desktop-token`; 401/403/503) | `proxy.ts`, `lib/desktop-auth.ts` | **Next only.** Rust only strips the header when proxying |
| `/vendor/*` (fonts about 76 MB, Chart.js 4.5.1, datalabels 2.2.0, Tailwind browser 4.3.3) with `Access-Control-Allow-Origin: *` on fonts | `public/vendor`, `next.config` | **Next only over HTTP.** Rust resolves these files on disk for export |
| Other `public/` assets, favicon | `public/` | **Next only** |
| Image optimiser `/_next/image` | `next.config` | Next only; not needed if images are served directly |
| `/pdf-maker` page and `exportSession` cookie hand-off | `proxy.ts`, `app/(export)` | Replaced by the native exporter |
| SEO/Open Graph metadata | `app/layout.tsx`, `/upload` | **Next only**; low value |

Today Rust forwards every unrouted non-API path to a lazily started Node child (`ui_proxy.rs`), which hides these gaps.

Large assets worth shrinking: `loading.gif` 7.3 MB, `chat-panel-background.svg` 1.6 MB, `Standard.mp4` 1.3 MB, `dashboard-body` 1.1 MB, `card_bg.svg` 1.0 MB, `template-library` 0.97 MB, `create_presentation_bg.png` 0.7 MB, `Smart.mp4` 0.66 MB.

## 2. Features per screen

### 2.1 App shell and start-up (R)
Source: `app/ConfigurationInitializer.tsx`, `app/layout.tsx`, `(dashboard)/Components/DashboardSidebar.tsx`.
API: `auth/status`, `/api/user-config`, `/api/runtime-config`, `auth/presenton/status`, `ollama/models/available`.
- [ ] **APP-01** Splash with a minimum duration while configuration is checked
- [ ] **APP-02** Backend unreachable: toast
- [ ] **APP-03** Admin with valid config on `/` goes to `/upload`; invalid config (outside settings) goes to `/`
- [ ] **APP-04** Provider checks: Presenton account linked, Ollama model pulled; toast when unverifiable or set-up required
- [ ] **APP-05** Non-admin on an unconfigured instance: "Instance not configured" toast
- [ ] **APP-06** Config revalidated on each route change except `/` and `/settings`
- [ ] **APP-07** Sidebar: Dashboard, Templates (hidden in smart-only), Community (hidden when off), Settings, Help link, language menu
- [ ] **APP-08** Toasts: success, info, warning, error, loading; top centre
- [ ] **APP-09** ChatGPT re-auth request from any API error leads to settings
- [ ] **APP-10** 404 page, global error page, route skeletons

### 2.2 Login and first run (R)
Source: `components/Auth/`. API: `auth/status`, `setup`, `login`, `logout`.
- [ ] **AUTH-01** Sign-in form, show/hide password
- [ ] **AUTH-02** First-run setup form with confirmation; the user must then sign in
- [ ] **AUTH-03** Validation: username at least 3, at most 128, no spaces; password at least 8 (setup) or 6 (login)
- [ ] **AUTH-04** Field errors and toasts
- [ ] **AUTH-05** `?reason=unauthorized` shows a toast, then the URL is cleaned
- [ ] **AUTH-06** Language menu before login
- [ ] **AUTH-07** Sign out always returns to `/`

### 2.3 Onboarding (S)
Source: `components/OnBoarding/` (`PresentonMode.tsx` 1,763 lines). API: `/api/user-config`, provider model lists, `ollama/model/pull` (streamed), `codex/auth/*`, `auth/presenton/device/start|poll|status|logout`, `/api/telemetry-status`.
- [ ] **ONB-01** Step layout with side bar and back navigation
- [ ] **ONB-02** Continue with Presenton Cloud: device flow, code shown, copy, open approval window, polling, cancel
- [ ] **ONB-03** Disconnect Presenton Cloud
- [ ] **ONB-04** Text provider tabs (ChatGPT, Local, AI providers), searchable picker
- [ ] **ONB-05** Key and base URL fields per provider, "Get API key" link
- [ ] **ONB-06** Model check, model picker, Ollama pull with progress
- [ ] **ONB-07** ChatGPT sign-in within the flow
- [ ] **ONB-08** Image generation toggle, provider, quality, ComfyUI URL/workflow, Open WebUI, compatible endpoint
- [ ] **ONB-09** Web search toggle, provider, URL/key, max results
- [ ] **ONB-10** Validation before continue/save, save toasts
- [ ] **ONB-11** Final step: confetti, analytics toggle, first presentation, dashboard

### 2.4 Dashboard (S)
Source: `(dashboard)/dashboard/`. API: `presentation/all`, `DELETE presentation/{id}`, `presentation/{id}/duplicate`, `presentation/create/blank`, `/api/github-stars`.
- [ ] **DASH-01** New presentation
- [ ] **DASH-02** Blank presentation dialog: without template, or built-in/custom template; loading, error, retry
- [ ] **DASH-03** Grid and list view
- [ ] **DASH-04** Card: first-slide preview, title, date, Smart/Standard badge
- [ ] **DASH-05** Card opens the editor with the right type; unsupported decks warn
- [ ] **DASH-06** Duplicate
- [ ] **DASH-07** Delete with confirmation
- [ ] **DASH-08** Legacy (v1) table: delete one, delete all, link to the old release
- [ ] **DASH-09** Discord, GitHub and update links
- [ ] **DASH-10** Loading, empty and error (retry) states

### 2.5 Community (S)
Source: `(dashboard)/community/`. API: `community/presentations`, `community/presentations/{id}`.
- [ ] **COM-01** Card grid, 20 per page, pagination
- [ ] **COM-02** Search
- [ ] **COM-03** Sort, 9 options
- [ ] **COM-04** Filters: created after/before; views and likes any/exactly/more/fewer
- [ ] **COM-05** Author, views, likes, managed flag
- [ ] **COM-06** Preview dialog: slides, AI set-up, prompt, linked references with back
- [ ] **COM-07** Copy prompt
- [ ] **COM-08** Use design / use prompt (opens `/upload` with it)
- [ ] **COM-09** Loading, empty, filtered-empty, error and retry states

### 2.6 Templates (S)
Source: `(dashboard)/templates/`, `(pg)/components/TemplateListUi.tsx`, `(pg)/hooks/useTemplateSummaries.ts`. API: `template/all`, `async-tasks`, `template/async/{task}/retry`.
- [ ] **TPL-01** Custom and built-in tabs, kept in the URL (`?tab=`)
- [ ] **TPL-02** Search (Mod+K focuses, Esc clears)
- [ ] **TPL-03** Sort A-Z, Z-A, newest, oldest
- [ ] **TPL-04** Card with preview, layout count, options menu
- [ ] **TPL-05** Processing cards with polled progress
- [ ] **TPL-06** Failed cards with retry
- [ ] **TPL-07** Create custom template
- [ ] **TPL-08** Loading, empty, no-results and error states

### 2.7 Upload / new presentation (S)
Source: `(pg)/upload/`. API: `files/upload`, `files/decompose`, `presentation/create`, `community/presentations`, `images/search`.
- [ ] **UP-01** Smart/Standard switch, limited by server mode
- [ ] **UP-02** Mode comparison dialog with two videos
- [ ] **UP-03** Prompt box; Mod+Enter submits
- [ ] **UP-04** Slide count: auto, presets, custom up to 50
- [ ] **UP-05** Language with search; auto = English
- [ ] **UP-06** Advanced dialog: instructions, 6 tones, 3 verbosity levels, table of contents, title slide
- [ ] **UP-07** Attachments: pick or drop, up to 8, type check, duplicate notice, list, remove
- [ ] **UP-08** Attached PowerPoint and other document files are uploaded and decomposed with progress
- [ ] **UP-09** Community design picker: search (Mod+K), filters, browse all, preview, use, remove
- [ ] **UP-10** Community reference preselected from the URL
- [ ] **UP-11** 4-step guide; `?` reopens; highlights its targets
- [ ] **UP-12** Provider status switch (own keys / Presenton), GitHub stars, Discord
- [ ] **UP-13** Validation: prompt or file, language, stock image key check
- [ ] **UP-14** Overlay with progress; destination `/documents-preview`, `/outline` or `/presentation?type=smart&stream=true`

### 2.8 Documents preview (S)
Source: `(pg)/documents-preview/`. API: `/api/read-file`, `presentation/create`.
- [ ] **DOC-01** List of extracted documents, collapsible panel
- [ ] **DOC-02** Text of the selected document, read-only
- [ ] **DOC-03** Next creates the presentation and opens `/outline`
- [ ] **DOC-04** Loading and read-error states

### 2.9 Outline (S)
Source: `(pg)/outline/`. API: `outlines/{id}`, `outlines/stream/{id}` (EventSource), `presentation/create`, `presentation/prepare`, `template/all`, chat endpoints.
- [ ] **OUT-01** Template stage first: custom/built-in, suggestion preselected with a notice
- [ ] **OUT-02** Outline streams in live; partial JSON repaired; 3 retries
- [ ] **OUT-03** Slides rendered as Markdown; click to edit the source; Tab handled; blur saves
- [ ] **OUT-04** Drag and keyboard reorder
- [ ] **OUT-05** Add and delete slide, up to 50
- [ ] **OUT-06** Prompt and configuration bar; regenerate (Mod+Enter)
- [ ] **OUT-07** Outline chat (section 2.17) with outline tools; edits saved before sending
- [ ] **OUT-08** Back to templates, back to dashboard
- [ ] **OUT-09** Generate: checks template, outline, limits; prepares and opens the editor streaming
- [ ] **OUT-10** Loading, empty ("No Presentation Found") and stream-error states

### 2.10 Settings (S)
Source: `(dashboard)/settings/`, `components/` provider pickers, `utils/providerConstants.ts`. API: `/api/user-config`, provider model lists, `openrouter/providers`, `generation/defaults`, `ollama/*`, `codex/auth/*`, `auth/presenton/*`, `images/test`, `images/search`.
- [ ] **SET-01** 17 text providers: Presenton, ChatGPT, OpenAI, DeepSeek, Google, Vertex AI, Azure OpenAI, Amazon Bedrock, OpenRouter, Cerebras, LiteLLM, Fireworks, Together AI, LM Studio, Anthropic, Ollama, Custom
- [ ] **SET-02** Per-provider keys, URLs, regions; show/hide key
- [ ] **SET-03** Check models; searchable model box that accepts custom ids
- [ ] **SET-04** Ollama: pull with progress
- [ ] **SET-05** Advanced: maximum tokens, reasoning mode and effort, OpenRouter routing order
- [ ] **SET-06** ChatGPT: sign in, polling, cancel, paste code manually, refresh token, sign out
- [ ] **SET-07** Presenton Cloud: connect, status, disconnect
- [ ] **SET-08** Image generation on/off; 10 providers: Pexels, Pixabay, GPT Image 2, GPT Image 2.5 Flare, GPT Image 2.5 Sunburst, Gemini Flash, NanoBanana Pro, ComfyUI, Open WebUI, Custom (OpenAI-compatible)
- [ ] **SET-09** Image quality, size, ComfyUI workflow; test image
- [ ] **SET-10** Web search on/off; 9 choices: model default, SearXNG, Tavily, Exa, Brave, Firecrawl, Keenable, WebRouter, TinyFish; URL/key, max results
- [ ] **SET-11** Language preference
- [ ] **SET-12** Usage analytics toggle
- [ ] **SET-13** Admin link (admins), sign out
- [ ] **SET-14** Validation, save toasts, summary of current selection
- [ ] **SET-15** Unsaved-changes guard on links, back and tab close
- [ ] **SET-16** Non-admin view: account and sign out only

### 2.11 Admin (S)
Source: `(dashboard)/admin/`. API: `admin/users` (list, create, delete, password), `admin/api-keys` (list, create, token, revoke).
- [ ] **ADM-01** Users and API keys tabs with counts, refresh
- [ ] **ADM-02** User search and role filter
- [ ] **ADM-03** Add user
- [ ] **ADM-04** Reset password (ordinary users only)
- [ ] **ADM-05** Delete user with confirmation (ordinary users only)
- [ ] **ADM-06** Key search and user filter
- [ ] **ADM-07** Create key: user, label, expiry; copied or shown
- [ ] **ADM-08** Show, hide, copy key
- [ ] **ADM-09** Revoke key; active/expired state
- [ ] **ADM-10** Loading, empty, filtered-empty and error states
- [ ] **ADM-11** Keyboard use in filter popovers (arrows, Space, search)

### 2.12 Create custom template (S)
Source: `(pg)/custom-template/`. API: `fonts/check`, `template/fonts-upload-and-slides-preview/async`, `async-tasks/status`, `template/init`, `template/layouts/create`, `template/layouts/generate`, `template/generate-blocks`, `template/async`, `template/{id}` (metadata), `template/{id}/layouts`.
- [ ] **CT-01** Pick or drop one `.pptx`, up to 100 MB; remove
- [ ] **CT-02** Font analysis; continues automatically when nothing is missing
- [ ] **CT-03** Missing font: upload (ttf, otf, woff, woff2, eot; 10 MB) or choose a fallback from a virtual, searchable list with samples
- [ ] **CT-04** Slide previews with scrollable thumbnails
- [ ] **CT-05** Delete slides before creation
- [ ] **CT-06** Create in the background (then `/templates?tab=custom`) or generate on the page with per-slide progress
- [ ] **CT-07** Re-construct a slide; per-slide failure
- [ ] **CT-08** Save dialog: name and description
- [ ] **CT-09** Warning when the text model is not a strong vision model; dismissal remembered
- [ ] **CT-10** Partial success, polling error and task-failure states

### 2.13 Template editor (S)
Source: `(pg)/template-preview/` (4,877 lines). API: `template/{id}` (get, update, delete), `template/{id}/clone`, `template/{id}/theme`, `template/layouts/create`, `template/layouts/generate`, chat endpoints.
Uses the same canvas as the deck editor (section 2.14), so ED items apply.
- [ ] **TE-01** Header: back, rename (Enter/Esc), copy id, undo, redo, save, delete template (dialog)
- [ ] **TE-02** Built-in templates read-only; "copy" makes an editable clone
- [ ] **TE-03** Panels: AI, Blocks, Texts, Charts, Infographics, Tables, Images, Elements, Schema, Layouts
- [ ] **TE-04** Thumbnail strip with arrow keys and previous/next
- [ ] **TE-05** Action bar: re-construct, blank slide, copy id, duplicate, move left/right, delete (last layout refused)
- [ ] **TE-06** Layouts panel: search, select, copy id, edit slide id (80) and description (300)
- [ ] **TE-07** Schema panel: content/decorative groups, decorative switch, min/max characters, item counts
- [ ] **TE-08** Content density preview and reset
- [ ] **TE-09** Generate a layout from a prompt
- [ ] **TE-10** Template chat
- [ ] **TE-11** Loading, not-found and error states

### 2.14 Slide editor, Standard decks (Konva canvas)

**Page and header** (R). Source: `(pg)/presentation/components/{PresentationPage,PresentationHeader,SidePanel,SlideContent,NewSlide}.tsx`, `(pg)/presentation/hooks/`. API: `presentation/{id}`, `presentation/stream/{id}` (EventSource), `PATCH presentation/update`, `slide_update`, `presentation/regenerate`, `template/{id}/theme`, `/api/export-presentation`.
- [ ] **ED-PAGE-01** One active 1280x720 slide scaled to fit. There is **no user zoom control**
- [ ] **ED-PAGE-02** Wheel moves between slides at 768 px and wider
- [ ] **ED-PAGE-03** Arrow keys move between slides; one-time navigation hint
- [ ] **ED-PAGE-04** Title edited in place (Enter/blur saves, Esc cancels), Markdown shown
- [ ] **ED-PAGE-05** Logo returns to dashboard
- [ ] **ED-PAGE-06** Regenerate with confirmation when the deck allows it
- [ ] **ED-PAGE-07** Loading overlay with progress; error screen with Refresh and Go to Upload
- [ ] **ED-PAGE-08** Empty deck gets one blank slide
- [ ] **ED-PAGE-09** Right panel collapses; below 1280 px the assistant is a drawer with focus handling and Esc
- [ ] **ED-PAGE-10** Notes popover on the slide: read-only, only when a note exists

**Generation stream** (R)
- [ ] **ED-STR-01** Slides appear as they arrive; view follows the last one; editing paused
- [ ] **ED-STR-02** Event types: `generation_metrics`, `fonts`, `slide_html`, `chunk`, `slide_assets`, `complete`, `closing`, `error`
- [ ] **ED-STR-03** Up to 3 retries with growing delay; retryable errors show completed/total slides
- [ ] **ED-STR-04** Asset warnings as toasts; ChatGPT re-auth; `stream` removed from the URL at the end

**Autosave and undo** (R)
- [ ] **ED-SAVE-01** Saves 2 s after the last change; waits during loading, streaming and chat edits
- [ ] **ED-SAVE-02** Structural change saves the deck; otherwise title only and each changed slide
- [ ] **ED-SAVE-03** Saving spinner. A failed save is only logged; the user sees nothing
- [ ] **ED-UNDO-01** Deck history, 30 steps (buttons; Ctrl+Z, Ctrl+Shift+Z, Ctrl+Y, no Cmd)
- [ ] **ED-UNDO-02** Canvas history, 50 steps (Mod+Z, Mod+Shift+Z, Mod+Y)
- [ ] **ED-UNDO-03** Chat edits are undoable; title is not

**Slide list** (R)
- [ ] **ED-LIST-01** Thumbnails, rendered only near the viewport
- [ ] **ED-LIST-02** Drag and keyboard reorder; off while streaming
- [ ] **ED-LIST-03** Add slide: blank or from a layout picker (loading, empty, error, Esc); limit 50
- [ ] **ED-LIST-04** Slide menu: duplicate, move up, move down, delete (last slide becomes blank)
- [ ] **ED-LIST-05** Prompt box on a new blank or layout slide sends to chat

**Selection and transform** (R). Source: `SE/surface/`, `SE/selection/`, `SE/model/`.
- [ ] **ED-SEL-01** Click selects a component, then the element inside; parent outline shown
- [ ] **ED-SEL-02** Shift+Click multi-select; "N selected" bar; member outlines
- [ ] **ED-SEL-03** Click outside clears
- [ ] **ED-SEL-04** Drag one or several
- [ ] **ED-SEL-05** 8 resize handles, minimum 8 px, no flipping; corners keep proportion; Alt from centre (both are Konva defaults, not checked in the running app)
- [ ] **ED-SEL-06** Some elements resize horizontally only
- [ ] **ED-SEL-07** Rotation handle at the bottom centre
- [ ] **ED-SEL-08** Snapping within 8 px to slide and other boxes' edges and centres, dashed purple guides
- [ ] **ED-SEL-09** Double-click: text, table cell, chart, infographic part or vector points
- [ ] **ED-SEL-10** Group and ungroup
- [ ] **ED-SEL-11** Forward, backward, front, back
- [ ] **ED-SEL-12** Duplicate, delete
- [ ] **ED-SEL-13** Floating toolbar follows the selection and stays on screen
- [ ] **ED-SEL-14** Touch: tap and double-tap work as click and double-click

Not found in upstream, so not required: marquee selection, select all, cut, context menu, arrow-key nudge, rulers or grid.

**Clipboard** (R). Source: `SE/clipboard/`.
- [ ] **ED-CLIP-01** Copy/paste components, elements and multi-selection across slides, decks and tabs (custom MIME, text prefix, localStorage)
- [ ] **ED-CLIP-02** Each paste offset by 16 px, new unique ids
- [ ] **ED-CLIP-03** Plain text or images from other programs are not pasted on the canvas (upstream behaviour)

**Shortcuts** (R)
- [ ] **ED-KEY-01** Mod+G group; Delete/Backspace delete
- [ ] **ED-KEY-02** Mod+Z, Mod+Shift+Z, Mod+Y, Mod+C, Mod+V
- [ ] **ED-KEY-03** Alt+K forward, Shift+Alt+K front, Alt+J backward, Shift+Alt+J back
- [ ] **ED-KEY-04** `?` or button opens the shortcuts dialog with Mac and Windows tabs
- [ ] **ED-KEY-05** Shortcuts ignored in text fields and dialogs

**Text** (R toolbar, S layout). Source: `SE/text/`.
- [ ] **ED-TEXT-01** Double-click edits in place, matching font, size, rotation and scale
- [ ] **ED-TEXT-02** Esc cancels; Mod+Enter or blur commits
- [ ] **ED-TEXT-03** Font family: searchable virtual list of deck and bundled fonts, loaded on use
- [ ] **ED-TEXT-04** Size 4 to 240, stepper and arrow keys
- [ ] **ED-TEXT-05** Colour
- [ ] **ED-TEXT-06** Bold, italic, underline
- [ ] **ED-TEXT-07** Formatting applies to the selected range, or the whole element
- [ ] **ED-TEXT-08** Align left, centre, right, justify (off for lists)
- [ ] **ED-TEXT-09** Bullets, numbers, none; Enter makes a new item
- [ ] **ED-TEXT-10** Opacity, letter spacing -200 to 600, line height 0.8 to 2.2
- [ ] **ED-TEXT-11** LaTeX on/off; formulas inline within text
- [ ] **ED-TEXT-12** Text shrinks to fit its box
- [ ] **ED-TEXT-13** Markdown in generated text becomes formatting
- [ ] **ED-TEXT-14** SVG elements edited as code

**Tables** (R). Source: `SE/tables/`.
- [ ] **ED-TAB-01** Select a cell; edit text in place with the text toolbar
- [ ] **ED-TAB-02** Cell fill, cell alignment
- [ ] **ED-TAB-03** Add row (max 8), add column (max 6)
- [ ] **ED-TAB-04** Delete row (min 2), delete column (min 1)
- [ ] **ED-TAB-05** Move column left/right
- [ ] **ED-TAB-06** Borders, header and cell styles kept

**Charts** (S). Source: `SE/charts/`, `lib/chart-browser.ts`.
- [ ] **ED-CH-01** 11 types: bar, horizontal, stacked, horizontal stacked, line, area, pie, donut, scatter, radar, polar
- [ ] **ED-CH-02** Change type and keep data
- [ ] **ED-CH-03** Data table: edit cells, add/delete row and column, move column, clear, save
- [ ] **ED-CH-04** Data labels on/off; base, middle, top, outside
- [ ] **ED-CH-05** Title and its colour
- [ ] **ED-CH-06** X and Y axis: show, title, grid
- [ ] **ED-CH-07** Category labels, spokes, rings for round charts
- [ ] **ED-CH-08** Legend on/off; legend, axis and grid colours
- [ ] **ED-CH-09** Series/slice colours; palettes from theme, system, custom
- [ ] **ED-CH-10** Same look as the exported chart

**Infographics** (S). Source: `SE/infographics/`, `SE/layout/Infographic*`.
- [ ] **ED-INF-01** 27 types: progress_bar, gauge, gantt, timeline, roadmap, milestone_timeline, staircase, supply_chain, stair_step_blocks, maturity_model, diagonal_circles, pillar_framework, transformation_hub, risk_matrix, chevron_process, radial_cycle, conversion_funnel, vertical_funnel, pyramid, segmented_wheel, customer_journey, before_after, impact_effort_matrix, comparison_matrix, org_chart, decision_tree, mind_map
- [ ] **ED-INF-02** Click an item, icon, image, shape or text inside; double-click edits it
- [ ] **ED-INF-03** Drag, delete or ungroup single items
- [ ] **ED-INF-04** Add and remove items
- [ ] **ED-INF-05** Value, minimum, maximum for meters
- [ ] **ED-INF-06** Colour list: add, delete, reorder; text colour
- [ ] **ED-INF-07** Meter editor
- [ ] **ED-INF-08** Gantt editor: rows, columns, tasks, schedule preview
- [ ] **ED-INF-09** Timeline-family editor
- [ ] **ED-INF-10** Radial cycle editor with centre image
- [ ] **ED-INF-11** Funnel editor
- [ ] **ED-INF-12** Before/after editor
- [ ] **ED-INF-13** Mind map editor
- [ ] **ED-INF-14** Pillar editor
- [ ] **ED-INF-15** Hub editor
- [ ] **ED-INF-16** Risk matrix editor
- [ ] **ED-INF-17** Impact/effort editor
- [ ] **ED-INF-18** Comparison matrix editor
- [ ] **ED-INF-19** Hierarchy editor with parent selection

**Images and icons** (R toolbar, S picker). Source: `SE/images/`, `(pg)/components/{ImageEditor,IconsEditor}.tsx`. API: `images/generate`, `generated`, `search`, `upload`, `uploaded`, `DELETE images/{id}`, `icons/search`.
- [ ] **ED-IMG-01** Fit: fill, contain, stretch
- [ ] **ED-IMG-02** Upload (5 MB) with spinner
- [ ] **ED-IMG-03** Crop: 8 handles, drag, zoom 0.1 to 6, reset, apply, close
- [ ] **ED-IMG-04** Crop keyboard: arrows, +/-, Enter, Esc, Shift for larger steps
- [ ] **ED-IMG-05** Flip horizontal/vertical
- [ ] **ED-IMG-06** Corner radius, opacity
- [ ] **ED-IMG-07** Picker, generate: prompt, 1 to 4 variations, earlier results; off when generation is off
- [ ] **ED-IMG-08** Picker, stock search (Pexels, Pixabay)
- [ ] **ED-IMG-09** Picker, uploads: list, drop, delete
- [ ] **ED-IMG-10** Icon colour, replace, search
- [ ] **ED-IMG-11** Icon weight (bold, duotone, fill, light, regular, thin); apply to whole deck
- [ ] **ED-IMG-12** Placeholder, loading, empty and error states

**Shapes and lines** (R). Source: `SE/shapes/`.
- [ ] **ED-SHP-01** Fill colour and opacity
- [ ] **ED-SHP-02** Stroke colour, width, opacity
- [ ] **ED-SHP-03** Line ends: none, arrow, stealth, filled, circle, square, diamond
- [ ] **ED-SHP-04** Corner radius
- [ ] **ED-SHP-05** Shadow: position, blur, amount, colour, opacity
- [ ] **ED-SHP-06** Opacity
- [ ] **ED-SHP-07** Path closed/open, curve, tension, smoothness
- [ ] **ED-SHP-08** Edit points: drag, insert on an edge, remove (x handle, double-click, Alt+Click)

**Containers and layouts** (R). Source: `SE/layout/`.
- [ ] **ED-LAY-01** Fill, stroke, radius, shadow
- [ ] **ED-LAY-02** 9-point alignment, gap
- [ ] **ED-LAY-03** Add item, remove last item
- [ ] **ED-LAY-04** Design-variable selects on components that define them (S)
- [ ] **ED-LAY-05** Flow layout recomputed when text or items change (S)

**Insert panel** (R). Source: `(pg)/presentation/components/PresentationActions.tsx`, `SE/insert/`.
- [ ] **ED-INS-01** Blocks from the template, search, variants, retry
- [ ] **ED-INS-02** 12 text items including 5 equations
- [ ] **ED-INS-03** 11 charts, search
- [ ] **ED-INS-04** 27 infographics, search
- [ ] **ED-INS-05** 4 tables
- [ ] **ED-INS-06** 22 image items (14 single, 8 compositions)
- [ ] **ED-INS-07** 47 shapes: basic 14, lines and arrows 9, block arrows 10, symbols 14; search

**Theme and fonts** (S)
- [ ] **ED-THM-01** Deck/template theme colours applied to slides and palettes. No theme picker was found in the deck editor
- [ ] **ED-THM-02** Deck fonts loaded before drawing; redraw when ready

### 2.15 Smart (HTML) slides (R page, S selection details)
Source: `(pg)/components/SmartHtmlSlide*.tsx`, `SmartHtmlSelectionOverlay.tsx`, `(pg)/components/ImageEditor.tsx`.
- [ ] **ED-HTML-01** Slides shown isolated in a sandboxed frame with Tailwind and Chart.js running (Linux Electron: sanitised in the page)
- [ ] **ED-HTML-02** Text edited in place, saved on blur
- [ ] **ED-HTML-03** Click image or icon to replace it
- [ ] **ED-HTML-04** Charts drawn in the slide
- [ ] **ED-HTML-05** "Select to edit" on/off, remembered; hover and selection outlines; Esc clears
- [ ] **ED-HTML-06** Selected element goes to chat as context (up to 3,500 characters)
- [ ] **ED-HTML-07** Token and speed figures while generating
- [ ] **ED-HTML-08** No layout picker, insert panel or shortcuts dialog for Smart decks

### 2.16 Present mode (R)
Source: `(pg)/presentation/components/PresentationMode.tsx`.
- [ ] **ED-PRES-01** Slide in the URL; back button works
- [ ] **ED-PRES-02** Arrows, Space, PageUp/Down, Home, End
- [ ] **ED-PRES-03** Click the left or right fifth of the screen
- [ ] **ED-PRES-04** F full screen
- [ ] **ED-PRES-05** G slide grid
- [ ] **ED-PRES-06** N speaker notes
- [ ] **ED-PRES-07** Esc closes grid, then full screen, then exits
- [ ] **ED-PRES-08** Controls hide after 2 s; progress segments

### 2.17 Chat assistant (R send/stream, S rendering)
Source: `(pg)/presentation/components/Chat.tsx`, `chat/`. API: `chat/conversations`, `history`, `message`, `message/stream` (SSE over fetch), `DELETE conversation`, `files/upload`, `files/decompose`, `images/upload`.
- [ ] **CHAT-01** Three variants: deck, outline, template
- [ ] **CHAT-02** Conversations: list, open, new, delete; current one kept per session
- [ ] **CHAT-03** Reply streams as Markdown; stop button
- [ ] **CHAT-04** Activity lines with running/success/error
- [ ] **CHAT-05** Slides refresh after each edit; edited slide marked
- [ ] **CHAT-06** Follow AI mode
- [ ] **CHAT-07** Before/after comparison; restore either version
- [ ] **CHAT-08** Context tags for slide and element, removable
- [ ] **CHAT-09** Attach by button, drop or paste: images, documents, links; remove (template-style decks only)
- [ ] **CHAT-10** Text read from attached images when the wording asks for it
- [ ] **CHAT-11** Quick prompts (`/`), grouped; suggestions when empty
- [ ] **CHAT-12** Enter sends, Shift+Enter new line
- [ ] **CHAT-13** Model name shown
- [ ] **CHAT-14** Loading, busy, "refresh failed" and error states

### 2.18 Export (R)
- [ ] **EXP-01** PDF and PPTX menu
- [ ] **EXP-02** Loading, success and failure toasts. Export does not flush a pending autosave, so edits from the last 2 s can be missing (worth fixing)
- [ ] **EXP-03** File name from the title, cleaned, up to 40 characters
- [ ] **EXP-04** Electron saves through the desktop shell

## 3. Cross-cutting

- **Languages:** `en`, `de`, `ar`; 905 messages each, none missing; missing keys fall back to English. ICU use is small: 7 messages with plurals, one number format, one rich-text tag, 66 with arguments, no `select`.
- **Not translated upstream:** most of the canvas editor, onboarding, template editor, present mode, start-up toasts and the 404 page are hard-coded English. Parity needs only English there.
- **RTL:** `dir=rtl` for Arabic on the whole page (Radix direction provider). Slides stay in their own direction.
- **Dark mode:** none reachable. `.dark` variables exist in `globals.css`, but nothing sets the class; light only.
- **Motion:** `prefers-reduced-motion` honoured; entrance animations are skipped for keyboard users.
- **Analytics:** Mixpanel only, 168 event names, sent to `api-eu.mixpanel.com`. On by default; if the status call fails it also stays **on**. Off through `DISABLE_ANONYMOUS_TRACKING` or the settings toggle. Can be dropped; keep the toggle only if analytics are kept. No Sentry.
- **Fonts:** interface uses Manrope and Syne (plus one Inter file); editor offers bundled fonts from `/vendor/fonts`; decks and templates add their own.
- **Responsive:** 283 `sm:`, 40 `md:`, 73 `lg:`, 45 `xl:`, 52 `2xl:` uses. Dashboard-type screens collapse to one column; the editor's assistant becomes a drawer below 1280 px. The canvas itself has no phone layout.
- **Accessibility:** 728 `aria-*` attributes in live and dead components; keyboard drag in both sortable lists; focus kept in dialogs (Radix). The canvas content is not exposed to screen readers.
- **Storage:** localStorage `html-selector-mode`, `presenton:editor-navigation-hint:v1`, `presenton:template-v2-clipboard`, `presenton_generate_guide_v3`, `presenton.nonSotaTemplateToastDismissed`; sessionStorage chat conversation id per deck; cookies `NEXT_LOCALE` (1 year), `presenton_session` (server), `presenton_desktop_session`.

### Dead code (39 files, 4,386 lines, 3.7% of all lines)
Found by following imports from pages, layouts, API routes, `proxy.ts` and config. Unused exports inside live files are not counted. Need not be ported:
- `components/`: `LLMSelection`, `ImageSelectionConfig`, `OpenAIConfig`, `AnthropicConfig`, `CustomConfig`, `GoogleConfig`, `Announcement`, `BackBtn`
- `components/ui/`: `chart` (the only Recharts user), `table`, `accordion`, `scroll-area`, `toggle`, `radio-group`, `progress`, `slider`, `label`, `loader`
- `(pg)/components/`: `V1SelectEdit`, `PresentationMode` (old copy), `MarkdownInlineText`
- `(pg)/presentation/components/`: `Modal`, `SortableListItem`
- `(pg)/upload/components/`: `CurrentConfig`, `LanguageSelector`, `NumberOfSlide`
- `(pg)/outline/`: `CustomTemplateCard`, `types`, `utils/templateSelection`
- Others: `DashboardNav`, `PresentationListItem`, `dashboard/types`, `documents-preview/MarkdownRenderer`, `hooks/useFontLoader`, `template-preview/types`, `models/errors`, `types/presentation`, `utils/constant`, `utils/error_helpers`
- API routes with no caller in the live UI: `/api/has-required-key`, `/api/upload-image` (already in Rust)

## 4. Third-party libraries

| Library | Used for | Replacing in Rust/WASM |
|---|---|---|
| konva, react-konva | Whole Standard canvas: drawing, hit tests, transform handles | **Hard** |
| @tiptap/* (ProseMirror) | One file, `TiptapInlineTextEditor.tsx`: in-place rich text | **Hard** (browser editing, IME, selection) |
| Chart.js + datalabels (vendored) | All charts, canvas and Smart | **Hard** to match exactly; keep the JS, or reuse the exporter's renderer |
| Tailwind browser v4 (vendored) | Styles generated Smart HTML at run time | **Keep the JS**; no practical substitute |
| KaTeX | Formulas in text and insert panel | **Hard**; keep the JS or use a Rust maths renderer |
| DOMPurify | Smart HTML in Linux Electron | Medium (`ammonia` on the server); safety critical |
| @dnd-kit core/sortable | Outline list, slide list | Medium; keyboard dragging must stay |
| Radix (dialog, dropdown, popover, select, tabs, tooltip, switch, collapsible, separator, slot, direction) | All overlays and controls | Medium; focus and keyboard behaviour is the work |
| cmdk | Searchable pickers | Medium |
| marked | Outline and chat Markdown | Easy (`pulldown-cmark`) |
| prismjs | Imported by the editor and export pages, but no highlighting call or `language-*` class found | Drop, unless generated HTML relies on it |
| jsonrepair | Partial JSON from streams | Medium; or have the server send whole objects |
| next-intl | Messages | Easy; ICU use is small |
| Redux Toolkit | State, deck history | Easy |
| sonner, lucide, canvas-confetti, uuid | Toasts, icons, confetti, ids | Easy |
| Tailwind v3 | Interface CSS | Easy; build-time only |
| mixpanel-browser | Analytics | Drop |
| recharts | Dead file only | Drop |
| react-colorful, next-themes, @tanstack/react-hotkeys, sharp, @dnd-kit/react, Radix avatar/toast | No live import | Drop |

KaTeX call sites were checked by import only.

## 5. Size and relative difficulty

Total 117,226 TS/TSX lines: 111,699 live, 4,386 dead, about 1,150 tests. Lines below are live and approximate; difficulty is relative, not a time estimate.

| Area | Lines | Size | Why |
|---|---:|---|---|
| Canvas surface, selection, model, clipboard, state | 17,800 | XL | Transform, nested selection, snapping, history; the base of everything else |
| Text editing and text layout | 6,900 | XL | Rich text in place that must match canvas and export |
| Infographics | 4,150 | XL | 27 types with about a dozen editors |
| Charts | 4,100 | L | Many options; must match Chart.js output |
| Insert panel items | 3,400 | M | Mostly data |
| Layout toolbars and flow layout | 3,000 | L | Flow rules interact with text size |
| Images, crop, picker | 2,550 | L | Crop tool and three sources |
| PPTX/JSON import in the client | 2,250 | L | Many input shapes; the Rust scene crate may cover part |
| Tables | 1,700 | M | Small fixed limits |
| Shapes | 1,000 | M | Vector point editing |
| Editor toolbar parts | 1,050 | M | Colour and number inputs |
| Editor page, header, slide list, hooks, present mode | 12,250 | L | Streaming, autosave, present mode, chat component |
| Chat helpers | 1,040 | L | With `Chat.tsx` (3,446, counted above): streaming and comparison |
| Template v2 JSON to HTML | 4,200 | M | Already exists in Rust |
| Shared slide components, Smart HTML | 3,600 | L | Frame, selection overlay, in-place edits |
| Custom template | 4,400 | L | Long multi-step process with failures |
| Template editor | 4,900 | L | Schema and density tools on top of the canvas |
| Upload | 2,800 | M | Forms and uploads |
| Outline | 2,000 | M | Streaming, reorder, edit |
| Onboarding | 2,500 | M | Many provider branches |
| Settings and provider pickers | 6,300 | L | 17 providers with their own rules |
| Dashboard | 1,700 | M | Lists and previews |
| Admin | 1,300 | S | Plain forms and tables |
| Community | 1,050 | S | List, filters, dialog |
| Templates | 600 | S | List with polling |
| Login | 550 | S | Two forms |
| Documents preview | 350 | S | Read-only text |
| UI kit | 1,900 | M | Accessible overlays |
| Services, store, utils, other lib | about 8,000 | M | Plain logic; portable |
| Export page, Next API routes | 1,250 | S | Mostly replaced already |

## 6. Automated parity checks

**What exists**
- 11 Cypress spec files, 28 tests, all **component** tests that mount React components. There are no end-to-end tests, so **none can run against another implementation unchanged**.
- About half of them look elements up by role, label or text (`codex-models` 10, `PresentationActions` 4, `ChatLocalization` 2, `ImagePickerModal` 2, `switch` 1); their steps can be rewritten as browser tests.
- 38 `node:test` files, 192 tests. 34 bundle upstream sources with esbuild and test functions directly. The cases (not the code) are useful as test data: locale choice, autosave, wheel navigation, task polling, clipboard, text fit, infographic rendering, provider errors, SVG route safety, desktop guard.
- Only 13 distinct `data-testid` values, mostly on `/upload`.

**What could prove parity**
1. One browser test suite written against roles, labels and English text, run on both UIs with the same Rust server and a fake model provider. Name tests by the ids above.
2. API recording: same steps in both UIs, compare requests and saved deck JSON. Best check for the canvas, which has no DOM to query.
3. Screenshot comparison per slide between old canvas, new canvas and PDF export for a fixed set of decks (all 27 infographics, 11 charts, tables, formulas).
4. Keyboard and focus checks plus an accessibility scan per screen.
5. Message check: all 905 keys present in three languages, plural cases included.
6. Port the 192 unit cases where the logic stays in the client.

Canvas tests need pointer coordinates in both UIs. A small test hook in the new UI that reports element boxes would make them stable.
