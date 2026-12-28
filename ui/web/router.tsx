/**
 * The file routes of `app/`: every `page.tsx`, inside the `layout.tsx` files above it. While a
 * page's code loads, the nearest `loading.tsx` shows.
 */
import { Component, useEffect, useReducer, type ComponentType, type ReactNode } from "react";
import { ConfigurationLoadingScreen } from "@/app/ConfigurationInitializer";
import NotFound, { metadata as notFoundMetadata } from "@/app/not-found";
import { NotFoundError, onPrefetch, usePathname } from "next/navigation";
import type { Metadata } from "next";

type Module = { default: ComponentType<{ children?: ReactNode }>; metadata?: Metadata };

const folder = (file: string) => file.slice("../app/".length).split("/").slice(0, -1).join("/");

/** Loaded once, on demand, and rendered only when loaded: React shows nothing for 300 ms after a suspended part. */
class Part {
  readonly dir: string;
  module?: Module;
  private loading?: Promise<void>;
  constructor(file: string, private readonly source: () => Promise<Module>) {
    this.dir = folder(file);
  }
  load = () =>
    (this.loading ??= this.source().then(
      (module) => void (this.module = module),
      (error: unknown) => {
        this.loading = undefined;
        throw error;
      },
    ));
}

type Route = { parts: Part[]; Loading: ComponentType };

const parts = (files: Record<string, () => Promise<Module>>) =>
  Object.entries(files).map(([file, source]) => new Part(file, source));
const above = (dir: string, page: string) => dir === "" || `${page}/`.startsWith(`${dir}/`);

const layouts = parts(import.meta.glob<Module>("../app/*/**/layout.tsx")).sort((a, b) => a.dir.length - b.dir.length);
const skeletons = Object.entries(import.meta.glob<Module>("../app/**/loading.tsx", { eager: true }));
const routes = new Map<string, Route>(
  parts(import.meta.glob<Module>("../app/**/page.tsx")).map((page) => {
    const path = page.dir.split("/").filter((name) => name && !name.startsWith("(")).join("/");
    const nearest = skeletons
      .filter(([file]) => above(folder(file), page.dir))
      .sort(([a], [b]) => b.length - a.length)[0];
    return [`/${path}`, {
      parts: [...layouts.filter((layout) => above(layout.dir, page.dir)), page],
      Loading: nearest ? nearest[1].default : ConfigurationLoadingScreen,
    }];
  }),
);
const routeOf = (path: string) => routes.get(path.replace(/(.)\/+$/, "$1"));

export async function loadRoute(path: string): Promise<void> {
  await Promise.all(routeOf(path)?.parts.map((part) => part.load()) ?? []);
}
const preloadRoute = (path: string) => void loadRoute(path).catch(() => {});
onPrefetch(preloadRoute);

/** Where buttons (not links) usually lead: fetched once the page is idle, so that it opens at once. */
const NEXT: Record<string, string[]> = {
  "/": ["/upload"],
  "/dashboard": ["/presentation", "/upload"],
  "/upload": ["/outline", "/presentation"],
  "/outline": ["/presentation"],
  "/templates": ["/template-preview", "/custom-template"],
};
const PRELOAD_DELAY_MS = 700; // after the page has drawn its own content

class Boundary extends Component<{ children: ReactNode }, { error?: unknown }> {
  state: { error?: unknown } = {};
  static getDerivedStateFromError = (error: unknown) => ({ error });
  render() {
    if (!this.state.error) return this.props.children;
    if (this.state.error instanceof NotFoundError) return <NotFound />;
    return (
      <main className="flex min-h-screen flex-col items-center justify-center gap-4 p-6 text-center">
        <h1 className="font-syne text-2xl font-medium">Something went wrong</h1>
        <button className="rounded-md border px-4 py-2 text-sm" onClick={() => location.reload()} type="button">
          Reload
        </button>
      </main>
    );
  }
}

export function Router() {
  const path = usePathname();
  const route = routeOf(path);
  const [failure, update] = useReducer((_: unknown, error: unknown) => error, undefined);
  const loaded = route?.parts.every((part) => part.module) ?? true;

  useEffect(() => {
    if (!loaded) loadRoute(path).then(() => update({}), (error: unknown) => update({ error }));
  }, [path, loaded]);

  useEffect(() => {
    const timer = setTimeout(() => NEXT[path]?.forEach(preloadRoute), PRELOAD_DELAY_MS);
    return () => clearTimeout(timer);
  }, [path]);

  const page = route?.parts.at(-1);
  useEffect(() => {
    const metadata = route ? page?.module?.metadata : notFoundMetadata;
    document.title = metadata?.title ?? "Presenton - Open Source AI presentation generator";
  }, [route, page, loaded]);

  if (!route || !page) return <NotFound />;
  const failed = !loaded && (failure as { error?: unknown } | undefined)?.error;
  const PageView = page.module?.default;
  const content = loaded && PageView ? <PageView /> : failed ? <Rethrow error={failed} /> : <route.Loading />;
  return route.parts
    .slice(0, -1)
    .filter((part) => part.module)
    .reduceRight<ReactNode>((inner, part) => {
      const Layout = part.module!.default;
      return <Layout key={part.dir}>{inner}</Layout>;
    }, <Boundary key={path}>{content}</Boundary>);
}

function Rethrow({ error }: { error: unknown }): never {
  throw error;
}
