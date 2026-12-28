import type { CSSProperties, ImgHTMLAttributes, Ref } from "react";

type Props = Omit<ImgHTMLAttributes<HTMLImageElement>, "src" | "placeholder"> & {
  src: string;
  alt: string;
  fill?: boolean;
  priority?: boolean;
  unoptimized?: boolean;
  ref?: Ref<HTMLImageElement>;
};

const FILL: CSSProperties = { position: "absolute", inset: 0, width: "100%", height: "100%" };

/** `next/image` without its optimiser: a plain img with the attributes Next gives it. */
export default function Image({ src, fill, priority, unoptimized: _, style, loading, ...rest }: Props) {
  return (
    <img
      loading={priority ? undefined : (loading ?? "lazy")}
      decoding="async"
      {...rest}
      src={src}
      style={{ color: "transparent", ...(fill ? FILL : {}), ...style }}
    />
  );
}
