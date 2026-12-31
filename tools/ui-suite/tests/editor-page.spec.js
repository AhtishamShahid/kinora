import { covers, deviates, expect, test } from "../lib/harness";
import { at, rect, slide, TITLED } from "../lib/decks";
import { btn, openDeck, openEditor, ready } from "../lib/editor";

test.use({ server: { name: "editor-page" } });
const DECK = () => [TITLED("One", "2563EB", "These are the **notes** of slide one."), TITLED("Two", "16A34A"), TITLED("Three", "E11D48")];
const current = (t) => t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: /^\d+\b/ });
const shows = async (t, name) => { await t.quiet(); await t.shot(`shows ${name}`); };

test("one slide fitted to the space", covers("ED-PAGE-01", "ED-LIST-01"), async ({ t }) => {
  await openDeck(t, DECK());
  await expect(current(t)).toHaveCount(3);
  await t.shot("page", { of: "page" });
  for (const [w, h] of [[1920, 1080], [1300, 640]]) {
    const before = (await t.slide.box()).width;
    await t.page.setViewportSize({ width: w, height: h });
    // On a busy computer the slide stands still at its old size for a moment.
    await expect.poll(async () => (await t.slide.box()).width).not.toBe(before);
    const b = await t.slide.box();
    t.record(`${w}x${h}`, { width: Math.round(b.width), height: Math.round(b.height) });
  }
});

test("wheel and arrow keys", covers("ED-PAGE-02", "ED-PAGE-03"), async ({ t }) => {
  await openDeck(t, DECK());
  await t.page.keyboard.press("ArrowRight");
  await shows(t, "two after ArrowRight");
  await t.page.keyboard.press("ArrowDown");
  await shows(t, "three after ArrowDown");
  await t.page.keyboard.press("ArrowRight");
  await shows(t, "three at the end");
  await t.page.keyboard.press("ArrowUp");
  await t.page.keyboard.press("ArrowLeft");
  await shows(t, "one again");
  await t.slide.hover(640, 360);
  await t.page.mouse.wheel(0, 400);
  await t.skipTime(1000);
  await shows(t, "two after the wheel");
  await t.page.mouse.wheel(0, -400);
  await t.skipTime(1000);
  await shows(t, "one after the wheel");
});

test("title in place", covers("ED-PAGE-04"), async ({ t }) => {
  const id = await openDeck(t, DECK(), { title: "First title" });
  const edit = async (text, key) => {
    await btn(t, "First title").or(t.page.getByRole("heading", { level: 2 }).first()).first().click();
    const input = t.page.getByRole("textbox").first();
    await input.fill(text);
    if (key) await input.press(key); else await input.blur();
  };
  // Leaving the field first: upstream ignores the first blur after an Enter or Escape.
  await t.edit("blur saves", () => edit("Second **bold** title"));
  await expect(t.page.getByRole("heading", { level: 2 }).first()).toHaveText("Second bold title");
  await t.nothingSaved("Escape cancels", () => edit("Dropped", "Escape"));
  await expect(t.page.getByRole("heading", { level: 2 }).first()).toHaveText("Second bold title");
  await t.edit("Enter saves", () => edit("Third title", "Enter"));
  if (deviates("title-saved-after-enter")) {
    await t.quiet();
    for (const [key, text] of [["Enter", "Fourth title"], ["Escape", "Fifth title"]]) {
      await edit("Between", key);
      await edit(text);
      await expect(t.page.getByRole("heading", { level: 2 }).first()).toHaveText(text);
      await expect.poll(async () => { await t.skipTime(); return (await t.api.get(`/api/v1/ppt/presentation/${id}`)).title; }).toBe(text);
    }
  }
});

test("the logo leads to the dashboard", covers("ED-PAGE-05"), async ({ t }) => {
  await openDeck(t, DECK());
  await t.page.mouse.click(36, 39);
  await t.page.waitForURL(/\/dashboard|\/upload/);
  expect(new URL(t.page.url()).pathname).toBe("/dashboard");
});

test("a deck that does not exist", covers("ED-PAGE-07"), async ({ t }) => {
  await t.page.goto(`${t.stack.base}/presentation?id=00000000-0000-4000-8000-000000000000`);
  await ready(t);
  await expect(t.page.getByRole("button", { name: /Refresh|Retry/ })).toBeVisible();
  await t.shot("error screen", { of: "page" });
  await t.page.getByRole("button", { name: /Go to Upload/i }).or(t.page.getByRole("link", { name: /Go to Upload/i })).click();
  await t.page.waitForURL(/\/upload/);
});

test("an empty deck gets a blank slide", covers("ED-PAGE-08"), async ({ t }) => {
  const { id } = await t.api.post("/api/v1/ppt/presentation/create/blank", {});
  await openEditor(t, id);
  await expect(current(t)).toHaveCount(1);
  await t.shot("page", { of: "page" });
});

test("the tools panel closes; on narrow windows the assistant is a drawer", covers("ED-PAGE-09"), async ({ t }) => {
  await openDeck(t, DECK());
  await btn(t, "AI").click();
  await expect(t.page.getByRole("textbox", { name: /Ask anything/ }).or(t.page.getByPlaceholder(/Ask anything/)).first()).toBeVisible();
  await btn(t, "Close tools panel").click();
  await expect(t.page.getByPlaceholder(/Ask anything/).first()).toBeHidden();
  await t.page.setViewportSize({ width: 1000, height: 800 });
  await t.slide.box(300);
  await t.shot("narrow", { of: "page" });
});

test("speaker notes are shown where they exist", covers("ED-PAGE-10"), async ({ t }) => {
  await openDeck(t, DECK());
  await btn(t, "Speaker notes").click();
  await expect(t.page.getByText(/These are the/).last()).toBeVisible();
  await t.shot("notes", { of: "page" });
  await t.page.keyboard.press("Escape");
  await t.slide.click(1200, 40);
  await t.page.keyboard.press("ArrowRight");
  await expect(btn(t, "Speaker notes")).toHaveCount(0);
});

test("shortcuts dialog", covers("ED-KEY-04", "ED-KEY-05"), async ({ t }) => {
  await openDeck(t, DECK());
  const d = t.page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await t.page.keyboard.press("?");
  await expect(d).toBeVisible();
  t.record("Windows and Linux", (await d.innerText()).split(/\n+/));
  await d.getByRole("button", { name: "macOS" }).click();
  t.record("macOS", (await d.innerText()).split(/\n+/));
  await t.page.keyboard.press("ArrowRight");
  await t.page.keyboard.press("Escape");
  await expect(d).toBeHidden();
  await shows(t, "still slide one");
  await btn(t, "Keyboard shortcuts").click();
  await expect(d).toBeVisible();
});

test("arrow keys belong to the text field while typing", covers("ED-KEY-05"), async ({ t }) => {
  await openDeck(t, [slide("one", [rect("r", at(300, 200, 300, 200), "2563EB")]), TITLED("Two")]);
  await t.slide.click(450, 300);
  await btn(t, "Shape opacity").click();
  await btn(t, "AI").click();
  const box = t.page.getByPlaceholder(/Ask anything/).first();
  await box.fill("text ?");
  for (const k of ["ArrowLeft", "Delete", "Backspace", "?"]) await box.press(k);
  await expect(box).toHaveValue("text?");
  await shows(t, "the shape is still there");
});
