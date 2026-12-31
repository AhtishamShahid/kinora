# Desktop app

`crates/kinora-desktop` replaces upstream's Electron app: a [Tauri 2](https://tauri.app)
window of the system's web view on the Kinora server, which runs in the same process. CI
(`desktop.yml`, started by hand) builds, tests, packages and starts it on Windows, macOS (Apple silicon) and Linux
(x86-64, arm64). Nobody has used it by hand on Windows or macOS yet.

## Electron's features

| Id | Electron app | Here |
|---|---|---|
| D01 | Window 1280x720, shown when drawn, opens `/upload` | Kept |
| D02 | Default menu, no tray | No menu on Windows/Linux, Tauri's default on macOS. Zoom (Ctrl/Cmd and +, -, 0) and reload (Ctrl/Cmd+R, F5) keys kept |
| D03 | A second start focuses the window | Kept (on Linux through D-Bus; without a session bus the app starts twice) |
| D04 | Random ports and a per-launch token | Kept, stricter: see Security |
| D05 | `window.electron.exportPresentation`: writes to Downloads, then offers to open | Kept, with a save dialog; cancelling it is no error |
| D06 | `window.electron.readFile` | Not needed: the UI falls back to `/api/read-file` |
| D07 | `window.env` | Kept |
| D08 | Links open in the browser (http/https only) | Kept |
| D09 | Data in `<app data>/Presenton Open Source` | Kept: if that directory exists, it is opened in place with its database and `userConfig.json`. Otherwise the app makes `<app data>/Kinora` |
| D10 | Private directory, settings taken from the environment | Kept |
| D11 | No login unless `DISABLE_AUTH=false` | Kept |
| D12 | MCP off | Kept |
| D13 | Notice of new versions (polls GitHub, links to presenton.ai) | `update.rs` and the UI's `UpdateNotice.tsx`; see "New versions" |
| D14 | Sentry, on by default, to upstream's project | Dropped: reports would go to upstream. **Decision 5** |
| D15 | Mixpanel in the UI | Not in this UI |
| D16 | Chromium 149, ImageMagick, Python, spaCy | Not needed: native renderer and server |
| D17 | LiteParse (documents, with OCR) | Native; `tesseract` 5.5 with English is part of the app (`ocr.sh`, 10 MB). Other languages need an installed `tesseract` that has them |
| D18 | LibreOffice for office documents, if installed | Kept |
| D19 | Ollama and LM Studio through the settings | Kept; neither app contains Ollama |
| D20 | NSIS, Microsoft Store (appx), dmg, Mac App Store, deb, AppImage | NSIS, dmg, deb, AppImage. Stores: **decision 2** |
| D21 | Data of the Store versions, which the system keeps elsewhere (`%LOCALAPPDATA%\Packages\PresentonAI.Presenton_*`, `~/Library/Containers/com.presenton.presenton`) | Not found by this app: **decision 3** |

Do not run both apps at once: they share the database, and each marks the other's running tasks
as failed when it starts.

## Structure

The crate is a workspace of its own, so building, checking and testing the server never needs
WebKitGTK. (`default-members` would not do: `cargo clippy --workspace` ignores it.) The build
directory is shared.

```sh
crates/kinora-desktop/stage.sh <upstream> <icon model> /usr/share/fonts ui/dist
crates/kinora-desktop/ocr.sh <work directory>
cd crates/kinora-desktop && cargo tauri build --config tauri.bundle.json
```

`stage.sh` collects the resources in `target/desktop-resources`; for `cargo run`, link that
directory as `target/debug/resources`. The server gets its paths through `Config`, never through
environment variables. The web UI is the build of [`ui/`](../ui/README.md).

Fonts have to be shipped: Windows and macOS have none of the renderer's fallback chain, and
exports must look the same everywhere.

| Fonts | MB | Licence |
|---|---|---|
| WenQuanYi Zen Hei | 16.8 | GPL-2 with font exception |
| Inter (18 styles) | 10.8 | OFL |
| Noto Color Emoji | 10.8 | OFL |
| FreeSans, FreeSerif | 5.5 | GPL-3+ with font exception |
| Unifont | 5.1 | GPL-2+ with font exception; newer versions also OFL (to check) |
| Liberation (12) | 4.4 | OFL |
| DejaVu (6) | 2.9 | Bitstream Vera |
| Carlito, Caladea | 3.1 | OFL; Debian lists Apache-2.0 and OFL for Caladea |
| Loma | 0.05 | GPL-2+ with font exception |

Their copyright files are shipped in `resources/fonts/licenses`.

## Security

* The server listens on `127.0.0.1` only. `auth/desktop.rs` refuses every request without the
  exact `Host`, with a foreign `Origin`, or without a secret made at each launch. The window gets
  the secret as an `HttpOnly`, `SameSite=Strict` cookie through an address that works once.
* Sandboxed frames send no such cookies. Pictures, fonts and static files are given to requests
  with the app's own `Referer`. Another local program can forge that; it gets no decks, documents
  or settings, and picture names are random.
* The web content can call one command, `export_presentation`, from that address only, and it
  writes only where the user says in the dialog.
* A content security policy keeps pages from talking to other servers, except for https pictures.
* Smart slides' scripts run only in sandboxed frames: threat model in
  [`ui/README.md`](../ui/README.md). Upstream's editor runs them in the page itself.
* Smart slides' scripts during export run in a child process: an engine without any access to the
  system, 64 MiB heap, time limits, empty environment, killed after 15 s. Behind that:

| | Memory | CPU, files | Ends with the app |
|---|---|---|---|
| Linux | 1 GiB address space | `setrlimit` | pipe closes |
| macOS | not enforced by the system | `setrlimit` | pipe closes |
| Windows | 1 GiB, job object | none; 15 s in the parent | job object |

  On Windows the `job-limits` crate makes the job object, so our code has no `unsafe`. The child
  runs for a moment before it is in the job.
* Ubuntu 24.04's restriction of user namespaces concerns Chromium's sandbox only. The app does
  not ship or need Chromium. WebKitGTK as Tauri uses it has no such sandbox.

## Web views

Windows uses WebView2 (Chromium), macOS WKWebView, Linux WebKitGTK. The UI and Smart slides are
therefore shown by WebKit on two of three systems: test the UI in WebKitGTK. The version is the
system's (WKWebView's comes with macOS). Exports do not depend on it. jemalloc is used on Linux
only; Windows and macOS keep the system's allocator.

On Linux, Kinora leaves WebKitGTK's hardware acceleration policy unchanged unless `KINORA_GPU` is exactly `0`. Setting `KINORA_GPU=1` has the same effect as leaving it unset: WebKitGTK decides whether to use the GPU. Kinora ignores invalid values.

`KINORA_GPU=0` disables accelerated compositing. This saved memory under Xvfb, but the installed `.deb` showed a black window with compositing disabled on Debian 13 (KDE Wayland and XWayland, WebKitGTK 2.54.5, Intel i915). Kinora rendered normally with WebKitGTK's default policy on the same profile. If the window is black with `KINORA_GPU=0`, unset the variable and restart Kinora.

## Measurements

These historical measurements used headless Xvfb with software rendering on Linux x86-64 (4 cores). The first table predates the change that disabled accelerated compositing by default.

| | Prototype with Node | Build without Node |
|---|---|---|
| Program | 41 MB | 41 MB |
| .deb | 274 MB | 203 MB, and about 5 MB for OCR |
| Installed | 506 MB | about 360 MB |
| AppImage (contains WebKitGTK) | 341 MB | not measured |
| Start to loaded window | 0.85 s (first ever 1.6 s) | |
| Memory (PSS), start page | 566 MB: app 108, web view 360, Node 98 | 475 MB: app 113, web view 362 |
| Memory (PSS), Smart deck open | 861 MB: app 109, web view 650, Node 102 | another deck of 8 slides: 1022 MB, of it web view 907 |

Web view alone, PSS in MB, debug build, the 8-slide Smart deck, one or two runs each:

| WebKitGTK policy | Start page | Dashboard | Smart deck |
|---|---|---|---|
| WebKitGTK default (no override) | 312 | 723 | 826 |
| `Never` (now opt-in with `KINORA_GPU=0`) | 188–197 | 299–307 | 442–468 |

Both paths used the CPU under Xvfb. Memory savings and scrolling performance may differ on a desktop with hardware acceleration.

Server-drawn pictures instead of live frames for the Smart slides' thumbnails were tried and
dropped: they saved about 35 MB of the web view with compositing off, and in Chromium 16–25 MB
while the server took 23–25 MB more.

Electron's app has not been measured. Its configuration reserves 2300 MB for the dmg's contents,
which suggests roughly 2 GB installed (estimate).

Of the installed size, 92 MB are the UI's public files (76 MB fonts), 82 MB templates, 57 MB
fonts, 46 MB icon model. The first start copies the templates' pictures into the data directory
(71 MB).

## Without certificates

| | What users see | Better without buying anything |
|---|---|---|
| Windows | "Windows protected your PC"; *More info*, *Run anyway*. Every new version starts without reputation. Smart App Control can block it without a way round | Microsoft Store: Microsoft signs MSIX packages, registration is free for individuals. Tauri does not build MSIX |
| macOS | A refusal to open an app Apple has not checked; then *System Settings, Privacy & Security, Open Anyway* with password | Ad-hoc signature (done: `signingIdentity: "-"`; Apple silicon runs nothing unsigned). Own Homebrew tap |
| Linux | Nothing | deb, AppImage; Flathub requires building from source without network |

* Homebrew's main cask repository requires Gatekeeper's approval and planned to disable other
  casks from September 2026.
* winget: no official statement found on unsigned installers.
* Updates: Tauri's updater checks signatures with a key of its own, which costs nothing. It can
  replace NSIS, AppImage and macOS versions; Linux packages belong to the package manager.

What money buys:

* Apple Developer Program, 99 USD a year: Developer ID and notarisation. The app opens after one
  ordinary question.
* Windows, Azure Artifact Signing, about 10 USD a month: individuals in the USA and Canada only,
  organisations also in the EU, UK and others. Elsewhere an OV certificate. Neither ends the
  SmartScreen warning at once: reputation still has to build, but then lasts across versions. EV
  certificates have had no advantage there since 2024.

Sources: [SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation),
[code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options),
[Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart),
[its price](https://azure.microsoft.com/en-us/pricing/details/artifact-signing/),
[free Store registration](https://blogs.windows.com/windowsdeveloper/2025/09/10/free-developer-registration-for-individual-developers-on-microsoft-store/),
[Apple on opening apps](https://support.apple.com/en-us/102445),
[Apple memberships](https://developer.apple.com/support/compare-memberships),
[Homebrew](https://docs.brew.sh/Acceptable-Casks),
[Flathub](https://docs.flathub.org/docs/for-app-authors/requirements). Read as search extracts in
December 2026, not in full; check before acting on them.

## New versions

Two minutes after the start, and then once a day, the app asks GitHub for the repository's latest
release. If its tag (`v1.2.3`) is newer than the app's version, a notice links to the release's page.
The user downloads and installs it. The request says nothing about the user or the installed version.

The address is fixed when the app is built (`KINORA_RELEASE_URL`). `desktop.yml` sets it only if the
repository is public, because the app cannot see the releases of a private one. A build without the
address never asks.

To publish a version:

1. Raise `version` in `crates/kinora-desktop/Cargo.toml` (and in its `Cargo.lock`, with `cargo check` there), describe
   the version in `CHANGELOG.md`, push, and wait until CI has passed.
2. Start `release.yml` (on GitHub: Actions, Release, Run workflow). It builds and tests the packages on
   every system and puts them, with their checksums, into a draft that only the repository's owners see.
3. Look at the draft on the releases page, try a package, and press *Publish release*. That makes the
   tag, and from then on the installed apps show the notice.

Starting it again replaces the draft. A version that is published is never replaced.

## Decisions

1. Name and identifier: Kinora (after the Kinora, a viewer of the 1890s that flips through picture
   cards), `app.kinora.desktop`. The identifier cannot change after a release without losing the web
   view's stored settings. The name was only looked up on the web and in package registries: check
   trademarks before a public release.
2. Which stores, and whether to buy certificates (Apple's helps most).
3. Whether to look for the data of the Store versions and offer to copy it.
4. Updates: a notice only (decided). Tauri's updater stays possible.
5. Crash reports and usage statistics: none now.
