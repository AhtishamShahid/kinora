import { defineConfig } from "playwright/test";
import { OPT } from "./lib/options";

export default defineConfig({
  testDir: "./tests",
  outputDir: `${OPT.work}/results`,
  globalSetup: require.resolve("./lib/seed"),
  reporter: [["list"], [require.resolve("./lib/coverage-reporter")]],
  // A file is a shard: its tests share one server, so they run in order in one worker.
  fullyParallel: false,
  workers: OPT.workers,
  retries: 0,
  timeout: 90_000,
  expect: { timeout: 10_000 },
  use: {
    browserName: OPT.browser,
    viewport: { width: 1440, height: 900 },
    locale: "en-US",
    timezoneId: "UTC",
    colorScheme: "light",
    actionTimeout: 10_000,
    navigationTimeout: 30_000,
    trace: "off",
    screenshot: "only-on-failure",
    // Nothing leaves the machine: the harness aborts requests to other hosts, and Chromium cannot resolve them.
    // The pictures were recorded without font hinting: with it, text has other widths.
    launchOptions: OPT.browser === "chromium" ? { args: ["--font-render-hinting=none", "--disable-lcd-text", "--force-color-profile=srgb", "--no-proxy-server", "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"] } : {},
  },
});
