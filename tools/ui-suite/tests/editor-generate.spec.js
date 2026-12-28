import fs from "node:fs";
import path from "node:path";
import { covers, expect, FIXTURES, test } from "../lib/harness";
import { at, single, slide, THREE_BOXES, TITLED } from "../lib/decks";
import { btn, openDeck, until } from "../lib/editor";
import { choose, lands, visit } from "../lib/pages";

test.use({ server: { name: "editor-generate", settings: { IMAGE_PROVIDER: "gpt-image-2", OPENAI_API_KEY: "sk-suite" } } });

test("picker: generate images", covers("ED-IMG-07"), async ({ t }) => {
  const f = new FormData();
  f.append("file", new Blob([fs.readFileSync(path.join(FIXTURES, "memo.png"))], { type: "image/png" }), "memo.png");
  const { file_url } = await t.api.post("/api/v1/ppt/images/upload", f);
  await openDeck(t, [slide("one", [single("photo", at(300, 160, 480, 320), { type: "image", data: file_url, fit: "cover", is_icon: false })])]);
  await t.slide.dblclick(500, 320);
  await btn(t, "Replace image").click();
  const picker = t.page.getByRole("dialog").last();
  await expect(picker).toBeVisible();
  await picker.getByRole("button", { name: "Fewer variations" }).click();
  await picker.getByRole("button", { name: "Fewer variations" }).click();
  await picker.getByRole("textbox").first().fill("A lighthouse at night");
  await t.step("generate", async () => {
    await picker.getByRole("button", { name: /^Generate 2 image variations/ }).click();
    await until(t, picker.getByRole("button", { name: "Use this image" }).nth(1), "two images");
  });
  await t.edit("use one", () => picker.getByRole("button", { name: "Use this image" }).first().click());
});

test("a small window has the assistant in a drawer", covers("ED-PAGE-09"), async ({ t }) => {
  await t.page.setViewportSize({ width: 1100, height: 800 });
  await openDeck(t, [THREE_BOXES(), TITLED("Two")]);
  await t.shot("closed", { of: "page", allow: 0.02 });
  const drawer = t.page.getByRole("dialog");
  await t.page.getByRole("button", { name: /assistant|AI/i }).last().click();
  await expect(drawer).toBeVisible();
  await t.shot("open", { of: "page", allow: 0.02 });
  await t.page.keyboard.press("Escape");
  await expect(drawer).toHaveCount(0);
});

test("text in an attached image is read when the question asks for it", covers("CHAT-10", "CHAT-04"), async ({ t }) => {
  await openDeck(t, [TITLED("One")]);
  await btn(t, "AI").click();
  await until(t, btn(t, "Attach files"), "the assistant");
  await choose(t, () => btn(t, "Attach files").click(), path.join(FIXTURES, "memo.png"));
  await expect(t.page.getByText("memo.png").first()).toBeVisible();
  await t.step("ask", async () => { await t.page.getByPlaceholder(/^Ask/).last().fill("Read the text, SUITE_HELLO"); await t.page.keyboard.press("Enter"); await until(t, t.page.getByText(/Hello from the assistant/i).last(), "the answer"); }, { reads: false });
});

test("a Smart presentation streams in", covers("ED-STR-02", "UP-02", "UP-14", "ED-STR-01"), async ({ t }) => {
  await visit(t, "/upload");
  await btn(t, "Smart").click();
  await t.page.getByRole("textbox", { name: "Presentation brief" }).fill("Tea in East Africa");
  await t.step("generate", async () => {
    await btn(t, "Generate presentation").click();
    await lands(t, "/presentation");
    await until(t, btn(t, "Select to edit"), "the editor");
    await expect(t.page).not.toHaveURL(/stream=true/);
  }, { reads: false });
  await t.quiet();
  await t.shot("first slide", { own: "smart-scripts-sandboxed", allow: 0.02 });
});
