/** The built UI on a loopback port, with one Smart deck kept in memory. */
import { createReadStream, existsSync, statSync } from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const dist = fileURLToPath(new URL("../../dist/", import.meta.url));
const publicDir = process.env.PRESENTON_NEXTJS_PUBLIC_DIR;
if (!publicDir || !existsSync(path.join(publicDir, "vendor"))) {
  throw new Error("PRESENTON_NEXTJS_PUBLIC_DIR must be upstream's servers/nextjs/public");
}
const TYPES = {
  ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2",
  ".png": "image/png", ".jpg": "image/jpeg",
};
const PIXEL = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==", "base64",
);
export const SESSION = "session=the-secret-session";

export async function serve() {
  const state = { deck: null, slideUpdates: [], requests: [], failSaves: false, exports: 0 };
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, "http://localhost");
    const signedIn = (request.headers.cookie ?? "").includes(SESSION);
    state.requests.push({ method: request.method, path: url.pathname, search: url.search, signedIn });
    const json = (status, body) => {
      response.writeHead(status, { "Content-Type": "application/json" });
      response.end(JSON.stringify(body));
    };
    let body = "";
    for await (const chunk of request) body += chunk;

    if (url.pathname === "/ui-env.js") {
      response.writeHead(200, { "Content-Type": "text/javascript", "Set-Cookie": `${SESSION}; SameSite=Lax; Path=/` });
      response.end("window.env = { DISABLE_AUTH: 'true' };");
    } else if (url.pathname.startsWith("/app_data/images/")) {
      if (!signedIn) return json(401, {});
      response.writeHead(200, { "Content-Type": "image/png" });
      response.end(PIXEL);
    } else if (url.pathname === "/api/v1/ppt/presentation/slide_update") {
      if (state.failSaves) return json(500, { detail: "no space left" });
      const { slide } = JSON.parse(body);
      state.slideUpdates.push(slide);
      state.deck.slides = state.deck.slides.map((old) => (old.id === slide.id ? slide : old));
      json(200, slide);
    } else if (url.pathname === "/api/export-presentation") {
      state.exports += 1;
      json(200, { path: "/deck.pdf" });
    } else if (url.pathname === `/api/v1/ppt/presentation/${state.deck?.id}`) {
      json(200, state.deck);
    } else if (url.pathname === "/api/v1/auth/status") {
      json(200, { configured: true, authenticated: true, username: "admin", role: "admin", auth_disabled: true });
    } else if (url.pathname === "/api/user-config") {
      json(200, {
        LLM: "custom", CUSTOM_LLM_URL: "http://127.0.0.1:1/v1", CUSTOM_MODEL: "model", DISABLE_IMAGE_GENERATION: true, CAN_CHANGE_KEYS: true,
      });
    } else if (url.pathname.startsWith("/api/")) {
      json(404, { detail: "not here" });
    } else {
      const named = path.extname(url.pathname) !== "";
      const file = [dist, publicDir]
        .map((root) => path.join(root, decodeURIComponent(named ? url.pathname : "/index.html")))
        .find((candidate) => existsSync(candidate) && statSync(candidate).isFile());
      if (!file) return json(404, {});
      const cors = url.pathname.startsWith("/vendor/fonts/") ? { "Access-Control-Allow-Origin": "*" } : {};
      response.writeHead(200, { "Content-Type": TYPES[path.extname(file)] ?? "application/octet-stream", ...cors });
      createReadStream(file).pipe(response);
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  state.origin = `http://127.0.0.1:${server.address().port}`;
  state.close = () => new Promise((resolve) => { server.closeAllConnections(); server.close(resolve); });
  return state;
}

export const deckOf = (...slides) => ({
  id: "11111111-1111-4111-8111-111111111111", title: "Test deck", type: "smart", generation_mode: "smart",
  version: "smart", n_slides: slides.length, layout: null, theme: null, fonts: null,
  slides: slides.map((html, index) => ({
    id: `22222222-2222-4222-8222-22222222222${index}`, index, type: "smart", layout: "smart", layout_group: "smart",
    presentation: "11111111-1111-4111-8111-111111111111", content: {}, html_content: html,
  })),
});
