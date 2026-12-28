import { useEffect, useRef } from "react";

type Props = { id?: string; src: string; strategy?: string; onLoad?: () => void; onReady?: () => void };
const loads = new Map<string, Promise<void>>();

/** `next/script`: loads a script once for the whole app; `onReady` also runs on later mounts. */
export default function Script({ id, src, onLoad, onReady }: Props) {
  const callbacks = useRef({ onLoad, onReady });
  useEffect(() => {
    callbacks.current = { onLoad, onReady };
  });
  useEffect(() => {
    const first = !loads.has(src);
    if (first) {
      loads.set(src, new Promise((resolve, reject) => {
        const element = Object.assign(document.createElement("script"), { src, id: id ?? "", async: true });
        element.onload = () => resolve();
        element.onerror = reject;
        document.body.append(element);
      }));
    }
    loads.get(src)?.then(() => {
      if (first) callbacks.current.onLoad?.();
      callbacks.current.onReady?.();
    }, () => loads.delete(src));
  }, [id, src]);
  return null;
}
