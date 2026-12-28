import type { AnchorHTMLAttributes, MouseEvent, Ref } from "react";
import { useRouter } from "./navigation";

type Props = AnchorHTMLAttributes<HTMLAnchorElement> & {
  href: string;
  replace?: boolean;
  scroll?: boolean;
  prefetch?: boolean | null;
  ref?: Ref<HTMLAnchorElement>;
};

/** `next/link`: a click stays in the page; pointing at it or focusing it loads the target's code. */
export default function Link({ href, replace, scroll, prefetch, onClick, onPointerEnter, onFocus, ...rest }: Props) {
  const router = useRouter();
  const load = () => {
    if (prefetch !== false) router.prefetch(href);
  };
  const click = (event: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(event);
    const plain = event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
    if (event.defaultPrevented || !plain || (rest.target && rest.target !== "_self") || rest.download !== undefined) return;
    event.preventDefault();
    router[replace ? "replace" : "push"](href, { scroll });
  };
  return (
    <a
      {...rest}
      href={href}
      onClick={click}
      onPointerEnter={(event) => (onPointerEnter?.(event), load())}
      onFocus={(event) => (onFocus?.(event), load())}
    />
  );
}
