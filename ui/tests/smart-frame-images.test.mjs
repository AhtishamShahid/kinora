import assert from "node:assert/strict";
import test from "node:test";
import { bundle } from "./bundle.mjs";

const { privateImages } = await bundle("app/(presentation-generator)/components/smart-frame/document.ts", {
  loader: { ".js": "js" },
  plugins: [{ name: "raw", setup: (build) => build.onLoad({ filter: /runtime\.js/ }, () => ({ contents: "", loader: "text" })) }],
  external: [],
});
const ORIGIN = "http://presenton.test";
const found = (...urls) => privateImages(urls.map((url) => `<img src="${url}">`).join(""), ORIGIN);

test("the page fetches the slide's own pictures", () => {
  assert.deepEqual(found("/app_data/images/a.png", `${ORIGIN}/app_data/images/b.png`), [
    "/app_data/images/a.png",
    `${ORIGIN}/app_data/images/b.png`,
  ]);
});

test("and nothing else", () => {
  assert.deepEqual(
    found(
      "https://evil.example/app_data/images/a.png",
      "/app_data/../api/v1/ppt/presentation/all",
      "/app_data/%2e%2e/api/v1/ppt/presentation/all",
      "/app_data/..%2fapi/v1/ppt/presentation/all",
      "/app_data/x/../../api/v1/auth/status",
      "http://[/app_data/images/a.png",
    ),
    [],
  );
});
