"use client";

import { useEffect, useMemo, useRef, useState } from "react";

import SlidePreviewLoader from "./SlidePreviewLoader";
import SmartFrame from "./smart-frame/SmartFrame";
import { frameDocument, parseSlide } from "./smart-frame/document";

const SLIDE_WIDTH = 1280;
const SLIDE_HEIGHT = 720;

function IframeSmartHtmlSlide({
  html,
  fonts,
  fixedSize,
  title,
  showLoader,
  loaderLabel,
  isPublic,
}: {
  html: string;
  fonts?: unknown;
  fixedSize: boolean;
  title: string;
  showLoader: boolean;
  loaderLabel?: string;
  /** A shared design: it has nothing to keep from the hosts of its pictures. */
  isPublic?: boolean;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [width, setWidth] = useState(0);
  const srcDoc = useMemo(
    () => frameDocument(parseSlide(html), fonts, window.location.origin, { isPublic }),
    [fonts, html, isPublic],
  );
  const [loadedSrcDoc, setLoadedSrcDoc] = useState<string | null>(null);

  useEffect(() => {
    if (fixedSize) return;
    const element = containerRef.current;
    if (!element) return;
    const update = () => setWidth(element.clientWidth);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, [fixedSize]);

  const scale = fixedSize ? 1 : width ? Math.min(width / SLIDE_WIDTH, 1) : 0;
  const isLoading = loadedSrcDoc !== srcDoc;

  return (
    <div
      ref={containerRef}
      aria-busy={showLoader ? isLoading : undefined}
      className="relative w-full overflow-hidden bg-white"
      style={{
        width: fixedSize ? SLIDE_WIDTH : undefined,
        height: fixedSize ? SLIDE_HEIGHT : SLIDE_HEIGHT * (scale || 1),
      }}
    >
      {showLoader && isLoading && <SlidePreviewLoader label={loaderLabel} />}
      <div
        className="absolute left-1/2 top-0"
        style={{
          width: SLIDE_WIDTH,
          height: SLIDE_HEIGHT,
          transform: `translateX(-50%) scale(${scale || 1})`,
          transformOrigin: "top center",
          opacity: scale ? 1 : 0,
        }}
      >
        <SmartFrame srcDoc={srcDoc} title={title} onShown={setLoadedSrcDoc} />
      </div>
    </div>
  );
}

export default function SmartHtmlSlide({
  html,
  fonts,
  fixedSize = false,
  title = "Smart presentation slide",
  showLoader = false,
  loaderLabel,
  isPublic,
}: {
  html: string;
  fonts?: unknown;
  fixedSize?: boolean;
  title?: string;
  showLoader?: boolean;
  loaderLabel?: string;
  /** A shared design: it has nothing to keep from the hosts of its pictures. */
  isPublic?: boolean;
}) {
  return (
    <IframeSmartHtmlSlide
      key={showLoader ? html : undefined}
      fixedSize={fixedSize}
      fonts={fonts}
      html={html}
      title={title}
      showLoader={showLoader}
      loaderLabel={loaderLabel}
      isPublic={isPublic}
    />
  );
}
