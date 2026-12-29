/*
 * Runs in the sandboxed frame of a Smart slide, before the slide's own scripts. They share this
 * page, so whatever is sent from here may be forged: messages.ts checks it.
 */
(() => {
  const { origin, editing } = document.currentScript.dataset;
  const send = (message) => window.parent.postMessage(message, origin);

  // The slide must not talk to anyone, and CSP does not cover these.
  for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "WebTransport"]) {
    try {
      Object.defineProperty(window, name, { value: undefined, configurable: false, writable: false });
    } catch {
      // This browser does not have it.
    }
  }

  const parsed = new Promise((resolve) => {
    if (document.readyState !== "loading") resolve();
    else document.addEventListener("DOMContentLoaded", resolve, { once: true });
  });

  /** Pictures that need the session, which this frame does not have: the page passes them in. */
  async function showImages(images) {
    await parsed;
    const urls = images.map(([url, blob]) => [url, blob ? URL.createObjectURL(blob) : url]);
    const local = (value) => urls.reduce((text, [url, blobUrl]) => text.split(url).join(blobUrl), value);
    for (const image of document.querySelectorAll("img[data-kinora-src]")) {
      image.src = local(image.getAttribute("data-kinora-src"));
      image.removeAttribute("data-kinora-src");
    }
    for (const name of ["style", "class"]) {
      for (const element of document.querySelectorAll(`[${name}*="/app_data/"]`)) {
        element.setAttribute(name, local(element.getAttribute(name)));
      }
    }
  }

  let selecting = false;
  let selected = null;
  let hovered = null;
  let lastRects = "";
  let following = false;

  window.addEventListener("message", (event) => {
    if (event.source !== window.parent || !event.data) return;
    if (event.data.type === "images") void showImages(event.data.images);
    if (event.data.type === "selector") {
      selecting = Boolean(event.data.on);
      selected = event.data.selected == null ? null : nodeOf(event.data.selected);
      if (!selecting) hovered = null;
      document.documentElement.toggleAttribute("data-smart-selecting", selecting);
      followRects();
    }
  });
  send({ type: "ready" });

  // Links would replace the slide.
  document.addEventListener("click", (event) => {
    if (event.target instanceof Element && event.target.closest("a, area")) event.preventDefault();
  }, true);

  if (!editing) return;

  const NODE = "data-kinora-node";
  const nodeOf = (id) => document.querySelector(`[${NODE}="${CSS.escape(id)}"]`);
  const idOf = (element) => element.getAttribute(NODE);
  const editable = (target) => (target instanceof Element ? target.closest("[contenteditable='true']") : null);

  function rectOf(element) {
    const box = element?.isConnected ? element.getBoundingClientRect() : null;
    return box && { left: box.left, top: box.top, width: box.width, height: box.height };
  }

  // Elements can move without an event (scripts, animations), so this looks at every frame, but only
  // while there is an outline. The last message says that there is none.
  function followRects() {
    if (following || !selecting) return;
    following = true;
    requestAnimationFrame(trackRects);
  }

  function trackRects() {
    following = false;
    if (!selecting) return;
    const rects = { hover: hovered === selected ? null : rectOf(hovered), selected: rectOf(selected) };
    const text = JSON.stringify(rects);
    if (text !== lastRects) {
      lastRects = text;
      send({ type: "rects", ...rects });
    }
    if (rects.hover || rects.selected) followRects();
  }

  /** What a click on `target` selects: a card as a whole, else the element; not the slide itself. */
  function selectable(target) {
    if (!(target instanceof Element) || target.closest("script, style, noscript")) return null;
    let element = target.closest("[data-select-root], [data-card], .card") ?? target;
    element = element.closest(`[${NODE}]:not([data-smart-text-wrapper])`);
    if (!element || element === document.body || element.tagName === "SECTION") return null;
    const box = element.getBoundingClientRect();
    if (box.width >= innerWidth * 0.98 && box.height >= innerHeight * 0.98) return null;
    return element;
  }

  document.addEventListener("mouseover", (event) => {
    if (!selecting) return;
    hovered = selectable(event.target);
    followRects();
  }, true);
  document.addEventListener("mouseleave", () => {
    hovered = null;
  });
  document.addEventListener("pointerdown", () => send({ type: "press" }), true);
  document.addEventListener("click", (event) => {
    if (selecting) {
      const element = selectable(event.target);
      if (!element) return;
      event.preventDefault();
      event.stopPropagation();
      send({ type: "select", node: idOf(element) });
      return;
    }
    const image = event.target instanceof Element ? event.target.closest("[data-smart-editable-media]") : null;
    if (!image) return;
    event.preventDefault();
    event.stopPropagation();
    send({ type: "media", node: idOf(image) });
  }, true);

  document.addEventListener("input", (event) => {
    const element = editable(event.target);
    if (element && idOf(element)) send({ type: "text", node: idOf(element), html: element.innerHTML });
  }, true);
  document.addEventListener("focusout", (event) => {
    if (editable(event.target)) send({ type: "blur" });
  }, true);

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" && (editable(event.target) || event.isComposing || event.repeat || event.altKey)) return;
    send({ type: "key", key: event.key, ctrlKey: event.ctrlKey, metaKey: event.metaKey, shiftKey: event.shiftKey });
  });
  document.addEventListener("wheel", (event) => {
    if (editable(event.target) || event.ctrlKey || event.metaKey) return;
    send({ type: "wheel", deltaX: event.deltaX, deltaY: event.deltaY, deltaMode: event.deltaMode });
  }, { passive: true });
})();
