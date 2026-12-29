# syntax=docker/dockerfile:1.7
#
# Presenton (Rust server) container image. See docker/README.md.
#
# Stages, each replaceable with `--build-context <stage>=<dir>` (no network, no rebuild):
#   upstream       upstream checkout pinned in /UPSTREAM: templates, static assets, icon model
#   presenton-bin  /presenton, the release binary
#   ui             the web UI: /dist (ui/, built with Node) and /public (upstream's, trimmed)
#   icon-model     all-MiniLM-L6-v2 ONNX, int16 weights (icon search)
#   chrome         /chrome-headless-shell-linux64 (only for `--target with-chromium`)
#
# The default image exports everything without a browser. `--target with-chromium` adds one
# for the few CSS and script features the native renderer does not have.
# Behind a TLS-intercepting proxy: --secret id=ca,src=<proxy CA bundle> (git, cargo and npm trust it).

ARG UBUNTU_IMAGE=ubuntu:24.04
# Not the slim variant: it lacks make, which jemalloc is built with.
ARG RUST_IMAGE=rust:1.97-bookworm
ARG NODE_IMAGE=node:22-bookworm-slim
ARG BUSYBOX_IMAGE=busybox:1.37

# ---- upstream sources ------------------------------------------------------------------
# Only this commit and only the directories used below. `ADD <repository>#<commit>` would download
# the whole history.
FROM ${RUST_IMAGE} AS upstream-fetch
ARG UPSTREAM_COMMIT=0c983877a45c32d2f18e1aa55d58bbbdf7ea5d83
WORKDIR /upstream
RUN --mount=type=secret,id=ca \
    set -eu; \
    if [ -f /run/secrets/ca ]; then export GIT_SSL_CAINFO=/run/secrets/ca; fi; \
    git init -q; \
    git remote add origin https://github.com/presenton/presenton.git; \
    git sparse-checkout set --no-cone /templates/ /servers/fastapi/static/ /servers/nextjs/public/ \
      /servers/fastapi/fastembed_cache/models--qdrant--all-MiniLM-L6-v2-onnx/; \
    git fetch -q --depth 1 --filter=blob:none origin "$UPSTREAM_COMMIT"; \
    git -c advice.detachedHead=false checkout -q FETCH_HEAD; \
    rm -rf .git

FROM scratch AS upstream
COPY --from=upstream-fetch /upstream/ /

# ---- Rust binary -------------------------------------------------------------------------
FROM ${RUST_IMAGE} AS rust-build
WORKDIR /src
# rust-toolchain.toml also asks for clippy/rustfmt; the release build needs neither.
ENV RUSTUP_TOOLCHAIN=1.97 CARGO_TERM_COLOR=never
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    --mount=type=secret,id=ca \
    if [ -f /run/secrets/ca ]; then export CARGO_HTTP_CAINFO=/run/secrets/ca; fi; \
    cargo build --release --locked -p presenton-server \
    && cp target/release/presenton /presenton

FROM scratch AS presenton-bin
COPY --from=rust-build /presenton /presenton

# ---- web UI: static files; Node is needed only here ---------------------------------------
FROM ${NODE_IMAGE} AS ui-build
WORKDIR /ui
COPY ui/package.json ui/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm --mount=type=secret,id=ca \
    if [ -f /run/secrets/ca ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/ca; fi; \
    npm ci --no-audit --no-fund
COPY ui/ ./
COPY --from=upstream /servers/nextjs/public/ /public/
# Every file that gets smaller by it has a .br and a .gz beside it, which the server sends.
# The slide fonts (76 MB, read by the native export too) stay as they are.
RUN npm run build \
    && while read -r file; do rm "/public/$file"; done < public-unused.txt \
    && find /public -name '*.svg' -o -path '/public/vendor/*.js' | xargs node tools/precompress.mjs

FROM scratch AS ui
COPY --from=ui-build /ui/dist/ /dist/
COPY --from=ui-build /public/ /public/

# ---- icon search model (upstream's fp32 file, verified, weights converted to int16) ------
FROM ${RUST_IMAGE} AS icon-model-build
WORKDIR /build
COPY tools/icons/shrink-model.rs ./
RUN rustc -O --edition 2024 shrink-model.rs
# The whole cache entry: the files in snapshots/ are symlinks into blobs/.
COPY --from=upstream /servers/fastapi/fastembed_cache/models--qdrant--all-MiniLM-L6-v2-onnx/ ./cache/
RUN set -eu; \
    cd cache/snapshots/5f1b8cd78bc4fb444dd171e59b18f3a3af89a079; \
    printf '%s  %s\n' \
      bbd7b466f6d58e646fdc2bd5fd67b2f5e93c0b687011bd4548c420f7bd46f0c5 model.onnx \
      da0e79933b9ed51798a3ae27893d3c5fa4a201126cef75586296df9b4d2c62a0 tokenizer.json \
      1b4d8e2a3988377ed8b519a31d8d31025a25f1c5f8606998e8014111438efcd7 config.json \
      bd2e06a5b20fd1b13ca988bedc8763d332d242381b4fbc98f8fead4524158f79 tokenizer_config.json \
      5d5b662e421ea9fac075174bb0688ee0d9431699900b90662acd44b2a350503a special_tokens_map.json \
      | sha256sum -c -; \
    mkdir /out; \
    cp -L tokenizer.json config.json tokenizer_config.json special_tokens_map.json /out/; \
    /build/shrink-model model.onnx /out/model.onnx; \
    chmod 644 /out/*

FROM scratch AS icon-model
COPY --from=icon-model-build /out/ /

# ---- chrome-headless-shell (Chrome for Testing, pinned) ----------------------------------
FROM ${BUSYBOX_IMAGE} AS chrome-fetch
ARG CHROME_VERSION=158.0.8127.88
ARG CHROME_SHA256=63401333cc587645bfaeea7f0c90958b327d249251e23954a47f30112ca23d5b
ADD https://storage.googleapis.com/chrome-for-testing-public/${CHROME_VERSION}/linux64/chrome-headless-shell-linux64.zip /tmp/chs.zip
RUN echo "${CHROME_SHA256}  /tmp/chs.zip" | sha256sum -c - \
    && mkdir /out && unzip -q /tmp/chs.zip -d /out \
    # UI strings for 50 locales; exports only ever use en-US.
    && find /out/chrome-headless-shell-linux64/locales -type f ! -name 'en-US.pak' -delete

FROM scratch AS chrome
COPY --from=chrome-fetch /out/ /

# ---- runtime -----------------------------------------------------------------------------
FROM ${UBUNTU_IMAGE} AS runtime
ARG INSTALL_TESSERACT=true

# One layer: packages, then everything not needed at runtime. Fonts are the
# fixed fallback chain of the native renderer (crates/presenton-scene/src/layout/font.rs:
# Liberation, DejaVu, Inter, Carlito/Caladea, WenQuanYi Zen Hei for CJK, Unifont) plus
# FreeSans/FreeSerif (Devanagari and other scripts), Loma (Thai) and colour emoji.
RUN set -eux; \
    export DEBIAN_FRONTEND=noninteractive; \
    pkgs="ca-certificates tini \
      fontconfig-config fonts-liberation fonts-dejavu-core fonts-inter fonts-crosextra-carlito \
      fonts-crosextra-caladea fonts-wqy-zenhei fonts-unifont fonts-noto-color-emoji \
      fonts-freefont-ttf fonts-tlwg-loma-otf"; \
    if [ "$INSTALL_TESSERACT" = "true" ]; then pkgs="$pkgs tesseract-ocr tesseract-ocr-eng"; fi; \
    apt-get update; \
    apt-get install -y --no-install-recommends $pkgs; \
    find /usr/share/fonts/opentype/inter -name 'InterDisplay*' -delete; \
    find /usr/share/fonts/opentype/unifont -type f ! -name 'unifont.otf' -delete; \
    find /usr/share/fonts/truetype/freefont -type f ! -name 'FreeSans.ttf' ! -name 'FreeSerif.ttf' -delete; \
    find /usr/share/fonts/opentype/tlwg -type f ! -name 'Loma.otf' -delete; \
    # Orientation/script detection data: OCR runs with --psm 6, which never loads it.
    rm -f /usr/share/tesseract-ocr/5/tessdata/osd.traineddata; \
    rm -rf /var/lib/apt/lists/* /var/cache/apt/* /var/log/* \
      /usr/share/doc/* /usr/share/man/* /usr/share/info/* /usr/share/lintian /usr/share/locale/*; \
    fc-cache -f 2>/dev/null || true; \
    userdel -r ubuntu 2>/dev/null || true; \
    useradd --create-home --home-dir /home/presenton --uid 1000 --user-group --shell /usr/sbin/nologin presenton; \
    mkdir -p /app_data /tmp/presenton; chown presenton:presenton /app_data /tmp/presenton

ENV APP_DATA_DIRECTORY=/app_data \
    TEMP_DIRECTORY=/tmp/presenton \
    PRESENTON_LISTEN=0.0.0.0:80 \
    PRESENTON_APP_ROOT=/app \
    PRESENTON_TEMPLATES_DIR=/app/templates \
    PRESENTON_STATIC_DIR=/app/servers/fastapi/static \
    PRESENTON_NEXTJS_PUBLIC_DIR=/app/servers/nextjs/public \
    PRESENTON_ICON_STORE=/app/data/icons/icons-vectorstore.bin \
    PRESENTON_FASTEMBED_ICON_CACHE_DIR=/app/models/all-MiniLM-L6-v2 \
    PRESENTON_UI_DIR=/app/ui \
    PRESENTON_USER_CONFIG_FROM_ENV=true \
    PRESENTON_CHROMIUM_NO_SANDBOX=true \
    TESSDATA_PREFIX=/usr/share/tesseract-ocr/5/tessdata \
    MEM0_ENABLED=false \
    FASTEMBED_CACHE_PATH=/app_data/fastembed_cache \
    START_OLLAMA=false
# glibc malloc options for the child processes (tesseract) and SQLite. The
# server itself does not need them: it uses jemalloc, tuned at build time (docs/resources.md).
ENV MALLOC_ARENA_MAX=1 \
    MALLOC_TRIM_THRESHOLD_=131072 \
    MALLOC_MMAP_THRESHOLD_=131072

# Most stable first. Assets used by the Rust server itself:
COPY --link --from=icon-model / /app/models/all-MiniLM-L6-v2/
COPY --link --from=upstream /templates /app/templates
COPY --link --from=upstream /servers/fastapi/static /app/servers/fastapi/static
COPY --link --from=ui /public /app/servers/nextjs/public
COPY --link --from=ui /dist /app/ui
COPY --link crates/presenton-server/data/icons/icons-vectorstore.bin /app/data/icons/icons-vectorstore.bin
COPY --link docker/entrypoint.sh /app/entrypoint.sh
COPY --link --from=presenton-bin /presenton /app/presenton

WORKDIR /app
EXPOSE 80
ENTRYPOINT ["/usr/bin/tini", "--", "/app/entrypoint.sh"]
CMD ["/app/presenton"]

# ---- optional: with Chromium (docker build --target with-chromium) -------------------------
# libgbm.so.1 is unpacked alone, because the libgbm1 package drags in Mesa and LLVM (~160 MB)
# that a --disable-gpu headless shell never loads.
FROM runtime AS with-chromium
RUN set -eux; \
    export DEBIAN_FRONTEND=noninteractive; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      libnss3 libnspr4 libglib2.0-0t64 libatk1.0-0t64 libatk-bridge2.0-0t64 libatspi2.0-0t64 \
      libdbus-1-3 libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 libxrandr2 \
      libxkbcommon0 libexpat1 libasound2t64 libdrm2 libwayland-server0; \
    cd /tmp; apt-get download libgbm1; \
    dpkg-deb -x libgbm1_*.deb /tmp/gbm; \
    cp -a /tmp/gbm/usr/lib/x86_64-linux-gnu/libgbm.so.1* /usr/lib/x86_64-linux-gnu/; \
    rm -rf /tmp/gbm /tmp/*.deb /var/lib/apt/lists/* /var/cache/apt/* /var/log/* \
      /usr/share/doc/* /usr/share/man/* /usr/share/lintian
COPY --link --from=chrome /chrome-headless-shell-linux64 /opt/chrome-headless-shell

# The default target.
FROM runtime
