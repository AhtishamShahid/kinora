import fs from "node:fs/promises";
import path from "node:path";
import { spawn } from "node:child_process";
const runner = process.argv[2];
const titles = JSON.parse(await fs.readFile(process.argv[3], "utf8"));
const work = path.resolve("work"); await fs.mkdir(path.join(work, "appdata/exports"), { recursive: true });
const out = [];
for (const title of titles) {
  const task = { type: "html-to-any", html: "<html><body><div id='presentation-slides-wrapper'><div class='main-slide' style='width:1280px;height:720px'>x</div></div></body></html>", format: "pdf", title };
  const tp = path.join(work, "task.json"); await fs.writeFile(tp, JSON.stringify(task));
  await new Promise((res) => { const c = spawn("node", [runner, tp], { cwd: path.dirname(runner), env: { ...process.env, APP_DATA_DIRECTORY: path.join(work, "appdata"), TEMP_DIRECTORY: path.join(work, "tmp"), PUPPETEER_EXECUTABLE_PATH: "/opt/pw-browsers/chromium_headless_shell" }, stdio: ["ignore", "ignore", "inherit"] }); c.on("close", res); });
  let r = null; try { r = JSON.parse(await fs.readFile(tp.replace(/\.json$/, ".response.json"), "utf8")); await fs.rm(tp.replace(/\.json$/, ".response.json")); } catch {}
  out.push({ title, file: r ? path.basename(r.path) : null });
  console.log(JSON.stringify(out.at(-1)));
}
