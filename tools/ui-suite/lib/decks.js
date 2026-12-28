// The decks the tests start from. Every element sits at round slide coordinates, so a test can
// say where to click without asking the UI.
const font = (size, extra = {}) => ({ family: "Montserrat", size, color: "101323", ...extra });
export const at = (x, y, width, height) => ({ position: { x, y }, size: { width, height } });

export const text = (name, box, value, extra = {}) => ({
  type: "text", ...box, name, decorative: false, font: font(28), alignment: { horizontal: "left", vertical: "top" },
  runs: [{ text: value }], max_length: 200, min_length: 1, ...extra,
});
/** One element as a movable block of its own. */
export const block = (id, box, ...elements) => ({ id, description: id, position: box.position, ...(box.size && { size: box.size }), elements });
const inside = (box) => ({ position: { x: 0, y: 0 }, size: box.size });
export const single = (id, box, element) => block(id, box, { ...element, ...inside(box), name: id, decorative: false });

export const rect = (id, box, color, extra = {}) => {
  const { width: w, height: h } = box.size;
  return block(id, box, { type: "vector", name: id, decorative: false, closed: true, fill: { color },
    points: [{ x: 0, y: 0 }, { x: w, y: 0 }, { x: w, y: h }, { x: 0, y: h }], ...extra });
};
export const words = (id, box, value, extra = {}) => single(id, box, text(id, box, value, extra));

export const slide = (id, components, extra = {}) => ({
  layout_group: "custom-blank", layout: id, content: {}, speaker_note: extra.note ?? null,
  ui: { id, description: id, background: "#ffffff", components, elements: [], ...extra.ui },
});

export const THREE_BOXES = () => slide("boxes", [
  rect("red_box", at(120, 120, 200, 120), "E11D48"),
  rect("blue_box", at(520, 200, 200, 120), "2563EB"),
  rect("green_box", at(900, 420, 200, 160), "16A34A"),
]);
export const TEXTS = () => slide("texts", [
  words("headline", at(100, 80, 700, 90), "Quarterly growth report", { font: font(48, { bold: true }) }),
  words("body", at(100, 240, 600, 160), "Revenue grew in every region this quarter.", { font: font(24) }),
  single("points", at(760, 240, 400, 220), { type: "text-list", font: font(24), marker: "bullet", items: ["First point", "Second point", "Third point"] }),
]);
export const TITLED = (title, color = "2563EB", note) => slide(title.toLowerCase().replaceAll(" ", "_"), [
  rect("bar", at(80, 80, 24, 560), color),
  words("title", at(160, 100, 900, 90), title, { font: font(48, { bold: true }) }),
], { note });

/** Saves a deck through the API and returns its id. */
export async function makeDeck(api, title, slides, extra = {}) {
  const p = await api.post("/api/v1/ppt/presentation/create/blank", extra.template ? { template_id: extra.template } : {});
  await api.call("PATCH", "/api/v1/ppt/presentation/update", { id: p.id, title, n_slides: slides.length, slides: slides.map((s, index) => ({ ...s, index, presentation: p.id })) });
  return p.id;
}
/** A Smart deck: every slide is a piece of HTML. */
export async function makeSmartDeck(api, title, pages) {
  const p = await api.post("/api/v1/ppt/presentation/create", { content: title, n_slides: pages.length, language: "English", generation_mode: "smart", version: "v2-standard", tone: "default", verbosity: "standard", web_search: false, file_paths: [] });
  await api.call("PATCH", "/api/v1/ppt/presentation/update", { id: p.id, title, n_slides: pages.length,
    slides: pages.map((html, index) => ({ index, presentation: p.id, layout_group: "smart-html", layout: "smart-html", content: {}, html_content: html, speaker_note: null, ui: null })) });
  return p.id;
}
export const smartPage = (title, body = "", bg = "bg-slate-900") => `<section class="relative h-[720px] w-[1280px] overflow-hidden ${bg} text-white"><div class="flex h-full w-full flex-col gap-6 p-16"><h2 class="text-[43px] font-bold leading-tight">${title}</h2>${body}</div></section>`;
