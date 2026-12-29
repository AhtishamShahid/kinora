/** The emoji whose parts mean nothing alone: flags, keycaps, families, skin tones. */
const EMOJI = /[\p{Extended_Pictographic}\p{Regional_Indicator}\u20E3]/u;

function segments(text: string): string[] {
  // Old browsers have no segmenter: at least a surrogate pair stays together.
  if (typeof Intl.Segmenter !== "function") return Array.from(text);
  return Array.from(new Intl.Segmenter(undefined, { granularity: "grapheme" }).segment(text), (part) => part.segment);
}

/** Enough for the longest emoji, and always the same time for a long text. */
const NEAR = 64;

/**
 * How much of `text` one Backspace at its end deletes. As in browsers: an emoji at once, of other
 * characters the last code point, such as the accent of a letter typed in two steps.
 */
export function lengthBefore(text: string): number {
  const last = segments(text.slice(-NEAR)).at(-1) ?? "";
  if (EMOJI.test(last)) return last.length;
  return Array.from(last).at(-1)?.length ?? 0;
}

/** How much of `text` one Delete at its start deletes: the whole character. */
export function lengthAfter(text: string): number {
  return segments(text.slice(0, NEAR))[0]?.length ?? 0;
}
