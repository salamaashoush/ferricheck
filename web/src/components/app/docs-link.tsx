import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { DocsPath } from "#/docs/nav";

/**
 * A link from the product into the docs. `to` is a page `docs/nav.ts`
 * declares, so a page renamed or removed fails the typecheck here rather
 * than a reader's click.
 */
export function DocsLink({
  to,
  hash,
  className,
  children,
}: {
  to: DocsPath;
  hash?: string;
  className?: string;
  children: ReactNode;
}) {
  const style = cn("text-link underline-offset-4 hover:underline", className);
  if (to === "/docs") {
    return (
      <Link to="/docs" hash={hash} className={style}>
        {children}
      </Link>
    );
  }
  return (
    <Link to="/docs/$" params={{ _splat: to.slice("/docs/".length) }} hash={hash} className={style}>
      {children}
    </Link>
  );
}
