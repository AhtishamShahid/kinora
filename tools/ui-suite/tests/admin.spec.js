import { covers, expect, test } from "../lib/harness";
import { btn, until } from "../lib/editor";
import { lands, notices, pick, visit } from "../lib/pages";

test.use({ server: { name: "admin" } });
const users = (t) => t.api.get("/api/v1/admin/users").then((r) => r.users || r.items || r);
const clear = async (t) => {
  for (const u of await users(t)) if (u.role !== "admin") await t.api.call("DELETE", `/api/v1/admin/users/${u.id}`);
};
const user = (t, username) => t.api.post("/api/v1/admin/users", { username, password: "suite-password" });
const rows = (t) => t.page.getByRole("row").filter({ has: t.page.getByRole("cell") });
const table = async (t) => (await rows(t).allInnerTexts()).map((s) => s.replace(/\s+/g, " ").replace(/\b[A-Z][a-z]{2} \d+, \d{4}/g, "DATE").trim());

test("users: search, filter, refresh", covers("RT-06", "ADM-01", "ADM-02", "ADM-10", "ADM-11"), async ({ t }) => {
  await clear(t);
  await user(t, "alice");
  await user(t, "bob");
  await visit(t, "/admin");
  await expect(rows(t)).toHaveCount(3);
  await t.shot("users", { of: "page", allow: 0.02, mask: [t.page.getByText(/20\d\d/)] });
  const search = t.page.getByRole("searchbox", { name: "Search users" });
  await search.fill("ali");
  await expect(rows(t)).toHaveCount(1);
  await search.fill("nobody");
  await expect(rows(t)).toHaveCount(0);
  await t.shot("nobody", { of: "page" });
  await search.fill("");
  const role = t.page.getByRole("combobox", { name: /Filter users by role/ });
  await role.focus();
  await t.page.keyboard.press("Enter");
  t.record("roles", await t.page.getByRole("option").allInnerTexts());
  await t.page.getByRole("option", { name: /^Admin/ }).click();
  await expect(rows(t)).toHaveCount(1);
  await user(t, "carol");
  await pick(t, role, /^All/);
  await btn(t, "Refresh accounts").click();
  await expect(rows(t)).toHaveCount(4);
});

test("add, reset the password, delete", covers("ADM-03", "ADM-04", "ADM-05"), async ({ t }) => {
  await clear(t);
  await visit(t, "/admin");
  await btn(t, "Add user").click();
  const form = t.page.getByRole("region", { name: "Add a user" });
  await form.getByLabel("Username").fill("dora");
  await form.getByLabel("Password", { exact: true }).fill("short");
  await btn(t, "Show password").click();
  await btn(t, "Create user").click();
  await t.quiet();
  t.record("short password", { users: (await users(t)).length });
  await form.getByLabel("Password", { exact: true }).fill("suite-password");
  await t.step("create", async () => { await btn(t, "Create user").click(); await expect.poll(async () => (await users(t)).length).toBe(2); });
  await expect(rows(t)).toHaveCount(2);
  const act = async (item) => { await btn(t, "Actions for dora").click(); await t.page.getByRole("menuitem", { name: item }).click(); };
  await act("Reset password");
  const d = t.page.getByRole("dialog").or(t.page.getByRole("alertdialog")).last();
  await d.getByLabel(/New password/).first().fill("another-password");
  await t.step("reset", async () => { await d.getByRole("button", { name: /Reset|Save|Update/ }).last().click(); await expect(d).toBeHidden(); });
  await act("Delete user");
  await expect(d).toContainText("Delete dora?");
  await d.getByRole("button", { name: "Cancel" }).click();
  await act("Delete user");
  await t.step("delete", async () => { await d.getByRole("button", { name: /Delete/ }).last().click(); await expect.poll(async () => (await users(t)).length).toBe(1); });
  await btn(t, "Actions for admin").click().catch(() => {});
  t.record("the administrator's own row", await table(t));
});

test("API keys", covers("ADM-01", "ADM-06", "ADM-07", "ADM-08", "ADM-09", "ADM-10"), async ({ t, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => {});
  await clear(t);
  await user(t, "erin");
  await visit(t, "/admin");
  await t.page.getByRole("tab", { name: "API keys" }).click();
  await t.shot("none", { of: "page" });
  await btn(t, "Generate API key").first().click();
  await pick(t, t.page.getByRole("combobox", { name: /^API key user/ }), /erin/);
  await t.page.getByRole("textbox", { name: "API key label" }).fill("Suite key");
  const days = t.page.getByRole("combobox", { name: /^API key expiry/ });
  await expect(t.page.getByRole("option")).toHaveCount(0);
  await days.click();
  t.record("expiry", await t.page.getByRole("option").allInnerTexts());
  await t.page.getByRole("option").first().click();
  await t.step("generate", async () => { await btn(t, "Generate key").click(); await expect(t.page.getByRole("row", { name: /Suite key/ })).toBeVisible(); });
  const row = t.page.getByRole("row", { name: /Suite key/ });
  // The new key is shown at once.
  await row.getByRole("button", { name: /^Hide/ }).click();
  await t.step("show", async () => { await row.getByRole("button", { name: /^Show/ }).click(); await expect(row.getByRole("button", { name: /^Hide/ })).toBeVisible(); });
  await t.step("copy", async () => { await row.getByRole("button", { name: /^Copy/ }).click(); await until(t, notices(t).first(), "the notice"); });
  await t.page.getByRole("searchbox", { name: "Search API keys" }).fill("other");
  await expect(row).toHaveCount(0);
  await t.page.getByRole("searchbox", { name: "Search API keys" }).fill("");
  await pick(t, t.page.getByRole("combobox", { name: /Filter API keys by user/ }), /admin/);
  await expect(row).toHaveCount(0);
  await pick(t, t.page.getByRole("combobox", { name: /Filter API keys by user/ }), /^All/);
  await btn(t, "Refresh API keys").click();
  await t.step("revoke", async () => {
    await btn(t, "Actions for API key Suite key").click();
    await t.page.getByRole("menuitem", { name: "Revoke key" }).click();
    const d = t.page.getByRole("dialog").or(t.page.getByRole("alertdialog")).last();
    await d.getByRole("button", { name: /Revoke|Delete/ }).last().click();
    await expect(d).toBeHidden();
  });
  await expect(row).toHaveCount(0);
});

test("the list cannot be loaded", covers("ADM-10"), async ({ t }) => {
  await t.page.route(/\/admin\/users/, (r) => r.fulfill({ status: 500, contentType: "application/json", body: '{"detail":"broken"}' }));
  await visit(t, "/admin");
  await t.shot("error", { of: "page" });
});

test("an ordinary user", covers("RT-06", "SET-16", "RT-01", "AUTH-07"), async ({ t, context }) => {
  await clear(t);
  await user(t, "frank");
  await context.clearCookies();
  await t.page.goto(`${t.stack.base}/`);
  await t.skipTime(3500);
  await until(t, t.page.getByRole("textbox", { name: "Username" }), "the sign-in form");
  await t.page.getByRole("textbox", { name: "Username" }).fill("frank");
  await t.page.getByLabel("Password", { exact: true }).fill("suite-password");
  await t.step("sign in", async () => { await btn(t, "Sign in").click(); await lands(t, "/upload"); }, { reads: false });
  await visit(t, "/admin");
  await lands(t, "/dashboard");
  await visit(t, "/settings");
  await t.shot("settings", { of: "page" });
  await t.step("sign out", async () => { await btn(t, "Sign out").first().click(); await until(t, t.page.getByRole("textbox", { name: "Username" }), "the sign-in form"); }, { reads: false });
  await lands(t, "/");
});
