/** What a Smart slide's frame may tell the page. Slides run scripts, so anything may arrive here. */
import type { SmartSelectionRect } from "../SmartHtmlSelectionOverlay";

export const SLIDE_WIDTH = 1280;
export const SLIDE_HEIGHT = 720;
/** Of one edited text, as HTML. */
export const MAX_TEXT_HTML = 100_000;
const MAX_PER_SECOND = 500;
const KEYS = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Escape", "z", "Z", "y", "Y"]);

export type FrameMessage =
  | { type: "ready" | "blur" | "press" }
  | { type: "text"; node: string; html: string }
  | { type: "select" | "media"; node: string }
  | { type: "rects"; hover: SmartSelectionRect | null; selected: SmartSelectionRect | null }
  | { type: "key"; key: string; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }
  | { type: "wheel"; deltaX: number; deltaY: number; deltaMode: number };

const isNode = (value: unknown): value is string => typeof value === "string" && /^t?\d{1,6}$/.test(value);
const isNumber = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value);
const clamp = (value: number, limit: number) => Math.min(Math.max(value, -limit), limit);

/** The part of the rectangle that is on the slide. */
function rect(value: unknown): SmartSelectionRect | null {
  if (!value || typeof value !== "object") return null;
  const { left, top, width, height } = value as Record<string, unknown>;
  if (!isNumber(left) || !isNumber(top) || !isNumber(width) || !isNumber(height)) return null;
  const x = Math.max(left, 0);
  const y = Math.max(top, 0);
  const right = Math.min(left + width, SLIDE_WIDTH);
  const bottom = Math.min(top + height, SLIDE_HEIGHT);
  return right > x && bottom > y ? { left: x, top: y, width: right - x, height: bottom - y } : null;
}

/** The message, with nothing in it but what is listed above; null when it is not one. */
export function parseFrameMessage(data: unknown): FrameMessage | null {
  if (!data || typeof data !== "object") return null;
  const message = data as Record<string, unknown>;
  switch (message.type) {
    case "ready":
    case "blur":
    case "press":
      return { type: message.type };
    case "text":
      return isNode(message.node) && typeof message.html === "string" && message.html.length <= MAX_TEXT_HTML
        ? { type: "text", node: message.node, html: message.html }
        : null;
    case "select":
    case "media":
      return isNode(message.node) ? { type: message.type, node: message.node } : null;
    case "rects":
      return { type: "rects", hover: rect(message.hover), selected: rect(message.selected) };
    case "key": {
      if (typeof message.key !== "string" || !KEYS.has(message.key)) return null;
      const [ctrlKey, metaKey, shiftKey] = [message.ctrlKey, message.metaKey, message.shiftKey].map((v) => v === true);
      // Letters only as the undo shortcuts.
      if (message.key.length === 1 && !ctrlKey && !metaKey) return null;
      return { type: "key", key: message.key, ctrlKey, metaKey, shiftKey };
    }
    case "wheel": {
      const { deltaX, deltaY, deltaMode } = message;
      if (!isNumber(deltaX) || !isNumber(deltaY) || ![0, 1, 2].includes(deltaMode as number)) return null;
      return { type: "wheel", deltaX: clamp(deltaX, 2000), deltaY: clamp(deltaY, 2000), deltaMode: deltaMode as number };
    }
    default:
      return null;
  }
}

/** False once a frame sends more than a person's actions explain. */
export function messageBudget() {
  let second = 0;
  let count = 0;
  return (now: number) => {
    const current = Math.floor(now / 1000);
    if (current !== second) {
      second = current;
      count = 0;
    }
    count += 1;
    return count <= MAX_PER_SECOND;
  };
}
