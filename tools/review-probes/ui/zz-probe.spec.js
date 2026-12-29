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
