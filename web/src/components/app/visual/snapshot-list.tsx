import { useEffect, useRef } from "react";
import type { KeyboardEvent as ReactKeyboardEvent } from "react";
import { cn } from "cn";
import type { VisualComparison } from "#/api/queries";
import { StatusDot, TEXT, statusLabel, toneOf } from "#/components/app/status";
import { testTitle } from "#/components/app/suites";
import { Checkbox } from "#/components/ui/checkbox";
import { share } from "#/lib/format";

/** What a comparison reads as in a list: its review once someone decided,
 * else what it found. */
export function stateOf(comparison: VisualComparison): string {
  return comparison.review && comparison.review !== "unreviewed" ? comparison.review : comparison.status;
}

/**
 * The screenshots of a review, one row each: a checkbox for bulk decisions
 * and the screenshot itself as a button, the open one marked current.
 * Arrow keys move between them.
 */
export function SnapshotList({
  items,
  current,
  onOpen,
  selected,
  onSelect,
  selectable,
}: {
  items: VisualComparison[];
  current: string | undefined;
  onOpen: (id: string) => void;
  selected: ReadonlySet<string>;
  onSelect: (id: string, on: boolean) => void;
  selectable: boolean;
}) {
  const list = useRef<HTMLUListElement>(null);
  useEffect(() => {
    const open = list.current?.querySelector<HTMLButtonElement>(`[data-snapshot="${current}"]`);
    open?.scrollIntoView({ block: "nearest" });
  }, [current]);
  const onKeyDown = (event: ReactKeyboardEvent<HTMLUListElement>) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const buttons = [...(list.current?.querySelectorAll<HTMLButtonElement>("[data-snapshot]") ?? [])];
    const at = buttons.findIndex((button) => button === document.activeElement);
    const next = buttons[at + (event.key === "ArrowDown" ? 1 : -1)];
    if (!next) return;
    event.preventDefault();
    next.focus();
    onOpen(next.dataset.snapshot ?? "");
  };
  return (
    <ul
      ref={list}
      aria-label="Screenshots"
      onKeyDown={onKeyDown}
      className="max-h-[calc(100vh-12rem)] divide-y overflow-y-auto rounded-lg border bg-card"
    >
      {items.map((item) => {
        const open = item.id === current;
        const state = stateOf(item);
        return (
          <li key={item.id} className={cn("relative flex items-center gap-3 pl-3", open && "bg-accent")}>
            {open && <span aria-hidden className="absolute inset-y-0 left-0 w-0.5 bg-primary" />}
            {selectable && (
              <Checkbox
                aria-label={`Select ${item.name}`}
                checked={selected.has(item.id)}
                disabled={!item.images.actual || (item.status !== "changed" && item.status !== "new")}
                onCheckedChange={(checked) => onSelect(item.id, checked === true)}
              />
            )}
            <button
              type="button"
              data-snapshot={item.id}
              aria-current={open ? "true" : undefined}
              tabIndex={open || (!current && item === items[0]) ? 0 : -1}
              onClick={() => onOpen(item.id)}
              className="flex h-[52px] min-w-0 flex-1 items-center gap-3 pr-3 text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
            >
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="flex min-w-0 items-center gap-1.5">
                  <StatusDot status={state} />
                  <span className="truncate font-medium">{item.name}</span>
                </span>
                <span className="truncate type-meta text-muted-foreground">{testTitle(item.titlePath)}</span>
              </span>
              <span className="flex shrink-0 flex-col items-end">
                <span className={cn("type-meta font-medium", TEXT[toneOf(state)])}>{statusLabel(state)}</span>
                {item.diffRatio != null && item.status === "changed" && (
                  <span className="type-meta text-faint tabular-nums">{share(item.diffRatio)}</span>
                )}
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}
