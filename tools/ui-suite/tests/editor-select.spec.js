import { covers, expect, test } from "../lib/harness";
import { at, block, rect, slide, THREE_BOXES, words } from "../lib/decks";
import { btn, choose, openDeck, redo, undo } from "../lib/editor";

test.use({ server: { name: "editor-select" } });

test("select, move and deselect", covers("ED-SEL-01", "ED-SEL-03", "ED-SEL-04", "ED-SEL-13", "ED-SAVE-01", "ED-SAVE-02", "ED-PAGE-01"), async ({ t }) => {
  await openDeck(t, [THREE_BOXES()]);
  await t.shot("as opened");
  await t.nothingSaved("select", () => t.slide.click(220, 180));
  await expect(btn(t, "Shape fill")).toBeVisible();
  await t.shot("selected");
  const above = await btn(t, "Shape fill").boundingBox();
  await t.edit("move", () => t.slide.drag([220, 180], [417, 390]), { shot: true });
  const moved = await btn(t, "Shape fill").boundingBox();
  expect(moved.x, "the toolbar follows").toBeGreaterThan(above.x + 100);
  await t.edit("move again", () => t.slide.drag([417, 390], [330, 470]));
  await t.nothingSaved("deselect", () => t.slide.click(640, 60));
  await expect(btn(t, "Shape fill")).toBeHidden();
});

test("the toolbar stays on screen at the slide's edges", covers("ED-SEL-13"), async ({ t }) => {
  await openDeck(t, [slide("edges", [rect("top_left", at(0, 0, 90, 60), "E11D48"), rect("bottom_right", at(1190, 660, 90, 60), "2563EB")])]);
  for (const [x, y] of [[45, 30], [1235, 690]]) {
    await t.slide.click(x, y);
    for (const name of ["Shape fill", "Shape opacity"]) await expect(btn(t, name)).toBeInViewport({ ratio: 1 });
  }
});

test("resize with all eight handles", covers("ED-SEL-05"), async ({ t }) => {
  await openDeck(t, [slide("one", [rect("box", at(400, 240, 240, 160), "2563EB")])]);
  await t.slide.click(520, 320);
  let x = 400, y = 240, r = 640, b = 400;
  await t.edit("right edge", () => t.slide.drag([r, (y + b) / 2], [r + 61, (y + b) / 2]));
  r += 61;
  await t.edit("bottom edge", () => t.slide.drag([(x + r) / 2, b], [(x + r) / 2, b + 43]));
  b += 43;
  await t.edit("left edge", () => t.slide.drag([x, (y + b) / 2], [x - 57, (y + b) / 2]));
  x -= 57;
  await t.edit("top edge", () => t.slide.drag([(x + r) / 2, y], [(x + r) / 2, y - 31]), { shot: true });
  y -= 31;
});

test("corner handles keep the proportion", covers("ED-SEL-05"), async ({ t }) => {
  for (const [name, from, to] of [
    ["bottom right", [640, 400], [731, 461]], ["top left", [400, 240], [331, 187]],
    ["top right", [640, 240], [577, 287]], ["bottom left", [400, 400], [467, 353]],
  ]) {
    await openDeck(t, [slide("one", [rect("box", at(400, 240, 240, 160), "2563EB")])]);
    await t.slide.click(520, 320);
    await t.edit(name, () => t.slide.drag(from, to));
  }
});

test("resize from the centre with Alt, and freely with Shift", covers("ED-SEL-05"), async ({ t }) => {
  for (const key of ["Alt", "Shift"]) {
    await openDeck(t, [slide("one", [rect("box", at(400, 240, 240, 160), "2563EB")])]);
    await t.slide.click(520, 320);
    await t.edit(`${key} and the corner`, () => t.slide.drag([640, 400], [701, 419], { modifiers: [key] }));
  }
});

test("a shape cannot be flipped or shrunk below the minimum", covers("ED-SEL-05"), async ({ t }) => {
  await openDeck(t, [slide("one", [rect("box", at(400, 240, 240, 160), "2563EB")])]);
  await t.slide.click(520, 320);
  await t.edit("drag the right edge past the left", () => t.slide.drag([640, 320], [250, 320]));
});

test("text blocks resize", covers("ED-SEL-06", "ED-TEXT-12"), async ({ t }) => {
  await openDeck(t, [slide("one", [words("copy", at(200, 200, 500, 120), "Revenue grew in every region this quarter, led by subscriptions.")])]);
  await t.slide.clickText(300, 218);
  // One move: with more, the resulting width depends on how fast they come (an upstream bug).
  await t.edit("narrower", () => t.slide.drag([700, 260], [461, 260], { steps: 1 }), { shot: true });
});

test("rotate", covers("ED-SEL-07"), async ({ t }) => {
  await openDeck(t, [slide("one", [rect("box", at(500, 260, 240, 160), "2563EB")])]);
  await t.slide.click(620, 340);
  // The handle hangs below the middle of the bottom edge.
  await t.edit("a quarter turn", () => t.slide.drag([620, 446], [514, 340]), { shot: true });
  await t.edit("undo", () => undo(t));
});

test("snapping to other boxes and the slide", covers("ED-SEL-08"), async ({ t }) => {
  await openDeck(t, [THREE_BOXES()]);
  await t.slide.click(220, 180);
  await t.edit("near the blue box's top edge", () => t.slide.drag([220, 180], [233, 264], {
    hold: async () => { await t.shot("guides while dragging", { allow: 0.002 }); },
  }));
  await t.edit("near the slide's centre", () => t.slide.drag([233, 260], [643, 357]));
  await t.edit("resize to the slide's right edge", async () => {
    const box = (await t.api.get(`/api/v1/ppt/presentation/${t.deckId}`)).slides[0].ui.components.find((c) => c.id === "red_box");
    const right = box.position.x + 200, mid = box.position.y + 60;
    await t.slide.drag([right, mid], [1275, mid]);
  });
});

test("select several, move, group and ungroup", covers("ED-SEL-02", "ED-SEL-04", "ED-SEL-10", "ED-KEY-01"), async ({ t }) => {
  await openDeck(t, [THREE_BOXES()]);
  await t.slide.click(220, 180);
  await t.slide.click(620, 260, { modifiers: ["Shift"] });
  await expect(t.page.getByText("2 selected")).toBeVisible();
  await t.shot("two selected");
  await t.edit("move both", () => t.slide.drag([220, 180], [251, 317]));
  await t.slide.click(1000, 500, { modifiers: ["Shift"] });
  await expect(t.page.getByText("3 selected")).toBeVisible();
  await t.slide.click(1000, 500, { modifiers: ["Shift"] });
  await expect(t.page.getByText("2 selected")).toBeVisible();
  await t.edit("group", () => t.page.getByRole("button", { name: /^Group/ }).click());
  await t.edit("the group moves as one", () => t.slide.drag([251, 317], [300, 260]));
  await t.edit("ungroup", () => t.page.getByText("Ungroup", { exact: true }).click());
  await t.slide.click(640, 660);
  await t.slide.click(300, 260);
  await t.slide.click(700, 340, { modifiers: ["Shift"] });
  await t.edit("group with the keyboard", () => t.page.keyboard.press("Control+g"));
});

const stacked = () => slide("stacked", [
  rect("one", at(200, 200, 300, 200), "E11D48"), rect("two", at(350, 280, 300, 200), "2563EB"), rect("three", at(500, 360, 300, 200), "16A34A"),
]);

test("layer order from the menu", covers("ED-SEL-11"), async ({ t }) => {
  await openDeck(t, [slide("stacked", [
    block("one", at(200, 200, 300, 200), ...rect("a", at(0, 0, 300, 200), "E11D48").elements, ...rect("a2", at(0, 0, 40, 40), "FDE047").elements),
    ...stacked().ui.components.slice(1),
  ])]);
  await t.slide.click(300, 300);
  for (const action of ["Bring to Front", /^Send Back(?!ward)/, "Bring Forward", "Send Backward"]) {
    await t.edit(String(action), () => choose(t, "More", action));
  }
  await t.shot("after");
});

test("layer order with the keyboard", covers("ED-SEL-11", "ED-KEY-03"), async ({ t }) => {
  await openDeck(t, [stacked()]);
  await t.slide.click(240, 240);
  await t.edit("Alt+K brings forward", () => t.page.keyboard.press("Alt+k"));
  await t.edit("Shift+Alt+K brings to the front", () => t.page.keyboard.press("Shift+Alt+K"));
  await t.edit("Alt+J sends backward", () => t.page.keyboard.press("Alt+j"));
  await t.edit("Shift+Alt+J sends to the back", () => t.page.keyboard.press("Shift+Alt+J"));
});

test("duplicate and delete", covers("ED-SEL-12", "ED-KEY-01"), async ({ t }) => {
  const two = () => block("pair", at(200, 200, 300, 200), ...rect("a", at(0, 0, 300, 200), "E11D48").elements, ...rect("b", at(0, 0, 60, 60), "FDE047").elements);
  await openDeck(t, [slide("one", [two(), rect("other", at(800, 300, 200, 120), "2563EB")])]);
  await t.slide.click(400, 350);
  await t.edit("duplicate", () => choose(t, "More", "Duplicate"));
  await t.edit("delete from the menu", () => choose(t, "More", "Delete Component"));
  await t.slide.click(900, 360);
  await t.edit("Delete key", () => t.page.keyboard.press("Delete"));
  await t.edit("undo", () => undo(t));
  await t.slide.click(900, 360);
  await t.edit("Backspace", () => t.page.keyboard.press("Backspace"));
});

test("component first, then the element inside", covers("ED-SEL-01", "ED-SEL-09", "ED-SEL-12"), async ({ t }) => {
  await openDeck(t, [slide("one", [block("pair", at(200, 200, 400, 300),
    { ...rect("a", at(0, 0, 150, 150), "E11D48").elements[0], position: { x: 0, y: 0 } },
    { type: "text", position: { x: 0, y: 200 }, size: { width: 400, height: 60 }, name: "caption", font: { family: "Montserrat", size: 28, color: "101323" }, runs: [{ text: "Caption below" }] })])]);
  await t.slide.click(260, 260);
  await expect(t.page.getByText("Ungroup", { exact: true })).toBeVisible();
  await t.shot("component selected");
  // A second click keeps the component; a double click enters it.
  await t.slide.click(260, 260);
  await expect(btn(t, "Shape fill")).toBeHidden();
  await t.slide.dblclick(260, 260);
  await expect(btn(t, "Shape fill")).toBeVisible();
  await t.shot("element selected");
  await t.edit("delete the element alone", () => t.page.keyboard.press("Delete"));
});

test("undo and redo on the canvas", covers("ED-UNDO-01", "ED-UNDO-02", "ED-KEY-02"), async ({ t }) => {
  await openDeck(t, [THREE_BOXES()]);
  await expect(btn(t, "Undo")).toBeDisabled();
  await t.slide.click(220, 180);
  await t.edit("move", () => t.slide.drag([220, 180], [417, 390]));
  await t.edit("delete", () => t.page.keyboard.press("Delete"));
  await t.edit("Ctrl+Z", () => undo(t));
  await t.edit("Ctrl+Z again", () => undo(t));
  await t.edit("Ctrl+Shift+Z", () => redo(t));
  await t.edit("Ctrl+Y", () => t.page.keyboard.press("Control+y"));
  await t.edit("the undo button", () => btn(t, "Undo").click());
  await t.edit("the redo button", () => btn(t, "Redo").click());
});

test("an undone change is not saved twice", covers("ED-SAVE-02", "ED-UNDO-02"), async ({ t }) => {
  await openDeck(t, [THREE_BOXES()]);
  await t.slide.click(220, 180);
  await t.nothingSaved("move and undo before the save", async () => { await t.slide.drag([220, 180], [417, 390]); await undo(t); });
});
