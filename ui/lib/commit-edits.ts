/** Editors that hold back edits while the user types put them in the store on this window event. */
export const COMMIT_EDITS_EVENT = "kinora:commit-edits";

export const commitOpenEdits = () => window.dispatchEvent(new Event(COMMIT_EDITS_EVENT));
