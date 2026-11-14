import { Link } from "@tanstack/react-router";
import { ArrowUpRight } from "lucide-react";
import type { CSSProperties, ReactNode } from "react";
import { cn } from "cn";
import { SHOTS } from "#/components/site/shots";
import type { ShotName } from "#/components/site/shots";

/** A link into the docs by path, which the router's types cannot follow through the docs' catch-all route. */
export function DocsLink({ path, className, children }: { path: string; className?: string; children: ReactNode }) {
  return (
    <Link to={path as "/docs"} className={className}>
      {children}
    </Link>
  );
}

/** "Read the docs"-style link under a block of copy. */
export function MoreLink({ path, children }: { path: string; children: ReactNode }) {
  return (
    <DocsLink
      path={path}
      className="group inline-flex items-center gap-1 text-sm font-medium text-foreground underline decoration-border-strong underline-offset-4 transition-colors duration-(--duration-fast) hover:decoration-foreground"
    >
      {children}
      <ArrowUpRight className="size-3.5 text-faint transition-colors group-hover:text-foreground" />
    </DocsLink>
  );
}

/** One band of a page: full width, a line under it, its content in the frame. */
export function Section({
  children,
  className,
  frameClassName,
  id,
  labelledBy,
}: {
  children: ReactNode;
  className?: string;
  frameClassName?: string;
  id?: string;
  labelledBy?: string;
}) {
  return (
    <section id={id} aria-labelledby={labelledBy} className={cn("border-b", className)}>
      <div className={cn("site-frame", frameClassName)}>{children}</div>
    </section>
  );
}

/** A section's opening: the mono label, the heading, a sentence or two. */
export function SectionHeading({
  id,
  eyebrow,
  title,
  children,
  className,
}: {
  id: string;
  eyebrow: string;
  title: ReactNode;
  children?: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("site-pad flex max-w-3xl flex-col gap-4 py-14 md:py-20", className)}>
      <p className="site-eyebrow">{eyebrow}</p>
      <h2 id={id} className="site-h2">
        {title}
      </h2>
      {children && <p className="site-lede max-w-2xl">{children}</p>}
    </div>
  );
}

const SIZES = "(min-width: 75rem) 70rem, 100vw";
/** A cropped screenshot is drawn wider than the column it sits in, which is what the browser must pick a file for. */
export const CROPPED = "(min-width: 64rem) 56rem, 150vw";

/**
 * A screenshot of the product in both themes; the one the theme hides is
 * never fetched, being lazy and not displayed. Width and height are the
 * image's own, so the page keeps its place while it loads.
 */
export function Shot({
  name,
  priority = false,
  crop = false,
  sizes = SIZES,
  className,
}: {
  name: ShotName;
  priority?: boolean;
  /** Show the part of the page that matters at a size it can be read at, where the whole would be too small: always, or only on a narrow screen. */
  crop?: boolean | "narrow";
  sizes?: string;
  className?: string;
}) {
  const shot = SHOTS[name];
  const style = crop
    ? ({
        "--shot-zoom": shot.crop.zoom,
        "--shot-aspect": shot.crop.aspect,
        "--shot-x": shot.crop.x,
        "--shot-y": shot.crop.y * (shot.height / shot.width),
      } as CSSProperties)
    : undefined;
  return (
    <div
      className={cn(
        "site-shot",
        crop === true && "site-shot-crop",
        crop === "narrow" && "site-shot-crop-narrow",
        className,
      )}
      style={style}
    >
      {(["light", "dark"] as const).map((theme) => {
        const file = (width: number, type: string) => `/site/shots/${name}-${theme}-${width}.${type}`;
        const set = (type: string) => shot.widths.map((width) => `${file(width, type)} ${width}w`).join(", ");
        return (
          <picture key={theme} className={theme === "light" ? "dark:hidden" : "hidden dark:block"}>
            <source type="image/avif" srcSet={set("avif")} sizes={sizes} />
            <img
              src={file(shot.widths[0], "webp")}
              srcSet={set("webp")}
              sizes={sizes}
              width={shot.width}
              height={shot.height}
              alt={shot.alt}
              loading={priority ? "eager" : "lazy"}
              decoding="async"
              fetchPriority={priority ? "high" : undefined}
            />
          </picture>
        );
      })}
    </div>
  );
}

/** Facts in two columns, the way a spec sheet lists them: the name, then exactly what is there. */
export function SpecList({ items, className }: { items: { name: string; value: ReactNode }[]; className?: string }) {
  return (
    <dl className={cn("grid sm:grid-cols-2 lg:grid-cols-3", className)}>
      {items.map((item) => (
        <div
          key={item.name}
          className="site-pad flex flex-col gap-1.5 border-t py-6 sm:border-l sm:[&:nth-child(2n+1)]:border-l-0 lg:[&:nth-child(2n+1)]:border-l lg:[&:nth-child(3n+1)]:border-l-0"
        >
          <dt className="text-sm font-medium text-foreground">{item.name}</dt>
          <dd className="site-copy text-sm leading-6">{item.value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Inline code in running copy. */
export function C({ children }: { children: ReactNode }) {
  return <code className="rounded-sm bg-muted px-1 py-0.5 font-mono text-[0.875em] text-foreground">{children}</code>;
}
