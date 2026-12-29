# Kinora container image

One process, `kinora`, under `tini`: API, MCP, the web UI's static files and exports. It starts
others only for their work: `tesseract` for OCR and, in the `with-chromium` image, the browser.
There is no Node.js in the image, and exports need no browser.
Measured sizes and memory: [docs/resources.md](../docs/resources.md).

## Run

Same as the old image: port 80 in the container, data in `/app_data`.

```sh
docker run -d --name kinora -p 5000:80 -v ./app_data:/app_data \
  -e LLM=openai -e OPENAI_API_KEY=sk-... \
  kinora:latest
```

Every environment variable the old image read for settings (`LLM`, `OPENAI_API_KEY`,
`*_MODEL`, `IMAGE_PROVIDER`, `PEXELS_API_KEY`, `WEB_GROUNDING`, ... — the list in
`crates/kinora-server/src/bootstrap.rs`) is still read. As before, the
values are **saved at the first start, and later a saved value wins**: change it on the settings page. The log names the
variables that do not count. `DISABLE_AUTH`, `PRESENTATION_GENERATION_MODE`,
`AUTH_USERNAME`, `AUTH_PASSWORD`, `RESET_AUTH` and `AUTH_OVERRIDE_FROM_ENV` work as before. `DATABASE_URL` takes `sqlite://` addresses only: PostgreSQL and MySQL are not supported. The schema is
always migrated at start.

Variables that began with `PRESENTON_` begin with `KINORA_` now; the log names those still set under the
old name. Data, settings and API keys made before keep working, but not `LLM=presenton`: Presenton Cloud
is not supported, so choose another provider. New keys begin with `sk-kinora-`, and everybody signs in
once more. Presenton's public gallery appears only with `KINORA_COMMUNITY_ENABLED=true`.

Without login (`DISABLE_AUTH=true`), the server answers only to `localhost`, IP addresses, `KINORA_PUBLIC_URL`
and the names in `KINORA_ALLOWED_HOSTS` (separated by commas; `*` for any), because a web site could otherwise reach
it through the browser of someone who can. Behind a reverse proxy, let it pass on `Host` or set `X-Forwarded-Host`
or `KINORA_PUBLIC_URL`: changes that come from pages of another address are refused.

Pictures in decks and webhooks on private addresses are refused, because whoever writes a deck could otherwise read what
only the server can reach. If n8n runs next to Kinora or pictures lie on a machine in your network, name them:
`KINORA_PRIVATE_HOSTS=n8n,192.168.1.20` (`*` allows all). If the server reaches the internet through `HTTP_PROXY` or
`HTTPS_PROXY`, names are looked up by that proxy, which then has to refuse your internal names itself.

### User and permissions

The container starts as root only to `chown` `/app_data` (and `TEMP_DIRECTORY`) to the
`kinora` user (uid 1000) — once, so volumes written by the old root-only image keep
working — then drops to that user, keeping only `CAP_NET_BIND_SERVICE` for port 80.

- `--user 1000:1000` (or any uid that owns the volume): runs unprivileged from the start.
  Docker lets containers bind port 80 without privileges; elsewhere (Kubernetes) set
  `KINORA_LISTEN=0.0.0.0:8080` and publish that port.
- `KINORA_RUN_AS_ROOT=true`: keep root.

### Chromium (optional)

The default image has no browser. Slides that use something the native renderer lacks (automatic
hyphenation, `backdrop-filter`, form controls, chart scripts that need a page; the full list is
in docs/export-design.md §12) are exported without it, with a warning in the log. The
`with-chromium` target adds the pinned `chrome-headless-shell` (Chrome for Testing), which then
takes such slides, and only those. It starts with the first one and stops after
`KINORA_CHROMIUM_IDLE_SECONDS` (60).

```sh
docker build --target with-chromium -t kinora:chromium .
```

Chromium runs with `--no-sandbox` (`KINORA_CHROMIUM_NO_SANDBOX=true`): Docker's default
seccomp profile blocks the user namespaces its sandbox needs, and the container is the
isolation boundary (the old image ran Chromium as root without a sandbox too). Pages are
loaded offline: every request is answered by the server or refused. To get Chromium's own
sandbox back, run with a seccomp profile that allows `clone`/`unshare` of user namespaces and
set `KINORA_CHROMIUM_NO_SANDBOX=false`.

### Memory

The server uses jemalloc with options compiled in, so freed memory goes back to the OS
(docs/resources.md). `MALLOC_ARENA_MAX=1`, `MALLOC_TRIM_THRESHOLD_` and `MALLOC_MMAP_THRESHOLD_`
do the same for its child processes and SQLite, which use glibc's `malloc`.
`KINORA_CHROMIUM_IDLE_SECONDS` (60) and `KINORA_EXPORT_CONCURRENCY` (2 pages) trade memory
for latency.

### Removed from the old image

| Old image | Here |
|---|---|
| Node + Next.js server for the web UI | static files built from [`ui/`](../ui/README.md), compressed at build time |
| nginx, `start.js`, Python/FastAPI, MCP server process | the `kinora` binary |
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
/app_data/spacy/en_core_web_sm/   the spaCy pipeline directory (KINORA_SPACY_MODEL_DIR;
                             e.g. site-packages/en_core_web_sm/en_core_web_sm-3.8.0)
```

```sh
docker run ... -e MEM0_ENABLED=true kinora:latest
```

Without the spaCy pipeline set `MEM0_REQUIRE_SPACY_MODEL=false` (keyword scoring then uses
raw text). Memory turns itself off again, with one warning in the log, if a model is missing.

### OCR

`tesseract-ocr` + English data (`INSTALL_TESSERACT=false` at build time leaves it out, ~60 MB:
scanned PDFs and images then yield no text, as with a missing tesseract upstream). Other
languages: mount `<lang>.traineddata` files and point `TESSDATA_PREFIX` at them.

## Build

```sh
docker build -t kinora:latest .
```

The build fetches the parts of upstream it uses (templates, static assets, the web UI's public
files, the icon-search model) at the commit pinned in `/UPSTREAM` from GitHub, without history and
without the rest of the repository (and, for `with-chromium`, `chrome-headless-shell`
from `storage.googleapis.com`, pinned and sha256-checked); crates come from crates.io, npm packages from the npm registry.

Every one of these stages can be replaced by a local directory, e.g. to build offline or
reuse a binary built outside Docker:

```sh
docker build -t kinora:latest \
  --build-context upstream=../upstream \          # upstream checkout at the pinned commit
  --build-context kinora-bin=./dist \              # dir with the release binary `kinora`
  --build-context ui=./web-ui \                       # dist/ (`npm run build` in ui/) and public/ (upstream's servers/nextjs/public)
  --build-context icon-model=./all-MiniLM-L6-v2 \     # model.onnx (fp32 or int16), tokenizer.json, config.json, ...
  --build-context chrome=./chs \                      # with-chromium only: dir containing chrome-headless-shell-linux64/
  .
```

Build arguments: `CHROME_VERSION` + `CHROME_SHA256`, `INSTALL_TESSERACT`
(default `true`), `UBUNTU_IMAGE`, `RUST_IMAGE`, `NODE_IMAGE`.

The runtime base is Ubuntu 24.04: its font packages are the exact versions the parity goldens
were recorded with, so native text layout reproduces them; its archive is reachable over
plain HTTP where `deb.debian.org` is not.

Behind a TLS-intercepting proxy: `--network host --build-arg HTTPS_PROXY=... --secret
id=ca,src=<proxy CA bundle>` (cargo and npm trust the secret's CA; it is not stored in any
layer), or use the `--build-context` overrides above for the stages that download.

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
ICONS_QUERIES=/tmp/icon-queries.txt cargo test --release -p kinora-server --test icons -- \
  --ignored icons_compare_shrunk --nocapture
```

## Checking an image

```sh
DOCKER_IMAGE=kinora:latest TEMPLATES_DIR=<upstream>/templates bash tools/new-stack/check.sh
python3 tools/docker/measure.py --image kinora:latest --out /tmp/measure.json
```

The first runs the parity suite against the container; the second measures startup,
idle and per-phase peak memory (the numbers in docs/resources.md).
