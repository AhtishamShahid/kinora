import fs from "node:fs";
import { covers, deviates, expect, test } from "../lib/harness";
import { THREE_BOXES, TITLED } from "../lib/decks";
import { btn, openDeck, until } from "../lib/editor";

test.use({ server: { name: "export" } });
const run = async (t, kind) => {
  await btn(t, "Export").click();
  await expect(t.page.getByText("Export as")).toBeVisible();
  const download = t.page.waitForEvent("download", { timeout: 60_000 });
  await t.page.getByRole("button", { name: kind, exact: true }).click();
  return download;
};

for (const [kind, magic] of [["PDF", "%PDF-"], ["PPTX", "PK"]]) test(`${kind}: menu, notices, file name, content`, covers("EXP-01", "EXP-02", "EXP-03"), async ({ t }) => {
  await openDeck(t, [TITLED("One"), TITLED("Two")], { title: "Sales: Q3/Q4 *plan* for the whole of the northern region 2026" });
  let file;
  await t.step("export", async () => {
    const d = run(t, kind);
    await until(t, t.page.getByText(/Exporting/).first(), "the progress notice");
    file = await d;
  });
  t.record("file name", file.suggestedFilename());
  expect(fs.readFileSync(await file.path()).subarray(0, magic.length).toString()).toBe(magic);
  await until(t, t.page.getByText("Export complete"), "the success notice");
  await expect(btn(t, "Export")).toBeEnabled();
});

test("a failed export", covers("EXP-02"), async ({ t, context }) => {
  await openDeck(t, [TITLED("One")]);
  await context.route(/\/api\/export-presentation$/, (r) => r.fulfill({ status: 500, contentType: "application/json", body: '{"error":"no space left"}' }));
  await btn(t, "Export").click();
  await t.page.getByRole("button", { name: "PDF", exact: true }).click();
  await until(t, t.page.getByRole("region", { name: /Notifications/ }).getByRole("listitem").filter({ hasText: /fail|error|wrong|no space/i }).first(), "the error notice");
  await expect(btn(t, "Export")).toBeEnabled();
});

test("an edit of the last seconds", covers("EXP-02"), async ({ t }) => {
  await openDeck(t, [THREE_BOXES()]);
  const calls = [];
  t.page.on("request", (r) => { if (/slide_update|presentation\/update|export-presentation/.test(r.url()) && r.method() !== "GET") calls.push(/export/.test(r.url()) ? "export" : "save"); });
  await t.slide.click(620, 260);
  await t.slide.drag([620, 260], [650, 330]);
  await run(t, "PPTX");
  expect(calls[0]).toBe(deviates("export-saves-first") ? "save" : "export");
});
