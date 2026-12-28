import path from "node:path";
import { covers, expect, FIXTURES, test } from "../lib/harness";
import { TITLED } from "../lib/decks";
import { ask, btn, openDeck, prompt, ready, until } from "../lib/editor";

test.use({ server: { name: "chat" } });
const DECK = () => [TITLED("One"), TITLED("Two", "16A34A"), TITLED("Three", "E11D48")];
const open = async (t, slides = DECK()) => { await openDeck(t, slides); await btn(t, "AI").click(); await expect(prompt(t)).toBeVisible(); };
const thumbs = (t) => t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: /^\d+\b/ });

test("a plain answer; Shift+Enter makes a new line", covers("CHAT-01", "CHAT-03", "CHAT-12", "CHAT-13", "CHAT-14"), async ({ t }) => {
  await open(t);
  await t.shot("empty", { of: "page" });
  await expect(btn(t, "Send prompt")).toBeDisabled();
  await t.step("ask", async () => {
    await prompt(t).fill("SUITE_HELLO first line");
    await prompt(t).press("Shift+Enter");
    await prompt(t).pressSequentially("second line");
    await expect(prompt(t)).toHaveValue("SUITE_HELLO first line\nsecond line");
    await prompt(t).press("Enter");
    await until(t, t.page.getByText("Hello from the assistant."), "the answer");
  });
  await expect(t.page.getByText("mock-model")).toBeVisible();
  await expect(prompt(t)).toHaveValue("");
});

test("Markdown in answers; steps of the assistant", covers("CHAT-03", "CHAT-04"), async ({ t }) => {
  await open(t);
  await t.step("ask", async () => { await ask(t, "SUITE_NOTES"); await until(t, t.page.getByRole("heading", { name: "Heading" }), "the answer"); });
  await expect(t.page.getByRole("listitem").filter({ hasText: "one" })).toBeVisible();
  await expect(t.page.getByRole("link", { name: "a link" })).toHaveAttribute("href", /^https:\/\/example\.com/);
  await t.step("a step that fails", async () => { await ask(t, "SUITE_BAD_TOOL"); await until(t, t.page.getByText("There is no such slide."), "the answer"); });
});

test("an edit: compare, restore, undo", covers("CHAT-05", "CHAT-07", "ED-UNDO-03"), async ({ t }) => {
  await open(t);
  await t.step("ask", async () => { await ask(t, "SUITE_RENAME"); await until(t, btn(t, "Restore original slide state"), "the comparison"); }, { reload: true });
  await t.shot("edited");
  await t.edit("restore the original", () => btn(t, "Restore original slide state").click(), { shot: true });
  await t.edit("back to the edit", () => btn(t, "Restore modified slide state").click(), { shot: true });
  await btn(t, "Hide edit comparison").click();
  await expect(btn(t, "Restore original slide state")).toHaveCount(0);
});

test("edits on two slides; follow mode", covers("CHAT-05", "CHAT-06"), async ({ t }) => {
  await open(t);
  await t.step("ask", async () => { await ask(t, "SUITE_TWO_EDITS"); await until(t, t.page.getByText("Changed slides 1 and 2."), "the answer"); }, { reload: true });
  // Which of two quick edits is shown at the end is chance in upstream, so following is tried with one.
  await ask(t, "SUITE_EDIT_THREE");
  await until(t, t.page.getByText("Changed slide 3."), "the answer");
  await expect(btn(t, "Remove Slide 3 from context")).toBeVisible();
  await t.quiet();
  await t.shot("the edited slide is shown");
  await btn(t, "Disable follow AI mode").click();
  await expect(btn(t, "Enable follow AI mode")).toBeVisible();
  await ask(t, "SUITE_EDIT_ONE");
  await until(t, t.page.getByText("Changed slide 1."), "the answer");
  await t.quiet();
  await expect(btn(t, "Remove Slide 3 from context")).toBeVisible();
});

test("a removed slide", covers("CHAT-05"), async ({ t }) => {
  await open(t);
  await t.step("ask", async () => { await ask(t, "SUITE_REMOVE"); await until(t, t.page.getByText("Slide 2 is gone."), "the answer"); }, { reload: true });
  await expect(thumbs(t)).toHaveCount(2);
});

test("conversations: list, open, new, delete", covers("CHAT-02"), async ({ t }) => {
  await open(t);
  const say = async (text) => { await ask(t, `SUITE_HELLO ${text}`); await until(t, t.page.getByText("Hello from the assistant."), "the answer"); await t.quiet(); };
  await say("alpha");
  await btn(t, "Start a new chat").click();
  await expect(t.page.getByText("Hello from the assistant.")).toHaveCount(0);
  await say("beta");
  await btn(t, "Open saved chats").click();
  const row = (name) => t.page.getByRole("button", { name: new RegExp(`^SUITE_HELLO ${name}`) });
  await expect(row("alpha")).toBeVisible();
  await expect(row("beta")).toBeVisible();
  await t.step("open the first", async () => { await row("alpha").click(); await expect(t.page.getByText("SUITE_HELLO alpha", { exact: true }).first()).toBeVisible(); });
  await btn(t, "Open saved chats").click();
  await t.step("delete the second", async () => {
    await btn(t, /^Conversation options for SUITE_HELLO beta/).click();
    await t.page.getByRole("menuitem", { name: /Delete/ }).or(btn(t, /^Delete/)).first().click();
    const confirm = t.page.getByRole("alertdialog").getByRole("button", { name: /Delete/ });
    if (await confirm.isVisible().catch(() => false)) await confirm.click();
    await expect(row("beta")).toHaveCount(0);
  });
});

test("the chat is still there after a reload", covers("CHAT-02"), async ({ t }) => {
  await open(t);
  await ask(t, "SUITE_HELLO again");
  await until(t, t.page.getByText("Hello from the assistant."), "the answer");
  await t.page.reload();
  await ready(t);
  if (!(await prompt(t).isVisible())) await btn(t, "AI").click();
  await expect(t.page.getByText("Hello from the assistant.")).toBeVisible();
});

test("the slide is the context; it can be removed", covers("CHAT-08"), async ({ t }) => {
  await open(t);
  await expect(btn(t, "Remove Slide 1 from context")).toBeVisible();
  await t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: /^2\b/ }).click();
  await expect(btn(t, "Remove Slide 2 from context")).toBeVisible();
  await btn(t, "Remove Slide 2 from context").click();
  await t.step("ask without a context", async () => { await ask(t, "SUITE_HELLO no slide"); await until(t, t.page.getByText("Hello from the assistant."), "the answer"); });
});

test("attachments", covers("CHAT-09"), async ({ t }) => {
  await open(t);
  await t.step("attach", async () => {
    const chooser = t.page.waitForEvent("filechooser");
    await btn(t, "Attach files").click();
    const entry = t.page.getByRole("menuitem", { name: /upload|file/i }).first();
    if (await entry.isVisible().catch(() => false)) await entry.click();
    await (await chooser).setFiles([path.join(FIXTURES, "notes.txt"), path.join(FIXTURES, "photo.jpg")]);
    await expect(t.page.getByText("notes.txt").first()).toBeVisible();
  });
  await t.shot("two attachments", { of: "page" });
  await t.step("send", async () => { await ask(t, "SUITE_HELLO with files"); await until(t, t.page.getByText("Hello from the assistant."), "the answer"); });
});

test("quick prompts", covers("CHAT-11"), async ({ t }) => {
  await open(t);
  t.record("suggestions", await t.page.getByRole("group", { name: "Suggested prompts" }).getByRole("button").allInnerTexts());
  await btn(t, "Open quick prompts").click();
  const d = t.page.getByRole("dialog").last();
  t.record("quick prompts", (await d.innerText()).split(/\n+/));
  await d.getByRole("button", { name: "Add a table" }).first().click();
  await expect(prompt(t)).toHaveValue(/table/i);
  t.record("inserted text", await prompt(t).inputValue());
  await prompt(t).fill("");
  await prompt(t).pressSequentially("/");
  await expect(t.page.getByRole("dialog").getByRole("button", { name: "Make it shorter" })).toBeVisible();
});

test("an error of the assistant", covers("CHAT-14"), async ({ t }) => {
  await open(t);
  await t.page.route(/\/chat\/message\/stream/, (r) => r.fulfill({ status: 502, contentType: "application/json", body: '{"detail":"The model is not reachable"}' }));
  await ask(t, "SUITE_HELLO");
  await until(t, t.page.getByText(/not reachable/).first(), "the error");
  await t.shot("error", { of: "page" });
});

test("stop an answer", covers("CHAT-03", "CHAT-14"), async ({ t }) => {
  await open(t);
  let release; const held = new Promise((r) => { release = r; });
  await t.page.route(/\/chat\/message\/stream/, async (r) => { await held; await r.abort().catch(() => {}); });
  await ask(t, "SUITE_HELLO");
  const stop = t.page.getByRole("button", { name: /^Stop/ });
  await expect(stop).toBeVisible();
  await stop.click();
  await expect(stop).toHaveCount(0);
  release();
  await expect(prompt(t)).toBeEnabled();
});

test("a prompt on a new blank slide goes to the chat", covers("ED-LIST-05"), async ({ t }) => {
  await openDeck(t, DECK());
  await btn(t, "Blank").click();
  await t.step("send", async () => {
    await t.page.getByRole("textbox", { name: "Write prompt" }).fill("SUITE_HELLO make a slide");
    await btn(t, "Create slide").click();
    await until(t, t.page.getByText("Hello from the assistant."), "the answer");
  }, { savesFirst: true });
});
