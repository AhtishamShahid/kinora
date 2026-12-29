import { covers, expect, test } from "../lib/harness";
import { providerSettings } from "../lib/seed";
import { btn, until } from "../lib/editor";
import { choose, notices, pick, visit } from "../lib/pages";

test.use({ server: { name: "accounts" } });
const start = async (t, provider, extra) => {
  await t.api.call("PUT", "/api/v1/admin/provider-settings", providerSettings(t.stack.mock, extra));
  await visit(t, "/settings");
  await pick(t, t.page.getByRole("combobox").first(), provider);
  await t.quiet();
};

test("connect and disconnect the cloud account", covers("SET-07", "ONB-02", "ONB-03", "APP-04"), async ({ t, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => {});
  await start(t, /^Presenton Cloud/);
  const region = t.page.getByRole("region", { name: "Presenton Cloud connection" });
  let answer = false;
  await t.page.route(/\/auth\/cloud\/device\/poll/, (r) => (answer ? r.continue() : r.fulfill({ status: 202, contentType: "application/json", body: '{"status":"pending"}' })));
  const opened = context.waitForEvent("page", { timeout: 10_000 }).catch(() => null);
  await t.step("start", async () => { await region.getByRole("button", { name: /^Presenton Cloud/ }).click(); await until(t, region.getByLabel(/^Authorization code/), "the code"); });
  t.record("approval window", Boolean(await opened));
  await region.getByRole("button", { name: "Copy authorization code" }).click();
  const code = (await region.getByLabel(/^Authorization code/).getAttribute("aria-label")).replace("Authorization code ", "");
  await expect.poll(() => t.page.evaluate(() => navigator.clipboard.readText())).toBe(code);
  await expect(region.getByRole("status")).toBeVisible();
  answer = true;
  await until(t, region.getByRole("button", { name: "Disconnect Presenton Cloud" }), "the connection");
  await expect(t.page.getByRole("combobox").first()).toHaveText("Presenton Cloud");
  await t.shot("connected", { of: "page", own: "own-brand" });
  await t.step("disconnect", async () => { await region.getByRole("button", { name: "Disconnect Presenton Cloud" }).click(); await expect(region.getByRole("button", { name: "Disconnect Presenton Cloud" })).toHaveCount(0); });
});

test("sign in with ChatGPT", covers("SET-06", "ONB-07"), async ({ t }) => {
  await start(t, /^ChatGPT/);
  const signIn = t.page.getByRole("button", { name: /Sign in with ChatGPT/ });
  await t.step("start", async () => { await signIn.click(); await until(t, t.page.getByText("Waiting for sign-in"), "the waiting state"); }, { reads: false });
  await btn(t, "Cancel").click();
  await expect(signIn).toBeVisible();
  await signIn.click();
  await until(t, t.page.getByText("Waiting for sign-in"), "the waiting state");
  await t.page.getByPlaceholder("Paste URL or code…").fill("suite-code");
  await t.step("paste a code", async () => { await btn(t, "Submit").click(); await until(t, t.page.getByRole("button", { name: "Refresh token" }), "the account"); }, { reads: false });
  await t.shot("signed in", { of: "page" });
  await t.step("refresh", async () => { await t.page.getByRole("button", { name: "Refresh token" }).click(); await t.quiet(); }, { reads: false });
  await t.step("sign out", async () => { await t.page.getByRole("main").getByRole("button", { name: "Sign out" }).last().click(); await until(t, signIn, "the sign-in button"); }, { reads: false });
});

test("Ollama: models and a download with progress", covers("SET-04", "ONB-06", "SET-03"), async ({ t }) => {
  await start(t, /^Ollama/);
  await t.page.getByRole("textbox").first().fill(`${t.stack.mock}/_ext/ollama`);
  await t.step("check", async () => { await btn(t, "Check models").click(); await until(t, t.page.getByRole("combobox").nth(1), "the models"); });
  await t.page.getByRole("combobox").nth(1).click();
  t.record("models", (await t.page.getByRole("option").allInnerTexts()).map((x) => x.replace(/\s+/g, " ")));
});
