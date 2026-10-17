import type { ReactNode } from "react";
import { cn } from "cn";
import { Skeleton } from "#/components/ui/skeleton";

export type StatItem = {
  label: string;
  value: ReactNode;
  sub?: ReactNode;
  /** Only when the value itself is the problem. */
  tone?: "bad" | "warn";
  aside?: ReactNode;
};

/** Key numbers in one bordered strip, two up on small screens. */
export function StatStrip({ items, loading }: { items: StatItem[]; loading?: boolean }) {
  return (
    <dl
      className={cn(
        "grid grid-cols-2 overflow-hidden rounded-lg border bg-card",
        items.length === 3 ? "lg:grid-cols-3" : "lg:grid-cols-4",
      )}
    >
      {items.map((item, i) => (
        <div
          key={item.label}
          className={cn(
            "flex min-w-0 flex-col gap-1 px-4 py-3.5",
            i % 2 === 1 && "border-l",
            i >= 2 && "border-t lg:border-t-0",
            i >= 1 && "lg:border-l",
          )}
        >
          <dt className="type-label text-muted-foreground">{item.label}</dt>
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
