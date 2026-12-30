import { covers, deviates, expect, test } from "../lib/harness";
import { providerSettings } from "../lib/seed";
import { btn, setNumber, until } from "../lib/editor";
import { lands, notices, pick, visit } from "../lib/pages";

test.use({ server: { name: "settings" } });
const main = (t) => t.page.getByRole("main").or(t.page.locator("body")).last();
const part = (t, name) => t.page.getByRole("button", { name }).first().click();
const reset = (t) => t.api.call("PUT", "/api/v1/admin/provider-settings", providerSettings(t.stack.mock));
const saveIt = (t, name) => t.step(name, async () => { await btn(t, "Save Configuration").click(); await until(t, notices(t).first(), "a notice"); });
const shown = (t) => t.page.evaluate(() => [...document.querySelectorAll("input, textarea")]
  .filter((e) => e.getBoundingClientRect().width > 0 && e.type !== "file")
  .map((e) => [e.type, e.getAttribute("aria-label") || e.labels?.[0]?.innerText || "", e.placeholder].filter(Boolean).join(" · ")));
/** The fields that a provider asks for: labels, kinds and placeholders, once they stay the same for 300 ms. */
async function fields(t) {
  let last = await shown(t);
  for (let same = 0; same < 3;) {
    await new Promise((r) => setTimeout(r, 100));
    const now = await shown(t);
    same = `${now}` === `${last}` ? same + 1 : 0;
    last = now;
  }
  return last;
}

test("overview", covers("RT-05", "SET-14", "SET-13"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  await t.shot("text provider", { of: "page" });
  await part(t, /Image Provider/);
  await t.quiet();
  await t.shot("image provider", { of: "page" });
  await part(t, /Web Search Provider/);
  await t.quiet();
  await t.shot("web search", { of: "page" });
  await part(t, "Preferences");
  await t.shot("preferences", { of: "page", own: "no-telemetry-switch" });
});

test("fields of every text provider", covers("SET-01", "SET-02", "SET-04", "SET-06", "SET-07"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  const box = t.page.getByRole("combobox").first();
  await box.click();
  const names = (await t.page.getByRole("option").allInnerTexts()).map((s) => s.split("\n")[0].trim());
  await t.page.keyboard.press("Escape");
  expect(names).toHaveLength(deviates("no-cloud-account") ? 16 : 17);
  const got = {};
  for (const [i, n] of names.entries()) {
    await box.click();
    await t.page.getByRole("option").nth(i).click();
    await expect(t.page.getByRole("listbox").or(t.page.getByRole("dialog"))).toHaveCount(0);
    await t.quiet();
    got[n] = await fields(t);
  }
  t.record("fields", got);
});

test("fields of every image and web search provider", covers("SET-08", "SET-09", "SET-10"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  for (const [tab, label, count] of [[/Image Provider/, "image providers", 10], [/Web Search Provider/, "web search providers", 9]]) {
    await part(t, tab);
    if (count === 9) { const s = t.page.getByRole("switch", { name: /web search/i }); if ((await s.getAttribute("aria-checked")) !== "true") await s.click(); }
    const box = t.page.getByRole("combobox").first();
    await box.click();
    const names = (await t.page.getByRole("option").allInnerTexts()).map((s) => s.split("\n")[0].trim());
    await t.page.keyboard.press("Escape");
    expect(names).toHaveLength(count);
    const got = {};
    for (const [i, n] of names.entries()) {
      await box.click();
      await t.page.getByRole("option").nth(i).click();
      await expect(t.page.getByRole("listbox").or(t.page.getByRole("dialog"))).toHaveCount(0);
      await t.quiet();
      got[n] = { fields: await fields(t), choices: await t.page.getByRole("combobox").count() };
    }
    t.record(label, got);
  }
});

test("custom text provider: check, model, limits, save", covers("SET-02", "SET-03", "SET-05", "SET-14"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  await t.quiet(); // the page asks for the model's limits first
  await t.step("check models", async () => { await btn(t, "Check models").click(); await t.quiet(); await until(t, t.page.getByRole("combobox").nth(1), "the models"); });
  await t.page.getByRole("combobox").nth(1).click();
  t.record("models", await t.page.getByRole("option").allInnerTexts());
  await t.page.keyboard.press("Escape");
  await t.page.getByText("Advanced text-provider settings").click();
  await setNumber(t.page.getByRole("spinbutton", { name: /token limit/i }).or(t.page.getByPlaceholder("Enter a token limit")).first(), 4000);
  await saveIt(t, "save");
  t.record("notice", await notices(t).first().innerText());
  await visit(t, "/settings");
  await t.page.getByText("Advanced text-provider settings").click();
  await expect(t.page.getByRole("spinbutton").first()).toHaveValue("4000");
  await reset(t);
});

test("a key can be shown", covers("SET-02"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  await pick(t, t.page.getByRole("combobox").first(), /^OpenAI/);
  const key = t.page.locator("input[type=password]").first();
  await key.fill("sk-suite");
  await t.page.getByRole("button", { name: /show/i }).first().click();
  await expect(t.page.locator("input[type=password]")).toHaveCount(0);
});

test("saving without a key is refused", covers("SET-14"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  await pick(t, t.page.getByRole("combobox").first(), /^OpenAI/);
  const save = btn(t, "Save Configuration");
  const enabled = await save.isEnabled();
  if (enabled) await saveIt(t, "save");
  t.record("result", { enabled, notice: enabled ? await notices(t).first().innerText() : "" });
});

test("images and web search off and on; test search", covers("SET-08", "SET-09", "SET-10"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  await part(t, /Image Provider/);
  await t.step("test", async () => { await btn(t, "Test image search").click(); await t.quiet(); });
  await t.page.getByRole("switch", { name: "Enable image generation" }).click();
  await saveIt(t, "images off");
  await part(t, /Web Search Provider/);
  await t.page.getByRole("switch", { name: "Enable web search" }).click();
  await saveIt(t, "web search on");
  await reset(t);
});

test("preferences", covers("SET-11", "SET-12"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  await part(t, "Preferences");
  await t.step("language", async () => { await pick(t, t.page.getByRole("combobox", { name: "Language" }), "Deutsch"); await expect(t.page.locator("html")).toHaveAttribute("lang", "de"); }, { reads: false });
  const sharing = t.page.getByRole("switch", { name: /anonym|Nutzungsdaten/i });
  if (deviates("no-telemetry-switch")) await expect(sharing).toHaveCount(0);
});

test("an unfinished provider keeps one on the page; other changes are dropped", covers("SET-15"), async ({ t }) => {
  await reset(t);
  await visit(t, "/settings");
  await pick(t, t.page.getByRole("combobox").first(), /^Anthropic/);
  await t.page.getByRole("link", { name: "Dashboard" }).click();
  await until(t, notices(t).first(), "the notice");
  t.record("notice", await notices(t).first().innerText());
  await lands(t, "/settings");
  await reset(t);
  // Upstream guards against a missing model only.
  await visit(t, "/settings");
  await part(t, /Image Provider/);
  await t.page.getByRole("switch", { name: "Enable image generation" }).click();
  await t.page.getByRole("link", { name: "Dashboard" }).click();
  await lands(t, "/dashboard");
});
