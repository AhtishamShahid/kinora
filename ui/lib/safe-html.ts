/** HTML from slides, outlines and chat answers, made safe to put in the page. */
import createDOMPurify, { type Config, type DOMPurify } from "dompurify";

const CONFIG: Config = {
  // Infographics have text in <foreignObject>, icons use their own symbols, KaTeX notes its source.
  ADD_TAGS: ["foreignObject", "use", "semantics", "annotation"],
  HTML_INTEGRATION_POINTS: { "annotation-xml": true, foreignobject: true },
  // Without this a leading <style> is lost.
  FORCE_BODY: true,
};

let purifier: DOMPurify | undefined;

export function safeHtml(html: string): string {
  if (!html) return "";
  if (!purifier) {
    // One of its own: the hook must not apply to other users of DOMPurify.
    purifier = createDOMPurify(window);
    purifier.addHook("uponSanitizeAttribute", (node, attribute) => {
      if (node.nodeName.toLowerCase() !== "use" || !/^(xlink:)?href$/i.test(attribute.attrName)) return;
      // Nothing from another document. A reference to this one is kept.
      if (attribute.attrValue.trim().startsWith("#")) attribute.forceKeepAttr = true;
      else attribute.keepAttr = false;
    });
  }
  return purifier.sanitize(html, CONFIG);
}
