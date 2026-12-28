// Shared moves outside the editor.
import { expect } from "playwright/test";
import { ready } from "./editor";

/** Opens a page of the app and waits until the start-up splash is gone and requests are done. */
export async function visit(t, path) {
  await t.page.goto(t.stack.base + path);
  await ready(t);
  await t.quiet();
}
export const notices = (t) => t.page.getByRole("region", { name: /Notifications/ }).getByRole("listitem");
/** Chooses files in the browser's file dialog that `open` opens. */
export async function choose(t, open, files) {
  const chooser = t.page.waitForEvent("filechooser");
  await open();
  await (await chooser).setFiles(files);
}
/** A custom drop-down: opens it and takes an option. */
export async function pick(t, box, option) {
  await box.click();
  await t.page.getByRole("option", { name: option }).first().click();
}
export const path = (t) => { const u = new URL(t.page.url()); return u.pathname + (u.search ? `?${[...u.searchParams.keys()].sort().join("&")}` : ""); };
export async function lands(t, pathname) { await expect.poll(() => new URL(t.page.url()).pathname, { message: `the page is ${pathname}`, timeout: 20_000 }).toBe(pathname); }
/** Puts the template page's warning about the model away; it has a test of its own. */
export async function hideModelWarning(t) {
  const b = t.page.getByRole("button", { name: "Don't show again", exact: true });
  await b.click({ timeout: 3000 }).catch(() => {});
  await expect(notices(t)).toHaveCount(0);
}
