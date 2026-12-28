import { covers, expect, test } from "../lib/harness";
import { at, block, rect, slide } from "../lib/decks";
import { btn, field, openDeck, setNumber, setValue, slider, undo } from "../lib/editor";

test.use({ server: { name: "editor-shapes" } });
const one = (extra = {}) => slide("one", [rect("box", at(480, 260, 240, 160), "2563EB", extra)]);
const line = (extra = {}) => slide("one", [block("line", at(400, 300, 400, 0), { type: "vector", name: "line", decorative: false, closed: false, points: [{ x: 0, y: 0 }, { x: 400, y: 0 }], stroke: { color: "101323", width: 6 }, ...extra })]);

test("fill", covers("ED-SHP-01"), async ({ t }) => {
  await openDeck(t, [one()]);
  await t.slide.click(600, 340);
  await btn(t, "Shape fill").click();
  await t.edit("colour", () => setValue(field(t, "Fill color"), "#f59e0b"));
  await t.edit("opacity", () => setValue(slider(t, "Fill opacity"), 0.3), { shot: true });
  await t.edit("off", () => btn(t, "Fill On").click());
  await t.edit("on again", () => btn(t, "Fill Off").click());
});

test("border", covers("ED-SHP-02"), async ({ t }) => {
  await openDeck(t, [one()]);
  await t.slide.click(600, 340);
  await btn(t, "Shape border").click();
  await t.edit("on", () => btn(t, "Stroke Off").click());
  await t.edit("colour", () => setValue(field(t, "Border color"), "#e11d48"));
  await t.edit("width", () => setValue(slider(t, "Border width"), 12));
  await t.edit("opacity", () => setValue(slider(t, "Border opacity"), 0.5), { shot: true });
  await t.edit("off", () => btn(t, "Stroke On").click());
});

test("corner radius", covers("ED-SHP-04"), async ({ t }) => {
  await openDeck(t, [one()]);
  await t.slide.click(600, 340);
  await btn(t, "Border radius").click();
  await t.edit("all corners", () => setValue(slider(t, "Border radius"), 32), { shot: true });
  await t.edit("one corner", () => setNumber(field(t, "TL"), 70), { shot: true });
});

test("shadow and opacity", covers("ED-SHP-05", "ED-SHP-06"), async ({ t }) => {
  await openDeck(t, [one()]);
  await t.slide.click(600, 340);
  await btn(t, "Shape shadow").click();
  await t.edit("shadow on", () => btn(t, "Shadow Off").click(), { shot: true });
  await t.edit("position", async () => { await setNumber(field(t, "X"), 24); await setNumber(field(t, "Y"), 18); });
  await t.edit("amount", () => setNumber(field(t, "Amount"), 20));
  await t.edit("shadow colour", () => setValue(field(t, "Color"), "#7c3aed"));
  await t.edit("shadow opacity", () => setValue(slider(t, "Opacity"), 0.9), { shot: true });
  await btn(t, "Shape opacity").click();
  await t.edit("opacity", () => setValue(slider(t, "Shape opacity"), 0.35), { shot: true });
});

test("path: ellipse, open, curved", covers("ED-SHP-07"), async ({ t }) => {
  await openDeck(t, [one({ stroke: { color: "101323", width: 6 } })]);
  await t.slide.click(600, 340);
  await btn(t, "Vector path").click();
  await t.edit("ellipse", () => btn(t, "ellipse").click(), { shot: true });
  await t.edit("polygon", () => btn(t, "polygon").click());
  await t.edit("smooth", () => btn(t, "smooth").click(), { shot: true });
  await t.edit("tension", () => setValue(slider(t, "Tension"), 0.9));
  await t.edit("smoothness", () => setValue(slider(t, "Smoothness"), 6), { shot: true });
  await t.edit("open", () => btn(t, "Closed path On").click(), { shot: true });
});

test("line ends", covers("ED-SHP-03"), async ({ t }) => {
  await openDeck(t, [line()]);
  await t.slide.click(600, 300);
  await btn(t, "Line start and end").click();
  const names = await t.page.getByLabel("Start line marker").last().getByRole("button").or(t.page.getByLabel("Start line marker").last().getByRole("option")).allTextContents();
  t.info.annotations.push({ type: "markers", description: names.join(",") });
  for (const end of ["Start", "End"]) {
    const box = t.page.getByRole("combobox", { name: `${end} line marker` }).or(t.page.getByLabel(`${end} line marker`)).last();
    for (const kind of ["arrow", "stealth", "triangle", "circle", "square", "diamond", "none"]) await t.edit(`${end} ${kind}`, () => box.selectOption(kind), { shot: end === "End" && kind !== "none" ? { allow: 0.001 } : false });
  }
});

test("edit points", covers("ED-SHP-08", "ED-SEL-09"), async ({ t }) => {
  await openDeck(t, [one()]);
  await t.slide.dblclick(600, 340);
  await t.shot("point handles");
  await t.edit("drag a corner", () => t.slide.drag([720, 260], [800, 200]), { shot: true });
  await t.edit("click the plus on an edge", () => t.slide.click(600, 420));
  await t.edit("drag the new point", () => t.slide.drag([600, 420], [600, 500]), { shot: true });
  await t.edit("the x next to a point removes it", () => t.slide.click(491, 409), { shot: true });
  await t.edit("Alt+Click removes a point", () => t.slide.click(720, 420, { modifiers: ["Alt"] }), { shot: true });
  await t.edit("undo", () => undo(t));
});

test("a line is selected and dragged by its stroke", covers("ED-SEL-01", "ED-SEL-04"), async ({ t }) => {
  await openDeck(t, [line({ end_marker: "arrow" })]);
  await t.slide.click(600, 300);
  await expect(btn(t, "Line start and end")).toBeVisible();
  await t.edit("move", () => t.slide.drag([600, 300], [631, 437]), { shot: true });
});
