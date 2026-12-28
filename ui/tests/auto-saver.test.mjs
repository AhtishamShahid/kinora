import assert from "node:assert/strict";
import test from "node:test";
import { bundle } from "./bundle.mjs";

const { AutoSaver, finishClosedSaves } = await bundle(
  "app/(presentation-generator)/presentation/utils/autoSaver.ts",
);

const slide = (id, index, text) => ({ id, index, content: { text } });
const deck = (...texts) => ({
  id: "deck", title: "Deck", n_slides: texts.length, slides: texts.map((text, i) => slide(`s${i}`, i, text)),
});
const logged = console.error;
test.before(() => { console.error = () => {}; });
test.after(() => { console.error = logged; });

function setup() {
  const sent = [];
  const states = [];
  const server = { ok: true, wait: null };
  const request = (kind) => async (body) => {
    await server.wait;
    if (!server.ok) throw new Error("offline");
    sent.push([kind, typeof body === "string" ? JSON.parse(body) : body]);
  };
  const saver = new AutoSaver(
    { updatePresentationContent: request("deck"), updatePresentationSlide: request("slide") },
    (state, afterFailure) => states.push(afterFailure ? `${state} again` : state),
  );
  return { saver, sent, states, server };
}

test("a flush sends pending edits at once and nothing twice", async () => {
  const { saver, sent } = setup();
  saver.acknowledge(deck("a", "b"));
  assert.equal(await saver.flush(), true);
  saver.update(deck("a", "B"));
  saver.schedule(60_000);
  assert.equal(await saver.flush(), true);
  assert.equal(await saver.flush(), true);
  assert.deepEqual(sent, [["slide", slide("s1", 1, "B")]]);
});

test("a flush includes edits made while a save was running", async () => {
  const { saver, sent, server } = setup();
  let release;
  server.wait = new Promise((resolve) => { release = resolve; });
  saver.acknowledge(deck("a"));
  saver.update(deck("b"));
  const first = saver.flush();
  saver.update(deck("c"));
  const second = saver.flush();
  release();
  assert.deepEqual(await Promise.all([first, second]), [true, true]);
  assert.deepEqual(sent.map(([, s]) => s.content.text), ["b", "c"]);
  assert.equal(saver.hasChanges(), false);
});

test("a failed save says so, keeps the edit and is tried again", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { saver, sent, states, server } = setup();
  saver.acknowledge(deck("a"));
  saver.update(deck("b"));
  server.ok = false;
  assert.equal(await saver.flush(), false);
  assert.equal(saver.hasChanges(), true);
  server.ok = true;
  t.mock.timers.tick(2_000);
  assert.equal(await saver.flush(), true);
  assert.equal(sent.length, 1);
  assert.deepEqual(states, ["saving", "failed", "saving again", "saved again"]);
});

test("undoing the edit that could not be saved ends the failure", async () => {
  const { saver, states, server } = setup();
  saver.acknowledge(deck("a"));
  saver.update(deck("b"));
  server.ok = false;
  await saver.flush();
  saver.update(deck("a"));
  assert.equal(await saver.flush(), true);
  assert.equal(states.at(-1), "saved again");
});

test("a deck loaded during a save is not marked with the older version", async () => {
  const { saver, server } = setup();
  let release;
  server.wait = new Promise((resolve) => { release = resolve; });
  saver.acknowledge(deck("a"));
  saver.update(deck("b"));
  const saving = saver.flush();
  saver.acknowledge(deck("from the assistant"));
  release();
  assert.equal(await saving, true);
  assert.equal(saver.hasChanges(), false);
});

test("closing the editor saves, and the next page can wait for it", async () => {
  const { saver, sent } = setup();
  saver.acknowledge(deck("a"));
  saver.update(deck("b"));
  saver.close();
  await finishClosedSaves("deck");
  assert.equal(sent.length, 1);
});
