import assert from "node:assert/strict";
import test from "node:test";
import { bundle } from "./bundle.mjs";

const { parseFrameMessage, messageBudget, MAX_TEXT_HTML } = await bundle(
  "app/(presentation-generator)/components/smart-frame/messages.ts",
);

test("a frame's messages keep nothing but the known fields", () => {
  assert.deepEqual(parseFrameMessage({ type: "text", node: "12", html: "a", slideId: "x" }), { type: "text", node: "12", html: "a" });
  assert.deepEqual(parseFrameMessage({ type: "select", node: "t3" }), { type: "select", node: "t3" });
  assert.deepEqual(parseFrameMessage({ type: "ready", more: 1 }), { type: "ready" });
});

test("anything else is dropped", () => {
  for (const data of [
    null, undefined, 1, "text", [], {}, { type: "save" }, { type: "constructor" },
    { type: "text", node: "x", html: "a" }, { type: "text", node: 1, html: "a" }, { type: "text", node: "1", html: 1 },
    { type: "text", node: "1", html: "a".repeat(MAX_TEXT_HTML + 1) }, { type: "media", node: "1 or 2" },
    { type: "key", key: "Delete" }, { type: "key", key: "z" }, { type: "wheel", deltaX: NaN, deltaY: 1, deltaMode: 0 },
    { type: "wheel", deltaX: 0, deltaY: 1, deltaMode: 7 },
  ]) assert.equal(parseFrameMessage(data), null, JSON.stringify(data));
});

test("rectangles stay on the slide, wheels within reason", () => {
  const box = (left, top, width, height) => ({ left, top, width, height });
  assert.deepEqual(parseFrameMessage({ type: "rects", hover: box(-50, -10, 5000, 5000), selected: box(2000, 0, 5, 5) }), {
    type: "rects", hover: box(0, 0, 1280, 720), selected: null,
  });
  assert.equal(parseFrameMessage({ type: "rects", hover: box(0, 0, Infinity, 1) }).hover, null);
  assert.equal(parseFrameMessage({ type: "wheel", deltaX: 0, deltaY: 1e9, deltaMode: 0 }).deltaY, 2000);
});

test("a flood of messages is cut off until the next second", () => {
  const within = messageBudget();
  const accepted = Array.from({ length: 2000 }, () => within(1000)).filter(Boolean).length;
  assert.equal(accepted, 500);
  assert.equal(within(2000), true);
});
