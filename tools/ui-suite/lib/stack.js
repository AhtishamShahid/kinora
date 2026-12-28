// Starts what a browser needs: a private mock model provider, the Rust server on its own
// data directory, and the UI under test (upstream's Node server, or files the Rust server serves).
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";

export const SUITE = path.resolve(__dirname, "..");
export const REPO = path.resolve(SUITE, "../..");
export const ADMIN = { username: "admin", password: "admin-password-1" };

export function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer().once("error", reject);
    s.listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => resolve(port)); });
  });
}

async function until(what, fn, alive, ms = 60_000) {
  const end = Date.now() + ms;
  for (;;) {
    alive();
    if (await fn().catch(() => false)) return;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

const running = new Set();
function start(cmd, args, { env, cwd, log }) {
  const out = fs.openSync(log, "a");
  const child = spawn(cmd, args, { env, cwd, stdio: ["ignore", out, out] });
  fs.closeSync(out);
  running.add(child);
  child.once("exit", () => running.delete(child));
  return child;
}
function stop(child) {
  if (!child || child.exitCode !== null || child.signalCode) return Promise.resolve();
  return new Promise((resolve) => {
    child.once("exit", resolve);
    child.kill("SIGTERM");
    setTimeout(() => child.kill("SIGKILL"), 5000).unref();
  });
}
process.on("exit", () => { for (const c of running) c.kill("SIGKILL"); });
for (const sig of ["SIGINT", "SIGTERM"]) process.on(sig, () => process.exit(130));

/** The parent's variables a child may need; never provider keys or anything else of the caller's. */
function baseEnv() {
  const env = {};
  for (const k of ["PATH", "HOME", "LANG", "TMPDIR", "LD_LIBRARY_PATH", "TESSDATA_PREFIX"]) if (process.env[k]) env[k] = process.env[k];
  return env;
}

/**
 * opts: { target: "upstream"|"ours", bins, upstreamDir, uiDir, uiNode, work, seed, env }
 * Returns { base, api, data, mock, stop, fetch }.
 */
export async function startStack(opts) {
  const { work, target } = opts;
  fs.mkdirSync(work, { recursive: true });
  const data = path.join(work, "appdata");
  if (opts.seed) execFileSync("cp", ["-r", opts.seed, data]);
  for (const d of ["exports", "images", "uploads", "fonts", "templates", "pptx-to-html", "pptx-to-json"]) fs.mkdirSync(path.join(data, d), { recursive: true });
  const tmp = path.join(work, "tmp");
  fs.mkdirSync(tmp, { recursive: true });
  const [mockPort, apiPort, nodePort] = [await freePort(), await freePort(), await freePort()];
  const mock = `http://127.0.0.1:${mockPort}`;

  // The canned third-party answers hold absolute links to the mock itself.
  const routes = [
    ...JSON.parse(fs.readFileSync(path.join(SUITE, "mock/ext-routes.json"), "utf8")),
    ...JSON.parse(fs.readFileSync(path.join(REPO, "parity/mock/ext-routes.json"), "utf8")),
  ].map((r) => (r.file ? { ...r, file: path.resolve(REPO, "parity/mock", r.file) } : r));
  fs.writeFileSync(path.join(work, "ext.json"), JSON.stringify(routes).replaceAll("http://127.0.0.1:11999", mock));
  const rules = ["mock/llm-script.json", path.join(REPO, "parity/mock/llm-script.json")]
    .flatMap((f) => JSON.parse(fs.readFileSync(path.resolve(SUITE, f), "utf8")).rules);
  fs.writeFileSync(path.join(work, "llm.json"), JSON.stringify({ rules }));
  const rec = path.join(work, "rec");
  const children = [];
  children.push(start(path.join(opts.bins, "parity-mock-llm"),
    ["--addr", `127.0.0.1:${mockPort}`, "--record-dir", rec, "--script", path.join(work, "llm.json"), "--ext", path.join(work, "ext.json")],
    { env: baseEnv(), cwd: work, log: path.join(work, "mock.log") }));

  const up = opts.upstreamDir;
  const pub = path.join(up, "servers/nextjs/public");
  const api = `http://127.0.0.1:${apiPort}`;
  const base = target === "upstream" ? `http://127.0.0.1:${nodePort}` : api;
  const shared = {
    APP_DATA_DIRECTORY: data, TEMP_DIRECTORY: tmp, USER_CONFIG_PATH: path.join(data, "userConfig.json"),
    DISABLE_ANONYMOUS_TRACKING: "true", PRESENTON_COMMUNITY_ENABLED: "true", NEXT_PUBLIC_URL: base,
    PRESENTATION_GENERATION_MODE: "both", ...opts.env,
  };
  const server = { ...baseEnv(), ...shared,
    PRESENTON_LISTEN: `127.0.0.1:${apiPort}`, MEM0_ENABLED: "false",
    PRESENTON_COMMUNITY_API_URL: `${mock}/_ext/community`, PARITY_EXT_BASE: `${mock}/_ext`,
    PARITY_EXT_HOSTS: "api.pexels.com,pixabay.com,api.anthropic.com,openrouter.ai,api.presenton.ai,auth.openai.com,chatgpt.com,generativelanguage.googleapis.com,api.openai.com,api.github.com,fonts.googleapis.com",
    PRESENTON_TEMPLATES_DIR: path.join(up, "templates"), PRESENTON_STATIC_DIR: path.join(up, "servers/fastapi/static"),
    PRESENTON_NEXTJS_PUBLIC_DIR: pub,
    PRESENTON_ICON_STORE: path.join(REPO, "crates/presenton-server/data/icons/icons-vectorstore.bin"),
    PRESENTON_FASTEMBED_ICON_CACHE_DIR: path.join(up, "servers/fastapi/fastembed_cache"),
  };
  if (process.env.PUPPETEER_EXECUTABLE_PATH) server.PUPPETEER_EXECUTABLE_PATH = process.env.PUPPETEER_EXECUTABLE_PATH;
  if (target === "ours" && opts.uiDir) server.PRESENTON_UI_DIR = opts.uiDir;
  children.push(start(path.join(opts.bins, "presenton"), [], { env: server, cwd: work, log: path.join(work, "server.log") }));
  if (target === "upstream")
    children.push(start("node", ["server.js"], {
      env: { ...baseEnv(), ...shared, PRESENTON_APP_ROOT: up, NODE_ENV: "production", HOSTNAME: "127.0.0.1", PORT: String(nodePort), FAST_API_INTERNAL_URL: api },
      cwd: opts.uiDir, log: path.join(work, "node.log"),
    }));

  const alive = () => children.forEach((c) => { if (c.exitCode !== null) throw new Error(`a server exited at start, see ${work}`); });
  const ok = (url) => async () => (await fetch(url)).status < 500;
  await until("the server", ok(`${api}/api/v1/auth/status`), alive);
  if (target === "upstream") await until("upstream's UI", ok(`${base}/api/v1/auth/status`), alive);
  return { base, api, data, mock, work, rec, stop: async () => { await Promise.all(children.map(stop)); } };
}

/** A small API client that keeps the session cookie. */
export class Api {
  constructor(base) { this.base = base; this.cookie = ""; }
  async raw(method, url, body) {
    const headers = this.cookie ? { cookie: this.cookie } : {};
    if (body !== undefined && !(body instanceof FormData)) { headers["content-type"] = "application/json"; body = JSON.stringify(body); }
    const r = await fetch(this.base + url, { method, headers, body });
    const set = r.headers.getSetCookie().find((c) => c.startsWith("presenton_session="));
    if (set) this.cookie = set.split(";")[0];
    return r;
  }
  async call(method, url, body) {
    const r = await this.raw(method, url, body);
    const text = await r.text();
    if (!r.ok) throw new Error(`${method} ${url}: ${r.status} ${text.slice(0, 400)}`);
    try { return JSON.parse(text); } catch { return text; }
  }
  get(u) { return this.call("GET", u); }
  post(u, b) { return this.call("POST", u, b); }
  async login(who = ADMIN) { await this.post("/api/v1/auth/login", who); return this; }
  get token() { return this.cookie.split("=").slice(1).join("="); }
}
