import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

const at = (path: string) => fileURLToPath(new URL(path, import.meta.url));

type Tree = { [key: string]: string | Tree };
const complete = (base: Tree, over: Tree): Tree => {
  const merged = { ...base, ...over };
  for (const key in base) {
    const [a, b] = [base[key], over[key]];
    if (typeof a === "object" && typeof b === "object") merged[key] = complete(a, b);
  }
  return merged;
};

/** Fills the keys a translation lacks with the English text. */
const completeMessages: Plugin = {
  name: "complete-messages",
  enforce: "pre",
  load(id) {
    if (!/\/messages\/\w+\.json$/.test(id)) return null;
    this.addWatchFile(at("./messages/en.json"));
    const read = (file: string) => JSON.parse(readFileSync(file, "utf8")) as Tree;
    return JSON.stringify(complete(read(at("./messages/en.json")), read(id)));
  },
};

/** Every supported browser takes woff2; KaTeX also offers woff and ttf. */
const woff2Only: Plugin = {
  name: "katex-woff2-only",
  enforce: "pre",
  transform(code, id) {
    if (!/katex(\.min)?\.css/.test(id)) return null;
    return code.replace(/,url\([^)]+\.(?:woff|ttf)\) format\("(?:woff|truetype)"\)/g, "");
  },
};

const server = process.env.PRESENTON_DEV_SERVER ?? "http://127.0.0.1:5001";

export default defineConfig({
  plugins: [completeMessages, woff2Only, react()],
  publicDir: false, // the server has the files of public/
  resolve: {
    alias: [
      { find: /^next\/(navigation|link|image|script)$/, replacement: at("./web/next/$1") },
      { find: /^next-intl$/, replacement: "use-intl" },
      { find: /^@\//, replacement: at("./") },
    ],
  },
  define: {
    // Upstream's build-time settings. At run time they come from window.env.
    "process.env.NEXT_PUBLIC_FAST_API": "undefined",
    "process.env.DISABLE_AUTH": "undefined",
  },
  build: { target: "es2022", assetsInlineLimit: 0, chunkSizeWarningLimit: 1500, reportCompressedSize: false,
    license: { fileName: "THIRD-PARTY-LICENSES.md" },
    // Few requests: HTTP/1.1 browsers fetch six files at a time.
    rolldownOptions: { output: { chunkFileNames: ({ name }) => `assets/${name.split("~")[0]}-[hash].js`, codeSplitting: { groups: [
      { name: "framework", test: /node_modules\/(react|react-dom|scheduler|use-intl|intl-messageformat|@formatjs|react-redux|@reduxjs|redux|immer|reselect|sonner)\//, priority: 3 },
      { name: "canvas", test: /node_modules\/(konva|react-konva|react-reconciler|its-fine|@tiptap|prosemirror-[a-z]+|orderedmap|rope-sequence|w3c-keyname|linkifyjs)\//, priority: 3 },
      { name: "controls", test: /node_modules\/(@radix-ui|@floating-ui|lucide-react|react-remove-scroll|react-remove-scroll-bar|react-style-singleton|use-callback-ref|use-sidecar|aria-hidden|tailwind-merge|clsx|class-variance-authority)\//, priority: 3 },
      { name: "shared", minShareCount: 2, entriesAware: true, entriesAwareMergeThreshold: 5_000, priority: 1 },
    ] } } } },
  server: { proxy: Object.fromEntries(["/api", "/static", "/app_data", "/vendor", "/ui-env.js"].map((p) => [p, server])) },
});
