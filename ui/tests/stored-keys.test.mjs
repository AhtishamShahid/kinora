import assert from "node:assert/strict";
import test from "node:test";
import { bundle } from "./bundle.mjs";

const { renameStoredKeys } = await bundle("lib/upstream.ts");

/** Like localStorage: the items are properties, the methods are not listed. */
function storage(items) {
  const methods = {
    getItem(k) { return Object.hasOwn(this, k) ? this[k] : null; },
    setItem(k, v) { this[k] = v; },
    removeItem(k) { delete this[k]; },
  };
  return Object.assign(Object.create(methods), items);
}

test("what the browser remembered moves to the new names, without replacing newer values", () => {
  const s = storage({ "presenton:chat:1": "a", presenton_generate_guide_v3: "seen", "presenton:x": "old", "kinora:x": "new", other: "1" });
  renameStoredKeys(s);
  assert.deepEqual({ ...s }, { "kinora:chat:1": "a", kinora_generate_guide_v3: "seen", "kinora:x": "new", other: "1" });
});
