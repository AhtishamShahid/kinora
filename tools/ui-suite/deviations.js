// Every difference between upstream's UI and ours that the suite accepts, in one place.
// Tests look here through `deviates("id")`; nothing is excused anywhere else.

/** Requests compared by presence in a test nowhere: when and how often they are made is the UI's own business. */
export const AMBIENT_READS = [
  /^\/api\/v1\/auth\/status$/, /^\/api\/v1\/auth\/verify$/, /^\/api\/user-config$/, /^\/api\/runtime-config$/,
  /^\/api\/telemetry-status$/, /^\/api\/update-svg$/,
  /^\/api\/ui-config$/,
];

export const DEVIATIONS = {
  "own-brand": "Kinora has a name, a logo and a help page of its own, and no links to upstream's repository and chat. Pictures are not compared where our UI marks an element with `data-brand`.",
  "no-cloud-account": "No account of upstream's cloud service: onboarding and settings offer the other providers only, and settings are saved without its status.",
  "no-mixpanel": "No analytics: the harness fails any test in which our UI asks for a mixpanel.com host. Requests to all outside hosts are blocked on both sides and listed per run.",
  "no-minimum-splash": "The start-up splash is shown only as long as the checks take (upstream: at least 3 s).",
  "session-checked-in-page": "The page itself asks for the session first (upstream: its Node server), one more GET auth/status.",
  "export-saves-first": "Export saves pending edits before it starts; upstream exports the last saved state.",
  "failed-save-shown": "A failed autosave is shown and tried again, and leaving with unsaved changes warns; upstream only logs it.",
  "cancelled-export-silent": "A cancelled export is not reported as an error.",
  "smart-scripts-sandboxed": "Smart slides are always drawn in sandboxed frames; upstream's editor draws them in the page, where text without a font of its own takes the app's (Syne). Ours has the system font, as upstream's thumbnails.",
  "saves-on-leave": "Changes are saved when the editor is left, and before presenting and chat messages, but not while it is generated anew; upstream waits for its timer.",
  "title-saved-after-enter": "A title edit that ends by clicking elsewhere is saved, also after one that ended with Enter or Escape; upstream ignores it.",
  "own-fixes": "Edits and typed text survive the assistant, a change of slide and a reload; Stop stops the assistant; HTML in slides, titles and answers is cleaned. `own-fixes.spec.js` tests this for ours only.",
  "no-telemetry-switch": "Settings have no usage analytics switch, onboarding has no analytics toggle.",
};
