// Run options, handed from run.js to Playwright's processes through the environment.
import path from "node:path";
import os from "node:os";
import { SUITE } from "./stack";

const env = (k, d) => process.env[`UI_SUITE_${k}`] || d;
export const OPT = {
  target: env("TARGET", "ours"), // "upstream" or "ours"
  record: env("RECORD", "") === "1",
  recordOwn: env("RECORD_OWN", "") === "1",
  browser: env("BROWSER", "chromium"),
  bins: env("BINS", path.resolve(SUITE, "../../target/debug")),
  upstreamDir: env("UPSTREAM_DIR", ""),
  uiDir: env("UI_DIR", ""),
  work: env("WORK", path.join(os.tmpdir(), "presenton-ui-suite")),
  workers: Number(env("WORKERS", "0")) || Math.max(2, os.availableParallelism()),
};
OPT.seed = path.join(OPT.work, "seed");
