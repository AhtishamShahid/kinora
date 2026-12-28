# What the suite showed

Seen while running upstream's UI (Next.js, commit in `/UPSTREAM`) and ours through the suite.
Ids refer to `docs/ui-inventory.md`.

## Inventory entries that are wrong or incomplete

| Id | Real behaviour |
|---|---|
| ED-TEXT-02 | Escape does not cancel. The text is saved while typing; Escape only ends the editing. |
| ED-TEXT-14 | `svg` elements cannot be selected in the editor, so the code editor for them is never reached. |
| ED-SEL (dragging) | An object moves only if it was selected before. Pressing and dragging an unselected object does nothing. |
| ED-SEL (inner elements) | A second single click does not enter a component; a double click does. For a vector it also opens point editing. |
| ED-SEL (text) | Text is hit only on its drawn words, not in the gaps between words or in the rest of its box. |
| ED-LAY | "Ungroup" is not a button of its own. The menu says "Send Back". |
| ED-IMG-03/04 | Every move of the crop is saved at once; closing without "Apply" keeps it. The crop keys work only while the crop area has the focus. |
| ED-IMG-06 | The opacity slider takes effect when it is let go. |
| ED-TAB | A cell's text needs a double click, the cell tools a second single click. The row limit counts the header. |
| ED-INS | The groups of the Shapes panel cannot be folded. |
| ED-HTML-03 | Smart slides have an image picker of their own ("Update Image": search, upload, edit with focus point). It opens only while "Select to edit" is off; otherwise a click selects the image for the chat. |
| ED-PAGE-04 | See the title bug below. |
| AUTH-01 | There is no show/hide button for the password. |
| AUTH-03 | Too short names and passwords are refused by the browser's own form check, without a toast. Spaces are removed from the name while typing. |
| UP-07/UP-13 | With documents, "Auto" is not accepted as language: "Language required". |
| UP-11 | The guide has 3 steps, not 4. |
| UP-14, DOC-01..03 | Documents are processed during the start and lead to `/outline` (or `/presentation`). Nothing leads to `/documents-preview`: a dead page. |
| OUT-05 | Outline slides have no delete button. Only the assistant can remove one. |
| DASH-10 | No error state and no retry: a failed request looks like "No presentations yet". |
| TPL-01 | `?tab=` is read, but choosing a tab does not write it. |
| CT-05 | Slides cannot be deleted before a template is made. |
| TE-03, TE-10 | The template editor has no AI panel and no chat. |
| SET-15 | The guard covers only a chosen text provider without a model: a warning, and links do nothing. Any other unsaved change is dropped without a question. |

## Upstream bugs (also in ours, whose UI has the same code, unless noted)

- **Title:** after a title was changed with Enter (or left with Escape), the next edit that ends by clicking elsewhere is ignored: the field stays open and nothing is saved. Fixed in ours.
- **New template not shown:** a template that is finished between the page's request for templates and its request for running tasks is in neither list; it shows after a reload. Easy to hit with small files and fast models.
- **Narrowing a text block** with the mouse gives a different width each time (222 to 261 pixels for the same drag): the steps in between are added up while the text is laid out again. The suite drags in one step.
- **Chat, follow mode:** when the assistant changes two slides within a moment, the view stays on the first or goes to the second by chance: the end of the answer cancels the pending move.
- **Server not reachable at the start:** the login page shows "Create your admin login" (with an error toast), as if the instance were new.
- **Failed autosave** is only logged; **export** within two seconds of a change exports the old state. Both fixed in ours.
- **Usability by role:** dashboard cards are no buttons or links, their menu button has no name, and several icon buttons (schema tree, settings) have none. Screen readers and tests have only the text to go by.
- **Radial Cycle** has a default picture on images.unsplash.com: a request to another site as soon as it is inserted, and no picture offline.
- **Blocks** on a deck without a template loads every template, one after the other, to show "No blocks available"; `GET template/custom-blank/theme` answers 404 for each such deck.
- **Resizing a vector** drops its component's `size` and writes `rotation: 0`.
- **After generation** the editor saves every new slide once more, unchanged.
- The generated deck is titled after its first outline entry ("Content") when the model gives no title.
- Thumbnails: texts without a loaded font are drawn in a serif font on the dashboard; Smart thumbnails cannot load pictures from `/app_data`, which needs the session.
- Infographic dialog headings "Capabilitys" and "Activitys".
- `/api/update-svg` of upstream's Next server needs `PRESENTON_APP_ROOT`; without it recolouring an icon answers 500.
- Upstream's Python backend answers 500 to `presentation/update` with slides in some states; the Rust server does not. (The suite runs both UIs on the Rust server.)
- The parity mock's community list has `items`, the UI reads `results` and `total_pages`; the suite has answers of its own (`mock/ext-routes.json`).

## Differences of ours that are not declared

- **The template page's model warning vanished** (CT-09), fixed: `ConfigurationInitializer` reads the provider settings twice; the page's effect then dismissed the toast and showed it again under the same id, and the dismissal won. In upstream both happen behind the splash. The effect now depends on whether the warning is needed only.
- **Toasts blurred what is behind them**, fixed: upstream's source has `backdrop-filter` and `-webkit-backdrop-filter`, but its build ships only the second, which Chromium ignores.
