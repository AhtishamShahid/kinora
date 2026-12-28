import { covers, expect, test } from "../lib/harness";
import { btn, until } from "../lib/editor";
import { lands, pick, visit } from "../lib/pages";

test.use({ server: { name: "community" } });
const cards = (t) => t.page.getByRole("article");
const settle = async (t) => { await t.skipTime(800); await t.quiet(); };

test("cards and pages", covers("RT-04", "COM-01", "COM-05"), async ({ t }) => {
  await visit(t, "/community");
  await expect(cards(t)).toHaveCount(20);
  await t.shot("page", { of: "page", allow: 0.02 });
  await t.step("next page", async () => { await btn(t, "Next").click(); await expect(cards(t)).toHaveCount(5); });
  await expect(btn(t, "Next")).toBeDisabled();
  await expect(cards(t).first()).toContainText("Design 21");
  await btn(t, "Previous").click();
  await expect(cards(t)).toHaveCount(20);
});

test("search and sort", covers("COM-02", "COM-03", "COM-09"), async ({ t }) => {
  await visit(t, "/community");
  const search = t.page.getByRole("searchbox", { name: "Search community presentations" });
  await t.step("search", async () => { await search.fill("dark"); await settle(t); await expect(cards(t)).toHaveCount(1); });
  await t.step("no result", async () => { await search.fill("nothing"); await settle(t); await expect(cards(t)).toHaveCount(0); });
  await t.shot("no result", { of: "page" });
  await search.fill("");
  await settle(t);
  const sort = t.page.getByRole("combobox", { name: "Sort community presentations" });
  await sort.click();
  const names = await t.page.getByRole("option").allInnerTexts();
  t.record("orders", names);
  await t.page.keyboard.press("Escape");
  for (const n of names.slice(1)) await t.step(n, async () => { await pick(t, sort, n); await settle(t); });
});

test("filters", covers("COM-04", "COM-09"), async ({ t }) => {
  await visit(t, "/community");
  await btn(t, "Filters").click();
  const d = t.page.getByRole("dialog").last();
  await d.getByLabel("Created after").fill("2026-01-01");
  await d.getByRole("combobox").nth(0).click();
  t.record("choices", await t.page.getByRole("option").allInnerTexts());
  await t.page.getByRole("option").nth(2).click();
  await d.getByRole("spinbutton").nth(0).fill("50000");
  await t.step("apply", async () => { await d.getByRole("button", { name: "Apply" }).click(); await settle(t); await expect(cards(t)).toHaveCount(0); });
  await t.shot("nothing fits", { of: "page" });
});

test("preview with setup, prompt and references", covers("COM-06", "COM-07"), async ({ t, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => {});
  await visit(t, "/community");
  await t.step("open", async () => { await btn(t, "Preview Dark keynote").last().click(); await expect(t.page.getByRole("dialog", { name: "Dark keynote" }).getByText("Make a deck like Dark keynote")).toBeVisible(); });
  const d = t.page.getByRole("dialog").last();
  await t.quiet();
  await t.shot("preview", { of: "page", allow: 0.02 });
  await d.getByRole("button", { name: "Copy example prompt" }).click();
  await expect.poll(() => t.page.evaluate(() => navigator.clipboard.readText())).toBe("Make a deck like Dark keynote");
  await t.step("reference", async () => { await d.getByRole("button", { name: "Preview reference presentation 201" }).click(); await expect(t.page.getByRole("dialog", { name: "Design 02" })).toBeVisible(); });
  await t.page.getByRole("dialog").last().getByRole("button", { name: "Community preview" }).click();
  await expect(t.page.getByRole("dialog", { name: "Dark keynote" })).toBeVisible();
  await t.page.getByRole("button", { name: "Close preview" }).click();
  await expect(t.page.getByRole("dialog")).toHaveCount(0);
});

test("use a design, use a prompt", covers("COM-08", "UP-09", "UP-10"), async ({ t }) => {
  await visit(t, "/community");
  await cards(t).first().getByRole("button", { name: "Use", exact: true }).click();
  await lands(t, "/upload");
  await until(t, btn(t, "Generate presentation"), "the page");
  await t.quiet();
  t.record("query for a design", [...new URL(t.page.url()).searchParams]);
  await t.shot("design chosen", { of: "page", allow: 0.02 });
  await t.page.getByRole("textbox", { name: "Presentation brief" }).fill("Tea");
  await t.step("generate", async () => { await btn(t, "Generate presentation").click(); await lands(t, "/presentation"); }, { reads: false });
  await visit(t, "/community");
  await btn(t, "Choose how to use Dark keynote").click();
  const menu = t.page.getByRole("menuitem").or(t.page.getByRole("dialog").getByRole("button"));
  t.record("ways to use", await menu.allInnerTexts());
  await menu.filter({ hasText: /prompt/i }).first().click();
  await lands(t, "/upload");
  await until(t, btn(t, "Generate presentation"), "the page");
  await expect(t.page.getByRole("textbox", { name: "Presentation brief" })).toHaveValue("Make a deck like Dark keynote");
});

test("choose a design on the upload page", covers("UP-09"), async ({ t }) => {
  await visit(t, "/upload");
  await btn(t, "Smart").click();
  await t.quiet();
  const search = t.page.getByRole("searchbox", { name: /Search designs/ });
  await t.page.keyboard.press("Control+k");
  await expect(search).toBeFocused();
  await t.step("search", async () => { await search.fill("dark"); await settle(t); });
  await t.shot("found", { of: "page", allow: 0.02 });
  await t.page.getByRole("main").getByRole("button", { name: /^Use/ }).first().click();
  await t.quiet();
  await t.shot("chosen", { of: "page", allow: 0.02 });
});

test("the list cannot be loaded", covers("COM-09"), async ({ t }) => {
  await t.page.route(/\/community\/presentations/, (r) => r.fulfill({ status: 503, contentType: "application/json", body: '{"detail":"Community is resting"}' }));
  await visit(t, "/community");
  await expect(t.page.getByText("Community is resting").first()).toBeVisible();
  await t.shot("error", { of: "page" });
  await t.page.unroute(/\/community\/presentations/);
  await t.page.getByRole("button", { name: /Retry|Try again/i }).click();
  await expect(cards(t)).toHaveCount(20);
});
