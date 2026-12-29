import { createRoot } from "react-dom/client";
import "../app/globals.css";
import "../app/motion.css";
import "katex/dist/katex.min.css";
import { Providers } from "@/app/providers";
import TailwindBrowserRuntime from "@/components/runtime/TailwindBrowserRuntime";
import UpdateNotice from "@/components/runtime/UpdateNotice";
import { Toaster } from "@/components/ui/sonner";
import { ClientIntl, loadLocale } from "@/i18n/ClientIntl";
import { renameStoredKeys } from "@/lib/upstream";
import { prefetchAuthStatus } from "@/utils/clientRuntime";
import { Router, loadRoute } from "./router";

const RELOADED = "kinora:reloaded-for-update";
// After an update of the server, an open page asks for code files that no longer exist.
window.addEventListener("vite:preloadError", (event) => {
  if (sessionStorage.getItem(RELOADED)) return;
  sessionStorage.setItem(RELOADED, "1");
  event.preventDefault();
  location.reload();
});

const TOAST_TOP_OFFSET = { top: 76 }; // below the page headers

renameStoredKeys(localStorage);
prefetchAuthStatus();
const page = loadRoute(location.pathname).catch(() => {}); // the router reports it
const locale = await loadLocale();
await page;
sessionStorage.removeItem(RELOADED);

createRoot(document.getElementById("root")!).render(
  <>
    <ClientIntl initial={locale}>
      <Providers>
        <Router />
        <UpdateNotice />
      </Providers>
    </ClientIntl>
    <TailwindBrowserRuntime />
    <Toaster position="top-center" offset={TOAST_TOP_OFFSET} mobileOffset={TOAST_TOP_OFFSET} />
  </>,
);
