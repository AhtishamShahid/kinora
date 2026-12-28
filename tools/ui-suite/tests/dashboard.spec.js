import { covers, expect, test } from "../lib/harness";
import { makeDeck, makeSmartDeck, smartPage, TITLED } from "../lib/decks";
import { btn, until } from "../lib/editor";
import { lands, notices, path, visit } from "../lib/pages";

test.use({ server: { name: "dashboard" } });
/** Every test starts with the decks it makes itself. */
const clear = async (t) => { for (const d of await list(t)) await t.api.call("DELETE", `/api/v1/ppt/presentation/${d.id}`); };
const list = (t) => t.api.get("/api/v1/ppt/presentation/all?version=v2-standard");
const card = (t, title) => t.page.getByText(title, { exact: true }).last();
/** The card's menu button: the last button in the smallest box around title and button. */
const menu = async (t, title) => {
  const box = card(t, title).locator("xpath=ancestor::*[.//button][1]");
  await box.getByRole("button").last().click();
};

test("cards: preview, date, kind; grid and list", covers("RT-02", "DASH-01", "DASH-03", "DASH-04", "APP-07"), async ({ t }) => {
  await clear(t);
  await makeDeck(t.api, "Standard deck", [TITLED("One"), TITLED("Two")]);
  await makeSmartDeck(t.api, "Smart deck", [smartPage("Smart one")]);
  await visit(t, "/dashboard");
  await expect(card(t, "Standard deck")).toBeVisible();
  const mask = [t.page.getByText(/^\d+\/\d+\/\d{4}$/)];
  await t.shot("grid", { of: "page", mask, allow: 0.02 });
  await btn(t, "List view").click();
  await expect(btn(t, "List view")).toHaveAttribute("aria-pressed", "true");
  await t.shot("list", { of: "page", mask, allow: 0.02 });
  await visit(t, "/dashboard");
  t.record("view after reload", await btn(t, "List view").getAttribute("aria-pressed"));
  await btn(t, "Grid view").click();
  await t.page.getByRole("link", { name: "Create new presentation" }).click();
  await lands(t, "/upload");
});

test("open a deck of each kind", covers("DASH-05"), async ({ t }) => {
  await clear(t);
  await makeDeck(t.api, "Standard deck", [TITLED("One")]);
  await makeSmartDeck(t.api, "Smart deck", [smartPage("Smart one")]);
  for (const title of ["Standard deck", "Smart deck"]) {
    await visit(t, "/dashboard");
    await card(t, title).click();
    await lands(t, "/presentation");
    await until(t, btn(t, "Export"), "the editor");
    const q = new URL(t.page.url()).searchParams;
    t.record(title, Object.fromEntries([...q].filter(([k]) => k !== "id")));
  }
});

test("duplicate and delete", covers("DASH-06", "DASH-07"), async ({ t }) => {
  await clear(t);
  await makeDeck(t.api, "Original", [TITLED("One")]);
  await visit(t, "/dashboard");
  await t.step("duplicate", async () => { await menu(t, "Original"); await btn(t, "Duplicate").click(); await expect.poll(async () => (await list(t)).length).toBe(2); await until(t, notices(t).first(), "the notice"); });
  t.record("titles", (await list(t)).map((d) => d.title).sort());
  await visit(t, "/dashboard");
  await menu(t, "Original");
  await btn(t, "Delete").click();
  const d = t.page.getByRole("dialog", { name: "Delete presentation?" });
  await d.getByRole("button", { name: "Cancel" }).click();
  await expect(d).toBeHidden();
  await menu(t, "Original");
  await btn(t, "Delete").click();
  await t.step("delete", async () => { await d.getByRole("button", { name: "Delete" }).click(); await expect.poll(async () => (await list(t)).length).toBe(1); });
});

test("a blank presentation with and without a template", covers("DASH-02"), async ({ t }) => {
  await visit(t, "/dashboard");
  await btn(t, "Create blank presentation").click();
  await t.step("without", async () => { await t.page.getByRole("button", { name: /^Without a template/ }).click(); await lands(t, "/presentation"); await until(t, btn(t, "Export"), "the editor"); }, { reads: false });
  t.record("query without", path(t));
  await visit(t, "/dashboard");
  await btn(t, "Create blank presentation").click();
  await t.page.getByRole("button", { name: /^With a template/ }).click();
  await t.step("with", async () => { await btn(t, "Select Swift template").click(); await lands(t, "/presentation"); await until(t, btn(t, "Export"), "the editor"); }, { reads: false });
  await t.shot("blank from Swift", { allow: 0.02 });
});

test("empty and failing lists", covers("DASH-10"), async ({ t }) => {
  await clear(t);
  await visit(t, "/dashboard");
  await t.shot("empty", { of: "page" });
  await t.page.route(/\/presentation\/all/, (r) => r.fulfill({ status: 500, contentType: "application/json", body: '{"detail":"broken"}' }));
  await visit(t, "/dashboard");
  // Upstream shows a failure as an empty list.
  await t.shot("error", { of: "page" });
});

test("links to other places", covers("DASH-09", "APP-07"), async ({ t }) => {
  await visit(t, "/dashboard");
  t.record("links", (await t.page.getByRole("link").evaluateAll((a) => a.map((e) => e.getAttribute("href")))).sort());
  await t.page.getByRole("link", { name: "Templates" }).first().click();
  await lands(t, "/templates");
  await t.page.getByRole("link", { name: "Community" }).first().click();
  await lands(t, "/community");
  await t.page.getByRole("link", { name: "Settings" }).first().click();
  await lands(t, "/settings");
});

test("unknown page", covers("APP-10"), async ({ t }) => {
  const r = await t.page.goto(`${t.stack.base}/no-such-page`);
  t.record("status", r.status());
  await t.skipTime(3500);
  await expect(t.page.getByText(/404|not found|could not be found/i).first()).toBeVisible();
  await t.shot("page", { of: "page" });
});
