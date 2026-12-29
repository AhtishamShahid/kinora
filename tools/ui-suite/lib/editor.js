// Shared moves in the slide editor.
import { expect } from "playwright/test";
import { makeDeck } from "./decks";

/** Creates a deck, opens it in the editor and follows what gets saved. */
export async function openDeck(t, slides, { title = "Suite deck", url = "", extra } = {}) {
  const id = await makeDeck(t.api, title, slides, extra);
  await t.watch(id);
  await openEditor(t, id, url);
  return id;
}
export async function openEditor(t, id, url = "") {
  await t.page.goto(`${t.stack.base}/presentation?id=${id}${url}`);
  // The first page of a fresh server takes longer.
  await expect(t.page.getByRole("button", { name: "Export" })).toBeVisible({ timeout: 30_000 });
  await expect(t.page.getByRole("complementary", { name: "Presentation slides" }).getByRole("button", { name: /^1\b/ })).toBeVisible();
  await ready(t);
  await t.slide.box();
  await t.quiet();
  await t.page.evaluate(() => document.fonts.ready.then(() => 0));
}
/** The splash is gone. Upstream keeps it for at least 3 s, which the page's clock skips. */
export async function ready(t) {
  await expect.poll(async () => {
    if (!(await t.page.getByText(/^(Loading (Presenton|Kinora)|(Presenton|Kinora) wird geladen|جارٍ تحميل (Presenton|Kinora))\.\.\.$/).count())) return true;
    await t.skipTime(1000);
    return false;
  }, { message: "the splash is gone", intervals: [50] }).toBe(true);
}
export const btn = (t, name, opts = {}) => t.page.getByRole("button", { name, exact: true, ...opts });
/** A labelled field; several may exist while panels overlap, the newest is meant. */
export const field = (t, name) => t.page.getByRole("textbox", { name, exact: true }).last();
export const slider = (t, name) => t.page.getByRole("slider", { name, exact: true }).last();
/** Sets a native colour or range field the way a picker does: value first, then release. */
export async function setValue(locator, value) {
  await locator.fill(String(value));
  await locator.dispatchEvent("pointerup");
  await locator.blur();
}
/** Types a number into a toolbar field. */
export async function setNumber(locator, value) { await locator.fill(String(value)); await locator.press("Enter"); }
export const undo = (t) => t.page.keyboard.press("Control+z");
export const redo = (t) => t.page.keyboard.press("Control+Shift+z");
/** Chooses an entry of a button's drop-down menu. */
export async function choose(t, button, item) {
  await btn(t, button).last().click();
  await t.page.getByRole("menuitem", { name: item instanceof RegExp ? item : new RegExp(`^${item}`) }).click();
}
/** Waits until typed characters go into a text field on the slide, and its caret has come to rest. */
export async function typing(t) {
  await expect.poll(() => t.page.evaluate(() => {
    const e = document.activeElement;
    return Boolean(e && (e.isContentEditable || /^(INPUT|TEXTAREA)$/.test(e.tagName)));
  }), { message: "the text editor has the focus", intervals: [30] }).toBe(true);
  let last;
  await expect.poll(async () => {
    await frames(t, 50);
    const now = await t.page.evaluate(() => {
      const e = document.activeElement, s = getSelection();
      return e.isContentEditable ? [s.focusNode?.textContent, s.focusOffset, s.anchorOffset].join() : [e.value, e.selectionStart, e.selectionEnd].join();
    });
    const same = now === last;
    last = now;
    return same;
  }, { message: "the caret has come to rest", intervals: [50] }).toBe(true);
}
/** Double-clicks a piece of text and waits for its editor. */
export async function openText(t, x, y) { await t.slide.dblclickText(x, y); await typing(t); }
export async function retype(t, x, y, value) {
  await openText(t, x, y);
  await t.page.keyboard.press("Control+a");
  await t.page.keyboard.type(value);
}
/** Sets a colour through a button that opens the browser's own picker: fills the colour field that lies on the button. */
export async function pickColor(t, button, value) {
  const b = await btn(t, button).last().boundingBox();
  const inputs = t.page.locator("input[type=color]");
  for (const input of await inputs.all()) {
    const c = await input.boundingBox();
    if (c && c.x < b.x + b.width && c.x + c.width > b.x && c.y < b.y + b.height && c.y + c.height > b.y) {
      await input.evaluate((e, v) => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(e, v);
        e.dispatchEvent(new Event("input", { bubbles: true }));
        e.dispatchEvent(new Event("change", { bubbles: true }));
        e.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      }, value);
      return;
    }
  }
  throw new Error(`no colour field on "${button}"`);
}
/** The controls a region offers: role, accessible name, value and whether they are off. For recordings. */
export async function controls(region) {
  const yaml = await region.ariaSnapshot();
  return yaml.split("\n").map((l) => l.match(/^\s*- '?(button|textbox|spinbutton|combobox|switch|slider|searchbox|checkbox|tab|link|heading|menuitem|radio)\b(?: "((?:[^"\\]|\\.)*)")?(.*?)'?$/))
    .filter(Boolean).map(([, role, name = "", rest]) => `${role} ${name.replace(/\\"/g, '"')}${/\[disabled\]/.test(rest) ? " (off)" : ""}${/\[checked\]|\[pressed\]|\[selected\]/.test(rest) ? " (on)" : ""}`.trim());
}
/** Opens the assistant and sends one message; resolves when its answer is complete. */
export const prompt = (t) => t.page.getByPlaceholder(/^Ask (anything|about)/).first();
export async function ask(t, text) {
  if (!(await prompt(t).isVisible())) await btn(t, "AI").click();
  await expect(prompt(t)).toBeVisible();
  await prompt(t).fill(text);
  await prompt(t).press("Enter");
}
/** Moves the page's clock on until something shows; for waits the page itself puts in. */
export async function until(t, locator, message) {
  await expect.poll(async () => {
    if (await locator.isVisible()) return true;
    await t.skipTime(500);
    return false;
  }, { message, intervals: [60], timeout: 25_000 }).toBe(true);
}
/** Lets the page's timers and animation frames run for a while. */
export const frames = (t, ms = 300) => t.page.clock.runFor(ms);

/** Moves an item of a sortable list with the keyboard: Space, arrows, Space. Each key takes effect before the next. */
export async function moveWithKeys(t, item, keys = ["ArrowDown"]) {
  const state = () => t.page.evaluate(() => {
    const said = [...document.querySelectorAll("[aria-live]")].map((e) => e.textContent).join("|");
    const at = document.activeElement?.getBoundingClientRect();
    return `${said} ${at?.x},${at?.y}`;
  });
  await item.focus();
  for (const k of ["Space", ...keys, "Space"]) {
    const before = await state();
    await t.page.keyboard.press(k);
    await expect.poll(async () => { await frames(t, 100); return (await state()) !== before; }, { message: `${k} has an effect`, intervals: [40] }).toBe(true);
    // The effect is complete when nothing changes any more.
    let last;
    await expect.poll(async () => { await frames(t, 100); const s = await state(); const same = s === last; last = s; return same; }, { message: `${k} is done`, intervals: [60] }).toBe(true);
  }
}
