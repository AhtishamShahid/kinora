// The 27 infographics: one test per type, spread over several files so that they run side by side.
import { covers, expect, test } from "./harness";
import { slide } from "./decks";
import { btn, controls, openDeck } from "./editor";

export const TYPES = ["Progress Bar", "Gauge Chart", "Gantt Chart", "Timeline", "Roadmap", "Milestones", "Staircase", "Supply Chain", "Step Blocks", "Maturity Model",
  "Pillar Framework", "Transformation Hub", "Diagonal Circles", "Risk Matrix", "Chevron Process", "Radial Cycle", "Conversion Funnel", "Vertical Funnel", "Pyramid",
  "Segmented Wheel", "Customer Journey", "Before & After", "Impact / Effort", "Comparison Matrix", "Organization Chart", "Decision Tree", "Mind Map"];
// The dialog shared by each family, in the inventory's words.
export const EDITOR = { "Progress Bar": "ED-INF-07", "Gauge Chart": "ED-INF-07", "Gantt Chart": "ED-INF-08", "Radial Cycle": "ED-INF-10", "Conversion Funnel": "ED-INF-11", "Vertical Funnel": "ED-INF-11",
  "Before & After": "ED-INF-12", "Mind Map": "ED-INF-13", "Pillar Framework": "ED-INF-14", "Transformation Hub": "ED-INF-15", "Risk Matrix": "ED-INF-16", "Impact / Effort": "ED-INF-17",
  "Comparison Matrix": "ED-INF-18", "Organization Chart": "ED-INF-19", "Decision Tree": "ED-INF-19" };

export const add = (t, name) => btn(t, `Add ${name}`).first();
export const start = async (t, name) => {
  await openDeck(t, [slide("empty", [])]);
  await btn(t, "Infograph").click();
  await t.edit("insert", () => add(t, name).click());
};
export const dialog = (t) => t.page.getByRole("dialog", { name: "Edit Infographic" });
export const openDialog = async (t) => { await btn(t, "Edit infographic").click(); await expect(dialog(t)).toBeVisible(); return dialog(t); };
export const save = async (t) => { await dialog(t).getByRole("button", { name: "Save", exact: true }).click(); await expect(dialog(t)).toBeHidden(); };

export function insertAndEdit(from, to) {
  for (const name of TYPES.slice(from, to)) test(`${name}: insert and edit in the dialog`, covers("ED-INS-04", "ED-INF-01", EDITOR[name] || "ED-INF-09"), async ({ t }) => {
    await start(t, name);
    await t.shot("inserted");
    const d = await openDialog(t);
    t.record("what the dialog offers", await controls(d.getByRole("main")));
    await t.edit("change text and add an entry", async () => {
      const texts = d.getByRole("main").getByRole("textbox").and(d.locator(":not([type=color])"));
      if (await texts.count()) {
        await texts.first().fill("First");
        await texts.last().fill("Last");
      } else await d.getByRole("spinbutton", { name: "Value" }).fill("35");
      const adds = d.getByRole("main").getByRole("button", { name: /^Add / });
      for (const b of await adds.all()) if (await b.isEnabled()) await b.click();
      await save(t);
    }, { shot: true });
  });
}
