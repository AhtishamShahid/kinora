import fs from "node:fs";
import path from "node:path";
import { covers, expect, FIXTURES, test } from "../lib/harness";
import { at, single, slide } from "../lib/decks";
import { btn, field, openDeck, setValue, slider } from "../lib/editor";

test.use({ server: { name: "editor-images" } });
const AWAY = [640, 690], PHOTO = [500, 300];
const upload = async (t, name = "photo.jpg") => {
  const f = new FormData();
  f.append("file", new Blob([fs.readFileSync(path.join(FIXTURES, name))], { type: name.endsWith("png") ? "image/png" : "image/jpeg" }), name);
  return (await t.api.post("/api/v1/ppt/images/upload", f)).file_url;
};
const open = async (t, extra = {}, file = "memo.png") => {
  const data = await upload(t, file);
  await openDeck(t, [slide("one", [single("photo", at(300, 160, 480, 320), { type: "image", data, fit: "cover", is_icon: false, ...extra })])]);
  await t.slide.dblclick(...PHOTO);
  await expect(btn(t, "Replace image")).toBeVisible();
};
const picker = (t) => t.page.getByRole("dialog", { name: "Change Image" });
const icons = (t) => t.page.getByRole("dialog", { name: "Change Icon" });

test("fit: contain, stretch, fill", covers("ED-IMG-01"), async ({ t }) => {
  await open(t);
  let now = "Fill";
  for (const fit of ["Contain", "Stretch", "Fill"]) {
    await t.edit(fit, async () => {
      if (!(await btn(t, fit).count())) await btn(t, `Image type: ${now}`).click();
      await btn(t, fit).last().click();
    }, { shot: true });
    now = fit;
  }
});

test("flip, corner radius, opacity", covers("ED-IMG-05", "ED-IMG-06"), async ({ t }) => {
  await open(t);
  await t.edit("flip horizontally", () => btn(t, "Flip horizontally").click(), { shot: true });
  await t.edit("flip vertically", () => btn(t, "Flip vertically").click(), { shot: true });
  await btn(t, "Image border radius").click();
  await t.edit("radius", () => setValue(slider(t, "Image border radius"), 56));
  await btn(t, "Image opacity").click();
  await t.edit("opacity", () => setValue(slider(t, "Image opacity"), 0.4), { shot: true });
});

const area = (t) => t.page.getByLabel(/^Crop image\. Zoom/);
test("crop: drag, handle, keyboard, reset, apply, close", covers("ED-IMG-03", "ED-IMG-04"), async ({ t }) => {
  await open(t);
  await btn(t, "Crop image").click();
  await expect(btn(t, "Apply crop")).toBeVisible();
  await t.shot("crop controls", { of: "page" });
  // Upstream saves every move of the crop; Close keeps it.
  await t.edit("drag and close", async () => { await t.slide.drag(PHOTO, [560, 300]); await btn(t, "Close crop controls").click(); });
  await t.edit("a handle and apply", async () => {
    await btn(t, "Crop image").click();
    await t.slide.drag([780, 320], [660, 320]);
    await btn(t, "Apply crop").click();
  }, { shot: true });
  await t.edit("keyboard: zoom, move, Enter", async () => {
    await btn(t, "Crop image").click();
    await area(t).focus();
    for (const k of ["+", "+", "+", "ArrowRight", "Shift+ArrowDown", "Enter"]) await t.page.keyboard.press(k);
  }, { shot: true });
  await t.edit("reset and apply", async () => { await btn(t, "Crop image").click(); await btn(t, "Reset crop").click(); await btn(t, "Apply crop").click(); }, { shot: true });
  await t.nothingSaved("Escape leaves", async () => { await btn(t, "Crop image").click(); await area(t).focus(); await t.page.keyboard.press("Escape"); });
  await expect(btn(t, "Apply crop")).toBeHidden();
});

test("upload from the toolbar", covers("ED-IMG-02"), async ({ t }) => {
  await open(t);
  await t.edit("another picture", async () => {
    const chooser = t.page.waitForEvent("filechooser");
    await btn(t, "Upload image").click();
    await (await chooser).setFiles(path.join(FIXTURES, "photo.jpg"));
  }, { shot: true });
});

test("a file over 5 MB is refused", covers("ED-IMG-02", "ED-IMG-12"), async ({ t }) => {
  await open(t);
  await t.nothingSaved("too large", async () => {
    const chooser = t.page.waitForEvent("filechooser");
    await btn(t, "Upload image").click();
    await (await chooser).setFiles({ name: "large.png", mimeType: "image/png", buffer: Buffer.alloc(5 * 1024 * 1024 + 10, 1) });
    await expect(t.page.getByRole("region", { name: /Notifications/ }).getByRole("listitem").first()).toBeVisible();
  });
  t.record("message", await t.page.getByRole("region", { name: /Notifications/ }).getByRole("listitem").first().innerText());
});

test("picker: search stock photos", covers("ED-IMG-08", "ED-IMG-12"), async ({ t }) => {
  await open(t);
  await btn(t, "Replace image").click();
  await expect(picker(t).getByRole("button", { name: "Use this image" }).first()).toBeVisible();
  await t.shot("picker", { of: "page" });
  await t.edit("search and choose", async () => {
    await picker(t).getByRole("textbox", { name: "Search Pexels images" }).fill("mountains");
    await picker(t).getByRole("button", { name: "Search Pexels" }).click();
    await expect(picker(t).getByRole("img", { name: "mountains" }).first()).toBeVisible();
    await picker(t).getByRole("button", { name: "Use this image" }).last().click();
  }, { shot: true });
  await expect(picker(t)).toBeHidden();
});

test("picker: own uploads", covers("ED-IMG-09", "ED-IMG-12"), async ({ t }) => {
  await open(t);
  const other = await upload(t, "photo.jpg");
  await btn(t, "Replace image").click();
  await picker(t).getByRole("button", { name: "Use Your Image" }).click();
  const use = picker(t).getByRole("button", { name: "Use this image" });
  await expect(use.first()).toBeVisible();
  const before = await use.count();
  await t.step("delete one", async () => {
    await picker(t).getByRole("button", { name: "Delete uploaded image" }).first().click();
    await expect(use).toHaveCount(before - 1);
  });
  await t.step("upload in the picker", async () => {
    const chooser = t.page.waitForEvent("filechooser");
    await picker(t).getByRole("button", { name: "Upload an image" }).click();
    await (await chooser).setFiles(path.join(FIXTURES, "photo.jpg"));
    await expect(use.or(btn(t, "Replace image")).first()).toBeVisible();
  });
  expect(other).toContain("/app_data/images/");
});

test("icon: colour, other icon, other weight", covers("ED-IMG-10", "ED-IMG-11"), async ({ t }) => {
  const icon = (name, box) => single(name, box, { type: "image", data: `/static/icons/bold/${name}-bold.svg`, is_icon: true, color: "e11d48", fit: "contain" });
  await openDeck(t, [slide("one", [icon("rocket", at(200, 200, 160, 160)), icon("heart", at(600, 200, 160, 160))]), slide("two", [icon("star", at(200, 200, 160, 160))])]);
  await t.shot("as opened");
  await t.slide.click(280, 280);
  await t.edit("colour", () => setValue(field(t, "Icon color"), "#2563eb"), { shot: true });
  await btn(t, "Change icon").click();
  await expect(icons(t).getByRole("button", { name: "Bold" })).toHaveAttribute("aria-pressed", "true");
  await t.edit("search and replace", async () => {
    await icons(t).getByRole("textbox").fill("chart");
    await icons(t).getByRole("button", { name: "Search icons" }).click();
    await t.quiet();
    await icons(t).getByRole("button", { name: "Select icon 2", exact: true }).click();
    await icons(t).getByRole("button", { name: "Replace icon" }).click();
  }, { shot: true });
  await btn(t, "Change icon").click();
  await t.edit("thin for the whole deck", async () => {
    await icons(t).getByRole("button", { name: "Thin" }).click();
    await icons(t).getByRole("switch", { name: "Apply icon weight to entire presentation" }).click();
    await t.quiet();
    await icons(t).getByRole("button", { name: /Replace icon|Apply/ }).last().click();
  }, { shot: true });
});

test("a missing picture shows a placeholder", covers("ED-IMG-12"), async ({ t }) => {
  await openDeck(t, [slide("one", [single("none", at(100, 160, 400, 300), { type: "image", data: null, fit: "cover" }), single("broken", at(600, 160, 400, 300), { type: "image", data: "/app_data/images/does-not-exist.png", fit: "cover" })])]);
  await t.shot("placeholders");
});
