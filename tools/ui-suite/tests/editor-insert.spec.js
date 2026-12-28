import { covers, expect, test } from "../lib/harness";
import { at, rect, slide } from "../lib/decks";
import { btn, openDeck } from "../lib/editor";

test.use({ server: { name: "editor-insert" } });
const EMPTY = () => slide("empty", []);
const panel = async (t, name) => { await btn(t, name).click(); await t.quiet(); };
const add = (t, name) => t.page.getByRole("button", { name: `Add ${name}`, exact: true }).first();

test("texts", covers("ED-INS-02"), async ({ t }) => {
  await openDeck(t, [EMPTY()]);
  await panel(t, "Texts");
  for (const n of ["a heading", "a subheading", "a body text", "a bullet point", "Equation", "Quadratic", "Summation", "Quote", "Integral", "Matrix", "Order List", "List Item"]) {
    await t.edit(n, () => add(t, n).click(), { shot: true });
    await t.edit(`remove ${n}`, () => btn(t, "Undo").click());
  }
});

test("tables", covers("ED-INS-05", "ED-TAB-06"), async ({ t }) => {
  await openDeck(t, [EMPTY()]);
  await panel(t, "Tables");
  for (const n of ["Simple Table", "Comparison Table", "Project Tracker", "Metrics Table"]) {
    await t.edit(n, () => add(t, n).click(), { shot: true });
    await t.edit(`remove ${n}`, () => btn(t, "Undo").click());
  }
});

test("images", covers("ED-INS-06"), async ({ t }) => {
  await openDeck(t, [EMPTY()]);
  await panel(t, "Images");
  const names = ["Square Frame", "Rounded Frame", "Circle Frame", "Pentagon Frame", "Polaroid Frame", "Torn Paper Frame", "Film Strip", "Petal Collage",
    "Clover Frame", "Circle Triptych", "Starburst Frame", "Three Image Strip", "Postage Frame", "Torn Bottom Frame", "Image Collage", "Vertical Stack",
    "Full Image", "Image Grid", "Two Images", "Corner Frame", "Image + Text", "Image + Caption"];
  for (const n of names) {
    await t.edit(n, () => add(t, n).click(), { shot: ["Film Strip", "Petal Collage", "Starburst Frame", "Torn Bottom Frame", "Corner Frame", "Image + Caption"].includes(n) });
    await t.edit(`remove ${n}`, () => btn(t, "Undo").click());
  }
});

const SHAPES = {
  "Basic Shapes": ["Rectangle", "Rounded Rect", "Capsule", "Circle", "Ellipse", "Triangle", "Right Triangle", "Diamond", "Parallelogram", "Trapezoid", "Pentagon", "Hexagon", "Octagon", "Teardrop"],
  "Lines & Arrows": ["Line", "Arrow", "Double Arrow", "Stealth Arrow", "Filled Arrow", "Filled Double", "Circle + Arrow", "Square + Arrow", "Diamond + Arrow"],
  "Block Arrows": ["Right Arrow", "Left Arrow", "Up Arrow", "Down Arrow", "Left–Right Arrow", "Up–Down Arrow", "Chevron", "Notched Arrow", "Bent Arrow", "Four-Way Arrow"],
  Symbols: ["Plus", "Cross", "Lightning", "Home", "Speech Bubble", "Cloud", "Heart", "Star", "Bookmark", "Shield", "Flag", "Moon", "Sun", "Play"],
};
for (const [group, names] of Object.entries(SHAPES)) test(`shapes: ${group}`, covers("ED-INS-07"), async ({ t }) => {
  await openDeck(t, [EMPTY()]);
  await panel(t, "Shapes");
  await expect(btn(t, group)).toBeVisible();
  for (const n of names) {
    await t.edit(n, () => add(t, n).click());
  }
  await t.shot("last one on top");
});

test("search in the shapes panel", covers("ED-INS-07"), async ({ t }) => {
  await openDeck(t, [EMPTY()]);
  await panel(t, "Shapes");
  await t.shot("panel", { of: "page" });
  const search = t.page.getByRole("searchbox", { name: "Search elements" });
  await search.fill("heart");
  await expect(add(t, "Heart")).toBeVisible();
  await expect(add(t, "Rectangle")).toHaveCount(0);
  await search.fill("nothing-like-this");
  await expect(t.page.getByRole("button", { name: /^Add (?!Slides)/ })).toHaveCount(0);
  await search.fill("");
  await expect(add(t, "Rectangle")).toBeVisible();
});

test("an insertion lands on the visible slide and can be undone", covers("ED-INS-07", "ED-UNDO-02", "ED-PAGE-09"), async ({ t }) => {
  await openDeck(t, [slide("a", [rect("r", at(100, 100, 100, 100), "E11D48")]), EMPTY()]);
  await t.page.keyboard.press("ArrowRight");
  await panel(t, "Shapes");
  await t.edit("star on slide 2", () => add(t, "Star").click());
  await t.edit("undo", () => btn(t, "Undo").click());
  await btn(t, "Close tools panel").click();
  await expect(add(t, "Star")).toBeHidden();
});

test("blocks of the deck's template", covers("ED-INS-01"), async ({ t }) => {
  await openDeck(t, [{ ...EMPTY(), layout_group: "verdant" }]);
  await panel(t, "Blocks");
  const items = t.page.getByRole("button", { name: /^Insert / });
  await expect(items.first()).toBeVisible();
  const search = t.page.getByRole("searchbox", { name: "Search blocks" });
  t.record("blocks", [...new Set(await items.evaluateAll((a) => a.map((e) => e.getAttribute("aria-label"))))].sort());
  await search.fill("title");
  t.record("found with title", [...new Set(await items.evaluateAll((a) => a.map((e) => e.getAttribute("aria-label"))))].sort());
  await t.edit("insert the first block found", () => items.first().click(), { shot: true });
  await search.fill("nothing-like-this");
  await expect(items).toHaveCount(0);
});

test("blocks of a deck without a template", covers("ED-INS-01"), async ({ t }) => {
  await openDeck(t, [EMPTY()]);
  await panel(t, "Blocks");
  await expect(t.page.getByText("No blocks available")).toBeVisible();
});
