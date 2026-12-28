/** `next/navigation` for a client-only app, over the History API. */
import { useMemo, useSyncExternalStore } from "react";

const CHANGE = "presenton:navigate";
for (const name of ["pushState", "replaceState"] as const) {
  // Next also notices the app's direct history.pushState/replaceState calls.
  const native = history[name].bind(history);
  history[name] = (...args) => {
    native(...args);
    window.dispatchEvent(new Event(CHANGE));
  };
}

function subscribe(listener: () => void) {
  window.addEventListener(CHANGE, listener);
  window.addEventListener("popstate", listener);
  return () => {
    window.removeEventListener(CHANGE, listener);
    window.removeEventListener("popstate", listener);
  };
}

type Options = { scroll?: boolean };

function go(method: "pushState" | "replaceState", href: string, { scroll = true }: Options = {}) {
  const url = new URL(href, location.href);
  if (url.origin !== location.origin) {
    location.assign(url);
    return;
  }
  history[method](null, "", url);
  if (scroll) window.scrollTo(0, 0);
}

let preload: (pathname: string) => void = () => {};
/** The router says how to load a page's code ahead of time. */
export function onPrefetch(load: (pathname: string) => void) {
  preload = load;
}

const router = {
  push: (href: string, options?: Options) => go("pushState", href, options),
  replace: (href: string, options?: Options) => go("replaceState", href, options),
  back: () => history.back(),
  forward: () => history.forward(),
  refresh: () => window.dispatchEvent(new Event(CHANGE)),
  prefetch: (href: string) => {
    const url = new URL(href, location.href);
    if (url.origin === location.origin) preload(url.pathname);
  },
};

export const useRouter = () => router;
export const usePathname = () => useSyncExternalStore(subscribe, () => location.pathname);
export function useSearchParams() {
  const search = useSyncExternalStore(subscribe, () => location.search);
  return useMemo(() => new URLSearchParams(search), [search]);
}

export class NotFoundError extends Error {}
export function notFound(): never {
  throw new NotFoundError("not found");
}
