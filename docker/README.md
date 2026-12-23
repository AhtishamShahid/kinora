# Presenton container image

One process tree: `tini` → the `presenton` binary (API, MCP, static files, exports), plus
two helpers it starts only when needed:

| Helper | Started | Stopped | Used for |
|---|---|---|---|
| Node.js + upstream's Next.js standalone server | first page request (≈0.2–0.6 s) | after `PRESENTON_UI_IDLE_SECONDS` (900) without page requests | the web UI pages (interim, until the native UI replaces it) |
| `chrome-headless-shell` (Chrome for Testing, pinned) | first Smart-slide export | after `PRESENTON_CHROMIUM_IDLE_SECONDS` (60) | PPTX/PDF export of Smart (free-form HTML) slides only |

Template decks export natively (no browser). API-only use (REST, MCP) never starts Node.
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

Chromium runs with `--no-sandbox` (`PRESENTON_CHROMIUM_NO_SANDBOX=true`): Docker's default
seccomp profile blocks the user namespaces its sandbox needs, and the container is the
isolation boundary (the old image ran Chromium as root without a sandbox too). Pages are
loaded offline: every request is answered by the server or refused. To get Chromium's own
sandbox back, run with a seccomp profile that allows `clone`/`unshare` of user namespaces and
set `PRESENTON_CHROMIUM_NO_SANDBOX=false`.

### Memory

`MALLOC_ARENA_MAX=1`, `MALLOC_TRIM_THRESHOLD_` and `MALLOC_MMAP_THRESHOLD_` are set so glibc
returns freed memory (docs/resources.md: −60 % RSS after use, no measurable slowdown).
`PRESENTON_UI_IDLE_SECONDS` (900, `0` = keep running), `PRESENTON_UI_EAGER=true` (start Node
at boot), `PRESENTON_CHROMIUM_IDLE_SECONDS` (60) and `PRESENTON_EXPORT_CONCURRENCY` (2 pages)
trade memory for latency.

### Removed from the old image

| Old image | Here |
|---|---|
| nginx, `start.js`, Python/FastAPI, MCP server process | the `presenton` binary |
| Node + export-core + Puppeteer + full Chromium + GTK for every export | native export; `chrome-headless-shell` for Smart slides only |
| ~770 MB of Noto fonts | the renderer's fixed fallback chain (~45 MB): Liberation, DejaVu, Inter, Carlito/Caladea, WenQuanYi Zen Hei (CJK), Unifont, Noto Color Emoji |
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
the Next.js UI) from GitHub, the icon-search model from Hugging Face (pinned revision,
checksummed), and `chrome-headless-shell` from `storage.googleapis.com` (pinned version,
sha256-checked); crates come from crates.io, npm packages from the npm registry.

Every one of these stages can be replaced by a local directory, e.g. to build offline or
reuse a binary built outside Docker:

```sh
docker build -t presenton-rs:latest \
  --build-context upstream=../presenton \            # upstream checkout at the pinned commit
  --build-context presenton-bin=./dist \              # dir with the release binary `presenton`
  --build-context ui=./next-standalone \              # Next.js .next-build/standalone + .next-build/static, no public/
  --build-context icon-model=./all-MiniLM-L6-v2 \     # model.onnx, tokenizer.json, config.json, ...
  --build-context chrome=./chs \                      # dir containing chrome-headless-shell-linux64/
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

## Checking an image

```sh
DOCKER_IMAGE=presenton-rs:latest TEMPLATES_DIR=<upstream>/templates bash tools/new-stack/check.sh
python3 tools/docker/measure.py --image presenton-rs:latest --out /tmp/measure.json
```

The first runs the parity suite against the container; the second measures startup,
idle and per-phase peak memory (the numbers in docs/resources.md).
