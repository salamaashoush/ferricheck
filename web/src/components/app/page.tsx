import type { ReactNode } from "react";
import { cn } from "cn";
import { Hydrated } from "#/components/app/hydrated";

/**
 * The content container every app page renders into. Every page starts at
 * the same edge, 32px after the sidebar, so the H1 never moves between
 * pages; the size only says how far the content may run: `wide` for lists,
 * detail pages and reports, `default` for overviews, the Projects page,
 * settings and full-page forms. There is no class name, so a route cannot
 * invent a third.
 */
export function Page({ children, size = "default" }: { children: ReactNode; size?: "default" | "wide" }) {
  return (
    <div
      data-page={size}
      className={cn("w-full px-4 pt-8 pb-16 md:px-8", size === "wide" ? "max-w-[1664px]" : "max-w-[1248px]")}
    >
      {children}
    </div>
  );
}

/** Narrow column for forms, settings sections and timelines, left-aligned with the title. */
export function Narrow({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("w-full max-w-[720px]", className)}>{children}</div>;
}

export function PageHeader({
  title,
  lead,
  badge,
  meta,
  description,
  actions,
}: {
  title: ReactNode;
  /** A status dot or icon before the title. */
  lead?: ReactNode;
  /** A status badge after the title. */
  badge?: ReactNode;
  /** Facts about the object, rendered as one wrapping row. */
  meta?: ReactNode[];
  description?: ReactNode;
  actions?: ReactNode;
}) {
  const facts = meta?.filter(Boolean);
  return (
    <header className="mb-8 flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
      {/* Here rather than in Page, which layouts such as settings render
          around a child route that hydrates in a boundary of its own. */}
      <Hydrated />
      <div className="min-w-0 flex-1 basis-80">
        <div className="flex flex-wrap items-start gap-x-2.5 gap-y-1">
          {/* From `md` the lead hangs in the page's margin, so a detail page's
              H1 starts at the same edge as every other page's. */}
          <div className="relative flex min-w-0 items-start gap-2.5 md:gap-0">
            {lead && <span className="flex h-8 shrink-0 items-center md:absolute md:right-full md:mr-2.5">{lead}</span>}
            <h1 className="min-w-0 type-title break-words">{title}</h1>
          </div>
          {badge && <span className="flex h-8 items-center">{badge}</span>}
        </div>
        {facts && facts.length > 0 && (
          <div className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-muted-foreground">
            {facts.map((fact, i) => (
              <span key={i} className="inline-flex min-w-0 items-center gap-1.5 [&_svg]:size-3.5">
                {fact}
              </span>
            ))}
          </div>
        )}
        {description && <p className="mt-1.5 max-w-[72ch] type-prose text-muted-foreground">{description}</p>}
      </div>
      {actions && <div className="flex max-w-full min-w-0 flex-wrap items-center gap-2">{actions}</div>}
    </header>
  );
}

/** A heading over one block of a page; the only way a page titles a block. */
export function Section({
  title,
  description,
  actions,
  children,
  id,
}: {
  title?: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  id?: string;
}) {
  return (
    <section id={id} className="mt-10 first:mt-0" aria-labelledby={id && title ? `${id}-title` : undefined}>
      {(title || actions) && (
        <div className="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
          <div className="min-w-0">
            {title && (
              <h2 id={id ? `${id}-title` : undefined} className="type-heading">
                {title}
              </h2>
            )}
            {description && <p className="mt-0.5 text-muted-foreground">{description}</p>}
          </div>
          {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
        </div>
      )}
      {children}
    </section>
  );
}

/** Detail pages: the story in the main column, the object's metadata in a rail at `lg`. */
export function DetailLayout({ children }: { children: ReactNode }) {
  return <div className="grid grid-cols-1 gap-x-10 gap-y-8 lg:grid-cols-[minmax(0,1fr)_300px]">{children}</div>;
}

export function DetailMain({ children }: { children: ReactNode }) {
  return <div className="min-w-0">{children}</div>;
}

export function DetailRail({ children, label = "Details" }: { children: ReactNode; label?: string }) {
  return (
    <aside aria-label={label} className="min-w-0">
      {children}
    </aside>
  );
}

/** A bordered surface for a block that is not a table: a definition, a chart, a form. */
export function Panel({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("min-w-0 rounded-lg border bg-card", className)}>{children}</div>;
}
