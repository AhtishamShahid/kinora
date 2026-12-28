import { covers, expect, test } from "../lib/harness";
import { makeDeck, THREE_BOXES, TITLED } from "../lib/decks";
import { ready } from "../lib/editor";
import { hideModelWarning, visit } from "../lib/pages";

test.use({ server: { name: "languages" } });
const PAGES = ["/dashboard", "/upload", "/templates", "/community", "/settings", "/custom-template"];
for (const [lang, own, dir] of [["en", "English", "ltr"], ["de", "Deutsch", "ltr"], ["ar", "العربية", "rtl"]]) {
  test(`every page in ${own}`, covers("APP-07", "APP-08", "SET-11", "AUTH-06"), async ({ t }) => {
    test.setTimeout(90_000);
    for (const d of await t.api.get("/api/v1/ppt/presentation/all")) await t.api.call("DELETE", `/api/v1/ppt/presentation/${d.id}`);
    await visit(t, "/dashboard");
    if (lang !== "en") {
      await t.page.getByRole("button", { name: "English" }).click();
      await t.page.getByRole("menuitem", { name: own }).click();
      await expect(t.page.locator("html")).toHaveAttribute("lang", lang);
      await ready(t);
      await t.quiet();
    }
    for (const p of PAGES) {
      await visit(t, p);
      await expect(t.page.locator("html")).toHaveAttribute("dir", dir);
      await expect(t.page.locator("html")).toHaveAttribute("lang", lang);
      if (p === "/custom-template") await hideModelWarning(t);
      await t.shot(p.slice(1), { of: "page", allow: 0.02, mask: [t.page.getByText(/^\d+[./]\d+[./]\d{4}$/)] });
    }
    const { id } = await makeDeck(t.api, "Languages", [THREE_BOXES(), TITLED("Two")]).then((d) => (typeof d === "string" ? { id: d } : d));
    await t.page.goto(`${t.stack.base}/presentation?id=${id}`);
    await ready(t);
    await expect.poll(() => t.slide.box().then((b) => b.width).catch(() => 0)).toBeGreaterThan(600);
    await t.quiet();
    await t.shot("editor", { of: "page", allow: 0.02 });
    await t.slide.click(620, 260);
    await t.shot("editor, shape selected", { of: "page", allow: 0.02 });
  });
}
