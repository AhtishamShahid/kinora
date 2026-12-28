/** The document a Smart slide is shown in: `<iframe sandbox="allow-scripts" srcdoc>`. */
import {
  localFontOptionsFromUnknown,
  renderLocalFontFaceCss,
} from "@/components/slide-editor/text/local-fonts";
import { CHART_BROWSER_SCRIPT_URL, CHART_DATALABELS_SCRIPT_URL } from "@/lib/chart-browser";
import { TAILWIND_BROWSER_SCRIPT_URL } from "@/lib/tailwind-browser";
import { applySmartSlideIconColors } from "@/lib/smart-slide-icons";
import runtime from "./runtime.js?raw";

/** Where the server's picture search finds photos. A slide's text sent there reaches nobody. */
const PHOTO_HOSTS = [
  "https://images.pexels.com",
  "https://pixabay.com",
  "https://cdn.pixabay.com",
  "https://images.unsplash.com",
];

/**
 * Everything the slide may load. Its scripts can read its text, so nothing should carry that away.
 * What a policy cannot stop is in README.md.
 */
export function framePolicy(origin: string, isPublic = false): string {
  const scripts = [TAILWIND_BROWSER_SCRIPT_URL, CHART_BROWSER_SCRIPT_URL, CHART_DATALABELS_SCRIPT_URL];
  return [
    "default-src 'none'",
    `script-src 'unsafe-inline' ${scripts.map((path) => origin + path).join(" ")}`,
    "style-src 'unsafe-inline'",
    `font-src ${origin} data:`,
    `img-src ${origin} data: blob: ${isPublic ? "https:" : PHOTO_HOSTS.join(" ")}`,
    `media-src ${origin} data: blob:`,
    "connect-src 'none'",
    "frame-src 'none'",
    "worker-src 'none'",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
  ].join("; ");
}

/** The slide's HTML as a document in which nothing runs or loads. */
export const parseSlide = (html: string) =>
  new DOMParser().parseFromString(`<!doctype html><body>${html}`, "text/html");

const PRIVATE_FILE = /(?:https?:\/\/[^\s"'()<>/]+)?\/app_data\/(?!fonts\/|templates\/)[^\s"'()<>\\&]+/g;

/** The slide's pictures that only the signed-in page can load. */
export function privateImages(html: string, origin: string): string[] {
  const urls = new Set(html.match(PRIVATE_FILE) ?? []);
  return [...urls]
    .filter((url) => {
      // The page asks for these with the user's session: nothing like /app_data/../api/.
      const target = URL.canParse(url, origin) ? new URL(url, origin) : null;
      return target?.origin === origin && target.pathname.startsWith("/app_data/") && !/%2f|%5c/i.test(url);
    })
    .slice(0, 50);
}

export function frameDocument(slide: Document, fonts: unknown, origin: string, options: { editing?: boolean; isPublic?: boolean }): string {
  applySmartSlideIconColors(slide, `${origin}/`);
  slide.querySelectorAll("img[src*='/app_data/']").forEach((image) => {
    const url = image.getAttribute("src")!;
    if (privateImages(url, origin)[0] !== url) return;
    image.setAttribute("data-presenton-src", url);
    image.removeAttribute("src");
  });
  const fontCss = localFontOptionsFromUnknown(fonts).map(renderLocalFontFaceCss).join("");
  return `<!doctype html>
  <html>
    <head>
      <meta charset="utf-8">
      <meta http-equiv="Content-Security-Policy" content="${framePolicy(origin, options.isPublic)}">
      <meta http-equiv="x-dns-prefetch-control" content="off">
      <meta name="viewport" content="width=1280, initial-scale=1">
      <script data-origin="${origin}"${options.editing ? ' data-editing="true"' : ""}>${runtime.replaceAll("</script", "<\\/script")}</script>
      ${fontCss ? `<style>${fontCss.replaceAll("</style", "<\\/style")}</style>` : ""}
      <script src="${TAILWIND_BROWSER_SCRIPT_URL}"></script>
      <script src="${CHART_BROWSER_SCRIPT_URL}"></script>
      <script src="${CHART_DATALABELS_SCRIPT_URL}"></script>
      <script>
        if (window.Chart && window.ChartDataLabels) {
          window.Chart.register(window.ChartDataLabels);
        }
      </script>
      <style>
        html,body{width:1280px;height:720px;min-width:1280px;min-height:720px;margin:0;overflow:hidden;background:#fff}
        *{box-sizing:border-box}
        [data-editable-text]{cursor:text;user-select:text;-webkit-user-select:text}
        [data-editable-text]:focus{outline:none}
        [data-smart-editable-media]{cursor:pointer;transition:opacity 160ms ease}
        [data-smart-editable-media]:hover{opacity:.86}
        [data-smart-selecting],[data-smart-selecting] *{cursor:crosshair!important}
      </style>
    </head>
    <body>${slide.body.innerHTML}</body>
  </html>`;
}
