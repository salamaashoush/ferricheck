import type { ReactNode } from "react";
import { cn } from "cn";
import { Skeleton } from "#/components/ui/skeleton";

export type StatItem = {
  label: string;
  value: ReactNode;
  sub?: ReactNode;
  /** Only when the value itself is the problem; a good value is never coloured. */
  tone?: "bad" | "warn";
  aside?: ReactNode;
};

/** Cells per row at each width: two-up on phones, the whole strip in one row at `lg` up to five. */
const COLUMNS: Record<number, string> = {
  1: "[--cols:1]",
  2: "[--cols:2]",
  3: "[--cols:3]",
  4: "[--cols:2] lg:[--cols:4]",
  5: "[--cols:2] sm:[--cols:3] lg:[--cols:5]",
  6: "[--cols:2] sm:[--cols:3]",
};

/**
 * Key numbers in one bordered strip. The one-pixel gap over a border-coloured
 * background draws the dividers. Cells wrap and grow, so a row the count does
 * not fill (five two-up) is shared by the cells in it rather than left with
 * an empty cell.
 */
export function StatStrip({ items, loading }: { items: StatItem[]; loading?: boolean }) {
  return (
    <dl
      className={cn(
        "flex flex-wrap gap-px overflow-hidden rounded-lg border bg-border",
        COLUMNS[items.length] ?? "[--cols:2] lg:[--cols:4]",
      )}
    >
      {items.map((item) => (
        <div
          key={item.label}
          className="flex min-w-0 grow basis-[calc((100%-var(--cols)*1px)/var(--cols))] flex-col gap-1 bg-card px-4 py-3.5"
        >
          <dt className="truncate type-label text-muted-foreground">{item.label}</dt>
          <dd className="flex items-end justify-between gap-3">
            {loading ? (
              <Skeleton className="my-1 h-6 w-20" />
            ) : (
              <span
                className={cn(
                  "truncate type-stat tabular-nums",
                  item.tone === "bad" && "text-bad-foreground",
                  item.tone === "warn" && "text-warn-foreground",
                )}
              >
                {item.value}
              </span>
            )}
            {item.aside && <span className="mb-1.5 hidden sm:block">{item.aside}</span>}
          </dd>
          {item.sub !== undefined && (
            <dd className="truncate type-meta text-faint tabular-nums">
              {loading ? <Skeleton className="h-4 w-24" /> : item.sub}
            </dd>
          )}
        </div>
      ))}
    </dl>
  );
}
