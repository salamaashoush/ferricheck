import { Link } from "@tanstack/react-router";
import type { LinkProps } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { cn } from "cn";
import { Hydrated } from "#/components/app/hydrated";

/**
 * The content container every app page renders into. `default` is the one
 * width for lists, dashboards and detail pages, so their titles share a left
 * edge; `narrow` is the centred column of settings and full-page forms.
 * There is no class name, so a route cannot invent a third.
 */
export function Page({ children, size = "default" }: { children: ReactNode; size?: "default" | "narrow" }) {
  return (
    <div
      className={cn("mx-auto w-full px-4 pt-8 pb-16 md:px-8", size === "default" ? "max-w-[1248px]" : "max-w-[944px]")}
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
          <div className="flex min-w-0 items-start gap-2.5">
            {lead && <span className="flex h-8 shrink-0 items-center">{lead}</span>}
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
      {actions && <div className="flex shrink-0 flex-wrap items-center gap-2">{actions}</div>}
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

export type PageTab = { label: string; count?: number } & Pick<LinkProps, "to" | "params" | "search">;

/** Underline tabs under the header; each tab is a route or a search param. */
export function PageTabs({ tabs, active, aside }: { tabs: PageTab[]; active: string; aside?: ReactNode }) {
  return (
    <div className="mb-6 flex flex-wrap-reverse items-end justify-between gap-x-6 gap-y-2 border-b">
      <nav className="-mb-px flex gap-5 overflow-x-auto" aria-label="Sections">
        {tabs.map((tab) => (
          <Link
            key={tab.label}
            to={tab.to}
            params={tab.params}
            search={tab.search}
            aria-current={tab.label === active ? "page" : undefined}
            className={cn(
              "border-b-2 pb-2.5 font-medium whitespace-nowrap transition-colors focus-visible:rounded-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
              tab.label === active
                ? "border-foreground text-foreground"
                : "border-transparent text-muted-foreground hover:text-foreground",
            )}
          >
            {tab.label}
            {tab.count !== undefined && <span className="ml-1.5 text-faint tabular-nums">{tab.count}</span>}
          </Link>
        ))}
      </nav>
      {aside && <div className="pb-2">{aside}</div>}
    </div>
  );
}
