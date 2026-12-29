import { covers, deviates, expect, test } from "../lib/harness";
import { ADMIN } from "../lib/stack";
import { btn, until } from "../lib/editor";
import { lands, notices, pick, visit } from "../lib/pages";

test.use({ server: { name: "first-run", seed: false }, signedIn: false });
const name = (t) => t.page.getByRole("textbox", { name: "Username" });
const secret = (t) => t.page.getByLabel("Password", { exact: true });
const again = (t) => t.page.getByLabel("Confirm password", { exact: true });
const open = async (t) => { await t.page.goto(`${t.stack.base}/`); await t.skipTime(3500); await t.quiet(); };

// One walk from the empty instance to the first presentation; the steps depend on each other.
test("set up the account and the providers", covers("AUTH-02", "AUTH-03", "AUTH-04", "ONB-01", "ONB-04", "ONB-05", "ONB-06", "ONB-08", "ONB-09", "ONB-10", "ONB-11", "RT-01", "APP-03"), async ({ t }) => {
  test.setTimeout(120_000);
  await t.page.goto(`${t.stack.base}/dashboard`);
  await lands(t, "/");
  await open(t);
  await until(t, again(t), "the set-up form");
  await t.shot("set-up form", { of: "page" });
  const fill = async (u, p, c) => { await name(t).fill(u); await secret(t).fill(p); await again(t).fill(c); };
  // The browser itself refuses what is too short.
  const refused = async (step, u, p, c) => {
    await fill(u, p, c);
    await t.step(step, () => btn(t, "Create account").click());
    await expect(btn(t, "Create account")).toBeVisible();
  };
  const tell = async (step, u, p, c) => {
    await fill(u, p, c);
    await btn(t, "Create account").click();
    await until(t, notices(t).first(), "a notice");
    t.record(step, await notices(t).first().innerText());
    await t.skipTime(8000);
    await expect(notices(t)).toHaveCount(0);
  };
  await refused("short name", "ab", "long-enough", "long-enough");
  await refused("short password", ADMIN.username, "short", "short");
  await name(t).fill("ad min");
  await expect(name(t)).toHaveValue("admin");
  await tell("no match", ADMIN.username, ADMIN.password, `${ADMIN.password}x`);
  await again(t).fill(ADMIN.password);
  await t.step("create", async () => { await btn(t, "Create account").click(); await until(t, btn(t, "Sign in"), "the sign-in form"); }, { reads: false });
  await name(t).fill(ADMIN.username);
  await secret(t).fill(ADMIN.password);
  await t.step("sign in", async () => { await btn(t, "Sign in").click(); await until(t, t.page.getByRole("heading", { name: "Text Generation Settings" }), "the first step"); }, { reads: false });
  await t.shot("providers", { of: "page", own: "no-cloud-account" });

  await t.step("continue with nothing", async () => { await btn(t, "Continue to image provider").click(); await until(t, notices(t).first(), "a notice"); });
  t.record("nothing chosen", await notices(t).first().innerText());
  const panel = t.page.getByRole("tabpanel");
  await t.page.getByRole("tab", { name: "Local" }).click();
  t.record("local providers", await panel.getByRole("button").allInnerTexts());
  await panel.getByRole("button", { name: /LM Studio/ }).click();
  await expect(t.page.getByRole("textbox").first()).toBeVisible();
  t.record("LM Studio asks for", await t.page.getByRole("textbox").evaluateAll((a) => a.map((e) => e.placeholder)));
  await t.page.getByRole("tab", { name: "AI Providers" }).click();
  await t.page.getByRole("combobox").first().click();
  t.record("AI providers", (await t.page.getByRole("option").allInnerTexts()).map((x) => x.split("\n")[0]));
  await t.page.getByRole("option", { name: /^Custom/ }).click();
  await t.page.getByRole("textbox").nth(0).fill("suite-key");
  await t.page.getByRole("textbox").nth(1).fill(`${t.stack.mock}/v1`);
  await t.step("models", async () => { await btn(t, "Validate & Load Models").click(); await until(t, t.page.getByRole("combobox").nth(1), "the models"); });
  await pick(t, t.page.getByRole("combobox").nth(1), /mock-model/);
  await btn(t, "Continue to image provider").click();
  await until(t, t.page.getByRole("heading", { name: "Image Generation Settings" }), "the image step");
  await t.shot("images", { of: "page", own: "no-cloud-account" });
  await btn(t, "1 Text Provider").click();
  await expect(t.page.getByRole("heading", { name: "Text Generation Settings" })).toBeVisible();
  await btn(t, "Continue to image provider").click();
  await until(t, t.page.getByRole("switch").first(), "the image step");
  await t.page.getByRole("switch").first().click();
  await btn(t, "Disable image generation & Continue").click();
  await until(t, t.page.getByRole("heading", { name: "Web Search Settings" }), "the web search step");
  await t.shot("web search", { of: "page" });
  await t.step("finish", async () => { await btn(t, "Disable web search & Finish").click(); await until(t, t.page.getByRole("heading", { name: "Welcome on board!" }), "the last step"); });
  await expect(t.page.getByText("Usage analytics")).toHaveCount(deviates("no-telemetry-switch") ? 0 : 1);
  await t.page.getByRole("button", { name: /Go to your dashboard/ }).click();
  await lands(t, "/dashboard");
  await visit(t, "/upload");
  await lands(t, "/upload");
});
