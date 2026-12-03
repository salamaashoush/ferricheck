import { Link, useLocation, useRouter } from "@tanstack/react-router";
import type { LinkProps } from "@tanstack/react-router";
import { useEffect, useRef } from "react";
import type { MouseEvent, ReactNode } from "react";
import { cn } from "cn";
import { Skeleton } from "#/components/ui/skeleton";
import { TableSkeleton } from "#/components/app/skeletons";
import { titleOf } from "#/lib/trail";
import type { TrailMatch } from "#/lib/trail";

export type DetailTab = {
  label: string;
  count?: number;
  /** Highlights the count badge when attention is needed (errors, failed requests, diffs). */
  tone?: "bad" | "warn";
  /** A tab that does not apply to this object is left out, never disabled. */
  hidden?: boolean;
} & Pick<LinkProps, "to" | "params">;

/**
 * The last search of every tab visited, by the tab's path, so a tab's own
 * filters are still set when the person comes back to it. Kept in memory
 * only: the server render and the first client render both start empty, so
 * hrefs hydrate identically, and the URL stays the record of what is shown.
 */
const remembered = new Map<string, Record<string, unknown>>();

const trim = (path: string) => (path.length > 1 ? path.replace(/\/+$/, "") : path);

function omit(search: Record<string, unknown>, keys: readonly string[]) {
  return Object.fromEntries(Object.entries(search).filter(([key]) => !keys.includes(key)));
}

/**
 * The routed tab bar of a detail page. Each tab is a child route of the
 * page's layout route, so the header and summary above stay mounted while
 * only the panel below changes. The active tab is whichever link the router
 * marks current (`aria-current="page"`), never local state.
 */
export function DetailTabs({
  label,
  tabs,
  shared = [],
  children,
}: {
  /** Names the navigation for assistive technology: the kind of object ("Check"). */
  label: string;
  tabs: DetailTab[];
  /** Search params that belong to the summary (a time range), not to any one tab. */
  shared?: readonly string[];
  /** The active tab's panel, the layout route's `<Outlet />`. */
  children: ReactNode;
}) {
  const router = useRouter();
  const location = useLocation();
  const nav = useRef<HTMLElement>(null);
  const sentinel = useRef<HTMLDivElement>(null);
  const visible = tabs.filter((tab) => !tab.hidden);

  useEffect(() => {
    remembered.set(trim(location.pathname), omit(location.search as Record<string, unknown>, shared));
  }, [location.pathname, location.search, shared]);

  useEffect(() => {
    const bar = nav.current;
    const active = bar?.querySelector<HTMLElement>('[aria-current="page"]');
    if (!bar || !active) return;
    const start = active.offsetLeft - bar.offsetLeft;
    const end = start + active.offsetWidth;
    if (start < bar.scrollLeft) bar.scrollLeft = start;
    else if (end > bar.scrollLeft + bar.clientWidth) bar.scrollLeft = end - bar.clientWidth;
  }, [location.pathname]);

  // Switching tabs keeps the header in place when the bar has not reached the
  // top yet, and otherwise starts the new panel at its top with the bar stuck
  // above it: never back to the top of the page, never mid-panel.
  const keepInView = (event: MouseEvent) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const mark = sentinel.current;
    const bar = mark?.nextElementSibling;
    if (!mark || !bar) return;
    const style = getComputedStyle(bar);
    const threshold =
      mark.getBoundingClientRect().top +
      window.scrollY +
      (parseFloat(style.marginTop) || 0) -
      (parseFloat(style.top) || 0);
    if (window.scrollY > threshold) window.scrollTo({ top: threshold, behavior: "instant" });
  };

  if (visible.length < 2) return <div className="mt-4 first:mt-0">{children}</div>;

  return (
    <>
      <div ref={sentinel} aria-hidden className="mt-3 first:mt-0" />
      <div className="sticky top-14 z-(--z-sticky) bg-background shadow-[inset_0_-1px_0_var(--border)]">
        <nav
          ref={nav}
          aria-label={label}
          className="-mx-2 flex gap-1 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        >
          {visible.map((tab) => {
            const path = trim(router.buildLocation({ to: tab.to, params: tab.params } as never).pathname);
            const current = location.search as Record<string, unknown>;
            const own = path === trim(location.pathname) ? omit(current, shared) : (remembered.get(path) ?? {});
            const search = {
              ...own,
              ...Object.fromEntries(shared.filter((k) => k in current).map((k) => [k, current[k]])),
            };
            return (
              <Link
                key={tab.label}
                to={tab.to}
                params={tab.params}
                search={search as never}
                resetScroll={false}
                activeOptions={{ exact: true, includeSearch: false }}
                onClick={keepInView}
                className="group relative flex h-10 shrink-0 items-center text-muted-foreground outline-none data-[status=active]:text-foreground data-[status=active]:after:absolute data-[status=active]:after:inset-x-2 data-[status=active]:after:bottom-0 data-[status=active]:after:h-0.5 data-[status=active]:after:bg-foreground"
              >
                <span className="flex items-center gap-1.5 rounded-md px-2 py-1 font-medium whitespace-nowrap transition-colors duration-(--duration-fast) group-hover:bg-muted group-hover:text-foreground group-focus-visible:ring-2 group-focus-visible:ring-ring">
                  {tab.label}
                  {tab.count !== undefined && (
                    <span
                      className={cn(
                        "min-w-5 rounded-full px-1.5 text-center type-label tabular-nums",
                        tab.tone === "bad"
                          ? "bg-bad-subtle text-bad-foreground"
                          : tab.tone === "warn"
                            ? "bg-warn-subtle text-warn-foreground"
                            : "bg-muted text-muted-foreground group-hover:bg-accent",
                      )}
                    >
                      {tab.count}
                    </span>
                  )}
                </span>
              </Link>
            );
          })}
        </nav>
      </div>
      {/* At least a viewport tall, so switching from a long panel to a short one
          can still leave the bar stuck with the new panel at its top. Table
          headers stick under the bar instead of the top bar alone. A detail
          page whose rail stacks below on a narrow screen sets the variable
          to nothing, or the rail would sit a screen below a short panel. */}
      <div
        data-slot="detail-panel"
        className="min-h-[var(--detail-panel-min,calc(100svh-6rem))] pt-4 [--sticky-top:6rem]"
      >
        {children}
      </div>
    </>
  );
}

/** The row that opens a panel: what the panel holds, and its own filters or actions at the end. */
export function PanelToolbar({ description, children }: { description?: ReactNode; children?: ReactNode }) {
  return (
    <div className="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      {description ? <p className="max-w-[72ch] text-muted-foreground">{description}</p> : <span />}
      {children && <div className="flex flex-wrap items-center gap-2">{children}</div>}
    </div>
  );
}

/** What a tab's route shows inside the panel while its loader runs; the header above stays. */
export function PanelSkeleton({ shape = "table" }: { shape?: "table" | "panel" }) {
  return (
    <div aria-busy="true" aria-label="Loading">
      <div className="mb-3 flex min-h-8 items-center justify-between">
        <Skeleton className="h-4 w-64 max-w-full" />
        <Skeleton className="h-8 w-48" />
      </div>
      {shape === "table" ? <TableSkeleton rows={5} /> : <Skeleton className="h-48 w-full rounded-lg" />}
    </div>
  );
}

/**
 * The window title of a detail page's tab: the tab's name before the
 * page's title, "Locations · Checkout API · Checks · Web · Acme", or the
 * page's title alone on the default tab.
 */
export function tabTitle(matches: readonly TrailMatch[], tab?: string): string {
  return [tab, titleOf(matches)].filter(Boolean).join(" · ");
}
