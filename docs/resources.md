# Resources: Rust image vs the old stack

Measured 2026-12-23 on the same host as the old-stack baseline (x86_64, 4 vCPU), image built
from this tree (`Dockerfile`, see `docker/README.md`). Old-stack numbers are from
`baseline/README.md` / `baseline/results/2026-12-21.json` and `docs/export-design.md` §3 E1
unless marked otherwise. MB = MiB throughout.

Reproduce: `python3 tools/docker/measure.py --image <image> --out <json>` (memory, startup) and
`DOCKER_IMAGE=<image> TEMPLATES_DIR=... bash tools/new-stack/check.sh` (parity).

## Summary

| | Old stack (`ghcr.io/presenton/presenton`) | Rust image | Change |
|---|---|---|---|
| Image, compressed (pull size) | **1,539 MB**, 29 layers | **460 MB**, 13 layers | −70 % |
| Image, unpacked | ~3,000–3,500 MB (est.) | **928 MB** | −70 % |
| Processes at idle | nginx, node `start.js`, Next.js, FastAPI, MCP server | `tini` + `presenton` | |
| Idle RSS, whole container | ~600 MB: FastAPI 298 + MCP 133 (measured) + Next.js 125 (same build, measured here) + nginx/`start.js` ~50 (est.) | **53 MB** | −91 % |
| Startup (`docker run` → API answers) | not measured (`start.js` waits for FastAPI, Next.js and nginx) | **0.7 s** | |
| Template deck PPTX+PDF export, peak | 729–957 MB PSS, 1.5–1.6 GB RSS for the export tree alone (Node + Chromium), 7–15 s | **188 MB RSS, whole container**, no browser, 1.1 s for PPTX + PDF | −80 % |
| Smart deck export, peak | as above | **650 MB RSS / 406 MB PSS** (chrome-headless-shell 477 MB RSS), 1.5 s | |
| Document upload with OCR, peak | FastAPI 298 MB + LiteParse Node 228–232 MB (measured here) ≈ 530 MB | **199 MB** (`tesseract` 66 MB) | −62 % |
| Generation (mock LLM), peak | FastAPI 298–420 MB + Next | **168 MB** | |
| After the whole suite (models loaded, Chromium idle-stopped) | ~0.9–1 GB (est.; 418 MB API after one icon search, measured) | **202–218 MB**; **160 MB** once idle 11 min | |
| Web UI running (first page opened) | — (always on) | +125 MB (Next.js), started on demand, stopped after 15 min idle | |

## Image

`docker save` of the final image, per layer (compressed = what `docker pull` downloads):

| Layer | Compressed | Unpacked | Notes |
|---|---|---|---|
| Ubuntu 24.04 base | 28.4 | 77.0 | same release as the parity golden environment |
| apt layer | 64.1 | 137.7 | see below; `INSTALL_TESSERACT=false` saves ~60 MB unpacked |
| Icon search model (all-MiniLM-L6-v2 ONNX, fp32) | 79.2 | 86.9 | needed for icon search; since this measurement converted to int16 at image build (`tools/icons/shrink-model.rs`): the file is 45.9 MB, 44.8 MB gzipped |
| Bundled templates (16) | 52.2 | 79.1 | upstream assets, unchanged |
| Static assets (9,072 icon SVGs, placeholders) | 1.0 | 12.9 | |
| Next.js `public/` (vendored fonts 76 MB, UI media) | 52.6 | 90.7 | also read by native export (`/vendor/fonts`) |
| chrome-headless-shell 158.0.8127.88 (en-US locale only) | 104.8 | 232.8 | Smart slides only |
| Node.js 22 binary | 43.3 | 118.9 | interim UI layer |
| Next.js standalone server (UI) | 17.7 | 57.7 | interim UI layer |
| Icon vector store | 2.1 | 2.2 | |
| `presenton` binary | 14.7 | 32.0 | the only layer a code change rebuilds |
| **Total** | **460.0** | **928.0** | |

Inside the apt layer (installed sizes, after pruning):

| Component | MB | |
|---|---|---|
| Fonts | 52 | the native renderer's fixed fallback chain (Liberation, DejaVu core, Inter without Inter Display, Carlito, Caladea, WenQuanYi Zen Hei as the one CJK family, `unifont.otf` only) + Noto Color Emoji (10.5) for Chromium |
| Tesseract + English data + leptonica/ICU/pango deps | ~60 | `osd.traineddata` removed (OCR runs with `--psm 6`) |
| Chromium shared libraries (NSS, ATK, X11 client libs, ALSA, `libgbm.so.1`) | ~14 | `libgbm.so.1` is unpacked alone: the `libgbm1` package pulls Mesa + LLVM (220 MB) that a `--disable-gpu` headless shell never loads |
| `tini`, `ca-certificates`, `fontconfig-config` | ~2 | |

What the old image had and this one does not: Python venv (687 MB), Noto fonts (~770 MB),
full Chromium + GTK (~500 MB), Node export-core + LiteParse (220 MB), nginx, ImageMagick, the
mem0 models (spaCy, bge-small, onnxruntime), the second embedding model.

Interim UI layer (Node + Next standalone): 61 MB compressed / 177 MB unpacked, +125 MB RSS
while running. A Next static export would remove it, but upstream's pages are server
components (auth via `/api/v1/auth/status`, locale from cookies/`Accept-Language`,
`process.env` reads in 12 layouts/pages, `proxy.ts` middleware), so it needs a UI fork; the
native UI (Phase 4) removes the layer instead. Until then Node is started only on the first
page request (0.65 s cold, 0.1 s warm) and stopped after 15 idle minutes, so API/MCP-only
deployments never pay for it.

## Memory (whole container)

`tools/docker/measure.py`: the container is started like `check.sh` (host network, the parity
mock LLM), every process in it is sampled every 50 ms (RSS and PSS from `smaps_rollup`), and the
contract scenarios are replayed with some cut into phases. Peak = highest summed RSS within the
phase (includes everything still resident from earlier phases).

| Phase | Time | Peak RSS | Peak PSS | At the peak |
|---|---|---|---|---|
| idle after start | | 53 | 52 | presenton 51 |
| login/setup (argon2 hashing) | 0.6 s | 185 | 183 | transient +64 MB per hash (argon2 64 MB memory cost, as upstream) |
| document upload: scanned PDF, OCR | 1.0 s | 198 | 195 | presenton 131, tesseract 65 |
| document upload: PNG/JPEG, OCR | 1.2 s | 199 | 195 | presenton 132, tesseract 66 |
| generation, template deck (mock LLM) | 0.7 s | 168 | 167 | presenton |
| template export PPTX + PDF (native, 5 slides) | 1.1 s | 188 | 187 | presenton; no browser |
| API generate + export (52, 3 decks) | 2.1 s | 189 | 188 | |
| Smart export PDF + PPTX (Chromium) | 1.5 s | 650 | 406 | chrome-headless-shell 477 RSS (shared pages counted per process), presenton 172 |
| template creation from PPTX (native previews) | 2.7 s | 714 | 470 | presenton 223 (+ idle Chromium) |
| MCP suite | 6.3 s | 792 | 547 | presenton 280 (+ idle Chromium 510) |
| after the suite, Chromium stopped (60 s idle) | | 218 | 216 | presenton 216 (icon model loaded) |
| + web UI opened | | 342 | 338 | Next.js 125 |
| after 11 idle minutes (icon model unloaded, Node stopped) | | 160 | 159 | presenton 159 |

### Allocator

glibc's `malloc` keeps per-thread arenas and hardly ever returns their memory, so RSS only grows.
On Linux the server therefore uses jemalloc (`tikv-jemallocator`), with its options compiled in
from `.cargo/config.toml` (`narenas:2,dirty_decay_ms:0,muzzy_decay_ms:0`): it needs no environment
variables, so desktop builds behave like the image. `_RJEM_MALLOC_CONF` overrides them at run time.

RSS of the server process alone (MiB), release binary on the host, parity suite, one run each
(two for the last row):

| Allocator | Idle | Template export peak | Export time | Suite peak | After the suite | 60 s later | Suite | Binary (bytes) |
|---|---|---|---|---|---|---|---|---|
| glibc, defaults | 59 | 386 | 1.42 s | 718 | 664 | 623 | 40.4 s | 31,438,744 |
| glibc + the three `MALLOC_*` variables | 52 | 186 | 1.41 s | 287 | 223 | 223 | 39.5 s | same |
| mimalloc 0.1.52, defaults | 105 | 313 | 1.14 s | 499 | 377 | 314 | 35.8 s | 31,681,904 |
| mimalloc, `MIMALLOC_PURGE_DELAY=0` | 39 | 241 | 1.08 s | 353 | 279 | 240 | 37.2 s | same |
| jemalloc 0.7, defaults | 63 | 233 | 1.08 s | 404 | 363 | 205 | 35.8 s | 32,167,024 |
| jemalloc, 2 arenas, background purge after 1 s | 28 | 181 | 1.33 s | 248 | 171 | 164 | 36.9 s | same |
| **jemalloc, 2 arenas, immediate purge (built in)** | **28** | **164–174** | 1.13–1.16 s | **208–230** | **153–166** | **150–163** | 36.9–38.1 s | 32,166,832 |

Reproduce: `python3 tools/docker/measure.py --binary target/release/presenton --out <json>`.
The container tables above were measured before this change (glibc with the `MALLOC_*` variables)
and have not been repeated.

- The image still sets the `MALLOC_*` variables: they apply to its child processes (Node,
  tesseract) and to SQLite, which allocates through the C library.
- macOS and Windows keep the system allocator; not measured.
- jemalloc fixes the largest supported page size when it is built: a Linux arm64 binary built on a
  4 KiB-page machine does not start on 16/64 KiB-page kernels. Build those with
  `JEMALLOC_SYS_WITH_LG_PAGE=16`.

## Startup and shutdown

- `docker run` → `/api/v1/auth/status` answers: **0.7–1.0 s** on a fresh volume (schema
  creation, default template import), faster on later starts.
- `docker stop`: 0.1–0.2 s (SIGTERM handled; tini reaps Chromium's helpers).

## Parity of the image

`DOCKER_IMAGE=presenton-rs:s9 TEMPLATES_DIR=... bash tools/new-stack/check.sh` (container as the
unprivileged user, its own fonts, templates, icon model and chrome-headless-shell): all 25
scenarios of `passing.txt`, snapshots identical and LLM/external requests identical; the
single-user suite passes too. This includes 51–54 (native PPTX/PDF export with the image's font
set, Smart export through the bundled headless shell) and 41 (documents, OCR through the
image's tesseract, no ImageMagick in the image).
