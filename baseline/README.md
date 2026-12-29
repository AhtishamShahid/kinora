# Resource baseline (old stack)

`measure.py` measures the upstream stack pinned in `/UPSTREAM`. Results are stored as
`results/<date>.json`. Every Rust release is measured against the same numbers (Phase 6 gate).

    baseline/measure.py --upstream <checkout> --venv <venv> \
      --node-dir liteparse=<.../node_modules> --node-dir export-core=<.../node_modules> \
      --out baseline/results/$(date +%F).json

## 2026-12-21 (upstream 0c98387, x86_64, 4 vCPU)

| What | Old stack | Rust target |
|---|---|---|
| Container image, compressed (amd64) | **1,539 MB**, 29 layers | ≤ 60 MB (no fonts, no browser) |
| Largest image layer: apt + Noto fonts | 833 MB | fonts fetched on demand |
| Python venv | 687 MB (spaCy stack ~175 MB, onnxruntime+sympy 73 MB, numpy 57 MB) | 0 |
| Node: LiteParse / export-core | 131 MB / 90 MB | 0 |
| FastAPI RSS, idle | **298 MB** | ≤ 30 MB |
| FastAPI RSS, after first icon search | **418 MB** | ≤ 120 MB, embeddings lazy-loaded and evicted |
| MCP server RSS, idle (separate process) | 133 MB | 0 (in-process) |
| Python total (API + MCP) | **551 MB** | — |
| Next.js server (not measured here) | ~150–250 MB | 0 (static Leptos assets) |
| Chromium per export | ~300–500 MB, transient | 0 for template decks; lazy and idle-killed for Smart slides |

The desktop (Electron) app was measured earlier from its components (see the plan's
baseline table): Electron 327 MB and bundled Chrome 396 MB unpacked, about 2.0–2.3 GB
installed in total. The Tauri target is ≤ 40 MB installed.

### Method notes
- RSS is `VmRSS` summed over the process tree, on a fresh instance from
  `tools/old-stack/start.sh` with mem0 disabled. Enabling mem0 adds about 177 MB on import.
- Image sizes come from the registry manifest, so no Docker daemon is needed. Unpacked size
  is roughly 2×. The layer → Dockerfile mapping is in `presenton-size-analysis.md`
  (plan repo).
- The venv package list counts top-level import dirs, so `numpy` and `numpy.libs` are
  listed separately.
