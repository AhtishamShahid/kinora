import { covers, deviates, expect, test } from "../lib/harness";
import { THREE_BOXES, TITLED } from "../lib/decks";
import { btn, openDeck, openEditor, redo, undo } from "../lib/editor";

test.use({ server: { name: "editor-save" } });
const BLUE = [620, 260];
/** An object is dragged only once it is selected. */
const move = async (t, from, to) => { await t.slide.click(...from); await t.slide.drag(from, to); };
const two = () => [THREE_BOXES(), TITLED("Two")];

test("saves two seconds after the last change", covers("ED-SAVE-01", "ED-SAVE-02"), async ({ t }) => {
  await openDeck(t, two());
  const n = () => t.saves;
  await t.edit("first change", () => move(t, BLUE, [650, 330]));
  const before = n();
  // Four pauses of 0.6 s: longer than two seconds together, none of them alone.
  let at = [650, 330];
  for (const to of [[680, 400], [660, 350], [640, 420], [700, 300]]) { await t.slide.drag(at, to); await t.skipTime(600); at = to; }
  expect(n(), "no save while changes keep coming").toBe(before);
  await t.edit("all changes in one save", async () => {});
  expect(n() - before).toBe(1);
});

test("a failed save", covers("ED-SAVE-03"), async ({ t }) => {
  await openDeck(t, two());
  await t.page.route(/\/presentation\/(slide_update|update)$/, (r) => r.fulfill({ status: 500, contentType: "application/json", body: '{"detail":"disk full"}' }));
  await move(t, BLUE, [650, 330]);
  await t.skipTime();
  await t.quiet();
  await t.skipTime(500);
  const notice = t.page.getByRole("region", { name: /Notifications/ }).getByRole("listitem");
  if (deviates("failed-save-shown")) await expect(notice.or(t.page.getByRole("alert").filter({ hasText: /\S/ })).first()).toBeVisible();
  else await expect(notice).toHaveCount(0);
  await t.page.unroute(/\/presentation\/(slide_update|update)$/);
  await t.edit("the next change saves both", () => move(t, [650, 330], [680, 400]));
});

test("undo and redo on the canvas and in the header", covers("ED-UNDO-01", "ED-UNDO-02", "ED-KEY-02"), async ({ t }) => {
  await openDeck(t, two());
  await expect(btn(t, "Undo")).toBeDisabled();
  await t.edit("move", () => move(t, BLUE, [650, 330]));
  await t.edit("delete", async () => { await t.slide.click(650, 330); await t.page.keyboard.press("Delete"); });
  await t.edit("Ctrl+Z", () => undo(t), { shot: true });
  await t.edit("Ctrl+Z again", () => undo(t));
  await t.edit("Ctrl+Y", () => t.page.keyboard.press("Control+y"));
  await t.edit("Ctrl+Shift+Z", () => redo(t), { shot: true });
  await t.edit("Undo button", () => btn(t, "Undo").click());
  await t.edit("Redo button", () => btn(t, "Redo").click());
});

test("a change after undo drops the redo steps", covers("ED-UNDO-01", "ED-UNDO-02"), async ({ t }) => {
  await openDeck(t, two());
  await t.edit("move", () => move(t, BLUE, [650, 330]));
  await t.edit("undo", () => undo(t));
  await t.edit("another move", () => move(t, BLUE, [560, 200]));
  await expect(btn(t, "Redo")).toBeDisabled();
});

test("dragging an object that is not selected does nothing", covers("ED-SEL-04"), async ({ t }) => {
  await openDeck(t, two());
  await t.nothingSaved("drag", () => t.slide.drag(BLUE, [650, 330]));
});

test("undo reaches 30 steps", covers("ED-UNDO-01"), async ({ t }) => {
  await openDeck(t, two());
  await btn(t, "Shapes").click();
  await t.edit("35 stars", async () => { for (let i = 0; i < 35; i++) { await btn(t, "Add Star").click(); await t.skipTime(350); } });
  let n = 0;
  await t.edit("undo as often as possible", async () => { while (n < 60 && (await btn(t, "Undo").isEnabled())) { await btn(t, "Undo").click(); n++; } });
  t.record("steps", n);
});

test("copy and paste, on one slide and across slides", covers("ED-CLIP-01", "ED-CLIP-02", "ED-KEY-02"), async ({ t, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => {});
  await openDeck(t, two());
  await t.slide.click(...BLUE);
  await t.page.keyboard.press("Control+c");
  await t.edit("paste twice", async () => { await t.page.keyboard.press("Control+v"); await t.skipTime(300); await t.page.keyboard.press("Control+v"); }, { shot: true });
  await t.slide.click(640, 680);
  await t.page.keyboard.press("ArrowRight");
  await t.quiet();
  await t.edit("paste on slide 2", () => t.page.keyboard.press("Control+v"), { shot: true });
});

test("copy several objects; paste into another deck", covers("ED-CLIP-01", "ED-SEL-07"), async ({ t, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => {});
  await openDeck(t, two());
  await t.slide.click(220, 180);
  await t.slide.click(...BLUE, { modifiers: ["Shift"] });
  await expect(t.page.getByText("2 selected")).toBeVisible();
  await t.page.keyboard.press("Control+c");
  await openDeck(t, [TITLED("Other deck")], { title: "Other" });
  await t.slide.click(1000, 600);
  await t.edit("paste", () => t.page.keyboard.press("Control+v"), { shot: true });
});

test("foreign text is not pasted on the slide", covers("ED-CLIP-03"), async ({ t, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => {});
  await openDeck(t, two());
  await t.page.evaluate(() => { localStorage.removeItem("x"); return navigator.clipboard.writeText("Just some words"); });
  await t.slide.click(1000, 200);
  await t.nothingSaved("paste words", () => t.page.keyboard.press("Control+v"));
});

test("reopening shows what was saved", covers("ED-SAVE-02"), async ({ t }) => {
  await openDeck(t, two());
  await t.edit("move", () => move(t, BLUE, [650, 330]));
  await openEditor(t, t.deckId);
  await t.shot("after reload");
});
