# Template render goldens

Every layout of the 16 built-in templates (383 layouts) is rendered by the
**upstream** TypeScript renderer (`servers/nextjs/lib/template-v2-json-to-html.ts`),
pinned in `/UPSTREAM`. The Rust `presenton-scene` HTML renderer must reproduce:

- `<template>/<NN>-<layout>.html`: the exact HTML. Diff it after normalising whitespace.
- `<template>/<NN>-<layout>.png`: a 1280×720 Chromium screenshot (dsf 1). It is **not
  committed** (91 MB). `manifest.json` holds its sha256 instead. Re-renders are
  byte-identical, which was checked across independent runs.

Regenerate with the old stack running (see `tools/old-stack/start.sh`):

    NODE_USE_ENV_PROXY=1 node tools/goldens/templates/render.mjs \
      --nextjs <upstream>/servers/nextjs --base http://127.0.0.1:8765 \
      --user admin --password admin-password-1 --out goldens/templates

This needs Playwright with Chromium and upstream `servers/nextjs/node_modules` (for esbuild).

## How assets resolve (offline)

| URL in HTML                        | served from                                       |
|------------------------------------|---------------------------------------------------|
| `http://127.0.0.1:5001/...`        | proxied to the backend (`--base`)                 |
| `/vendor/**` (fonts, Chart.js)     | upstream `servers/nextjs/public/vendor`           |
| `fonts.googleapis.com` CSS         | synthesised from the vendored font files          |
| `/api/update-svg`                  | the upstream Next route handler, bundled in-process |

## Known upstream bug reproduced

`/api/update-svg` only accepts `/static/icons` sources. Some templates point it at
S3-hosted SVGs, which it rejects with HTTP 400, so those icons are blank upstream too.
They are listed in `manifest.json` → `upstream_errors`. See `parity/deviations.toml`.
