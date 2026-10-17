import type { ReactNode } from "react";
import { cn } from "cn";

/** Label and value pairs for an object's metadata. */
export function KeyValue({
  items,
  columns = 1,
  className,
}: {
  items: { label: string; value: ReactNode }[];
  columns?: 1 | 2;
  className?: string;
}) {
  return (
    <dl className={cn("grid gap-x-6 gap-y-3", columns === 2 && "sm:grid-cols-2", className)}>
      {items.map((item) => (
        <div key={item.label} className="flex min-w-0 flex-col gap-0.5">
          <dt className="type-label text-faint">{item.label}</dt>
          <dd className="min-w-0 break-words">{item.value}</dd>
        </div>
      ))}
    </dl>
  );
}
