import assert from "node:assert/strict";
import test from "node:test";
import { bundle } from "./bundle.mjs";

const { lengthAfter, lengthBefore } = await bundle("lib/characters.ts");
const EMOJI = ["\u{1F600}", "\u{1F44D}\u{1F3FD}", "\u{1F468}\u200D\u{1F469}\u200D\u{1F467}", "\u{1F1F5}\u{1F1F0}", "1\uFE0F\u20E3", "\u2764\uFE0F"];

test("an emoji is deleted at once", () => {
  for (const emoji of EMOJI) {
    assert.equal(lengthBefore(`a ${emoji}`), emoji.length, emoji);
    assert.equal(lengthBefore(`${emoji}${emoji}`), emoji.length, emoji);
    assert.equal(lengthAfter(`${emoji} b`), emoji.length, emoji);
    assert.equal(lengthBefore("x".repeat(500) + emoji), emoji.length, emoji);
    assert.equal(lengthAfter(emoji + "x".repeat(500)), emoji.length, emoji);
  }
});

test("Backspace deletes the last part of other characters, Delete all of them", () => {
  assert.equal(lengthBefore("e\u0301"), 1);
  assert.equal(lengthAfter("e\u0301x"), 2);
  assert.equal(lengthBefore("\u{20BB7}"), 2);
  assert.equal(lengthBefore("ab"), 1);
  assert.equal(lengthAfter("ab"), 1);
  assert.equal(lengthBefore("a\uFFFC"), 1);
  assert.equal(lengthBefore(""), 0);
  assert.equal(lengthAfter(""), 0);
});
