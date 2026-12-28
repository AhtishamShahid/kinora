import fs from "node:fs";
import path from "node:path";
import { covers, expect, FIXTURES, test } from "../lib/harness";
import { makeSmartDeck, smartPage } from "../lib/decks";
import { ask, btn, openEditor, prompt, until } from "../lib/editor";

test.use({ server: { name: "smart" } });
const CHART = `<div class="h-[380px] w-full"><canvas id="c"></canvas></div><script>new Chart(document.getElementById("c"),{type:"bar",data:{labels:["Europe","Asia"],datasets:[{label:"Volume",data:[3,2],backgroundColor:["#38bdf8","#f472b6"]}]},options:{animation:false,maintainAspectRatio:false}})</script>`;
const PAGES = () => [smartPage("First page", '<p class="text-[24px]">A paragraph of text.</p>'), smartPage("Numbers", CHART, "bg-slate-800"), smartPage("Last page", "", "bg-blue-700")];
const open = async (t, pages = PAGES()) => {
  const id = await makeSmartDeck(t.api, "Smart deck", pages);
  await t.watch(id);
  await openEditor(t, id, "&type=smart");
  await until(t, btn(t, "Select to edit"), "the editor");
};
const HEAD = [150, 90], AWAY = [1100, 660];
const thumb = (t, n) => t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: new RegExp(`^${n}\\b`) });

test("slides are drawn, charts included", covers("ED-HTML-01", "ED-HTML-04"), async ({ t }) => {
  await open(t);
  await t.shot("first", { own: "smart-scripts-sandboxed" });
  await thumb(t, 2).click();
  await t.quiet();
  await t.shot("chart", { own: "smart-scripts-sandboxed", allow: 0.02 });
});

test("text is edited in place", covers("ED-HTML-02", "ED-HTML-05", "ED-UNDO-01"), async ({ t }) => {
  await open(t);
  await t.slide.hover(...HEAD);
  await t.edit("another heading", async () => {
    await t.slide.click(...HEAD);
    await t.page.keyboard.press("Control+a");
    await t.page.keyboard.type("Changed heading");
    await t.slide.click(...AWAY);
  });
  await t.page.keyboard.press("Escape");
  await btn(t, "Close tools panel").click();
  await t.shot("changed", { own: "smart-scripts-sandboxed" });
  await t.edit("undo", () => btn(t, "Undo").click());
});

test("the selected element is context for the chat", covers("ED-HTML-05", "ED-HTML-06", "CHAT-08"), async ({ t }) => {
  await open(t);
  await t.slide.click(...HEAD);
  await expect(btn(t, /^Remove Heading · First page from context/)).toBeVisible();
  await t.shot("selected", { of: "page", own: "smart-scripts-sandboxed" });
  await t.step("ask about it", async () => { await ask(t, "SUITE_HELLO"); await until(t, t.page.getByText("Hello from the assistant."), "the answer"); });
});

test("Select to edit can be switched off and stays off", covers("ED-HTML-05"), async ({ t }) => {
  await open(t);
  await btn(t, "Select to edit").click();
  await expect(btn(t, "Select to edit")).toHaveAttribute("aria-pressed", "false");
  await t.slide.click(...HEAD);
  await expect(btn(t, /^Remove Heading/)).toHaveCount(0);
  await openEditor(t, t.deckId, "&type=smart");
  await expect(btn(t, "Select to edit")).toHaveAttribute("aria-pressed", "false");
});

test("an image is replaced with a click", covers("ED-HTML-03"), async ({ t }) => {
  const f = new FormData();
  f.append("file", new Blob([fs.readFileSync(path.join(FIXTURES, "photo.jpg"))], { type: "image/jpeg" }), "photo.jpg");
  const { file_url } = await t.api.post("/api/v1/ppt/images/upload", f);
  await open(t, [smartPage("With image", `<img src="${file_url}" alt="photo" class="h-[320px] w-[480px] object-cover">`)]);
  // While elements can be selected, a click on the image selects it.
  await btn(t, "Select to edit").click();
  await t.slide.click(300, 320);
  // Smart slides have a picker of their own, a side sheet.
  const picker = t.page.getByRole("dialog", { name: "Update Image" });
  t.record("tabs", await picker.getByRole("tab").allInnerTexts());
  await picker.getByRole("textbox").fill("forest");
  await t.step("search", async () => {
    await picker.getByRole("button", { name: "Search stock images" }).click();
    await until(t, picker.getByRole("tabpanel").getByRole("button").nth(2), "the results");
  });
  await t.edit("another image", () => picker.getByRole("tabpanel").getByRole("button").nth(1).click());
  await t.page.keyboard.press("Escape");
  await expect(picker).toBeHidden();
});

test("no insert panel, layout picker or shortcuts dialog", covers("ED-HTML-08"), async ({ t }) => {
  await open(t);
  for (const name of ["Blocks", "Texts", "Charts", "Shapes", "Keyboard shortcuts"]) await expect(btn(t, name)).toHaveCount(0);
});

test("the chat rewrites a slide", covers("CHAT-05", "CHAT-07", "ED-HTML-01"), async ({ t }) => {
  await open(t);
  await t.step("ask", async () => { await ask(t, "SUITE_SMART_EDIT"); await until(t, t.page.getByText("Slide 1 is blue now."), "the answer"); }, { reload: true });
  await t.shot("blue", { own: "smart-scripts-sandboxed" });
  await t.edit("restore", () => btn(t, "Restore original slide state").click(), { shot: { own: "smart-scripts-sandboxed" } });
});

test("duplicate, move and delete a Smart slide", covers("ED-LIST-04"), async ({ t }) => {
  await open(t);
  for (const item of ["Duplicate Slide", "Move Down", "Delete Slide"]) await t.edit(item, async () => { await btn(t, "Slide actions").click(); await t.page.getByRole("menuitem", { name: item }).click(); });
});

test("present a Smart deck", covers("ED-PRES-01", "ED-HTML-04"), async ({ t }) => {
  await open(t);
  await btn(t, "Present").click();
  await expect(t.page.getByText("Slide 1 of 3")).toBeAttached();
  await t.page.keyboard.press("ArrowRight");
  await expect(t.page.getByText("Slide 2 of 3")).toBeAttached();
  await t.quiet();
  await t.shot("chart", { of: "page", allow: 0.02 });
});

test("generation shows tokens and speed", covers("ED-HTML-07", "ED-STR-01", "UP-01", "UP-14"), async ({ t }) => {
  await t.page.goto(`${t.stack.base}/upload`);
  await until(t, btn(t, "Smart"), "the page");
  await btn(t, "Smart").click();
  await t.page.getByRole("textbox", { name: "Presentation brief" }).fill("Smart deck about tea");
  await t.step("generate", async () => {
    await btn(t, "Generate presentation").click();
    await until(t, t.page.getByText(/t\/s/), "the token figures");
    await until(t, thumb(t, 8), "eight slides");
  });
  await expect(t.page).toHaveURL(/type=smart/);
  await expect(t.page).not.toHaveURL(/stream=true/);
  t.record("figures", (await t.page.getByText(/^\s*In/).first().innerText()).replace(/\d+(\.\d+)?/g, "N"));
});
