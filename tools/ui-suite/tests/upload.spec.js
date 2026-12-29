import path from "node:path";
import { covers, expect, FIXTURES, isUpstream, test } from "../lib/harness";
import { btn, frames, moveWithKeys, until } from "../lib/editor";
import { choose, lands, notices, pick, visit } from "../lib/pages";

test.use({ server: { name: "upload" } });
const brief = (t) => t.page.getByRole("textbox", { name: "Presentation brief" });
const go = (t) => btn(t, "Generate presentation");
const boxes = (t) => t.page.getByRole("main").getByRole("combobox");
const chooseTemplate = async (t, name = "Swift") => {
  await until(t, btn(t, `Open ${name} template`), "the templates");
  await btn(t, `Open ${name} template`).click();
};
const cards = (t) => t.page.getByRole("button", { name: /^Edit slide \d+ markdown/ });
const outline = async (t, text = "Report on renewable energy") => {
  await visit(t, "/upload");
  await brief(t).fill(text);
  await go(t).click();
  await chooseTemplate(t);
  await until(t, btn(t, "Continue"), "the outline");
  await expect(cards(t)).toHaveCount(3);
  await t.quiet();
};

test("the page and its options", covers("RT-07", "UP-01", "UP-04", "UP-05", "UP-12"), async ({ t }) => {
  await visit(t, "/upload");
  await expect(t.page.getByRole("link", { name: /GitHub|Discord/ })).toHaveCount(0);
  t.record("header links", await t.page.getByRole("banner").getByRole("link").evaluateAll((a) => a.map((e) => `${e.getAttribute("aria-label")}: ${e.getAttribute("href")}`)));
  await t.shot("page", { of: "page" });
  await boxes(t).nth(0).click();
  t.record("slide counts", await t.page.getByRole("option").allInnerTexts());
  await t.page.getByRole("option", { name: "8 slides", exact: true }).click();
  await expect(boxes(t).nth(0)).toHaveText(/\b8\b/);
  await boxes(t).nth(1).click();
  t.record("languages", await t.page.getByRole("option").allInnerTexts());
  await t.page.getByRole("dialog").getByRole("combobox").fill("germ");
  await expect(t.page.getByRole("option")).toHaveCount(1);
  await t.page.getByRole("option").click();
  await expect(boxes(t).nth(1)).toHaveText(/German/);
});

test("all options reach the server", covers("UP-03", "UP-04", "UP-05", "UP-06", "UP-13"), async ({ t }) => {
  await visit(t, "/upload");
  await boxes(t).nth(0).click();
  await t.page.getByRole("dialog").getByRole("textbox").fill("7");
  await t.page.getByRole("dialog").getByRole("textbox").press("Enter");
  await t.page.keyboard.press("Escape");
  await pick(t, boxes(t).nth(1), /French/);
  await btn(t, "Advanced Settings").click();
  const d = t.page.getByRole("dialog", { name: "Advanced Settings" });
  await d.getByRole("textbox", { name: "Write instructions" }).fill("Use short sentences");
  await d.getByRole("combobox").nth(0).click();
  t.record("tones", await t.page.getByRole("option").allInnerTexts());
  await t.page.getByRole("option").nth(2).click();
  await d.getByRole("combobox").nth(1).click();
  t.record("lengths", await t.page.getByRole("option").allInnerTexts());
  await t.page.getByRole("option").last().click();
  await d.getByRole("switch").nth(0).click();
  await d.getByRole("switch").nth(1).click();
  await d.getByRole("button", { name: "Save" }).click();
  await expect(d).toBeHidden();
  await t.step("Ctrl+Enter submits", async () => {
    await brief(t).fill("Tea in East Africa");
    await brief(t).press("Control+Enter");
    await lands(t, "/outline");
  }, { reads: false });
});

test("nothing to work with", covers("UP-13"), async ({ t }) => {
  await visit(t, "/upload");
  await t.step("submit", async () => { await go(t).click(); await until(t, notices(t).first(), "a notice"); });
  t.record("notice", await notices(t).first().innerText());
  await lands(t, "/upload");
});

test("the two modes compared", covers("UP-02"), async ({ t }) => {
  await visit(t, "/upload");
  await btn(t, "Presentation Mode").click();
  const d = t.page.getByRole("dialog", { name: "Choose a presentation mode" });
  await expect(d).toBeVisible();
  await d.getByRole("button", { name: "Select Smart mode" }).click();
  await expect(d).toBeHidden();
  await expect(btn(t, "Smart")).toHaveAttribute("aria-pressed", "true");
});

test("guide on the first visit", covers("UP-11"), async ({ t, page }) => {
  await page.addInitScript(() => localStorage.removeItem("kinora_generate_guide_v3"));
  await visit(t, "/upload");
  const steps = [];
  for (let i = 0; i < 8; i++) {
    const next = t.page.getByRole("button", { name: /^(Next|Get started)/ }).first();
    try { await until(t, next, "the guide"); } catch { break; }
    const d = t.page.getByRole("dialog").last();
    steps.push(((await d.count()) ? await d.innerText() : "").replace(/\s+/g, " "));
    if (i === 0) await t.shot("first step", { of: "page" });
    const last = !/^Next/.test((await next.innerText()).trim());
    await next.click();
    await frames(t, 400);
    if (last) break;
  }
  t.record("steps", steps);
  expect(steps).toHaveLength(3);
  await expect(t.page.getByRole("dialog")).toHaveCount(0);
  await t.page.getByRole("heading", { level: 1 }).click();
  await t.page.keyboard.press("?");
  await expect(t.page.getByRole("dialog")).toContainText("1 of 3");
  await btn(t, "Skip guide").click();
  await expect(t.page.getByRole("dialog")).toHaveCount(0);
});

test("attachments: several, duplicates, decomposed at the start", covers("UP-07", "UP-08", "UP-13", "UP-14"), async ({ t }) => {
  await visit(t, "/upload");
  const attach = (...names) => choose(t, () => btn(t, /^Attach (files|more)/).click(), names.map((n) => path.join(FIXTURES, n)));
  await attach("notes.txt", "report.docx");
  await expect(t.page.getByText("notes.txt").first()).toBeVisible();
  await t.shot("two files", { of: "page" });
  await attach("notes.txt");
  await until(t, notices(t).first(), "the duplicate notice");
  t.record("duplicate", await notices(t).first().innerText());
  await t.step("automatic language is refused", async () => { await go(t).click(); await until(t, t.page.getByText("Language required"), "the notice"); });
  await pick(t, boxes(t).nth(1), /^English/);
  await t.step("next", async () => { await go(t).click(); await lands(t, "/outline"); await until(t, btn(t, "Open Swift template"), "the templates"); }, { reads: false });
});

test("a file of another kind is refused; a file is removed", covers("UP-07"), async ({ t }) => {
  await visit(t, "/upload");
  await choose(t, () => btn(t, /^Attach (files|more)/).click(), { name: "tool.exe", mimeType: "application/octet-stream", buffer: Buffer.from("MZ") });
  await until(t, notices(t).first(), "the notice");
  t.record("refused", await notices(t).first().innerText());
  await choose(t, () => btn(t, /^Attach (files|more)/).click(), path.join(FIXTURES, "notes.txt"));
  await expect(t.page.getByText("notes.txt").first()).toBeVisible();
  await t.page.getByRole("button", { name: /^Remove/ }).first().click();
  await expect(t.page.getByText("notes.txt")).toHaveCount(0);
});

test("choose a template, then the outline arrives", covers("OUT-01", "OUT-02", "OUT-08", "RT-08", "UP-14"), async ({ t }) => {
  await visit(t, "/upload");
  await t.step("submit", async () => { await brief(t).fill("Report on renewable energy"); await go(t).click(); await until(t, btn(t, "Open Swift template"), "the templates"); }, { reads: false });
  await t.step("choose", async () => { await btn(t, "Open Swift template").click(); await until(t, btn(t, "Continue"), "the outline"); });
  await expect(cards(t)).toHaveCount(3);
  await t.shot("outline", { of: "page" });
  await btn(t, "Back").click();
  await expect(btn(t, "Open Swift template")).toBeVisible();
  await t.page.getByRole("link", { name: "Go to dashboard" }).click();
  await lands(t, "/dashboard");
});

test("edit, add and reorder outline slides, then generate", covers("OUT-03", "OUT-04", "OUT-05", "OUT-09", "RT-10", "ED-STR-01", "ED-STR-02", "ED-STR-04", "ED-PAGE-07"), async ({ t }) => {
  await outline(t);
  await cards(t).nth(0).click();
  await t.page.keyboard.press("Control+a");
  await t.page.keyboard.type("# Solar power\nCheap and **fast**");
  await btn(t, "+ Add New Slide").click();
  await expect(cards(t).or(t.page.getByPlaceholder("Enter markdown content here..."))).toHaveCount(4);
  await t.page.keyboard.press("Escape");
  await t.page.getByText("Outline Generation").click();
  await expect(cards(t).first()).toContainText("Solar power");
  await moveWithKeys(t, btn(t, "Move slide 1"));
  await expect(cards(t).nth(1)).toContainText("Solar power");
  await t.shot("edited", { of: "page" });
  await t.step("generate", async () => {
    await btn(t, "Continue").click();
    await lands(t, "/presentation");
    await until(t, t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: /^4\b/ }), "four slides");
    await expect(t.page).not.toHaveURL(/stream=true/);
  }, { reads: false });
  await t.quiet();
  t.record("query afterwards", [...new URL(t.page.url()).searchParams.keys()].sort());
  await t.shot("generated", { allow: 0.02 });
});

test("a generated deck can be regenerated", covers("ED-PAGE-06"), async ({ t }) => {
  await outline(t);
  await btn(t, "Continue").click();
  await lands(t, "/presentation");
  const again = btn(t, "Regenerate presentation");
  await until(t, again, "the editor");
  await expect(again).toBeEnabled({ timeout: 20_000 });
  await again.click();
  const d = t.page.getByRole("dialog").or(t.page.getByRole("alertdialog")).last();
  await expect(d).toBeVisible();
  t.record("question", (await d.innerText()).split(/\n+/));
  await d.getByRole("button", { name: /Cancel/ }).click();
  await again.click();
  // The new deck may be saved once it is there, but nothing of the old one until then.
  let generating = true;
  const early = [];
  t.page.on("request", (r) => { if (generating && /\/presentation\/(slide_)?update/.test(r.url())) early.push(r.url()); });
  // The page closes the stream itself, which the browser may report as a failure.
  for (const end of ["requestfinished", "requestfailed"]) t.page.on(end, (r) => { if (/\/presentation\/stream\//.test(r.url())) generating = false; });
  await t.step("regenerate", async () => {
    await d.getByRole("button", { name: /Regenerate|Continue|Confirm|Yes/ }).last().click();
    await expect(d).toBeHidden();
    await until(t, t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: /^3\b/ }), "three slides");
  }, { reads: false, savesFirst: true });
  expect(generating, "the generation has ended").toBe(false);
  if (!isUpstream) expect(early, "saves during the generation").toEqual([]);
});

test("a new prompt makes a new outline", covers("OUT-06"), async ({ t }) => {
  await outline(t);
  const prompt = t.page.getByRole("textbox", { name: "Describe the presentation you want to generate" });
  await prompt.fill("Something else entirely");
  await t.step("regenerate", async () => { await prompt.press("Control+Enter"); await t.quiet(); await until(t, btn(t, "Regenerate outline"), "the outline"); });
  await expect(cards(t)).toHaveCount(3);
});

test("the assistant changes the outline", covers("OUT-07", "CHAT-01"), async ({ t }) => {
  await outline(t);
  await t.step("ask", async () => {
    const box = t.page.getByPlaceholder(/^Ask about your outline/);
    await box.fill("SUITE_OUTLINE");
    await box.press("Enter");
    await until(t, t.page.getByText("The outline has a new start and end."), "the answer");
  });
  await expect(cards(t)).toHaveCount(4);
  await expect(cards(t).first()).toContainText("Rewritten");
  await expect(cards(t).last()).toContainText("Closing words");
});

test("an outline that fails", covers("OUT-10", "OUT-02"), async ({ t }) => {
  await visit(t, "/upload");
  await brief(t).fill("Report on renewable energy");
  await go(t).click();
  let calls = 0;
  await t.page.route(/\/outlines\/stream\//, (r) => { calls++; return r.fulfill({ status: 200, contentType: "text/event-stream", body: 'event: response\ndata: {"type":"error","detail":"The model gave no outline"}\n\n' }); });
  await chooseTemplate(t);
  await until(t, t.page.getByText("The model gave no outline").first(), "the error");
  await t.shot("error", { of: "page" });
  t.record("requests", calls);
});

test("a stream that breaks is tried again", covers("ED-STR-03", "ED-PAGE-07"), async ({ t }) => {
  await outline(t);
  let calls = 0;
  await t.page.route(/\/presentation\/stream\//, (r) => (++calls < 3 ? r.abort() : r.continue()));
  await btn(t, "Continue").click();
  await lands(t, "/presentation");
  await until(t, t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: /^3\b/ }), "three slides");
  t.record("requests", calls);
});

test("outline page without a presentation", covers("OUT-10", "RT-08"), async ({ t }) => {
  await visit(t, "/outline");
  await t.shot("page", { of: "page" });
});
test("editor without an id", covers("RT-10"), async ({ t }) => {
  await visit(t, "/presentation");
  await expect(t.page.getByText(/No presentation id found/i)).toBeVisible();
});
test("documents preview without documents", covers("DOC-04", "RT-09"), async ({ t }) => {
  await visit(t, "/documents-preview");
  await t.shot("page", { of: "page" });
});
