import { covers, expect, test } from "../lib/harness";
import { ADMIN } from "../lib/stack";
import { btn, until } from "../lib/editor";
import { lands, notices, visit } from "../lib/pages";

test.use({ server: { name: "login" }, signedIn: false });
const name = (t) => t.page.getByRole("textbox", { name: "Username" });
const secret = (t) => t.page.getByLabel("Password", { exact: true });
const open = async (t, path = "/") => { await t.page.goto(t.stack.base + path); await t.skipTime(3500); await until(t, name(t), "the sign-in form"); await t.quiet(); };

test("sign in", covers("RT-01", "AUTH-01", "AUTH-03", "AUTH-04", "APP-01", "APP-03"), async ({ t }) => {
  await open(t);
  await t.shot("form", { of: "page" });
  await name(t).fill("ad");
  await secret(t).fill("123");
  await t.step("too short", async () => { await btn(t, "Sign in").click(); });
  await expect(btn(t, "Sign in")).toBeVisible();
  await name(t).fill(ADMIN.username);
  await secret(t).fill("wrong-password");
  await t.step("wrong password", async () => { await btn(t, "Sign in").click(); await until(t, t.page.getByText("The username or password is incorrect").first(), "the error"); });
  await t.shot("error", { of: "page" });
  await secret(t).fill(ADMIN.password);
  await t.step("signed in", async () => { await secret(t).press("Enter"); await lands(t, "/upload"); }, { reads: false });
});

test("signed out pages lead to the form", covers("RT-02", "RT-06", "RT-10", "AUTH-05"), async ({ t }) => {
  for (const p of ["/dashboard", "/admin", "/presentation?id=x"]) {
    await t.page.goto(t.stack.base + p);
    await t.skipTime(3500);
    await until(t, name(t), "the sign-in form");
    await lands(t, "/");
    await expect(notices(t).first()).toContainText("Unauthorized");
    await expect(t.page).not.toHaveURL(/reason/);
  }
});

test("language before signing in", covers("AUTH-06"), async ({ t }) => {
  await open(t);
  await t.page.getByRole("button", { name: /English/ }).click();
  await t.page.getByRole("menuitem", { name: "العربية" }).click();
  await expect(t.page.locator("html")).toHaveAttribute("dir", "rtl");
  await t.skipTime(3500);
  await t.quiet();
  await t.shot("Arabic", { of: "page" });
});

test("sign out", covers("SET-13", "AUTH-07"), async ({ t }) => {
  await open(t);
  await name(t).fill(ADMIN.username);
  await secret(t).fill(ADMIN.password);
  await secret(t).press("Enter");
  await lands(t, "/upload");
  await visit(t, "/settings");
  await btn(t, "Sign out").first().click();
  await t.step("sign out", async () => { await t.page.getByRole("button", { name: "Sign out" }).last().click(); await until(t, name(t), "the sign-in form"); }, { reads: false });
  await lands(t, "/");
});
