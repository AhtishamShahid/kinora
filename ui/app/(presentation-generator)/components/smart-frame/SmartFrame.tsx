"use client";

import { useEffect, useRef, useState } from "react";

import { privateImages } from "./document";
import { type FrameMessage, messageBudget, parseFrameMessage } from "./messages";

async function loadImages(urls: string[]): Promise<[string, Blob | null][]> {
  return Promise.all(
    urls.map(async (url): Promise<[string, Blob | null]> => {
      try {
        const response = await fetch(url);
        const blob = response.ok ? await response.blob() : null;
        return [url, blob?.type.startsWith("image/") ? blob : null];
      } catch {
        return [url, null];
      }
    }),
  );
}

/**
 * A Smart slide. Slides run scripts, written by a model or by whoever shared the design, so they
 * are shown in a frame that has no access to this page and nothing of the user's session.
 */
export default function SmartFrame({
  srcDoc,
  title,
  onShown,
  onMessage,
}: {
  srcDoc: string;
  title: string;
  onShown?: (srcDoc: string) => void;
  onMessage?: (message: FrameMessage, frame: HTMLIFrameElement) => void;
}) {
  // The slide before stays visible until the next one is drawn.
  const [shown, setShown] = useState<string | null>(null);
  const currentRef = useRef<HTMLIFrameElement | null>(null);
  const onMessageRef = useRef(onMessage);
  onMessageRef.current = onMessage;

  useEffect(() => {
    const withinBudget = messageBudget();
    let images: Promise<[string, Blob | null][]> | undefined;
    const receive = (event: MessageEvent) => {
      const frame = currentRef.current;
      // The frame has no origin that could be checked; the window it comes from can.
      if (!frame || event.source !== frame.contentWindow || !withinBudget(Date.now())) return;
      const message = parseFrameMessage(event.data);
      if (!message) return;
      if (message.type === "ready") {
        images ??= loadImages(privateImages(srcDoc, window.location.origin));
        void images.then((loaded) => {
          if (loaded.length > 0) frame.contentWindow?.postMessage({ type: "images", images: loaded }, "*");
        });
      }
      onMessageRef.current?.(message, frame);
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, [srcDoc]);

  return [...new Set([shown, srcDoc])].map((document) =>
    document === null ? null : (
      <iframe
        key={document}
        ref={document === srcDoc ? currentRef : undefined}
        className="absolute inset-0 block h-[720px] w-[1280px] border-0 bg-white"
        style={document === shown || shown === null ? undefined : { opacity: 0 }}
        sandbox="allow-scripts"
        srcDoc={document}
        tabIndex={-1}
        title={title}
        onLoad={() => {
          if (document !== srcDoc) return;
          setShown(document);
          onShown?.(document);
        }}
      />
    ),
  );
}
