import fs from "node:fs";
import http from "node:http";
import { expect, test } from "../lib/harness";
import { at, block, slide, TEXTS, THREE_BOXES, TITLED, words } from "../lib/decks";
import { makeDeck } from "../lib/decks";
import { ask, btn, openDeck, openEditor, openText, prompt, ready, retype, typing, until } from "../lib/editor";
import { providerSettings } from "../lib/seed";
test.use({ server: { name: "probe" } });
test.setTimeout(80_000);
const T = [200, 130], AWAY = [640, 600];
const say = (k, v) => console.log(`PROBE ${k}: ${JSON.stringify(v)}`);
const titles = async (t, id) => (await t.api.get(`/api/v1/ppt/presentation/${id}`)).slides.map((s) => JSON.stringify(s.ui).match(/"runs":\[(.*?)\]/)?.[1]?.match(/"text":"(.*?)"/)?.[1]);
const pay = (m) => `<img src=x onerror="window.__pwn=(window.__pwn||[]).concat('${m}')">`;
const pwn = (t) => t.page.evaluate(() => window.__pwn || []);
const DECK = () => [TITLED("One"), TITLED("Two", "16A34A"), TITLED("Three", "E11D48")];
const settle = async (t) => { for (let i = 0; i < 4; i++) { await t.skipTime(2500); await t.quiet(); } };

test("19 title and chat", async ({ t }) => {
  const id = await openDeck(t, DECK(), { title: `Deck ${pay("title")}` });
  await settle(t);
  say("19 editor title", await pwn(t));
  await ask(t, "PROBE_XSS");
  await until(t, t.page.getByText(/^Hi/).last(), "answer");
  await settle(t);
  say("19 chat", await pwn(t));
  await t.page.goto(`${t.stack.base}/dashboard`);
  await expect(t.page.getByText(/^Deck/).first()).toBeVisible({ timeout: 20000 });
  await settle(t);
  say("19 dashboard", await pwn(t));
  const c = await t.page.evaluate(async () => { const r = await fetch("/api/user-config"); const j = await r.json(); return [r.status, j.CUSTOM_LLM_API_KEY, j.PEXELS_API_KEY]; });
  say("19 user-config read from the page", c);
});
test("20 font and svg", async ({ t }) => {
  const f = slide("f", [words("a", at(100, 100, 900, 90), "Hello", { font: { family: `x">${pay("font").replaceAll("'", "`")}`, size: 40, color: "101323" } })]);
  const s = slide("s", [block("v", at(100, 100, 300, 300), { type: "svg", name: "v", position: { x: 0, y: 0 }, size: { width: 300, height: 300 }, svg: `<svg viewBox="0 0 9 9"></svg>${pay("svg")}` })]);
  for (const [k, sl] of [["font", f], ["svg", s]]) {
    const id = await openDeck(t, [sl], { title: `P${k}` });
    await settle(t);
    say(`20 ${k} editor`, await pwn(t));
    await t.page.goto(`${t.stack.base}/dashboard`);
    await expect(t.page.getByText(`P${k}`).first()).toBeVisible({ timeout: 20000 });
    await settle(t);
    say(`20 ${k} dashboard`, await pwn(t));
    await t.api.call("DELETE", `/api/v1/ppt/presentation/${id}`);
  }
  const id = await openDeck(t, DECK());
  await ask(t, "PROBE_SVG");
  await until(t, t.page.getByText("Svg added."), "answer");
  await settle(t);
  say("20 svg by chat tool", [await pwn(t), JSON.stringify((await t.api.get(`/api/v1/ppt/presentation/${id}`)).slides[0].ui).includes("onerror")]);
});
test("30 local edit during chat", async ({ t }) => {
  const id = await openDeck(t, DECK());
  let release; const held = new Promise((r) => { release = r; });
  await t.page.route(/\/chat\/message\/stream/, async (r) => { await held; await r.continue(); });
  await ask(t, "PROBE_THREE_A");
  await retype(t, ...T, "My edit");
  await t.slide.click(...AWAY);
  await t.skipTime(400);
  const n = t.saves;
  release();
  await until(t, t.page.getByText("Changed slide 3."), "answer");
  await settle(t);
  await settle(t);
  say("30 titles", [await titles(t, id), "saves after edit", t.saves - n]);
  await btn(t, "Undo").click().catch(() => {}); await settle(t);
  say("30 titles after Undo", await titles(t, id));
});
for (const chatty of [false, true]) test(`31 ${chatty ? "follow mode" : "wheel"} while typing`, async ({ t }) => {
  const id = await openDeck(t, DECK());
  let release; const held = new Promise((r) => { release = r; });
  if (chatty) {
    await t.page.route(/\/chat\/message\/stream/, async (r) => { await held; await r.continue(); });
    await ask(t, "PROBE_THREE_B");
  }
  await retype(t, ...T, "Typed on one");
  await t.skipTime(200);
  if (chatty) { release(); await until(t, t.page.getByText("Changed slide 3."), "answer"); }
  else { const p = await t.slide.at(...AWAY); await t.page.mouse.move(p.x, p.y); await t.page.mouse.wheel(0, 120); }
  await settle(t); await settle(t);
  say(`31 ${chatty ? "follow" : "wheel"}`, await titles(t, id));
});
test("32 reload while typing", async ({ t }) => {
  const id = await openDeck(t, DECK());
  await retype(t, ...T, "Typed not blurred");
  await t.skipTime(3500); await t.quiet(); await t.skipTime(1500); await t.quiet();
  say("32 before reload", [await titles(t, id), t.saves]);
  let dialogs = 0; t.page.on("dialog", (d) => { dialogs++; d.accept(); });
  await t.page.reload(); await ready(t); await settle(t);
  say("32 after reload", [await titles(t, id), "dialogs", dialogs, "saves", t.saves]);
  // Leaving inside the app and exporting are other ways to lose it.
  await retype(t, ...T, "Typed then dashboard");
  await t.page.evaluate(() => { history.back(); });
  await settle(t);
  say("32 after history.back", [await titles(t, id), t.page.url()]);
});
test("33 leave during generation", async ({ t }) => {
  const id = await makeDeck(t.api, "Other", DECK());
  const gen = await makeDeck(t.api, "Gen", DECK());
  await t.page.route(/\/presentation\/stream\//, () => {});
  await t.page.goto(`${t.stack.base}/dashboard`);
  await expect.poll(async () => { await t.skipTime(500); return t.page.getByText("Other").first().isVisible(); }, { timeout: 25000 }).toBe(true);
  await t.page.evaluate((u) => { window.__same = 1; if (window.next?.router) window.next.router.push(u); else { window.history.pushState({}, "", u); window.dispatchEvent(new PopStateEvent("popstate", { state: {} })); } }, `/presentation?id=${gen}&stream=true`);
  for (let k = 0; k < 6; k++) { await t.skipTime(1000); await new Promise((r) => setTimeout(r, 400)); }
  say("33 generating", [t.page.url().includes("stream=true"), await btn(t, "Export").count()]);
  await t.page.goBack();
  await expect.poll(async () => { await t.skipTime(500); return t.page.getByText("Other").first().isVisible(); }, { timeout: 25000 }).toBe(true);
  say("33 same document", [t.page.url(), await t.page.evaluate(() => window.__same)]);
  await t.page.getByText("Other").first().click();
  for (let i = 0; i < 6; i++) { await t.skipTime(2000); await new Promise((r) => setTimeout(r, 400)); }
  const state = async () => ({ url: t.page.url().replace(id, "OTHER").replace(gen, "GEN"), exportOff: await btn(t, "Export").isDisabled().catch(() => "none"), blankBtn: await btn(t, "Blank").count(), spin: await t.page.locator("[id^=slide-] .animate-spin").count() });
  say("33 other deck", await state());
  await t.page.unroute(/\/presentation\/stream\//);
  await t.page.reload(); await ready(t); await settle(t);
  say("33 after reload", await state());
});
test("34 stop", async ({ t }) => {
  let calls = 0;
  const px = http.createServer((q, s) => { const b = []; q.on("data", (d) => b.push(d)); q.on("end", () => { if (/completions|messages/.test(q.url)) calls++; setTimeout(() => { const r = http.request(t.stack.mock + q.url, { method: q.method, headers: q.headers }, (a) => { s.writeHead(a.statusCode, a.headers); a.pipe(s); }); r.on("error", () => s.destroy()); r.end(Buffer.concat(b)); }, /completions/.test(q.url) ? 700 : 0); }); });
  await new Promise((r) => px.listen(0, "127.0.0.1", r));
  try {
    await t.api.call("PUT", "/api/v1/admin/provider-settings", providerSettings(`http://127.0.0.1:${px.address().port}`));
    const id = await openDeck(t, DECK());
    calls = 0;
    await ask(t, "PROBE_LOOP");
    await expect.poll(() => calls, { timeout: 15000 }).toBeGreaterThan(1);
    await t.page.getByRole("button", { name: /^Stop/ }).click();
    const at = [calls, (await titles(t, id))[0]];
    await expect(t.page.getByRole("button", { name: /^Stop/ })).toHaveCount(0);
    await new Promise((r) => setTimeout(r, 9000));
    say("34 at stop / 9 s later (model calls, title)", [at, [calls, (await titles(t, id))[0]]]);
    say("34 shown", await t.page.evaluate(() => document.body.innerText.match(/Loop \w+\.?/g)));
  } finally { px.closeAllConnections(); px.close(); }
});
test("35 emoji", async ({ t }) => {
  const id = await openDeck(t, DECK());
  const bad = []; t.page.on("response", async (r) => { if (/slide_update/.test(r.url())) bad.push([r.status(), /\\ud83d(?!\\ude00)/i.test(r.request().postData() || ""), (await r.text().catch(() => "")).slice(0, 160)]); });
  await openText(t, ...T);
  await t.page.keyboard.press("End");
  await t.page.keyboard.insertText(" \u{1F600}"); await t.page.clock.runFor(300);
  await t.page.keyboard.press("Backspace"); await t.page.clock.runFor(300);
  await t.slide.click(...AWAY);
  await settle(t);
  say("35", [await titles(t, id), bad]);
  bad.length = 0;
  await openText(t, ...T); await t.page.keyboard.press("Home");
  await t.page.keyboard.type("more "); await t.slide.click(...AWAY); await settle(t);
  say("35 later edit of the same slide", [await titles(t, id), bad]);
  say("35 not saved notice", await t.page.evaluate(() => document.body.innerText.match(/Not saved[^\n]*|could not be saved[^\n]*/gi)));
});
