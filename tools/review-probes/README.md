# Review probes

Inputs and scripts that showed the faults of [`docs/action-list.md`](../../docs/action-list.md) at commit `9201e16`. They are kept
as they were used: paths point to a temporary folder, and they are not part of any check. Each fix should turn
its probe into a normal test and delete it here.

They stop the server or fill the memory on purpose. Run them only against a test server, with `ulimit -v`.

| Folder | Findings | Start with |
|---|---|---|
| `documents/` | 1, 4, 7, 8, 11, 15, 23, 42, 48 | `gen.py` writes the files, `e2e.py` sends them |
| `slides/` | 2, 3, 5, 6, 9–14, 16 | `http_probe.py`, one case by name; the `.rs` files go into `tests/` of their crate |
| `server/` | 17, 18, 21, 22, 24–29, 36–41, 44, 46 | `t1.py` to `t6.py`; `lib.py` starts the server |
| `ui/` | 19, 20, 30–35 | `zz-probe.spec.js` in `tools/ui-suite/tests`, with `probe-llm-script.json` as the mock script |
