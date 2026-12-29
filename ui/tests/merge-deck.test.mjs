/** The deck after a step of the chat assistant: the server's changes and the user's. */
import assert from "node:assert/strict";
import test from "node:test";
import { bundle } from "./bundle.mjs";

const { mergeDeck } = await bundle("app/(presentation-generator)/presentation/utils/mergeDeck.ts");
const { createAutoSaveSnapshot, getAutoSaveChanges } = await bundle("app/(presentation-generator)/presentation/utils/autoSaveDiff.ts");

/** "a b* c": slides with these ids; a mark after one changes its text. */
const deck = (slides, title = "T") => {
  const ids = slides.split(" ").filter(Boolean);
  return {
    id: "d", title, n_slides: ids.length,
    slides: ids.map((name, index) => ({ id: name[0], index, ui: { text: name, more: { x: 1, y: 2 } } })),
  };
};
const texts = (value) => value.slides.map((slide) => slide.ui.text).join(" ");
const merged = (base, local, server) => {
  const result = mergeDeck(createAutoSaveSnapshot(base), local, server);
  assert.deepEqual(result.slides.map((slide) => slide.index), result.slides.map((_, index) => index));
  assert.equal(result.n_slides, result.slides.length);
  return result;
};

test("edits on both sides are kept", () => {
  for (const [base, local, server, expected] of [
    ["a b c", "a b c", "a b c1", "a b c1"],
    ["a b c", "a2 b c", "a b c1", "a2 b c1"],
    ["a b c", "a2 b c2", "a b c1", "a2 b c1"], // the same slide on both: the server's
    ["a b c", "a b", "a b c", "a b"], // removed here
    ["a b c", "a b", "a b c1", "a b c1"], // but changed there
    ["a b c", "a b c", "a c", "a c"], // removed there
    ["a b c", "a b2 c", "a c", "a c"],
    ["a b c", "a x b c", "a b c1", "a x b c1"], // added here
    ["a b c", "a b c", "a b y c", "a b y c"], // added there
    ["a b c", "a x b c", "a b y c", "a x b y c"], // added on both
    ["a b c", "x a b c", "a b c y", "x a b c y"],
    ["a b c", "c a b", "a b1 c", "c a b1"], // moved here
    ["a b c", "a b c", "c a b", "c a b"], // moved there
    ["a b c", "a c", "a b c y", "a c y"], // removed here, added there
    ["a b c", "", "a b c", ""],
  ]) {
    assert.equal(texts(merged(deck(base), deck(local), deck(server))), expected, `${base} | ${local} | ${server}`);
  }
});

test("the title", () => {
  const title = (local, server) => merged(deck("a", "T"), deck("a", local), deck("a", server)).title;
  assert.equal(title("Mine", "T"), "Mine");
  assert.equal(title("T", "Theirs"), "Theirs");
  assert.equal(title("Mine", "Theirs"), "Theirs");
});

test("what the server does not have is saved later, nothing else", () => {
  const server = deck("a b c1");
  const result = merged(deck("a b c"), deck("a2 b c"), server);
  const changes = getAutoSaveChanges(createAutoSaveSnapshot(server), result);
  assert.deepEqual([changes.structuralChange, changes.metadataChanged, changes.changedSlides.map((slide) => slide.id)], [false, false, ["a"]]);
});

test("open editors keep their slide", () => {
  const local = deck("a b2");
  const server = deck("a b");
  // The server gives the fields in another order.
  server.slides[0].ui = { more: { y: 2, x: 1 }, text: "a" };
  const result = merged(deck("a b"), local, server);
  assert.equal(result.slides[0], local.slides[0]);
  assert.equal(result.slides[1], local.slides[1]);
});

test("another deck, or none before", () => {
  const server = deck("a b");
  assert.equal(mergeDeck(null, deck("a2 b"), server), server);
  assert.equal(mergeDeck(createAutoSaveSnapshot(deck("a b")), { ...deck("a2 b"), id: "e" }, server), server);
});
