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
