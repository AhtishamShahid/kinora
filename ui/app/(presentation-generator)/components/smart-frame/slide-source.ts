/**
 * The HTML of a Smart slide that is being edited. The frame shows a copy with numbered elements and
 * reports edits by number; they are made here, in a document in which nothing runs. So the slide's
 * scripts can change no more of the saved slide than its texts, and what they draw is not saved.
 */
import DOMPurify, { type Config } from "dompurify";
import { parseSlide } from "./document";

const NODE = "data-presenton-node";

const EXCLUDED_TEXT_TAGS = new Set([
  "SCRIPT", "STYLE", "NOSCRIPT", "IFRAME", "OBJECT", "EMBED", "IMG", "VIDEO", "AUDIO", "CANVAS",
]);
const INLINE_TEXT_TAGS = new Set([
  "B", "STRONG", "I", "EM", "SPAN", "U", "A", "SMALL", "SUB", "SUP", "S", "MARK", "CODE", "KBD",
  "VAR", "ABBR", "CITE", "Q", "TIME", "BR", "WBR",
]);

const TEXT_CONFIG: Config = {
  ALLOWED_TAGS: [...INLINE_TEXT_TAGS, "DIV", "P", "FONT"].map((tag) => tag.toLowerCase()),
  ALLOWED_ATTR: ["class", "style", "id", "href", "title", "dir", "lang", "datetime", "color", "face", "size", NODE],
  ALLOW_DATA_ATTR: true,
  RETURN_DOM_FRAGMENT: true,
};

const hasText = (node: Node) => Boolean(node.textContent?.trim());
const isHtml = (element: Element) => element.namespaceURI === "http://www.w3.org/1999/xhtml";

export class SlideSource {
  private readonly slide: Document;
  /** What each number stands for: an element, or the nodes of a text between elements. */
  private readonly nodes = new Map<string, Node[]>();
  private readonly editable = new Set<string>();
  private readonly images = new Set<string>();

  constructor(html: string) {
    this.slide = parseSlide(html);
  }

  html(): string {
    return this.slide.body.innerHTML.trim();
  }

  /** The numbered copy, its texts editable. */
  view(): Document {
    const view = this.slide.cloneNode(true) as Document;
    const sources = [...this.slide.body.querySelectorAll("*")];
    const elements = [...view.body.querySelectorAll("*")];
    this.nodes.clear();
    this.editable.clear();
    this.images.clear();
    elements.forEach((element, index) => {
      element.setAttribute(NODE, String(index));
      this.nodes.set(String(index), [sources[index]]);
    });

    const isText = (element: Element) =>
      isHtml(element) && !EXCLUDED_TEXT_TAGS.has(element.tagName) && !element.closest("[data-editable-text]");
    const markEditable = (element: Element) => {
      if (element.closest("[data-editable-text]")) return;
      element.setAttribute("data-editable-text", "1");
      element.setAttribute("contenteditable", "true");
      element.setAttribute("spellcheck", "false");
      this.editable.add(element.getAttribute(NODE)!);
    };
    for (const element of view.body.querySelectorAll("[data-editable-text], [data-smart-text-wrapper]")) {
      element.removeAttribute("data-editable-text");
      element.removeAttribute("data-smart-text-wrapper");
    }

    elements.forEach((element) => {
      const inner = [...element.querySelectorAll("*")];
      if (!isText(element) || inner.length === 0 || !hasText(element)) return;
      if (inner.every((child) => INLINE_TEXT_TAGS.has(child.tagName))) markEditable(element);
    });
    elements.forEach((element) => {
      if (isText(element) && element.children.length === 0 && hasText(element)) markEditable(element);
    });
    elements.forEach((element, index) => {
      if (!isText(element)) return;
      const texts = [...sources[index].childNodes];
      [...element.childNodes].forEach((node, position) => {
        if (node.nodeType !== Node.TEXT_NODE || !hasText(node)) return;
        const wrapper = view.createElement("span");
        const id = `t${this.nodes.size}`;
        wrapper.textContent = node.textContent;
        wrapper.setAttribute(NODE, id);
        wrapper.setAttribute("data-smart-text-wrapper", "1");
        element.replaceChild(wrapper, node);
        this.nodes.set(id, [texts[position]]);
        markEditable(wrapper);
      });
    });

    view.body.querySelectorAll("img[src]").forEach((image) => {
      if (!image.getAttribute("src")) return;
      image.setAttribute("data-smart-editable-media", "true");
      this.images.add(image.getAttribute(NODE)!);
    });
    return view;
  }

  element(id: string): Element | null {
    const node = this.nodes.get(id)?.[0];
    return node instanceof Element && this.slide.body.contains(node) ? node : null;
  }

  image(id: string): HTMLImageElement | null {
    const element = this.images.has(id) ? this.element(id) : null;
    return element instanceof HTMLImageElement ? element : null;
  }

  /**
   * Puts what the frame says a text is now in place of it. "cleaned" when some of it was not
   * allowed, so that the frame shows more than is saved.
   */
  setText(id: string, html: string): "ignored" | "applied" | "cleaned" {
    const nodes = this.nodes.get(id);
    const parent = nodes?.[0]?.parentNode;
    if (!nodes || !parent || !this.editable.has(id)) return "ignored";
    const clean = DOMPurify.sanitize(html, TEXT_CONFIG) as unknown as DocumentFragment;
    // The document it parses the text in is on the list, too.
    const cleaned = DOMPurify.removed.some(
      (removed) => "attribute" in removed || removed.element.nodeName !== "BODY",
    );

    // The inner elements are new ones now.
    for (const element of clean.querySelectorAll(`[${NODE}]`)) {
      const inner = element.getAttribute(NODE)!;
      element.removeAttribute(NODE);
      const old = this.nodes.get(inner)?.[0];
      if (old && old !== nodes[0] && nodes.some((node) => node.contains(old))) this.nodes.set(inner, [element]);
    }
    if (!id.startsWith("t")) {
      (nodes[0] as Element).replaceChildren(clean);
    } else {
      const next: Node[] = clean.childNodes.length > 0 ? [...clean.childNodes] : [this.slide.createTextNode("")];
      next.forEach((node) => parent.insertBefore(node, nodes[0]));
      nodes.forEach((node) => parent.removeChild(node));
      this.nodes.set(id, next);
    }
    return cleaned ? "cleaned" : "applied";
  }
}
