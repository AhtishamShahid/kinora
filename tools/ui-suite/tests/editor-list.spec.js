import { covers, expect, test } from "../lib/harness";
import { TITLED } from "../lib/decks";
import { btn, frames, moveWithKeys, openDeck } from "../lib/editor";

test.use({ server: { name: "editor-list" } });
const DECK = () => [TITLED("One"), TITLED("Two", "16A34A"), TITLED("Three", "E11D48")];
const list = (t) => t.page.getByRole("complementary", { name: "Presentation slides" });
const thumb = (t, n) => list(t).getByRole("button", { name: new RegExp(`^${n}\\b`) });
const menu = async (t, item) => { await btn(t, "Slide actions").click(); await t.page.getByRole("menuitem", { name: item }).click(); };
const order = async (t) => (await t.saved()).slides.map((s) => s.ui.id);

test("add a blank slide after the current one", covers("ED-LIST-03", "ED-LIST-05"), async ({ t }) => {
  await openDeck(t, DECK());
  await t.edit("blank", () => btn(t, "Blank").click(), { shot: true });
  await expect(thumb(t, 4)).toBeVisible();
  await expect(t.page.getByRole("form", { name: "Create slide from prompt" })).toBeVisible();
  await expect(btn(t, "Create slide")).toBeDisabled();
});

test("choose a layout of the template", covers("ED-LIST-03"), async ({ t }) => {
  await openDeck(t, DECK().map((s) => ({ ...s, layout_group: "verdant" })));
  await btn(t, "Use Template").click();
  const d = t.page.getByRole("dialog", { name: "Choose Slide Layout" });
  const layouts = d.getByRole("button", { name: /^Add / });
  await expect(layouts.nth(5)).toBeVisible();
  await t.quiet();
  t.record("layouts", await layouts.evaluateAll((a) => a.map((e) => e.getAttribute("aria-label") || e.textContent)));
  await t.shot("picker", { of: "page", allow: 0.02 });
  await t.page.keyboard.press("Escape");
  await expect(d).toBeHidden();
  await list(t).getByRole("button", { name: "Add Slides" }).click();
  await t.edit("third layout", () => layouts.nth(2).click(), { shot: true });
});

test("a deck without a template offers the empty slide only", covers("ED-LIST-03"), async ({ t }) => {
  await openDeck(t, DECK());
  await btn(t, "Use Template").click();
  const d = t.page.getByRole("dialog", { name: "Choose Slide Layout" });
  await expect(d.getByText("Could not load layouts for this template.")).toBeVisible();
  await d.getByRole("button", { name: "Close layout picker" }).click();
  await expect(d).toBeHidden();
});

test("duplicate, move, delete", covers("ED-LIST-04", "ED-SAVE-02", "ED-UNDO-01"), async ({ t }) => {
  await openDeck(t, DECK());
  await t.edit("duplicate", () => menu(t, "Duplicate Slide"), { shot: true });
  await t.edit("move down", () => menu(t, "Move Down"));
  await t.edit("move up", () => menu(t, "Move Up"));
  await t.edit("delete", () => menu(t, "Delete Slide"));
  t.record("order", await order(t));
  await t.edit("undo the deletion", () => btn(t, "Undo").click());
  await t.edit("redo it", () => btn(t, "Redo").click());
});

test("the last slide becomes blank when deleted", covers("ED-LIST-04"), async ({ t }) => {
  await openDeck(t, [TITLED("Only")]);
  await btn(t, "Slide actions").click();
  for (const n of ["Move Up", "Move Down"]) await expect(t.page.getByRole("menuitem", { name: n })).toBeDisabled();
  await t.edit("delete", () => t.page.getByRole("menuitem", { name: "Delete Slide" }).click(), { shot: true });
});

test("reorder by dragging", covers("ED-LIST-02"), async ({ t }) => {
  await openDeck(t, DECK());
  await t.edit("third to the top", async () => {
    const a = await thumb(t, 3).boundingBox(), b = await thumb(t, 1).boundingBox();
    const m = t.page.mouse, x = a.x + a.width / 2;
    await m.move(x, a.y + a.height / 2);
    await m.down();
    for (let i = 1; i <= 12; i++) await m.move(x, a.y + a.height / 2 + ((b.y - 4 - a.y) * i) / 12);
    await frames(t);
    await m.up();
    await frames(t, 400);
  });
  t.record("order", await order(t));
});

test("reorder with the keyboard", covers("ED-LIST-02"), async ({ t }) => {
  await openDeck(t, DECK());
  await t.edit("first down by one", () => moveWithKeys(t, thumb(t, 1)));
  t.record("order", await order(t));
});

test("click a thumbnail; many slides", covers("ED-LIST-01", "ED-LIST-03"), async ({ t }) => {
  await openDeck(t, Array.from({ length: 50 }, (_, i) => TITLED(`Slide ${i + 1}`)));
  await thumb(t, 3).click();
  await t.shot("third slide");
  await thumb(t, 50).scrollIntoViewIfNeeded();
  await t.shot("end of the list", { of: list(t) });
  t.record("at the limit of 50", { blank: await btn(t, "Blank").isEnabled(), template: await btn(t, "Use Template").isEnabled() });
});
