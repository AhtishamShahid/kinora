import type { PresentationData } from "@/store/slices/presentationGeneration";
import type { AutoSaveSnapshot } from "./autoSaveDiff";

/** The same for objects that differ in the order of their fields only. */
const canonical = (value: unknown): string =>
  JSON.stringify(value, (_key, inner) =>
    inner && typeof inner === "object" && !Array.isArray(inner)
      ? Object.fromEntries(Object.entries(inner).sort(([a], [b]) => (a < b ? -1 : 1)))
      : inner,
  ) ?? "";
/** Where a slide is does not count as a change of it. */
const contentOf = (slide: any) => canonical({ ...slide, index: 0 });
const sameOrder = (a: string[], b: string[]) => a.length === b.length && a.every((id, i) => id === b[i]);

/**
 * The deck from the server with the edits that `local` has since `base`, the version both come from.
 * A slide that changed on both sides is the server's: it was changed by what the user asked for last.
 */
export function mergeDeck(base: AutoSaveSnapshot | null, local: PresentationData, server: PresentationData): PresentationData {
  if (!base || base.presentationId !== server.id || local.id !== server.id) return server;
  const localSlides: any[] = local.slides ?? [];
  const serverSlides: any[] = server.slides ?? [];
  const localById = new Map(localSlides.map((slide) => [slide.id, slide]));
  const serverById = new Map(serverSlides.map((slide) => [slide.id, slide]));
  const before = new Map(
    Object.entries(base.slideFingerprints).map(([id, fingerprint]) => [id, contentOf(JSON.parse(fingerprint))]),
  );
  const changed = (slide: any) => contentOf(slide) !== before.get(slide.id);

  const pick = (id: string) => {
    const mine = localById.get(id);
    const theirs = serverById.get(id);
    if (!mine || !theirs) return mine ?? theirs;
    // The same object where nothing is new, so that open editors stay open.
    return !changed(theirs) || contentOf(mine) === contentOf(theirs) ? mine : theirs;
  };

  const localIds = localSlides.map((slide) => slide.id);
  let ids = serverSlides.map((slide) => slide.id);
  if (!sameOrder(localIds, base.slideOrder)) {
    const theirs = ids;
    const removedByServer = (id: string) => before.has(id) && !serverById.has(id);
    const wanted = (id: string) => localById.has(id) || !before.has(id) || changed(serverById.get(id));
    if (sameOrder(theirs, base.slideOrder)) {
      ids = localIds.slice();
    } else {
      // Slides were added, removed or moved on both sides: the server's order.
      ids = theirs.filter(wanted);
      localIds.forEach((id, index) => {
        if (before.has(id) || ids.includes(id)) return;
        const previous = localIds.slice(0, index).reverse().find((other) => ids.includes(other));
        ids.splice(previous ? ids.indexOf(previous) + 1 : 0, 0, id);
      });
    }
    ids = ids.filter((id) => !removedByServer(id));
    // Removed here, but changed there.
    theirs.forEach((id, index) => {
      if (!ids.includes(id) && wanted(id)) ids.splice(Math.min(index, ids.length), 0, id);
    });
  }
  const titleChanged = JSON.stringify({ title: local.title }) !== base.metadataFingerprint;
  return {
    ...server,
    title: titleChanged && JSON.stringify({ title: server.title }) === base.metadataFingerprint ? local.title : server.title,
    n_slides: ids.length,
    slides: ids.map((id, index) => {
      const slide = pick(id);
      return slide.index === index ? slide : { ...slide, index };
    }),
  } as PresentationData;
}
