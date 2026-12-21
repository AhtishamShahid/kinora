# Contract goldens

The HTTP behaviour of upstream Presenton (see `UPSTREAM`), recorded through its own
nginx front door from a fully offline stack. One JSON file per scenario in
`parity/scenarios/`. A step records its method, path, status and its masked,
redacted body.

The Rust rewrite has to reproduce these files exactly. The only exceptions are the
entries in `parity/deviations.toml` that have been approved.

## Recording

```bash
tools/old-stack/prepare-upstream.sh <upstream-checkout> <venv-dir> <next-runtime-dir>
```

```bash
tools/old-stack/record.sh <upstream-checkout> <venv>/bin/python <next-runtime-dir> <workdir>
```

`record.sh` starts these pieces with `start-full.sh`:

- FastAPI on :8000
- MCP on :8001
- Next standalone on :3000
- nginx from the upstream `nginx.conf` on :5001
- `parity-mock-llm` on :11999

It then runs every scenario in order, starting from a clean app-data directory.
Scenarios share state: `00-setup` creates the admin and `20-admin-users` creates
`alice`. Run the full list, or a prefix of it.

Nothing leaves the machine during a recording:

- **LLM calls** go to the mock, configured as a custom OpenAI-compatible provider. The mock answers from `parity/mock/llm-script.json`, falling back to deterministic JSON synthesised from the request's JSON schema.
- **Hardcoded third-party hosts** are rewritten to `mock/_ext/<host>/…` by a test-only `sitecustomize.py` shim. These are Pexels, Pixabay, Anthropic, Google, OpenRouter, `api.presenton.ai`, `auth.openai.com`, `chatgpt.com` and the `api.openai.com` image API. Routes for them are in `parity/mock/ext-routes.json`.
- **Configurable hosts** are pointed at `mock/_ext/` directly. These are Ollama, ComfyUI, Open WebUI, webhooks and the community API.
- **OCR** uses system tessdata instead of the tesseract.js CDN download. See `ocr-offline-tessdata` in `parity/deviations.toml`.

Outbound traffic is recorded next to the snapshots:

- `llm-requests.jsonl`: every LLM request the old stack made, as the prompt corpus.
- `ext-requests.jsonl`: every third-party request. Auth headers are reduced to their scheme.

## Normalisation

The harness (`crates/parity-harness`) normalises each body before writing it.

Masked values:

| Value | Written as |
| --- | --- |
| UUIDs | `<uuid>` |
| timestamps | `<ts>` |
| API keys | `<api-key>` |
| JWTs | `<jwt>` |
| async task ids | `task-<id>` |
| hex ids | `<hex16>` |

Redacted paths:

| Path | Written as |
| --- | --- |
| app-data dir | `<APPDATA>` |
| temp dir | `<TMPDIR>` |
| workdir | `<WORKDIR>` |
| fixtures | `<FIXTURES>` |
| upstream checkout | `<UPSTREAM>` |

The recording uses a non-default app-data directory. A URL such as
`http://127.0.0.1:5001<APPDATA>/exports/…` therefore corresponds to
`…/app_data/exports/…` in the Docker image. This comes from the environment, not
from a bug.

Downloads (`"download": true`) are summarised rather than stored:

| Download | Summary |
| --- | --- |
| PPTX | normalised structure from `pptx-inspect` |
| PDF | page count and media boxes |
| anything else | size, MIME type and sha256 |

## Scenario index

| File | Covers |
| --- | --- |
| 00-setup, 90-logout | first-run setup (428), login, session cookie, logout |
| 10-provider-settings | provider settings read/write |
| 20-admin-users, 30-api-keys, 48-auth-admin-extras | users, API keys (create/reveal/revoke/expiry), `auth/verify` for nginx `auth_request` |
| 40-presentations | presentation CRUD |
| 41-files-documents | upload/decompose/read for pdf, scanned pdf (OCR), docx, odt, pptx, odp, xlsx, ods, csv, tsv, md, txt, png (OCR); legacy-format rejections; traversal |
| 42-fonts, 70-icons-fonts | font upload/list/delete/check, icon search |
| 43-images | image upload/delete, Pexels/Pixabay search, provider test for every image provider, AI image generation |
| 44-provider-discovery | Ollama (supported/library/pull SSE, origin guard), OpenAI/Anthropic/Google/OpenRouter model lists, generation defaults |
| 45-codex-auth, 46-presenton-cloud | ChatGPT Codex OAuth (PKCE + state), presenton.ai device flow |
| 47-community | community designs list/detail |
| 50-outline-stream, 51-generate-ui-standard | UI generation: outline SSE, prepare, slide SSE, slide edit/edit-html, PPTX + PDF export via FastAPI and Next routes |
| 52-generate-api-sync, 53-generate-api-async-webhooks | public generate API (sync, async, files, edit, derive), webhooks, failure path |
| 54-generate-smart | Smart (HTML) mode, community references, slide update, regenerate, v2 API |
| 56-chat | chat message/stream/history/conversations, tool loops (standard and smart), attachments |
| 57-template-create | PPTX → template: fonts + preview (sync/async), init, layouts create/generate, blocks, PATCH layouts/metadata, async create + retry, `mcp-upload` |
| 58-mcp | MCP over streamable HTTP: initialize, `tools/list`, every tool, error results, bearer auth |
| 59-next-static | Next API routes (runtime-config, has-required-key, telemetry-status, github-stars, user-config), `/static` and every `/app_data/*` mount incl. auth gating and traversal, `/docs`, `/openapi.json` |
| 60-templates, 80-tasks-webhooks | template listing/detail, async task status, webhook subscriptions |
