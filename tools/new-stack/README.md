# New-stack parity checks

`check.sh` runs contract scenarios against the Rust server and compares the
results with the old stack's recordings in `goldens/`.

```bash
TEMPLATES_DIR=<upstream>/templates bash tools/new-stack/check.sh [scenario...]
SINGLE_USER=1 TEMPLATES_DIR=<upstream>/templates bash tools/new-stack/check.sh
```

With no scenario names, the scenarios in `passing.txt` run, or the ones in
`passing-single-user.txt` with `SINGLE_USER=1`. Every run starts with a fresh
app-data directory and its own `parity-mock-llm` (LLM provider and
third-party hosts) on :11999. The server listens on `PORT`, 5001 by default.

A run passes only if both comparisons below succeed.

## 1. Response snapshots

`parity-harness run` writes one masked snapshot per scenario.
`parity-harness diff` then compares it with `goldens/contract/<name>.json`.
An approved deviation is compared with `goldens/new-stack/<name>.json`
instead. `stepdiff.py <golden> <actual>` gives a per-step summary of a
difference.

One semantic normalisation is applied to both sides before the comparison
(`mask::normalize_mcp_text`). An MCP tool result carries the API response
twice: as `structuredContent` (key-sorted by the snapshot masks) and
serialised as a JSON string in `content[].text`, which keeps the API's key
order. In the old stack, that order inside async-task payloads (`status` and
`message` around `data`) depends on timing. So for `POST /mcp` steps only,
a `text` that parses to exactly the same JSON as its sibling
`structuredContent` is rewritten with sorted keys. A text that differs in
any value is left as it is and still diffs, and so is every other step.
Snapshots it does not change are still compared byte for byte.

## 2. Outbound requests

The mock appends every request it receives to two files in the run's record
directory:

- `requests.jsonl`: LLM API calls (chat completions, responses, image generations).
- `ext-requests.jsonl`: third-party hosts. These are the hosts `PARITY_EXT_HOSTS`
  routes to the mock through `outbound::url`, plus configurable URLs such as
  Ollama, ComfyUI, webhooks and the community API. Auth headers are reduced
  to their scheme.

`run --rec-dir <dir>` records which scenario made which requests. After each
scenario it waits 300 ms for requests from background work, then appends the
line ranges it produced to `<dir>/marks.jsonl`:

```json
{"scenario":"44-provider-discovery","llm":[2,2],"ext":[12,18]}
```

Each range is `[start, end)`.

`parity-harness req-diff --golden goldens/contract --actual <dir> [scenario...]`
then compares each scenario's requests with the same slice of
`llm-requests.jsonl` and `ext-requests.jsonl` in the golden directory, as
`request-marks.jsonl` attributes them.

The comparison masks values that differ between runs:

- `seq`, the mock's global counter, is dropped.
- The snapshot masks apply: UUIDs, timestamps, JWTs, API keys and 32-hex ids.
- Object keys are sorted.
- Random hex probe suffixes (`__presenton_auth_check_<hex>`) are masked.
- Ids the mock derives from its counter (`chatcmpl-mock-N`, `resp_mock_N`,
  `msg_N`, `fc_N_i`, `call_N_i`) and calendar dates in prompts are masked.
- The app-data, temp and work directories are redacted, as in snapshots.

Requests are compared as a multiset, because concurrent requests can arrive
in any order. A missing or extra request is printed in full. A scenario that
the goldens do not attribute is reported as skipped.

`tools/old-stack/record.sh` now passes `--rec-dir` and saves the marks as
`<out>/request-marks.jsonl`, so future recordings attribute every scenario
exactly.

The current `goldens/contract/request-marks.jsonl` predates that change. It
was derived from the recording order:

- Every scenario up to `48-auth-admin-extras` is attributed.
- `90-logout` is attributed; it made no requests.
- Scenarios 50–80 (generation, chat, templates, MCP) are not attributed yet.
  They interleave LLM calls, so attributing them needs a re-recording.

## 3. Template preview images (deviation `export-preview-raster`)

Template previews (`fonts-upload-and-slides-preview`, `mcp-upload`) are
rendered natively, so their PNG bytes differ from the old stack's export-core
renders. Only in the scenarios `57-template-create` and `58-mcp`
(`crates/parity-harness/src/preview.rs`):

- `run` keeps every downloaded PNG as `<out>/files/<sha256>.png`.
- `diff --golden <dir>` (default `goldens/contract`) accepts a downloaded PNG
  in place of a golden one when the golden sha256 is one of the preview images
  in that directory's LLM requests of these scenarios, the dimensions are
  equal and the perceptual similarity is at least 0.85.
- `req-diff` replaces every string that is exactly a
  `data:image/png;base64,` URL with `<png WxH>`. Requests then match as text,
  and every image pair of a matched request must pass the same check;
  a failing pair is reported as `~ ... images not perceptually equal` with
  its scores.

The similarity is SSIM over 8× box-downsampled grey levels, averaged over the
7×7 windows where either image has ink, maximised over translations up to
±16 px. Plain SSIM is useless on sparse white slides (a blank page scores
0.97–0.99). On the recorded previews, the native renders of the same slides
score 0.89–1.00, a blank page at most 0.17, another slide at most 0.72, and
the same slide with another font 0.77–0.83.
`parity-harness similarity <a.png> <b.png>` prints the score.
Other scenarios, other downloads and every other request field are compared
exactly as before (unit tests in `preview.rs` and `reqs.rs`).

The recordings are of upstream, but have our product's name in them, so that they can be compared as they
are. After recording again, run `python3 tools/goldens/rename.py`.
