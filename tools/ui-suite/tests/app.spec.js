import { covers, deviates, expect, test } from "../lib/harness";
import { makeDeck, slide, THREE_BOXES, TITLED } from "../lib/decks";
import { Api } from "../lib/stack";
import { btn, openDeck, until } from "../lib/editor";
import { lands, notices, visit } from "../lib/pages";

test.use({ server: { name: "app" } });
const json = (status, body) => ({ status, contentType: "application/json", body: JSON.stringify(body) });

test("decks of version 1 can only be deleted", covers("DASH-08"), async ({ t }) => {
  const old = [1, 2].map((n) => ({ id: `00000000-0000-4000-8000-00000000000${n}`, title: `Old deck ${n}`, version: "v1-standard", created_at: "2025-01-02T03:04:05Z", updated_at: "2025-01-02T03:04:05Z", slides: [] }));
  await t.page.route(/\/presentation\/all\?.*v1-standard/, (r) => r.fulfill(json(200, old)));
  const deleted = [];
  await t.page.route(/\/presentation\/00000000-/, (r) => { deleted.push(r.request().method()); return r.fulfill(json(200, { success: true })); });
  await visit(t, "/dashboard");
  const table = t.page.getByRole("region", { name: /.+/ }).filter({ hasText: "Old deck 1" }).last();
  await expect(table).toBeVisible();
  await t.shot("table", { of: table, own: "own-brand" });
  t.record("text", (await table.innerText()).split(/\n+/));
  t.record("links", await table.getByRole("link").evaluateAll((a) => a.map((e) => e.href)));
  await table.getByRole("button").first().click();
  const d = t.page.getByRole("dialog").or(t.page.getByRole("alertdialog")).last();
  await expect(d).toBeVisible();
  await t.step("delete all", async () => { await d.getByRole("button", { name: /Delete/ }).last().click(); await expect(t.page.getByText("Old deck 1")).toHaveCount(0); });
  expect(deleted).toEqual(["DELETE", "DELETE"]);
});

test("the server cannot be reached", covers("APP-02"), async ({ t }) => {
  let checks = deviates("session-checked-in-page") ? 1 : 0;
  await t.page.route(/\/api\/v1\//, (r) => (/auth\/status/.test(r.request().url()) && checks-- > 0 ? r.fallback() : r.abort()));
  await t.page.goto(`${t.stack.base}/upload`);
  await until(t, notices(t).filter({ hasText: "Cannot reach backend" }).first(), "the notice");
});

test("a lost ChatGPT session leads to the settings", covers("APP-09", "ED-STR-04"), async ({ t }) => {
  await visit(t, "/upload");
  await t.page.route(/\/presentation\/create$/, (r) => r.fulfill(json(401, { detail: "CHATGPT_AUTH_REQUIRED: Sign in to ChatGPT again" })));
  await t.page.getByRole("textbox", { name: "Presentation brief" }).fill("Tea");
  await btn(t, "Generate presentation").click();
  await until(t, t.page.getByText("Sign in to ChatGPT again").first(), "the notice");
  await lands(t, "/settings");
});

test("an administrator without a provider is sent to the set-up", covers("APP-03", "APP-04", "APP-06"), async ({ t }) => {
  await t.page.route(/\/api\/user-config/, async (r) => {
    const res = await r.fetch(), c = await res.json();
    return r.fulfill({ response: res, json: { ...c, LLM: "" } });
  });
  await t.page.goto(`${t.stack.base}/dashboard`);
  await until(t, t.page.getByRole("heading", { name: "Text Generation Settings" }), "the set-up");
  await lands(t, "/");
});

test("texts take the template's colours and fonts", covers("ED-THM-01", "ED-THM-02"), async ({ t }) => {
  await openDeck(t, [{ ...slide("empty", []), layout_group: "verdant" }]);
  await btn(t, "Texts").click();
  await t.edit("title", () => btn(t, "Add a heading").first().click(), { shot: true });
});

test.describe("with a finger", () => {
  test.use({ hasTouch: true });
  test("tap selects, two taps edit", covers("ED-SEL-14"), async ({ t }) => {
    await openDeck(t, [THREE_BOXES(), TITLED("Two")]);
    const b = await t.slide.box(), k = b.width / 1280;
    const tap = (x, y) => t.page.touchscreen.tap(b.x + x * k, b.y + y * k);
    await tap(620, 260);
    await t.shot("after a tap", { of: "page", allow: 0.02 });
    await tap(1100, 660);
    await tap(620, 260);
    await tap(620, 260);
    await t.shot("after two taps", { of: "page", allow: 0.02 });
  });
});

test("a user of an instance without a provider is told so", covers("APP-05"), async ({ t, context }) => {
  await t.api.post("/api/v1/admin/users", { username: "gina", password: "suite-password" });
  const gina = await new Api(t.stack.api).login({ username: "gina", password: "suite-password" });
  await context.addCookies([{ name: "presenton_session", value: gina.token, domain: "127.0.0.1", path: "/" }]);
  await t.page.route(/\/api\/runtime-config/, (r) => r.fulfill(json(200, { configured: false, config: {} })));
  await t.page.goto(`${t.stack.base}/upload`);
  await until(t, notices(t).filter({ hasText: "Instance not configured" }).first(), "the notice");
});
