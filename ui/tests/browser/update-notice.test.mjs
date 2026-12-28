/** The desktop app's notice of a new version. */
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { after, before, test } from "node:test";
import { serve } from "./serve.mjs";

const playwright = createRequire(process.env.PLAYWRIGHT_FROM ?? import.meta.url)("playwright");
const HOUR = 60 * 60_000;
let site, browser;
before(async () => { site = await serve(); browser = await playwright[process.env.BROWSER ?? "chromium"].launch(); });
after(async () => { await browser.close(); await site.close(); });

/** `answers`: what the app says, one after the other; "fails" for an error. */
async function open(answers) {
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.clock.install();
  await page.addInitScript((answers) => {
    window.asked = 0;
    window.opened = [];
    window.open = (url) => { window.opened.push(url); return null; };
    if (answers) window.electron = { newerVersion: async () => {
      const answer = answers[Math.min(window.asked++, answers.length - 1)];
      if (answer === "fails") throw new Error("offline");
      return answer;
    } };
  }, answers);
  await page.goto(`${site.origin}/dashboard`);
  await page.getByRole("complementary").first().waitFor();
  return { page, context, notice: page.getByText("Presenton 9.1.0 is available") };
}
const UPDATE = { version: "9.1.0", url: "https://example.com/releases/9.1.0" };

test("a newer version is offered once per start", async () => {
  const { page, context, notice } = await open([UPDATE]);
  await page.clock.runFor(60_000);
  assert.equal(await page.evaluate(() => window.asked), 0);
  await page.clock.runFor(61_000);
  await notice.waitFor();
  await page.clock.runFor(HOUR);
  assert.equal(await notice.count(), 1, "stays until it is closed");
  await page.getByRole("button", { name: "Open download page" }).click();
  assert.deepEqual(await page.evaluate(() => window.opened), [UPDATE.url]);
  await page.clock.runFor(25 * HOUR);
  assert.equal(await page.evaluate(() => window.asked), 2);
  assert.equal(await notice.count(), 0, "not shown again");
  await context.close();
});

test("closing it is enough", async () => {
  const { page, context, notice } = await open([UPDATE]);
  await page.clock.runFor(121_000);
  await notice.waitFor();
  await page.getByRole("button", { name: "Dismiss notification" }).click();
  await page.clock.runFor(25 * HOUR);
  assert.equal(await notice.count(), 0);
  await context.close();
});

test("asks again after a failure, says nothing without an update or outside the app", async () => {
  const failed = await open(["fails", UPDATE]);
  await failed.page.clock.runFor(121_000);
  assert.equal(await failed.page.evaluate(() => window.asked), 1);
  assert.equal(await failed.page.locator("[data-sonner-toast]", { hasText: "available" }).count(), 0);
  await failed.page.clock.runFor(HOUR);
  await failed.notice.waitFor();
  await failed.context.close();
  for (const answers of [[null], undefined]) {
    const { page, context } = await open(answers);
    await page.clock.runFor(121_000);
    assert.equal(await page.evaluate(() => window.asked), answers ? 1 : 0);
    assert.equal(await page.locator("[data-sonner-toast]", { hasText: "available" }).count(), 0);
    await context.close();
  }
});
