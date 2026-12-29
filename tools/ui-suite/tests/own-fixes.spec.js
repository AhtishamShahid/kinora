// Faults of upstream's UI that ours does not have: there is nothing to compare here.
import http from "node:http";
import { deviates, expect, test } from "../lib/harness";
import { at, block, makeDeck, slide, TITLED, words } from "../lib/decks";
import { ask, btn, openDeck, openText, retype, until } from "../lib/editor";
import { providerSettings } from "../lib/seed";

test.use({ server: { name: "own-fixes" } });
test.skip(() => !deviates("own-fixes"), "upstream has these faults");
const TITLE = [200, 130], AWAY = [640, 600];
const DECK = () => [TITLED("One"), TITLED("Two", "16A34A"), TITLED("Three", "E11D48")];
const slides = async (t, id) => (await t.api.get(`/api/v1/ppt/presentation/${id}`)).slides;
const titles = async (t, id) => (await slides(t, id)).map((s) => JSON.stringify(s.ui).match(/"runs":\[(.*?)\]/)?.[1]?.match(/"text":"(.*?)"/)?.[1]);
const settle = async (t) => { for (let i = 0; i < 4; i++) { await t.skipTime(2500); await t.quiet(); } };
/** Holds the chat's request back until the returned function is called. */
const holdChat = async (t) => {
  let release;
  const held = new Promise((resolve) => { release = resolve; });
  await t.page.route(/\/chat\/message\/stream/, async (route) => { await held; await route.continue(); });
  return release;
};

test("an edit made while the assistant works is kept", async ({ t }) => {
  const id = await openDeck(t, DECK());
  // A slide that was edited and saved before, too.
  await retype(t, ...TITLE, "Before");
  await t.slide.click(...AWAY);
  await settle(t);
  const release = await holdChat(t);
  await ask(t, "SUITE_KEEP_EDIT");
  await retype(t, ...TITLE, "My edit");
  await t.slide.click(...AWAY);
  await t.skipTime(400);
  release();
  await until(t, t.page.getByText("Changed slide 3."), "the answer");
  await settle(t);
  expect(await titles(t, id)).toEqual(["My edit", "Two", "Third edit"]);
});

test("text typed while the assistant works stays on its slide", async ({ t }) => {
  const id = await openDeck(t, DECK());
  const release = await holdChat(t);
  await ask(t, "SUITE_KEEP_TEXT");
  await retype(t, ...TITLE, "Typed on one");
  await t.skipTime(200);
  release();
  await until(t, t.page.getByText("Changed slide 3."), "the answer");
  await settle(t);
  expect(await titles(t, id)).toEqual(["Typed on one", "Two", "Third edit"]);
});

test("text typed before the wheel shows the next slide", async ({ t }) => {
  const id = await openDeck(t, DECK());
  await retype(t, ...TITLE, "Typed on one");
  await t.skipTime(200);
  const p = await t.slide.at(...AWAY);
  await t.page.mouse.move(p.x, p.y);
  await t.page.mouse.wheel(0, 120);
  await settle(t);
  expect(await titles(t, id)).toEqual(["Typed on one", "Two", "Three"]);
});

test("a reload while typing", async ({ t }) => {
  const id = await openDeck(t, DECK());
  await retype(t, ...TITLE, "Typed not blurred");
  await t.skipTime(3500);
  let asked = 0;
  t.page.on("dialog", (dialog) => { asked += 1; void dialog.accept(); });
  await t.page.reload();
  await expect.poll(() => titles(t, id)).toEqual(["Typed not blurred", "Two", "Three"]);
  expect(asked, "the browser asks before it leaves").toBe(1);
});

test("typing goes on after a save in the background", async ({ t }) => {
  const id = await openDeck(t, DECK());
  await retype(t, ...TITLE, "Half");
  await t.page.evaluate(() => window.dispatchEvent(new Event("online")));
  await expect.poll(() => titles(t, id)).toEqual(["Half", "Two", "Three"]);
  await t.page.keyboard.type(" and more");
  await t.slide.click(...AWAY);
  await settle(t);
  expect(await titles(t, id)).toEqual(["Half and more", "Two", "Three"]);
});

test("Stop stops the assistant", async ({ t }) => {
  // A model that takes its time, and counts.
  let calls = 0;
  const slow = http.createServer((request, response) => {
    const body = [];
    request.on("data", (chunk) => body.push(chunk));
    request.on("end", () => {
      if (/completions|messages/.test(request.url)) calls += 1;
      setTimeout(() => {
        const forward = http.request(t.stack.mock + request.url, { method: request.method, headers: request.headers }, (answer) => {
          response.writeHead(answer.statusCode, answer.headers);
          answer.pipe(response);
        });
        forward.on("error", () => response.destroy());
        forward.end(Buffer.concat(body));
      }, 700);
    });
  });
  await new Promise((resolve) => slow.listen(0, "127.0.0.1", resolve));
  try {
    await t.api.call("PUT", "/api/v1/admin/provider-settings", providerSettings(`http://127.0.0.1:${slow.address().port}`));
    const id = await openDeck(t, DECK());
    calls = 0;
    await ask(t, "SUITE_LOOP");
    await expect.poll(() => calls, { timeout: 15000 }).toBeGreaterThan(1);
    await t.page.getByRole("button", { name: /^Stop/ }).click();
    const stopped = calls;
    await expect(t.page.getByRole("button", { name: /^Stop/ })).toHaveCount(0);
    await new Promise((resolve) => setTimeout(resolve, 3000));
    expect(calls, "no further steps").toBe(stopped);
    const [title] = await titles(t, id);
    expect(title).toMatch(/^Loop \d$/);
    // The editor shows what the assistant did: an edit now is made to that version.
    await settle(t);
    await openText(t, ...TITLE);
    await t.page.keyboard.press("End");
    await t.page.keyboard.type("!");
    await t.slide.click(...AWAY);
    await settle(t);
    expect((await titles(t, id))[0]).toBe(`${title}!`);
  } finally {
    await t.api.call("PUT", "/api/v1/admin/provider-settings", providerSettings(t.stack.mock));
    slow.closeAllConnections();
    slow.close();
  }
});

test("slides, titles and answers run no scripts", async ({ t }) => {
  const script = "<img src=x onerror=\"window.ran=1\">";
  const bad = [
    slide("f", [words("a", at(100, 100, 900, 90), "Hello", { font: { family: `x">${script}`, size: 40, color: "101323" } })]),
    slide("s", [block("v", at(100, 100, 300, 300), { type: "svg", name: "v", position: { x: 0, y: 0 }, size: { width: 300, height: 300 }, svg: `<svg viewBox="0 0 9 9"></svg>${script}` })]),
  ];
  const ran = () => t.page.evaluate(() => window.ran ?? 0);
  await openDeck(t, bad, { title: `Deck ${script}` });
  await settle(t);
  expect(await ran(), "editor").toBe(0);
  await ask(t, "SUITE_SCRIPT");
  await until(t, t.page.getByText(/^Hi/).last(), "the answer");
  await settle(t);
  expect(await ran(), "chat").toBe(0);
  await t.page.goto(`${t.stack.base}/dashboard`);
  await expect(t.page.getByText(/^Deck/).first()).toBeVisible({ timeout: 20000 });
  await settle(t);
  expect(await ran(), "dashboard").toBe(0);
});

test("Backspace and Delete take whole characters", async ({ t }) => {
  const id = await openDeck(t, DECK());
  const write = async (...keys) => {
    await openText(t, ...TITLE);
    await t.page.keyboard.press("End");
    for (const key of keys) {
      if (/^\w+$/.test(key)) await t.page.keyboard.press(key);
      else await t.page.keyboard.insertText(key);
      await t.page.clock.runFor(200);
    }
    await t.slide.click(...AWAY);
    await settle(t);
    return (await titles(t, id))[0];
  };
  const family = "\u{1F468}\u200D\u{1F469}\u200D\u{1F467}";
  expect(await write(" \u{1F600}", "Backspace")).toBe("One ");
  expect(await write("\u{1F600}!", "Backspace", "Backspace", family, "Backspace", "?")).toBe("One ?");
  expect(await write(`${family}\u{1F600}`, "Home", "ArrowRight", "ArrowRight", "ArrowRight", "ArrowRight", "ArrowRight", "Delete")).toBe("One ?\u{1F600}");
});

test("a deck opened after leaving a generation can be edited", async ({ t }) => {
  const id = await makeDeck(t.api, "Other deck", DECK());
  const generated = await makeDeck(t.api, "Generated deck", DECK());
  const other = t.page.getByText("Other deck").first();
  // The generation never ends.
  await t.page.route(/\/presentation\/stream\//, () => {});
  await t.page.goto(`${t.stack.base}/dashboard`);
  await until(t, other, "the dashboard");
  await t.page.evaluate((url) => {
    window.sameDocument = true;
    window.history.pushState({}, "", url);
    window.dispatchEvent(new PopStateEvent("popstate", { state: {} }));
  }, `/presentation?id=${generated}&stream=true`);
  await until(t, t.page.getByText("Creating your presentation"), "the generation");
  await t.page.goBack();
  await until(t, other, "the dashboard again");
  await other.click();
  await expect(t.page).toHaveURL(new RegExp(id));
  await expect.poll(async () => { await t.skipTime(1000); return btn(t, "Export").isEnabled().catch(() => false); }, { timeout: 20000 }).toBe(true);
  expect(await t.page.evaluate(() => window.sameDocument), "no reload in between").toBe(true);
  await retype(t, ...TITLE, "Edited");
  await t.slide.click(...AWAY);
  await settle(t);
  expect(await titles(t, id)).toEqual(["Edited", "Two", "Three"]);
});
