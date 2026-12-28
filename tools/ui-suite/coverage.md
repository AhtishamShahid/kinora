# Inventory ids the suite does not cover

Every run prints the covered and uncovered ids of `docs/ui-inventory.md`. These are uncovered on purpose:

| Id | Feature | Why not |
|---|---|---|
| RT-13 | `/pdf-maker` | The export browser's page, not a user screen. Ours has no such page; exports are checked by the parity suite. |
| DOC-01, DOC-02, DOC-03 | Documents preview: file list, editor, "Next" | Unreachable in upstream: nothing links to `/documents-preview`, and opened by address it has no documents. The empty state (DOC-04) is covered. |
| CT-05 | Delete slides before a template is made | Not in upstream's import page any more; only the unused text "Delete slide" is left. |
| TE-10 | Chat in the template editor | Not in upstream's template editor: it has no AI panel. |
| ED-TEXT-14 | SVG elements edited as code | Unreachable in upstream: an `svg` element on a slide cannot be selected. |
| EXP-04 | Export through Electron | Not a browser feature. |

Covered with limits:

| Id | Limit |
|---|---|
| APP-06 | Only the outcome (a missing provider leads to the set-up), not how often settings are read again. |
| ED-IMG-07, SET-06, SET-07, SET-04 | Providers are answered by the mock server; no real account, download or image model is used. |
| ED-SEL-14 | Chromium's touch emulation, no real touch screen. |
| ED-UNDO, ED-SAVE | Waiting times are skipped with the page's clock, so real two-second pauses are not measured. |
