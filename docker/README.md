# Presenton container image

One process tree: `tini` → the `presenton` binary (API, MCP, static files, exports), plus
a helper it starts only when needed:

| Helper | Started | Stopped | Used for |
|---|---|---|---|
| Node.js + upstream's Next.js standalone server | first page request (≈0.2–0.6 s) | after `PRESENTON_UI_IDLE_SECONDS` (900) without page requests | the web UI pages (interim, until the native UI replaces it) |

Exports need no browser. API-only use (REST, MCP) never starts Node.
Measured sizes and memory: [docs/resources.md](../docs/resources.md).

## Run

Same as the old image: port 80 in the container, data in `/app_data`.

```sh
docker run -d --name presenton -p 5000:80 -v ./app_data:/app_data \
  -e LLM=openai -e OPENAI_API_KEY=sk-... \
  presenton-rs:latest
```

Every environment variable the old image read for settings (`LLM`, `OPENAI_API_KEY`,
`*_MODEL`, `IMAGE_PROVIDER`, `PEXELS_API_KEY`, `WEB_GROUNDING`, ... — the list in
`crates/presenton-server/src/bootstrap.rs`) is still merged into `/app_data/userConfig.json`
at start, as `start.js` did. `DISABLE_AUTH`, `PRESENTATION_GENERATION_MODE`,
`PRESENTON_COMMUNITY_ENABLED` and `DATABASE_URL` work as before (the schema is always migrated at start).

### User and permissions

The container starts as root only to `chown` `/app_data` (and `TEMP_DIRECTORY`) to the
`presenton` user (uid 1000) — once, so volumes written by the old root-only image keep
working — then drops to that user, keeping only `CAP_NET_BIND_SERVICE` for port 80.

- `--user 1000:1000` (or any uid that owns the volume): runs unprivileged from the start.
  Docker lets containers bind port 80 without privileges; elsewhere (Kubernetes) set
  `PRESENTON_LISTEN=0.0.0.0:8080` and publish that port.
- `PRESENTON_RUN_AS_ROOT=true`: keep root.

### Chromium (optional)

The default image has no browser. Slides that use something the native renderer lacks (automatic
hyphenation, `backdrop-filter`, form controls, chart scripts that need a page; the full list is
in docs/export-design.md §12) are exported without it, with a warning in the log. The
`with-chromium` target adds the pinned `chrome-headless-shell` (Chrome for Testing), which then
takes such slides, and only those. It starts with the first one and stops after
`PRESENTON_CHROMIUM_IDLE_SECONDS` (60).

```sh
docker build --target with-chromium -t presenton-rs:chromium .
```

Chromium runs with `--no-sandbox` (`PRESENTON_CHROMIUM_NO_SANDBOX=true`): Docker's default
seccomp profile blocks the user namespaces its sandbox needs, and the container is the
isolation boundary (the old image ran Chromium as root without a sandbox too). Pages are
loaded offline: every request is answered by the server or refused. To get Chromium's own
sandbox back, run with a seccomp profile that allows `clone`/`unshare` of user namespaces and
set `PRESENTON_CHROMIUM_NO_SANDBOX=false`.

### Memory

The server uses jemalloc with options compiled in, so freed memory goes back to the OS
(docs/resources.md). `MALLOC_ARENA_MAX=1`, `MALLOC_TRIM_THRESHOLD_` and `MALLOC_MMAP_THRESHOLD_`
do the same for its child processes and SQLite, which use glibc's `malloc`.
`PRESENTON_UI_IDLE_SECONDS` (900, `0` = keep running), `PRESENTON_UI_EAGER=true` (start Node
at boot), `PRESENTON_CHROMIUM_IDLE_SECONDS` (60) and `PRESENTON_EXPORT_CONCURRENCY` (2 pages)
trade memory for latency.

### Removed from the old image

| Old image | Here |
|---|---|
| nginx, `start.js`, Python/FastAPI, MCP server process | the `presenton` binary |
| Node + export-core + Puppeteer + full Chromium + GTK for every export | native export; `chrome-headless-shell` only in the `with-chromium` image |
| ~770 MB of Noto fonts | the renderer's fixed fallback chain (~50 MB): Liberation, DejaVu, Inter, Carlito/Caladea, WenQuanYi Zen Hei (CJK), FreeSans/FreeSerif, Loma (Thai), Unifont, Noto Color Emoji |
| ImageMagick | native image decoding |
| LiteParse (Node, tesseract.js) | native PDF parsing + system `tesseract` (eng) |
| mem0 models (spaCy, bge-small, onnxruntime) | not shipped; memory is off (see below) |
| LibreOffice | not shipped (the old image did not ship it either): `.doc/.ppt/.xls/.odt/...` uploads answer "LibreOffice is not installed" as before |

### Chat/presentation memory (mem0)

Off by default (`MEM0_ENABLED=false`) because its models are not in the image. To turn it
on, put the models into the data volume and enable it:

```
/app_data/fastembed_cache/   fastembed cache with BAAI/bge-small-en-v1.5 and Qdrant/bm25
                             (FASTEMBED_CACHE_PATH; e.g. copied from the old image's
                             /root/.cache/presenton/fastembed)
/app_data/spacy/en_core_web_sm/   the spaCy pipeline directory (PRESENTON_SPACY_MODEL_DIR;
                             e.g. site-packages/en_core_web_sm/en_core_web_sm-3.8.0)
```

```sh
docker run ... -e MEM0_ENABLED=true presenton-rs:latest
```

Without the spaCy pipeline set `MEM0_REQUIRE_SPACY_MODEL=false` (keyword scoring then uses
raw text). Memory turns itself off again, with one warning in the log, if a model is missing.

### OCR

`tesseract-ocr` + English data (`INSTALL_TESSERACT=false` at build time leaves it out, ~60 MB:
scanned PDFs and images then yield no text, as with a missing tesseract upstream). Other
languages: mount `<lang>.traineddata` files and point `TESSDATA_PREFIX` at them.

## Build

```sh
docker build -t presenton-rs:latest .
```

The build fetches the upstream checkout pinned in `/UPSTREAM` (templates, static assets,
the Next.js UI, the icon-search model) from GitHub (and, for `with-chromium`, `chrome-headless-shell`
from `storage.googleapis.com`, pinned and sha256-checked); crates come from crates.io, npm packages from the npm registry.

Every one of these stages can be replaced by a local directory, e.g. to build offline or
reuse a binary built outside Docker:

```sh
docker build -t presenton-rs:latest \
  --build-context upstream=../presenton \            # upstream checkout at the pinned commit
  --build-context presenton-bin=./dist \              # dir with the release binary `presenton`
  --build-context ui=./next-standalone \              # Next.js .next-build/standalone + .next-build/static, no public/
  --build-context icon-model=./all-MiniLM-L6-v2 \     # model.onnx (fp32 or int16), tokenizer.json, config.json, ...
  --build-context chrome=./chs \                      # with-chromium only: dir containing chrome-headless-shell-linux64/
  .
```

Build arguments: `UPSTREAM_COMMIT`, `CHROME_VERSION` + `CHROME_SHA256`, `INSTALL_TESSERACT`
(default `true`), `UBUNTU_IMAGE`, `RUST_IMAGE`, `NODE_IMAGE`.

The runtime base is Ubuntu 24.04: its font packages are the exact versions the parity goldens
were recorded with, so native text layout reproduces them; its archive is reachable over
plain HTTP where `deb.debian.org` is not.

Behind a TLS-intercepting proxy: `--network host --build-arg HTTPS_PROXY=... --secret
id=ca,src=<proxy CA bundle>` (cargo and npm trust the secret's CA; it is not stored in any
layer), or use the `--build-context` overrides above for the stages that download. Cypress and
Puppeteer browser downloads are skipped in the UI build (`CYPRESS_INSTALL_BINARY=0`).

Layers are ordered so that a code change rebuilds only the last one (the 15 MB compressed
binary); a UI change only the UI layer.

### Icon search model

The `icon-model` stage takes all-MiniLM-L6-v2 (fp32 ONNX) from the upstream checkout, checks
its sha256 sums and converts the weights to int16 with `tools/icons/shrink-model.rs` (one
std-only Rust file, compiled in the stage; the result is still a standard ONNX model). The
server loads either file, so fp32 caches keep working, and computes in `f32` with both.

Rankings compared with fp32, for the 69 queries recorded from the old stack and the 10,959 of
`tools/icons/queries.py` (icon names, tags, template texts). "Changed" counts any difference
in order:

| Weights | File | gzip | Recorded queries changed (top 20) | Broad: top 1 | top 10 | top 20 |
|---|---|---|---|---|---|---|
| fp32 | 90.4 MB | 82.8 MB | | | | |
| f16 | ~45 MB | | 6 | 5 | 178 (1.6 %) | 676 (6.2 %) |
| **int16, scale per column** | **45.9 MB** | **44.8 MB** | **0** | **1 (0.01 %)** | **39 (0.36 %)** | **172 (1.6 %)** |
| int8, scale per column | ~23 MB | | 65 | 197 (1.8 %) | 6,398 (58 %) | 10,099 (92 %) |

Slide generation and chat use the top result only. To repeat the comparison:

```sh
export TEMPLATES_DIR=<upstream>/templates
python3 tools/icons/queries.py <upstream> /tmp/icon-queries.txt
ICONS_QUERIES=/tmp/icon-queries.txt cargo test --release -p presenton-server --test icons -- \
  --ignored icons_compare_shrunk --nocapture
```

## Checking an image

```sh
DOCKER_IMAGE=presenton-rs:latest TEMPLATES_DIR=<upstream>/templates bash tools/new-stack/check.sh
python3 tools/docker/measure.py --image presenton-rs:latest --out /tmp/measure.json
```

The first runs the parity suite against the container; the second measures startup,
idle and per-phase peak memory (the numbers in docs/resources.md).
