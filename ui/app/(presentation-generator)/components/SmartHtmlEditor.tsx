"use client";

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useDispatch, useSelector, useStore } from "react-redux";

import IconsEditor from "@/components/slide-editor/images/IconsEditor";
import {
  clearChatHtmlSelection,
  setChatHtmlSelection,
  updateSlideHtmlContent,
} from "@/store/slices/presentationGeneration";
import type { RootState } from "@/store/store";
import { COMMIT_EDITS_EVENT } from "../presentation/utils/autoSaver";
import ImageEditor from "./ImageEditor";
import SmartHtmlSelectionOverlay, {
  type SmartSelectionRect,
} from "./SmartHtmlSelectionOverlay";
import SmartFrame from "./smart-frame/SmartFrame";
import { frameDocument } from "./smart-frame/document";
import { type FrameMessage, SLIDE_WIDTH } from "./smart-frame/messages";
import { SlideSource } from "./smart-frame/slide-source";

type ActiveMedia = {
  node: string;
  url: string;
  kind: "icon" | "image";
  query: string;
};

type SlideRects = { hover: SmartSelectionRect | null; selected: SmartSelectionRect | null };
const NO_RECTS: SlideRects = { hover: null, selected: null };
const RECT_POSITION_EPSILON = 0.25;
/** What a person did last may arrive after the focus moved on. */
const FOCUS_GRACE_MS = 1000;

function selectionRectsMatch(
  current: SmartSelectionRect | null,
  next: SmartSelectionRect | null,
) {
  if (current === next) return true;
  if (!current || !next) return false;
  return (
    Math.abs(current.left - next.left) < RECT_POSITION_EPSILON &&
    Math.abs(current.top - next.top) < RECT_POSITION_EPSILON &&
    Math.abs(current.width - next.width) < RECT_POSITION_EPSILON &&
    Math.abs(current.height - next.height) < RECT_POSITION_EPSILON
  );
}

let versions = 0;

/** One version of a slide while it is edited; it lives until the slide changes from outside. */
class EditedSlide {
  readonly source: SlideSource;
  readonly document: string;
  dirty = false;
  /** The frame shows something that is not in the slide. */
  stale = false;
  constructor(
    readonly slideId: string | null | undefined,
    /** The slide's HTML as the store has it. */
    public saved: string,
    fonts: unknown,
  ) {
    this.source = new SlideSource(saved);
    const document = frameDocument(this.source.view(), fonts, window.location.origin, { editing: true });
    // An undo may lead back to what the frame was made from: it is drawn again all the same.
    this.document = `${document}<!-- ${(versions += 1)} -->`;
  }
}

export default function SmartHtmlEditor({
  slide,
  renderIndex,
  fonts,
  title,
}: {
  slide: {
    id?: string | null;
    index?: number;
    html_content?: string | null;
  };
  renderIndex?: number;
  fonts?: unknown;
  title: string;
}) {
  const dispatch = useDispatch();
  const store = useStore<RootState>();
  const { enableHtmlSelector, chatHtmlSelection } = useSelector(
    (state: RootState) => state.presentationGeneration
  );
  const containerRef = useRef<HTMLDivElement | null>(null);
  const html = slide.html_content?.trim() ?? "";
  const [reloads, setReloads] = useState(0);
  const [activeMedia, setActiveMedia] = useState<ActiveMedia | null>(null);
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [rects, setRects] = useState(NO_RECTS);

  const slideIndex = Number.isFinite(Number(renderIndex))
    ? Number(renderIndex)
    : Number.isFinite(Number(slide.index))
      ? Number(slide.index)
      : 0;
  const storedIndex = slide.index ?? 0;

  // An edit made here comes back as the slide's new HTML: the frame shows it already.
  const editedRef = useRef<EditedSlide | null>(null);
  const edited = useMemo(() => {
    const current = editedRef.current;
    if (current && !current.stale && current.slideId === slide.id && current.saved === html) return current;
    return new EditedSlide(slide.id, html, fonts);
    // `reloads` draws the frame again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [html, slide.id, fonts, reloads]);
  useEffect(() => {
    editedRef.current = edited;
  }, [edited]);

  const commit = useCallback(() => {
    if (!edited.dirty) return;
    edited.dirty = false;
    const slides = store.getState().presentationGeneration.presentationData?.slides;
    const stored = edited.slideId
      ? slides?.find((item: { id?: string }) => item.id === edited.slideId)
      : slides?.[storedIndex];
    // The assistant or an undo changed the slide meanwhile.
    if (stored?.html_content?.trim() !== edited.saved) return;
    const next = edited.source.html();
    if (next && next !== edited.saved) {
      edited.saved = next;
      dispatch(
        updateSlideHtmlContent({
          slideIndex: storedIndex,
          slideId: edited.slideId,
          html: next,
        })
      );
    }
    if (edited.stale) setReloads((count) => count + 1);
  }, [dispatch, edited, store, storedIndex]);

  useEffect(() => {
    window.addEventListener(COMMIT_EDITS_EVENT, commit);
    window.addEventListener("focus", commit);
    return () => {
      window.removeEventListener(COMMIT_EDITS_EVENT, commit);
      window.removeEventListener("focus", commit);
      commit();
    };
  }, [commit]);

  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const focusedAtRef = useRef(0);

  const sendSelection = useCallback(() => {
    frameRef.current?.contentWindow?.postMessage(
      { type: "selector", on: enableHtmlSelector, selected: selectedNode },
      "*"
    );
  }, [enableHtmlSelector, selectedNode]);
  useEffect(sendSelection, [sendSelection]);

  // A new frame has nothing selected.
  useEffect(() => {
    setSelectedNode(null);
    setRects(NO_RECTS);
  }, [edited.document, enableHtmlSelector]);

  const select = (node: string) => {
    const element = edited.source.element(node);
    if (!element) return;
    const selectionBelongsToSlide =
      chatHtmlSelection?.slideIndex === slideIndex &&
      (!chatHtmlSelection.slideId ||
        !slide.id ||
        chatHtmlSelection.slideId === slide.id);
    if (selectionBelongsToSlide && selectedNode === node) {
      setSelectedNode(null);
      dispatch(clearChatHtmlSelection());
      return;
    }
    setSelectedNode(node);
    dispatch(
      setChatHtmlSelection({
        slideId: slide.id ?? null,
        slideIndex,
        slideNumber: slideIndex + 1,
        html: element.outerHTML.trim(),
        elementTag: element.tagName.toLowerCase(),
        selectedText:
          element.textContent?.replace(/\s+/g, " ").trim().slice(0, 240) ?? "",
        selectedAt: Date.now(),
      })
    );
  };

  const openMedia = (node: string) => {
    const image = edited.source.image(node);
    if (!image) return;
    const url = new URL(image.getAttribute("src")!, window.location.href).href;
    const isIcon =
      image.getAttribute("image-type") === "icon" ||
      url.includes(".svg") ||
      image.alt.toLowerCase().includes("icon");
    setActiveMedia({
      node,
      url,
      kind: isIcon ? "icon" : "image",
      query: image.getAttribute(isIcon ? "query" : "prompt")?.trim() ?? "",
    });
  };

  const handleMessage = (message: FrameMessage, frame: HTMLIFrameElement) => {
    frameRef.current = frame;
    if (message.type === "ready") return sendSelection();
    if (message.type === "rects") return setRects(message);

    // The rest follows from what a person does in the frame, not from its scripts alone.
    const now = Date.now();
    if (document.activeElement === frame) focusedAtRef.current = now;
    const hasFocus = now - focusedAtRef.current < FOCUS_GRACE_MS;
    switch (message.type) {
      case "text": {
        if (!hasFocus) return;
        const result = edited.source.setText(message.node, message.html);
        if (result !== "ignored") edited.dirty = true;
        if (result === "cleaned") edited.stale = true;
        return;
      }
      case "blur":
        return commit();
      case "select":
        return hasFocus && enableHtmlSelector ? select(message.node) : undefined;
      case "media":
        if (!hasFocus) return;
        commit();
        return openMedia(message.node);
      case "press":
        // Closes open menus, as a click on the page does.
        containerRef.current?.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
        return;
      case "key":
        if (!hasFocus) return;
        commit();
        if (message.key === "Escape") setSelectedNode(null);
        if (message.key === "Escape" && enableHtmlSelector) dispatch(clearChatHtmlSelection());
        containerRef.current?.dispatchEvent(
          new KeyboardEvent("keydown", { ...message, bubbles: true, cancelable: true })
        );
        return;
      case "wheel":
        commit();
        containerRef.current?.dispatchEvent(
          new WheelEvent("wheel", { ...message, bubbles: true, cancelable: true })
        );
    }
  };

  useEffect(() => {
    if (!enableHtmlSelector) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setSelectedNode(null);
      dispatch(clearChatHtmlSelection());
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [dispatch, enableHtmlSelector]);

  useEffect(() => {
    const selectionBelongsToSlide =
      chatHtmlSelection?.slideIndex === slideIndex &&
      (!chatHtmlSelection.slideId ||
        !slide.id ||
        chatHtmlSelection.slideId === slide.id);
    if (!selectionBelongsToSlide) setSelectedNode(null);
  }, [chatHtmlSelection, slide.id, slideIndex]);

  const replaceMedia = (url: string, query?: string) => {
    const image = activeMedia && edited.source.image(activeMedia.node);
    setActiveMedia(null);
    if (!activeMedia || !image) return;
    image.setAttribute("src", url);
    if (query) {
      image.setAttribute(activeMedia.kind === "icon" ? "query" : "prompt", query);
    }
    edited.dirty = true;
    edited.stale = true;
    commit();
  };

  return (
    <>
      <div
        ref={containerRef}
        dir="ltr"
        data-smart-selecting={enableHtmlSelector ? "true" : undefined}
        className="smart-html-editor relative h-full w-full overflow-hidden bg-white"
        aria-label={title}
      >
        <SmartFrame srcDoc={edited.document} title={title} onMessage={handleMessage} />
      </div>
      {enableHtmlSelector &&
        createPortal(
          <PlacedOverlay containerRef={containerRef} rects={selectedNode ? rects : { ...rects, selected: null }} />,
          document.body
        )}
      {activeMedia?.kind === "image" && (
        <ImageEditor
          initialImage={activeMedia.url}
          slideIndex={storedIndex}
          promptContent={activeMedia.query}
          onClose={() => setActiveMedia(null)}
          onImageChange={replaceMedia}
        />
      )}
      {activeMedia?.kind === "icon" && (
        <IconsEditor
          currentIconUrl={activeMedia.url}
          icon_prompt={activeMedia.query ? [activeMedia.query] : []}
          onClose={() => setActiveMedia(null)}
          onIconChange={replaceMedia}
        />
      )}
    </>
  );
}

/** The frame says where an element is on the slide; this puts it where the slide is on the page. */
function PlacedOverlay({
  containerRef,
  rects,
}: {
  containerRef: React.RefObject<HTMLDivElement | null>;
  rects: SlideRects;
}) {
  const [placed, setPlaced] = useState(NO_RECTS);

  // The assistant panel changes the slide's position and scale without
  // always emitting a window resize. Track the live DOM bounds so fixed
  // overlays remain attached throughout those layout transitions.
  useEffect(() => {
    let animationFrameId = 0;
    const place = () => {
      const box = containerRef.current?.getBoundingClientRect();
      const scale = box ? box.width / SLIDE_WIDTH : 0;
      const onPage = (rect: SmartSelectionRect | null) =>
        rect && box && scale
          ? {
              left: box.left + rect.left * scale,
              top: box.top + rect.top * scale,
              width: rect.width * scale,
              height: rect.height * scale,
            }
          : null;
      const next = { hover: onPage(rects.hover), selected: onPage(rects.selected) };
      setPlaced((current) =>
        selectionRectsMatch(current.hover, next.hover) &&
        selectionRectsMatch(current.selected, next.selected)
          ? current
          : next
      );
      // Without an outline there is nothing to follow; new rects start this again.
      if (rects.hover || rects.selected) animationFrameId = window.requestAnimationFrame(place);
    };
    place();
    return () => window.cancelAnimationFrame(animationFrameId);
  }, [containerRef, rects]);

  return (
    <SmartHtmlSelectionOverlay
      hoverRect={placed.hover}
      selectionRect={placed.selected}
    />
  );
}
