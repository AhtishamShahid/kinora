import { covers, expect, test } from "../lib/harness";
import { at, single, slide, text, TEXTS, words } from "../lib/decks";
import { btn, field, openDeck, openText, retype, setNumber, setValue, slider } from "../lib/editor";

test.use({ server: { name: "editor-text" } });
const HEAD = [300, 110], BODY = [200, 255], LIST = [790, 250], AWAY = [640, 600];

test("whole block: weight, style, colour", covers("ED-TEXT-05", "ED-TEXT-06", "ED-TEXT-07"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.slide.clickText(...BODY);
  await expect(btn(t, "Bold")).toHaveAttribute("aria-pressed", "false");
  await t.edit("bold", () => btn(t, "Bold").click());
  await expect(btn(t, "Bold")).toHaveAttribute("aria-pressed", "true");
  await t.edit("italic", () => btn(t, "Italic").click());
  await t.edit("underline", () => btn(t, "Underline").click());
  await t.edit("colour", () => setValue(field(t, "Text color"), "#e11d48"), { shot: true });
  await t.edit("not bold", () => btn(t, "Bold").click());
});

test("size: field, steps and limits", covers("ED-TEXT-04"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.slide.clickText(...BODY);
  await expect(field(t, "Font size")).toHaveValue("24");
  await t.edit("larger", () => btn(t, "Increase font size").click());
  await t.edit("smaller twice", async () => { await btn(t, "Decrease font size").click(); await btn(t, "Decrease font size").click(); });
  await t.edit("typed", () => setNumber(field(t, "Font size"), 36));
  await t.edit("arrow keys", async () => { await field(t, "Font size").press("ArrowUp"); await field(t, "Font size").press("ArrowUp"); await field(t, "Font size").press("Enter"); });
  await t.edit("too large", () => setNumber(field(t, "Font size"), 999));
  await t.edit("too small", () => setNumber(field(t, "Font size"), 1));
});

test("alignment cycles through four positions", covers("ED-TEXT-08"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.slide.clickText(...HEAD);
  for (const n of [1, 2, 3, 4]) await t.edit(`click ${n}`, () => btn(t, "Horizontal alignment").click(), { shot: n === 2 });
  await t.slide.clickText(...LIST);
  await expect(btn(t, "Alignment is unavailable for list text")).toBeDisabled();
});

test("opacity, letter spacing, line height", covers("ED-TEXT-10"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.slide.clickText(...BODY);
  await btn(t, "Settings").click();
  await t.edit("opacity", () => setValue(slider(t, "Opacity"), 0.4));
  await t.edit("letter spacing", () => setValue(slider(t, "Letter spacing"), 200));
  await t.edit("line height", () => setValue(slider(t, "Line height"), 1.8), { shot: true });
  for (const [name, min, max] of [["Letter spacing", "-200", "600"], ["Line height", "0.8", "2.2"], ["Opacity", "0", "1"]]) {
    await expect(slider(t, name)).toHaveAttribute("min", min);
    await expect(slider(t, name)).toHaveAttribute("max", max);
  }
});

test("font family with search", covers("ED-TEXT-03", "ED-THM-02"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.slide.clickText(...HEAD);
  await btn(t, "Font family").click();
  const list = t.page.getByRole("listbox", { name: "Font family" });
  await expect(list).toBeVisible();
  await list.getByRole("textbox", { name: "Search fonts" }).fill("zzz-no-such-font");
  await expect(list.getByRole("option")).toHaveCount(0);
  await list.getByRole("textbox", { name: "Search fonts" }).fill("oswal");
  await t.edit("choose Oswald", () => list.getByRole("option", { name: /Oswald/ }).first().click(), { shot: true });
  await expect(btn(t, "Font family")).toContainText("Oswald");
});

test("edit in place: type, commit, Escape", covers("ED-TEXT-01", "ED-TEXT-02", "ED-SEL-09", "ED-KEY-05"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  const type = (value) => retype(t, ...HEAD, value);
  // Upstream saves while typing, so Escape ends the editing but does not take the text back.
  await t.edit("Escape ends typing", async () => { await type("Never mind"); await t.page.keyboard.press("Escape"); }, { shot: true });
  await t.slide.click(...AWAY);
  await t.edit("a click outside commits", async () => { await type("Annual growth report"); await t.slide.click(...AWAY); }, { shot: true });
  await t.edit("Ctrl+Enter commits", async () => { await type("Half-year report"); await t.page.keyboard.press("Control+Enter"); });
  await t.slide.click(...AWAY);
  await t.edit("Backspace deletes characters, not the block", async () => {
    await openText(t, ...HEAD);
    await t.page.keyboard.press("End");
    for (let i = 0; i < 7; i++) await t.page.keyboard.press("Backspace");
    await t.slide.click(...AWAY);
  });
});

test("format a selected range", covers("ED-TEXT-06", "ED-TEXT-07"), async ({ t }) => {
  await openDeck(t, [slide("one", [words("line", at(100, 100, 900, 80), "Growth was strong in Asia", { font: { family: "Montserrat", size: 32, color: "101323" } })])]);
  await openText(t, 200, 125);
  const pick = async (from, n) => {
    await t.page.keyboard.press("Home");
    for (let i = 0; i < from; i++) await t.page.keyboard.press("ArrowRight");
    for (let i = 0; i < n; i++) await t.page.keyboard.press("Shift+ArrowRight");
  };
  await t.edit("bold, red and larger words", async () => {
    await pick(0, 6);
    await btn(t, "Bold").click();
    await pick(11, 6);
    await setValue(field(t, "Text color"), "#e11d48");
    await pick(21, 4);
    await btn(t, "Italic").click();
    await t.slide.click(...AWAY);
  }, { shot: true });
});

test("keyboard formatting while typing", covers("ED-TEXT-06"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.edit("bold on, type, bold off, type", async () => {
    await openText(t, ...BODY);
    await t.page.keyboard.press("Control+a");
    await t.page.keyboard.type("Plain ");
    await t.page.keyboard.press("Control+b");
    await t.page.keyboard.type("bold");
    await t.page.keyboard.press("Control+b");
    await t.page.keyboard.type(" plain again");
    await t.slide.click(...AWAY);
  }, { shot: true });
});

test("undo while typing stays in the text", covers("ED-TEXT-01", "ED-KEY-05"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.edit("type and undo", async () => {
    await openText(t, ...BODY);
    await t.page.keyboard.press("End");
    await t.page.keyboard.type("!!!");
    await t.page.keyboard.press("Control+z");
    await t.slide.click(...AWAY);
  });
});

test("several lines", covers("ED-TEXT-01"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.edit("Enter makes a new line", async () => {
    await openText(t, ...BODY);
    await t.page.keyboard.press("Control+a");
    await t.page.keyboard.type("First line");
    await t.page.keyboard.press("Enter");
    await t.page.keyboard.type("Second line");
    await t.slide.click(...AWAY);
  }, { shot: true });
});

test("lists: markers and new items", covers("ED-TEXT-09"), async ({ t }) => {
  await openDeck(t, [TEXTS()]);
  await t.slide.clickText(...LIST);
  for (const kind of ["Numbered list", "Bullet list"]) await t.edit(kind, async () => { await btn(t, "List marker").click(); await btn(t, kind).click(); }, { shot: true });
  await t.slide.click(...AWAY);
  await t.edit("Enter makes a new item", async () => {
    await openText(t, ...LIST);
    await t.page.keyboard.press("End");
    await t.page.keyboard.press("Enter");
    await t.page.keyboard.type("Another point");
    await t.slide.click(...AWAY);
  }, { shot: true });
  await t.slide.clickText(...LIST);
  await t.edit("no list", async () => { await btn(t, "List marker").click(); await btn(t, "No list").click(); }, { shot: true });
});

test("LaTeX inline", covers("ED-TEXT-11"), async ({ t }) => {
  await openDeck(t, [slide("one", [
    words("formula", at(100, 100, 900, 120), "Energy is E = mc^2 always", { font: { family: "Montserrat", size: 36, color: "101323" } }),
    single("mixed", at(100, 320, 1000, 140), text("mixed", at(0, 0, 1000, 140), "", { runs: [{ text: "Euler: " }, { type: "latex", latex: "e^{i\\pi} + 1 = 0", display_mode: false }, { text: " and more" }] })),
  ])]);
  await t.shot("formula in text");
  await openText(t, 200, 125);
  await t.edit("convert the selection", async () => {
    await t.page.keyboard.press("Home");
    for (let i = 0; i < 10; i++) await t.page.keyboard.press("ArrowRight");
    for (let i = 0; i < 8; i++) await t.page.keyboard.press("Shift+ArrowRight");
    await btn(t, "Convert selected text to LaTeX").click();
    await t.slide.click(...AWAY);
  }, { shot: true });
});

test("text shrinks to fit, Markdown becomes formatting", covers("ED-TEXT-12", "ED-TEXT-13"), async ({ t }) => {
  await openDeck(t, [slide("one", [
    words("long", at(100, 60, 380, 110), "A headline that is much too long for the small box it was given on this slide", { font: { family: "Montserrat", size: 40, color: "101323" } }),
    words("md", at(100, 260, 900, 60), "Growth was **strong** in *Asia* and __Europe__"),
  ])]);
  await t.shot("as opened");
  await t.edit("commit the Markdown text unchanged but for one word", async () => {
    await openText(t, 200, 275);
    await t.page.keyboard.press("End");
    await t.page.keyboard.type(" too");
    await t.slide.click(...AWAY);
  }, { shot: true });
});
