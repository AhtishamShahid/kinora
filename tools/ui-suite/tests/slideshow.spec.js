import { covers, expect, test } from "../lib/harness";
import { TITLED } from "../lib/decks";
import { btn, openDeck, ready } from "../lib/editor";

test.use({ server: { name: "slideshow" } });
const DECK = () => [TITLED("One", "2563EB", "First **note**"), TITLED("Two", "16A34A"), TITLED("Three", "E11D48", "Third note"), TITLED("Four", "F59E0B")];
const start = async (t) => { await openDeck(t, DECK()); await btn(t, "Present").click(); await expect(t.page.getByRole("application", { name: "Presentation" })).toBeVisible(); };
// The slide is also in the URL; the next key must not come before the page has caught up with that.
const at = async (t, n) => { await expect(t.page.getByText(`Slide ${n} of 4`)).toBeAttached(); await t.quiet(); };
const key = async (t, k, n) => { await t.page.keyboard.press(k); await at(t, n); };

test("keys", covers("ED-PRES-02"), async ({ t }) => {
  await start(t);
  await at(t, 1);
  for (const [k, n] of [["ArrowRight", 2], ["ArrowLeft", 1], ["Space", 2], ["PageDown", 3], ["PageUp", 2], ["End", 4], ["ArrowRight", 4], ["Home", 1], ["ArrowLeft", 1], ["ArrowDown", 2], ["ArrowUp", 1]]) await key(t, k, n);
});

test("the slide is in the URL; back works; reload stays", covers("ED-PRES-01", "ED-PRES-08"), async ({ t }) => {
  await start(t);
  await key(t, "ArrowRight", 2);
  await expect(t.page).toHaveURL(/mode=present/);
  const query = new URL(t.page.url()).searchParams;
  t.record("query on slide 2", Object.fromEntries([...query].filter(([k]) => k !== "id")));
  await t.shot("second slide", { of: "page" });
  await t.page.reload();
  await ready(t);
  await at(t, 2);
  await t.page.goBack();
  await expect(t.page.getByRole("application", { name: "Presentation" }).or(btn(t, "Export")).first()).toBeVisible();
  t.record("after going back", Object.fromEntries([...new URL(t.page.url()).searchParams].filter(([k]) => k !== "id")));
});

test("click near the edges", covers("ED-PRES-03"), async ({ t }) => {
  await start(t);
  await t.page.mouse.click(1400, 400); await at(t, 2);
  await t.page.mouse.click(1200, 400); await at(t, 3);
  await t.page.mouse.click(720, 400); await at(t, 3);
  await t.page.mouse.click(60, 400); await at(t, 2);
});

test("grid", covers("ED-PRES-05", "ED-PRES-07"), async ({ t }) => {
  await start(t);
  await t.page.keyboard.press("g");
  await expect(btn(t, "Back")).toBeVisible();
  await t.shot("grid", { of: "page" });
  await btn(t, "3").click();
  await at(t, 3);
  await t.page.keyboard.press("g");
  await expect(btn(t, "Back")).toBeVisible();
  await t.page.keyboard.press("Escape");
  await expect(btn(t, "Back")).toHaveCount(0);
  await at(t, 3);
});

test("speaker notes", covers("ED-PRES-06"), async ({ t }) => {
  await start(t);
  await t.page.keyboard.press("n");
  await expect(t.page.getByText(/First/)).toBeVisible();
  await t.shot("note", { of: "page" });
  await key(t, "ArrowRight", 2);
  await t.shot("no note", { of: "page" });
  await t.page.keyboard.press("n");
  await key(t, "ArrowRight", 3);
  await expect(t.page.getByText("Third note")).toHaveCount(0);
});

test("full screen; Escape leaves step by step", covers("ED-PRES-04", "ED-PRES-07"), async ({ t }) => {
  await start(t);
  const full = () => t.page.evaluate(() => Boolean(document.fullscreenElement));
  const was = await full();
  await t.page.keyboard.press("f");
  await expect.poll(full).toBe(!was);
  if (was) { await t.page.keyboard.press("f"); await expect.poll(full).toBe(true); }
  await t.page.keyboard.press("Escape");
  await expect.poll(full).toBe(false);
  await expect(t.page.getByRole("application", { name: "Presentation" })).toBeVisible();
  await t.page.keyboard.press("Escape");
  await expect(btn(t, "Export")).toBeVisible();
  await expect(t.page).not.toHaveURL(/mode=present/);
});

test("controls hide after two seconds and return with the mouse", covers("ED-PRES-08"), async ({ t }) => {
  await start(t);
  await t.page.mouse.move(700, 300);
  await expect(btn(t, "Next slide")).toBeVisible();
  await t.skipTime(2500);
  await t.shot("hidden", { of: "page" });
  await t.page.mouse.move(720, 320);
  await t.skipTime(300);
  await btn(t, "Next slide").click();
  await at(t, 2);
  await btn(t, "Previous slide").click();
  await at(t, 1);
  await btn(t, "Exit presentation").click();
  await expect(btn(t, "Export")).toBeVisible();
});
