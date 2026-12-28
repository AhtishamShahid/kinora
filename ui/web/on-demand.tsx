import { useEffect, useReducer, type ComponentType, type ReactElement } from "react";

/**
 * A component whose code loads when it is first shown, or earlier through `load`. Unlike
 * `React.lazy` it renders at once when loaded, and does not hold back its surroundings.
 */
export function onDemand<P extends object>(source: () => Promise<ComponentType<P>>) {
  let Loaded: ComponentType<P> | undefined;
  let loading: Promise<void> | undefined;
  const load = () =>
    (loading ??= source().then(
      (component) => void (Loaded = component),
      (error: unknown) => {
        loading = undefined;
        console.error("Could not load a part of the page", error);
      },
    ));
  function OnDemand(props: P): ReactElement | null {
    const [, update] = useReducer((n: number) => n + 1, 0);
    useEffect(() => {
      if (!Loaded) void load().then(update);
    }, []);
    return Loaded ? <Loaded {...props} /> : null;
  }
  return Object.assign(OnDemand, { load });
}
