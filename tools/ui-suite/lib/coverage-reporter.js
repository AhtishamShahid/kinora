// Prints which inventory ids the run covered, and which none of its tests names.
import fs from "node:fs";
import path from "node:path";
import { REPO } from "./stack";

export default class Coverage {
  constructor() { this.covered = new Map(); this.ran = 0; this.outside = new Set(); this.errors = new Map(); }
  onTestEnd(test, result) {
    if (result.status === "skipped") return;
    this.ran++;
    for (const a of result.annotations.concat(test.annotations)) {
      if (a.type === "covers") {
        const s = this.covered.get(a.description) || { tests: new Set(), failed: false };
        s.tests.add(test.title);
        if (result.status !== "passed") s.failed = true;
        this.covered.set(a.description, s);
      }
      if (a.type === "outside host") this.outside.add(a.description);
      if (a.type === "page error") this.errors.set(a.description, test.title);
    }
  }
  onEnd() {
    const text = fs.readFileSync(path.join(REPO, "docs/ui-inventory.md"), "utf8");
    const ids = [...text.matchAll(/\*\*([A-Z]+(?:-[A-Z]+)?-\d+)\*\*|^\| (RT-\d+) \|/gm)].map((m) => m[1] || m[2]);
    const known = new Set(ids);
    const unknown = [...this.covered.keys()].filter((i) => !known.has(i));
    const area = (i) => i.replace(/-\d+$/, "");
    const rows = [...new Set(ids.map(area))].map((a) => {
      const mine = ids.filter((i) => area(i) === a);
      return { a, n: mine.length, open: mine.filter((i) => !this.covered.has(i)) };
    });
    const total = rows.reduce((n, r) => n + r.n - r.open.length, 0);
    console.log(`\nInventory: ${total} of ${ids.length} ids covered by ${this.ran} tests`);
    for (const r of rows) console.log(`  ${r.a.padEnd(8)} ${String(r.n - r.open.length).padStart(3)}/${r.n}${r.open.length ? `  not covered: ${r.open.map((i) => i.match(/\d+$/)[0]).join(" ")}` : ""}`);
    const failed = [...this.covered].filter(([, s]) => s.failed).map(([i]) => i);
    if (failed.length) console.log(`  in failing tests: ${failed.sort().join(" ")}`);
    if (unknown.length) console.log(`  unknown ids named by tests: ${unknown.join(" ")}`);
    if (this.outside.size) console.log(`  blocked outside hosts: ${[...this.outside].join(" ")}`);
    if (this.errors.size) console.log(`  page errors:\n${[...this.errors].slice(0, 12).map(([e, t]) => `    ${e.slice(0, 160)}  [${t}]`).join("\n")}`);
  }
}
