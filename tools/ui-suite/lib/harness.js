// Fixtures of every test: a server of its own per file, a signed-in page, and `t`, which records
// what each step made the UI do (requests, saved deck, picture) or compares it with the recording.
import fs from "node:fs";
import path from "node:path";
import { test as base, expect } from "playwright/test";
import { Api, REPO, SUITE, startStack } from "./stack";
import { OPT } from "./options";
import { providerSettings } from "./seed";
import { Names, clean, compare, deckView, diff } from "./normalise";
import { shrinkAndCompare } from "./image";
import { patientKeyboard, SlideView } from "./slide";
import { AMBIENT_READS, DEVIATIONS } from "../deviations";

export { expect };
export const FIXTURES = path.join(REPO, "parity/fixtures");
const RECORDINGS = path.join(SUITE, "recordings");
export const isUpstream = OPT.target === "upstream";

/** Whether a declared difference applies to the UI under test. */
export function deviates(id) {
  if (!DEVIATIONS[id]) throw new Error(`undeclared deviation ${id}`);
  return !isUpstream;
}

const EMPTY = { reads: [], writes: [], saved: {}, value: null };
const DECK_SAVES = /^\/api\/v1\/ppt\/presentation\/(slide_update|update)$/;

class Recorder {
  constructor({ page, context, stack, api, info, scratch }) {
    Object.assign(this, { page, context, stack, api, info, scratch });
    this.slide = new SlideView(page);
    this.names = new Names();
    this.steps = {};
    this.order = [];
    this.log = [];
    this.open = new Set();
    this.lastActivity = 0;
    this.saves = 0;
    this.failures = [];
    this.outside = new Set();
    this.pageErrors = [];
    this.file = path.basename(info.titlePath[0]).replace(/\.spec\.js$/, "");
    this.recording = readJson(path.join(RECORDINGS, `${this.file}.json`))[info.title];
    page.on("request", (r) => this.#request(r));
    page.on("requestfinished", (r) => this.#done(r));
    page.on("requestfailed", (r) => this.#done(r));
    // A new document ends the old one's requests, and the browser does not always say so.
    let answered = false, committed = 0;
    page.on("request", (r) => { r.suiteStart = Date.now(); });
    page.on("response", (r) => { if (r.request().isNavigationRequest() && r.frame() === page.mainFrame()) answered = true; });
    page.on("framenavigated", (f) => { if (f === page.mainFrame() && answered) { answered = false; committed = Date.now(); } });
    page.on("domcontentloaded", () => { for (const r of this.open) if (r.suiteStart < committed) this.open.delete(r); });
    page.on("pageerror", (e) => this.pageErrors.push(String(e).split("\n")[0]));
  }

  #request(r) {
    const u = new URL(r.url());
    if (u.protocol !== "http:") return;
    this.open.add(r);
    this.lastActivity = Date.now();
    if (!u.pathname.startsWith("/api/")) return;
    const method = r.method();
    const read = method === "GET";
    if (read && AMBIENT_READS.some((x) => x.test(u.pathname))) return;
    for (const [k, v] of [...u.searchParams]) if (/^\d{4}-\d\d-\d\dT/.test(v)) u.searchParams.set(k, "TIME");
    u.searchParams.sort();
    const entry = { call: `${method} ${this.names.text(u.pathname + u.search)}`, read };
    if (!read) entry.body = this.#body(r, u.pathname);
    this.log.push(entry);
  }
  #body(r, pathname) {
    const type = r.headers()["content-type"] || "";
    if (type.startsWith("multipart/")) {
      const raw = r.postDataBuffer()?.toString("latin1") || "";
      return [...raw.matchAll(/name="([^"]+)"(?:; filename="([^"]+)")?/g)].map((m) => (m[2] ? `${m[1]}: ${m[2]}` : m[1])).sort();
    }
    let body = r.postData();
    if (!body) return undefined;
    try { body = JSON.parse(body); } catch { return this.names.text(body).slice(0, 2000); }
    // The saved deck is compared itself; here only which slides were sent.
    if (DECK_SAVES.test(pathname)) return body.slide ? `slide ${body.slide.index}` : body.slides ? `${body.slides.length} slides, title ${JSON.stringify(body.title)}` : body.title;
    return clean(body, this.names);
  }
  #done(r) {
    if (!this.open.delete(r)) return;
    this.lastActivity = Date.now();
    if (DECK_SAVES.test(new URL(r.url()).pathname)) this.saves++;
  }

  /** Waits until the UI has had no request open for a moment (streams included). */
  async quiet(ms = 120) {
const end = Date.now() + 30_000;
    while (this.open.size || Date.now() - this.lastActivity <= ms) {
      if (Date.now() > end) throw new Error(`requests do not finish: ${[...this.open].map((r) => `${r.method()} ${r.url()}`).join(", ") || "one after the other"}`);
      await new Promise((r) => setTimeout(r, 30));
    }
  }

  /** Lets the UI's own timers run ahead, so nobody waits for debounces. */
  async skipTime(ms = 2500) { await this.page.clock.fastForward(ms); }

  /** Follow this deck's saved state from now on. */
  async watch(deckId) {
    this.deckId = deckId;
    this.before = await this.saved();
  }
  async saved() { return deckView(await this.api.get(`/api/v1/ppt/presentation/${this.deckId}`)); }

  /** A step that must not change the deck; its requests are recorded. */
  async step(name, fn, opts = {}) {
    if (this.steps[name]) throw new Error(`two steps named "${name}"`);
    this.order.push(name);
    this.steps[name] = {};
    this.log = [];
    const result = await base.step(name, () => fn());
    await base.step("settle", async () => {
      await this.quiet();
      if (opts.edit) await this.#waitForSave(name);
      // Ours saves pending changes before some actions; upstream's timer does it later.
      const saving = (e) => opts.savesFirst && deviates("saves-on-leave") && /^PATCH .*\/presentation\/(slide_)?update/.test(e.call);
      const writes = this.log.filter((e) => !e.read && !saving(e) && !(opts.edit && e.call.startsWith("PATCH /api/v1/ppt/presentation/")))
        .map((e) => ({ call: e.call, ...(e.body !== undefined && { body: e.body }) }));
      const reads = [...new Set(this.log.filter((e) => e.read).map((e) => e.call))].sort();
      const got = {};
      if (reads.length && opts.reads !== false) got.reads = reads;
      if (writes.length) got.writes = writes.sort((a, b) => a.call.localeCompare(b.call));
      if (opts.edit) {
        const now = await this.saved();
        got.saved = diff(this.before, now);
        this.before = now;
      } else if (this.deckId && opts.reload) this.before = await this.saved();
      this.#check(name, got);
    });
    if (opts.shot) await this.shot(name, opts.shot === true ? {} : opts.shot);
    return result;
  }
  /** A step that changes the deck: waits for the autosave and records what it saved. */
  edit(name, fn, opts = {}) { return this.step(name, fn, { ...opts, edit: true }); }

  /** Records any other observable, such as the fields a dialog offers. */
  record(name, value) {
    if (this.steps[name]) throw new Error(`two steps named "${name}"`);
    if (deviates("own-brand") && this.recording?.[name]) this.recording[name] = ownBrand(this.recording[name]);
    this.#check(name, { value: clean(value, this.names) });
  }

  /** Makes the autosave due and checks that nothing was written. */
  async nothingSaved(name, fn) {
    await this.step(name, async () => { await fn(); await this.skipTime(); await this.skipTime(300); });
    const deck = await this.saved();
    expect.soft(diff(this.before, deck), `${name}: the saved deck is unchanged`).toEqual({});
  }

  async #waitForSave(name) {
    const start = this.saves0 ?? 0;
    await expect.poll(async () => {
      if (this.saves > start && this.open.size === 0) return true;
      await this.skipTime(2100);
      return false;
    }, { message: `"${name}" is saved`, intervals: [80], timeout: 12_000 }).toBe(true);
    await this.quiet();
    this.saves0 = this.saves;
  }

  #check(name, got) {
    if (OPT.record) { this.steps[name] = got; return; }
    this.steps[name] = got;
    const want = this.recording?.[name];
    if (!want) { this.fail(`${name}: no recording (record against upstream first)`); return; }
    for (const part of ["reads", "writes", "saved", "value"]) {
      const lines = compare(want[part] ?? EMPTY[part], got[part] ?? EMPTY[part], part);
      if (lines.length) this.fail(`${name}:\n    ${lines.slice(0, 25).join("\n    ")}`);
    }
  }
  fail(message) { this.failures.push(message); }

  /**
   * Compares a picture of the slide, a locator, or the page.
   * opts: { of: "slide"|"page"|locator, mask: [locators], own: id of a deviation that changes the picture, allow: share of 8x8 blocks that may differ }
   */
  /** Where our name and logo are in a picture, in parts of its size. */
  async #brand(of) {
    const area = of === "slide" ? await this.slide.box() : of === "page" ? { x: 0, y: 0, ...this.page.viewportSize() } : await of.boundingBox();
    const boxes = await this.page.locator('[data-brand], img[src*="/cloud"]').evaluateAll((all) => all.map((e) => e.getBoundingClientRect().toJSON()));
    return boxes.filter((b) => b.width).map((b) => [(b.x - area.x) / area.width, (b.y - area.y) / area.height, (b.right - area.x) / area.width, (b.bottom - area.y) / area.height]);
  }

  async shot(name, { of = "slide", mask = [], allow = 0.004, own } = {}) {
    if (OPT.browser !== "chromium") return; // references are Chromium's
    const page = this.page;
    await page.evaluate(() => document.fonts.ready.then(() => 0));
    const take = async () => {
      const style = "*,*::before,*::after{transition:none!important;animation:none!important;caret-color:transparent!important}";
      const opts = { animations: "disabled", caret: "hide", mask, maskColor: "#888", style };
      if (of === "slide") {
        const b = await this.slide.box();
        const x = Math.max(0, b.x), y = Math.max(0, b.y);
        return page.screenshot({ ...opts, clip: { x, y, width: Math.min(b.width, 1440 - x), height: b.height } });
      }
      return of === "page" ? page.screenshot(opts) : of.screenshot(opts);
    };
    // A picture that a declared deviation changes has a second reference, made from our UI (--record-own).
    const mine = own && deviates(own), record = mine ? OPT.recordOwn : OPT.record;
    const rel = path.join(mine ? "shots-ours" : "shots", this.file, `${slug(this.info.title)}--${slug(name)}.webp`);
    const file = path.join(RECORDINGS, rel);
    // Stable means: two pictures in a row are the same.
    let png = await take();
    await expect.poll(async () => { const next = await take(); const same = next.equals(png); png = next; return same; },
      { message: `${name}: the picture stands still`, intervals: [100], timeout: 10_000 }).toBe(true);
    const ref = record || !fs.existsSync(file) ? undefined : fs.readFileSync(file);
    const brand = deviates("own-brand") ? await this.#brand(of) : [];
    const r = await shrinkAndCompare(this.scratch, png, ref, brand);
    if (record) {
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, r.webp);
    } else if (!ref) this.fail(`${name}: no reference picture`);
    else if (r.bad > allow || r.worst > 90) {
      await this.info.attach(`${name}-now.png`, { body: png, contentType: "image/png" });
      const out = this.info.outputPath(`${slug(name)}.png`);
      fs.writeFileSync(out, png);
      this.fail(`${name}: picture differs in ${(r.bad * 100).toFixed(2)} % of blocks, worst ${r.worst.toFixed(0)}/255 at ${r.where || r.note}; see ${out}, reference ${path.relative(SUITE, file)}`);
    }
  }

  finish() {
    if (OPT.record) {
      if (this.info.status === this.info.expectedStatus) {
        const file = path.join(RECORDINGS, `${this.file}.json`);
        const all = readJson(file);
        all[this.info.title] = this.steps;
        writeRecording(file, all);
      }
    } else for (const name of Object.keys(this.recording || {})) if (!this.steps[name] && this.info.status === "passed") this.fail(`step "${name}" was recorded but not run`);
    for (const e of this.pageErrors) this.info.annotations.push({ type: "page error", description: e });
    if (this.failures.length) throw new Error(`differs from upstream in ${this.failures.length} place(s)\n  ${this.failures.join("\n  ")}`);
  }
}

/** What upstream's recording says, with our name and without the links we do not have. */
function ownBrand(v) {
  if (Array.isArray(v)) return v.filter((x) => !/discord\.com\/invite|github\.com\/presenton\/presenton$/.test(x)).map(ownBrand);
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, ownBrand(x)]));
  return typeof v === "string" ? v.replace("Presenton dashboard", "Kinora dashboard").replace("opened in Presenton 0.9.2-beta", "opened in Kinora") : v;
}
const slug = (s) => s.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 60);
const readJson = (f) => (fs.existsSync(f) ? JSON.parse(fs.readFileSync(f, "utf8")) : {});
/** One line per step, so that recordings stay small and their changes readable. */
function writeRecording(file, all) {
  const body = Object.keys(all).sort().map((t) => `${JSON.stringify(t)}: {\n${Object.entries(all[t]).map(([s, v]) => `  ${JSON.stringify(s)}: ${JSON.stringify(v)}`).join(",\n")}\n}`).join(",\n");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `{\n${body}\n}\n`);
}

export const test = base.extend({
  // { name, seed: false for an empty instance, env, settings }: files with different values get different servers.
  server: [{ name: "shared" }, { option: true, scope: "worker" }],
  stack: [async ({ server }, use, info) => {
    const work = path.join(OPT.work, `w${info.workerIndex}-${server.name}`);
    const stack = await startStack({ ...OPT, work, seed: server.seed === false ? null : OPT.seed, env: server.env });
    if (server.seed !== false && !server.noLogin) {
      stack.admin = await new Api(stack.api).login();
      await stack.admin.call("PUT", "/api/v1/admin/provider-settings", providerSettings(stack.mock, server.settings));
    }
    await use(stack);
    await stack.stop();
    fs.rmSync(stack.data, { recursive: true, force: true });
  }, { scope: "worker", timeout: 120_000 }],
  api: async ({ stack }, use) => { await use(stack.admin || new Api(stack.api)); },
  signedIn: [true, { option: true }],
  scratchPage: [async ({ browser }, use) => {
    const c = await browser.newContext();
    await use(await c.newPage());
    await c.close();
  }, { scope: "worker" }],
  context: async ({ context, stack, api, signedIn }, use) => {
    if (signedIn && api.token) await context.addCookies([{ name: "presenton_session", value: api.token, domain: "127.0.0.1", path: "/" }]);
    // The one-time hint and guide have tests of their own.
    await context.addInitScript(() => {
      if (window.top !== window || sessionStorage.getItem("suite-first-visit")) return;
      localStorage.setItem("presenton:editor-navigation-hint:v1", "seen");
      localStorage.setItem("presenton_generate_guide_v3", "seen");
    });
    await context.clock.install();
    context.outside = new Set();
    await context.route((u) => u.hostname !== "127.0.0.1", (route) => {
      context.outside.add(new URL(route.request().url()).hostname);
      return route.abort();
    });
    // Upstream asks GitHub itself, ours through the server; both get the same answer.
    await context.route((u) => u.pathname === "/api/github-stars" || u.hostname === "api.github.com", (r) => r.fulfill({ status: 200, contentType: "application/json", body: '{"stargazers_count":4200,"stars":4200}' }));
    // Upstream's Node server exports with its own Chromium runtime. The suite tests the UI, so the
    // Rust server, which has the same endpoint, answers for both.
    if (isUpstream) await context.route((u) => u.pathname.startsWith("/api/export-presentation"), async (route) => {
      const r = route.request();
      const u = new URL(r.url());
      const res = await route.fetch({ url: stack.api + u.pathname + u.search }).catch(() => null);
      return res ? route.fulfill({ response: res }).catch(() => {}) : route.abort().catch(() => {});
    });
    await use(context);
  },
  t: async ({ page, context, stack, api, scratchPage }, use, info) => {
    patientKeyboard(page);
    const t = new Recorder({ page, context, stack, api, info, scratch: scratchPage });
    await use(t);
    await context.unrouteAll({ behavior: "ignoreErrors" });
    if (!isUpstream) expect([...context.outside].filter((h) => /mixpanel/.test(h)), "our UI never asks for Mixpanel").toEqual([]);
    for (const h of context.outside) info.annotations.push({ type: "outside host", description: h });
    t.finish();
  },
});

/** `covers("ED-TEXT-05", ...)`: the inventory ids a test proves. */
export const covers = (...ids) => ({ annotation: ids.map((id) => ({ type: "covers", description: id })) });
