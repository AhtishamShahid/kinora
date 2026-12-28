import fs from "node:fs";
import path from "node:path";
import { covers, expect, FIXTURES, test } from "../lib/harness";
import { btn, frames, setNumber, until } from "../lib/editor";
import { hideModelWarning, choose, lands, notices, pick, visit } from "../lib/pages";

test.use({ server: { name: "templates" } });
test.setTimeout(90_000);
const open = (t) => t.page.getByRole("button", { name: /^Open .* template$/ });
const names = async (t) => (await open(t).allInnerTexts()).map((s) => s.trim());
const all = (t) => t.api.get("/api/v1/ppt/template/all?default=false&page_size=100").then((r) => r.items || r.results || r.templates || r);
const clear = async (t) => { for (const x of await all(t)) await t.api.call("DELETE", `/api/v1/ppt/template/${x.id}`); };
const FONT = path.join(FIXTURES, "ParityDisplay-Regular.ttf");
const strip = (t) => t.page.getByRole("button", { name: /^Slide \d+: / });

test("built-in and custom, search and sort", covers("RT-03", "TPL-01", "TPL-02", "TPL-03", "TPL-04", "TPL-07", "TPL-08", "DASH-09"), async ({ t }) => {
  await clear(t);
  await visit(t, "/templates");
  t.record("built-in", await names(t));
  await t.shot("built-in", { of: "page", allow: 0.02 });
  const search = t.page.getByRole("searchbox", { name: "Search templates" });
  await t.page.keyboard.press("Control+k");
  await expect(search).toBeFocused();
  await t.page.keyboard.type("swift");
  await expect(open(t)).toHaveCount(1);
  await t.page.keyboard.press("Escape");
  await expect(search).toHaveValue("");
  await search.fill("no such template");
  await expect(open(t)).toHaveCount(0);
  await t.shot("no results", { of: "page" });
  await search.fill("");
  const orders = {};
  for (const n of ["Z to A", "Newest first", "Oldest first", "A to Z"]) {
    await btn(t, "Sort templates").click();
    await t.page.getByRole("menuitemradio", { name: n }).or(t.page.getByRole("menuitem", { name: n })).first().click();
    await expect(btn(t, "Sort templates")).toHaveText(new RegExp(n));
    if (/A/.test(n)) orders[n] = await names(t);
  }
  t.record("orders", orders);
  await btn(t, "Custom").click();
  t.record("address of the custom tab", new URL(t.page.url()).search);
  await t.shot("no custom template", { of: "page" });
  await btn(t, "Create New Template").click();
  await lands(t, "/custom-template");
});

test("the list cannot be loaded", covers("TPL-08"), async ({ t }) => {
  await t.page.route(/\/template\/all/, (r) => r.fulfill({ status: 500, contentType: "application/json", body: '{"detail":"broken"}' }));
  await visit(t, "/templates");
  await t.shot("error", { of: "page" });
});

test("a built-in template is read-only until it is copied", covers("RT-12", "TE-01", "TE-02", "TE-04"), async ({ t }) => {
  await visit(t, "/templates");
  await open(t).filter({ hasText: "Swift" }).or(btn(t, "Open Swift template")).first().click();
  await lands(t, "/template-preview");
  await until(t, strip(t).first(), "the layouts");
  await t.quiet();
  t.record("layouts", await strip(t).evaluateAll((a) => a.map((e) => e.getAttribute("aria-label"))));
  await expect(btn(t, "Save")).toHaveCount(0);
  await t.shot("built-in", { of: "page", allow: 0.02 });
  await btn(t, "Next slide").click();
  await t.quiet();
  await t.shot("next slide", { of: "page", allow: 0.02 });
  await strip(t).nth(1).focus();
  await t.page.keyboard.press("ArrowRight");
  await t.shot("third with the arrow key", { of: "page", allow: 0.02 });
  await t.step("copy", async () => { await btn(t, "Copy to custom").click(); await until(t, btn(t, "Save"), "the editable copy"); });
  await expect(t.page.getByRole("textbox", { name: "Template name" })).toHaveValue("Swift (copy)");
});

/** Opens a fresh copy of a built-in template in the editor. */
const copy = async (t) => {
  await clear(t);
  const c = await t.api.post("/api/v1/ppt/template/swift/clone", {});
  const id = c.id || c.template_id || (await all(t))[0].id;
  await visit(t, `/template-preview?templateV2Id=${id}`);
  await until(t, strip(t).first(), "the layouts");
  await t.quiet();
  return id;
};
const panel = (t) => t.page.getByRole("complementary").last();
const save = async (t, name = "save") => { await t.step(name, async () => { await btn(t, "Save").click(); await until(t, notices(t).first(), "a notice"); }); };

test("rename and save", covers("TE-01"), async ({ t }) => {
  const id = await copy(t);
  const title = t.page.getByRole("textbox", { name: "Template name" });
  await title.fill("Dropped");
  await title.press("Escape");
  await title.fill("My template");
  await title.press("Enter");
  await save(t);
  t.record("name", (await all(t)).find((x) => x.id === id).name);
});

test("slides of the template", covers("TE-05", "TE-06", "TE-01"), async ({ t }) => {
  await copy(t);
  const n = await strip(t).count();
  const act = async (name) => { await btn(t, "Slide actions").click(); await t.page.getByRole("menuitem", { name }).click(); };
  await btn(t, "Layouts").click();
  await btn(t, "Blank").click();
  await expect(strip(t)).toHaveCount(n + 1);
  await expect(strip(t).nth(1)).toHaveAccessibleName(/blank/);
  await act("Move Right");
  await expect(strip(t).nth(2)).toHaveAccessibleName(/blank/);
  await act("Delete Slide");
  const d = t.page.getByRole("dialog").or(t.page.getByRole("alertdialog"));
  if (await d.count()) await d.getByRole("button", { name: /Delete/ }).last().click();
  await expect(strip(t)).toHaveCount(n);
  await act("Duplicate Slide");
  await expect(strip(t)).toHaveCount(n + 1);
  await panel(t).getByRole("textbox", { name: /^Slide ID/ }).fill("renamed_layout");
  await panel(t).getByRole("textbox", { name: /^Slide Description/ }).fill("Layout with another name");
  await expect(strip(t).filter({ has: t.page.locator("*") }).or(t.page.getByRole("button", { name: /: renamed_layout$/ })).last()).toBeVisible();
  await panel(t).getByRole("textbox", { name: "Search slides" }).fill("table");
  t.record("found", await panel(t).getByRole("button", { name: /^\d+\. / }).allInnerTexts());
  await save(t);
});

test("schema: decorative, limits, density", covers("TE-07", "TE-08", "TE-01"), async ({ t }) => {
  await copy(t);
  await btn(t, "Schema").click();
  const heading = panel(t).getByRole("button", { name: /^Large Heading Text/ });
  await heading.click();
  await setNumber(panel(t).getByRole("spinbutton", { name: "Max Chars" }), 20);
  await panel(t).getByRole("textbox", { name: "Content" }).fill("Another title");
  await panel(t).getByRole("textbox", { name: "Content" }).blur();
  await t.shot("content changed");
  for (const n of ["Low", "Medium", "High"]) {
    await panel(t).getByRole("button", { name: n, exact: true }).click();
    await frames(t);
    await t.quiet();
    await t.shot(`density ${n}`);
  }
  await btn(t, "Reset content density preview").click();
  await panel(t).getByRole("switch", { name: "Set Large Heading Text decorative" }).click();
  await t.shot("heading decorative", { of: "page", allow: 0.02 });
  await save(t);
});

test("insert from the panels", covers("TE-03"), async ({ t }) => {
  await copy(t);
  await btn(t, "Blank").click();
  await t.quiet();
  const nav = t.page.getByRole("navigation");
  for (const [tab, item] of [["Texts", "Add Title Block"], ["Charts", /^Add /], ["Tables", /^Add /], ["Elements", /^Add /]]) {
    await nav.getByRole("button", { name: tab }).click();
    await panel(t).getByRole("button", { name: item }).first().click();
    await frames(t);
  }
  await t.shot("four objects", { of: "page", allow: 0.02 });
  await btn(t, "Undo").click();
  await t.shot("three after undo", { of: "page", allow: 0.02 });
  await btn(t, "Redo").click();
  await save(t);
});

test("delete the template", covers("TE-01", "TE-11"), async ({ t }) => {
  const id = await copy(t);
  await btn(t, "Delete Template").click();
  const d = t.page.getByRole("dialog").or(t.page.getByRole("alertdialog")).last();
  t.record("question", (await d.innerText()).split(/\n+/));
  await d.getByRole("button", { name: /Cancel/ }).click();
  await expect(d).toBeHidden();
  await btn(t, "Delete Template").click();
  await t.step("delete", async () => { await d.getByRole("button", { name: /Delete/ }).last().click(); await lands(t, "/templates"); });
  await visit(t, `/template-preview?templateV2Id=${id}`);
  await t.shot("not found", { of: "page" });
});

test("a layout from a prompt", covers("TE-09"), async ({ t }) => {
  await copy(t);
  await btn(t, "Blank").click();
  await t.page.getByRole("textbox", { name: "Write prompt" }).fill("A slide with a quote");
  await t.step("create", async () => { await btn(t, "Create slide").click(); await t.quiet(); await t.skipTime(1000); await t.quiet(); }, { reads: false });
  await t.shot("result", { of: "page", allow: 0.02 });
});

const PPTX = path.join(FIXTURES, "deck.pptx");
/**
 * The new template is in the list. A template that is finished between the page's request for
 * templates and its request for running tasks appears only after a reload (upstream's behaviour).
 */
const finished = async (t) => {
  await lands(t, "/templates");
  const card = btn(t, "Open From PowerPoint template");
  for (let i = 0; i < 3; i++) {
    await t.quiet();
    const working = t.page.getByRole("group", { name: "From PowerPoint template is processing" });
    if (await card.or(working).count()) break;
    await visit(t, "/templates?tab=custom");
  }
  await until(t, card, "the finished template");
};
const analyse = async (t) => {
  await visit(t, "/custom-template");
  await hideModelWarning(t);
  await choose(t, () => btn(t, "Choose PowerPoint file").first().click(), PPTX);
  await t.step("fonts", async () => { await btn(t, "Analyze PowerPoint").click(); await until(t, btn(t, "Continue to slide preview"), "the fonts"); });
};
const preview = async (t) => {
  await t.step("preview", async () => { await btn(t, "Continue to slide preview").click(); await until(t, btn(t, "Generate Template"), "the pictures"); }, { reads: false });
};

test("custom template: choose, remove, warning", covers("RT-11", "CT-01", "CT-09"), async ({ t }) => {
  await visit(t, "/custom-template");
  await until(t, t.page.getByText("Template model warning"), "the warning");
  await t.shot("page", { of: "page" });
  await btn(t, "Don't show again").click();
  await visit(t, "/custom-template");
  await expect(t.page.getByText("Template model warning")).toHaveCount(0);
  await choose(t, () => btn(t, "Choose PowerPoint file").first().click(), PPTX);
  await expect(t.page.getByText("deck.pptx")).toBeVisible();
  await btn(t, "Remove file").click();
  await expect(t.page.getByText("deck.pptx")).toHaveCount(0);
});

test("custom template: missing font replaced, then created in the background", covers("CT-02", "CT-03", "CT-04", "CT-08", "CT-06", "TPL-05"), async ({ t }) => {
  await clear(t);
  await analyse(t);
  await t.shot("fonts", { of: "page" });
  await btn(t, "Parity Display Regular").click();
  await pick(t, t.page.getByRole("combobox", { name: /^Fallback font/ }), /^Anton/);
  await btn(t, "Save").click();
  await preview(t);
  await expect(t.page.getByRole("button", { name: /^Slide \d \d$/ })).toHaveCount(3);
  await t.shot("preview", { of: "page", allow: 0.02 });
  await t.page.getByRole("button", { name: "Slide 2 2" }).click();
  await btn(t, "Generate Template").click();
  await t.page.getByRole("textbox", { name: "Template Name" }).fill("From PowerPoint");
  await t.page.getByRole("textbox", { name: "Description" }).fill("Made by the suite");
  await t.step("create", async () => {
    await btn(t, "Create").click();
    await finished(t);
  }, { reads: false });
  await btn(t, "Open From PowerPoint template").click();
  await until(t, strip(t).first(), "the layouts");
  await expect(strip(t)).toHaveCount(3);
});

test("custom template: missing font uploaded", covers("CT-03"), async ({ t }) => {
  await analyse(t);
  await btn(t, "Parity Display Regular").click();
  await choose(t, () => btn(t, "Upload .ttf / .otf").click(), { name: "parity.ttf", mimeType: "font/ttf", buffer: fs.readFileSync(FONT) });
  await btn(t, "Save").click();
  await preview(t);
});

test("re-construct a slide", covers("CT-07", "TE-05"), async ({ t }) => {
  await copy(t);
  await t.step("without its source", async () => { await btn(t, "Re-Construct").click(); await until(t, notices(t).first(), "the notice"); });
  t.record("notice", await notices(t).first().innerText());
  const mine = async () => (await all(t)).find((x) => x.name === "From PowerPoint");
  if (!(await mine())) {
    // Made through the page, as in the test above.
    await analyse(t);
    await preview(t);
    await btn(t, "Generate Template").click();
    await t.page.getByRole("textbox", { name: "Template Name" }).fill("From PowerPoint");
    await btn(t, "Create").click();
    await finished(t);
  }
  await visit(t, `/template-preview?templateV2Id=${(await mine()).id}`);
  await until(t, strip(t).first(), "the layouts");
  await t.step("with its source", async () => { await btn(t, "Re-Construct").click(); await t.quiet(); });
});

test("a failed template can be tried again or removed", covers("TPL-06", "CT-10"), async ({ t }) => {
  const now = new Date().toISOString();
  await t.page.route(/\/api\/v1\/async-tasks\?/, (r) => r.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify([{ id: "task-1", type: "template.create", status: "error", error: { detail: "The model gave up" }, message: "The model gave up", data: { name: "Broken", total_layouts: 3 }, created_at: now, updated_at: now }]) }));
  await visit(t, "/templates?tab=custom");
  await t.shot("failed card", { of: "page", allow: 0.02 });
});
