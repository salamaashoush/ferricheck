import { ArrowDown, ArrowUp, CircleAlert, X } from "lucide-react";
import { useRef, useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import { cn } from "cn";
import { sentence } from "#/api/client";
import { EmptyState } from "#/components/app/empty-state";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

export type Column<T> = {
  id: string;
  header: ReactNode;
  cell: (row: T) => ReactNode;
  /** Numbers align to the end. */
  align?: "start" | "end";
  /** Hidden on screens narrower than this breakpoint. */
  hideBelow?: "sm" | "md" | "lg" | "xl" | "2xl";
  /** Tailwind width, for columns whose content has a known size. */
  width?: string;
  sortable?: boolean;
  /** Takes the spare width and truncates its content; one per table. */
  grow?: boolean;
  className?: string;
};

export type Sort = { id: string; desc: boolean };

/** Row selection: the keys selected, and how to change them. */
export type Selection = { selected: ReadonlySet<string>; onChange: (selected: Set<string>) => void };

const HIDE = {
  sm: "hidden sm:table-cell",
  md: "hidden md:table-cell",
  lg: "hidden lg:table-cell",
  xl: "hidden xl:table-cell",
  "2xl": "hidden 2xl:table-cell",
} as const;

/** Row heights: 44px for lists people scan, 36px for logs and histories read in bulk. */
const ROW = { default: "h-11", compact: "h-9" } as const;

/** Header cells: 36px on `sunken`, sticky under the top bar (and a detail page's tab bar), a line under them. */
const HEAD =
  "z-(--z-sticky) h-9 md:sticky md:top-[var(--sticky-top,3.5rem)] bg-sunken type-label text-muted-foreground shadow-[inset_0_-1px_0_var(--border)]";

/**
 * Stretches a link over its row, so the whole row opens the record while
 * keyboard focus, middle-click and screen readers see one real anchor. Cells
 * with their own controls sit above it with `relative z-10`. A row that
 * opens a detail sheet puts the same class on a button.
 */
export const rowLink =
  "font-medium text-left after:absolute after:inset-0 after:content-[''] focus-visible:outline-none focus-visible:after:rounded-[inherit] focus-visible:after:ring-2 focus-visible:after:ring-ring focus-visible:after:ring-inset";

/** Puts a cell's own buttons and menus above the row link. */
export const aboveRowLink = "relative z-10";

const FOCUSABLE = 'a[href], button:not([disabled]), [role="checkbox"], input:not([disabled]), [tabindex="0"]';

/**
 * Up and down arrows move focus to the row above or below, onto the control
 * in the same place, so a long list is walked without tabbing through every
 * link of every row.
 */
function moveBetweenRows(event: KeyboardEvent<HTMLTableSectionElement>) {
  if ((event.key !== "ArrowDown" && event.key !== "ArrowUp") || event.altKey || event.metaKey || event.ctrlKey) return;
  const target = event.target as HTMLElement;
  if (target.closest('input:not([type="checkbox"]), textarea, select, [contenteditable], [role="combobox"]')) return;
  const row = target.closest("tr");
  const next = event.key === "ArrowDown" ? row?.nextElementSibling : row?.previousElementSibling;
  if (!row || !next) return;
  const here = [...row.querySelectorAll<HTMLElement>(FOCUSABLE)];
  const there = [...next.querySelectorAll<HTMLElement>(FOCUSABLE)];
  const destination = there[Math.max(0, here.indexOf(target))] ?? there[0];
  if (!destination) return;
  event.preventDefault();
  destination.focus();
}

/**
 * Text that keeps to one line in a cell and shows itself in full in a
 * tooltip, only when it was cut short.
 */
export function Truncate({ children, className }: { children: ReactNode; className?: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  const [cut, setCut] = useState(false);
  return (
    <Tooltip open={cut ? undefined : false}>
      <TooltipTrigger asChild>
        <span
          ref={ref}
          className={cn("block min-w-0 truncate", className)}
          onPointerEnter={() => {
            const node = ref.current;
            setCut(Boolean(node && node.scrollWidth > node.clientWidth));
          }}
        >
          {children}
        </span>
      </TooltipTrigger>
      <TooltipContent className="max-w-sm break-words">{children}</TooltipContent>
    </Tooltip>
  );
}

/**
 * The one table. A list page puts it straight on the page under its
 * FilterBar; a settings card passes `bare` and gives it the card's frame.
 * Its header sticks under the top bar while the rows scroll past.
 */
export function DataTable<T>({
  label,
  columns: given,
  rows,
  rowKey,
  loading,
  error,
  onRetry,
  empty,
  density = "default",
  sort,
  onSort,
  footer,
  skeletonRows = 5,
  selection,
  activeKey,
  bare = false,
  hidden,
}: {
  /** Accessible name of the table. */
  label: string;
  columns: Column<T>[];
  rows: T[] | undefined;
  rowKey: (row: T) => string;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  /** Shown in place of the table when there are no rows. */
  empty?: ReactNode;
  density?: "default" | "compact";
  sort?: Sort;
  onSort?: (sort: Sort) => void;
  /** Under the rows: LoadMore, or a count. */
  footer?: ReactNode;
  skeletonRows?: number;
  /** Adds a checkbox to every row, for actions on several at once. */
  selection?: Selection;
  /** The row whose detail sheet is open. */
  activeKey?: string;
  /** Drops the table's own border, for a table that fills a card which has one. */
  bare?: boolean;
  /** Columns the reader chose not to see, by id. */
  hidden?: readonly string[];
}) {
  const columns = hidden?.length ? given.filter((column) => !hidden.includes(column.id)) : given;
  const height = ROW[density];
  // `overflow-clip` rounds the corners without becoming a scroll container,
  // which would stop the header sticking to the viewport, and inline-size
  // containment keeps a wide table from widening the page. Below `md` the
  // table scrolls sideways instead, and nothing sticks.
  // Positioned, so absolutely placed content (an sr-only header) scrolls with the frame instead of widening the page.
  const frame = cn(
    "relative overflow-x-auto bg-card md:overflow-x-clip md:contain-inline-size",
    !bare && "rounded-lg border",
  );
  if (error) {
    return (
      <div className={frame}>
        <EmptyState
          icon={CircleAlert}
          title={`Couldn't load ${label.toLowerCase()}`}
          description={sentence(error.message)}
          action={
            onRetry && (
              <Button variant="outline" size="sm" onClick={onRetry}>
                Try again
              </Button>
            )
          }
        />
      </div>
    );
  }
  if (!loading && rows && rows.length === 0 && empty) {
    return <div className={frame}>{empty}</div>;
  }
  // Inside a card the table's edges line up with the card's 24px padding.
  const edge = bare ? "first:pl-6 last:pr-6" : "first:pl-4 last:pr-4";
  return (
    <div className={frame}>
      <table aria-label={label} aria-busy={loading || undefined} className="w-full caption-bottom text-sm">
        <TableHeader className="[&_tr]:border-b-0">
          {/* The row paints the header's background too: each cell's own
              stops at a fractional pixel where auto layout puts a column
              boundary, and the pixel they share showed as a vertical seam. */}
          <TableRow className="bg-sunken hover:bg-sunken">
            {selection && (
              <TableHead scope="col" className={cn(HEAD, "w-10 pr-0", bare ? "pl-6" : "pl-4")}>
                <SelectAll rows={rows ?? []} rowKey={rowKey} selection={selection} label={label} />
              </TableHead>
            )}
            {columns.map((column) => {
              const sorted = sort?.id === column.id ? (sort.desc ? "descending" : "ascending") : undefined;
              return (
                <TableHead
                  key={column.id}
                  scope="col"
                  aria-sort={column.sortable ? (sorted ?? "none") : undefined}
                  className={cn(
                    HEAD,
                    "px-3",
                    edge,
                    column.align === "end" && "text-right",
                    column.hideBelow && HIDE[column.hideBelow],
                    column.width,
                  )}
                >
                  {column.sortable && onSort ? (
                    <button
                      type="button"
                      onClick={() => onSort({ id: column.id, desc: sort?.id === column.id ? !sort.desc : true })}
                      className={cn(
                        "inline-flex items-center gap-1 rounded-sm hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                        column.align === "end" && "flex-row-reverse",
                        sorted && "text-foreground",
                      )}
                    >
                      {column.header}
                      {sorted === "descending" && <ArrowDown className="size-3" />}
                      {sorted === "ascending" && <ArrowUp className="size-3" />}
                    </button>
                  ) : (
                    column.header
                  )}
                </TableHead>
              );
            })}
          </TableRow>
        </TableHeader>
        <TableBody onKeyDown={moveBetweenRows}>
          {loading || !rows
            ? Array.from({ length: skeletonRows }, (_, i) => (
                <TableRow key={i} className={cn(height, "hover:bg-transparent")}>
                  {selection && <TableCell className={cn("w-10 pr-0", bare ? "pl-6" : "pl-4")} />}
                  {columns.map((column) => (
                    <TableCell
                      key={column.id}
                      className={cn("px-3 py-0", edge, column.hideBelow && HIDE[column.hideBelow])}
                    >
                      <Skeleton className={cn("h-3.5", column.align === "end" ? "ml-auto w-12" : "w-24")} />
                    </TableCell>
                  ))}
                </TableRow>
              ))
            : rows.map((row) => {
                const key = rowKey(row);
                const active = activeKey === key;
                return (
                  <TableRow
                    key={key}
                    className={cn("relative", height, active && "bg-accent hover:bg-accent")}
                    aria-current={active || undefined}
                    data-state={selection?.selected.has(key) ? "selected" : undefined}
                  >
                    {selection && (
                      <TableCell className={cn("w-10 pr-0", bare ? "pl-6" : "pl-4")}>
                        <Checkbox
                          aria-label="Select row"
                          className={aboveRowLink}
                          checked={selection.selected.has(key)}
                          onCheckedChange={(checked) => {
                            const next = new Set(selection.selected);
                            if (checked) next.add(key);
                            else next.delete(key);
                            selection.onChange(next);
                          }}
                        />
                      </TableCell>
                    )}
                    {columns.map((column) => (
                      <TableCell
                        key={column.id}
                        className={cn(
                          "px-3 py-0",
                          edge,
                          column.align === "end" && "text-right tabular-nums",
                          column.hideBelow && HIDE[column.hideBelow],
                          column.width,
                          // Below md the frame scrolls sideways, so the name keeps a readable width rather than shrinking to nothing.
                          column.grow && "w-full max-w-0 min-w-40 truncate md:min-w-0",
                          column.className,
                        )}
                      >
                        {column.cell(row)}
                      </TableCell>
                    ))}
                  </TableRow>
                );
              })}
        </TableBody>
      </table>
      {footer}
    </div>
  );
}

function SelectAll<T>({
  rows,
  rowKey,
  selection,
  label,
}: {
  rows: T[];
  rowKey: (row: T) => string;
  selection: Selection;
  label: string;
}) {
  const keys = rows.map(rowKey);
  const count = keys.filter((key) => selection.selected.has(key)).length;
  return (
    <Checkbox
      aria-label={`Select all ${label.toLowerCase()}`}
      disabled={keys.length === 0}
      checked={count === 0 ? false : count === keys.length ? true : "indeterminate"}
      onCheckedChange={(checked) => selection.onChange(checked ? new Set(keys) : new Set())}
    />
  );
}

/**
 * What can be done to the selected rows, floating at the bottom of the
 * viewport while the table is in view, so selecting never moves the rows.
 */
export function SelectionBar({
  label,
  count,
  noun,
  onClear,
  children,
}: {
  label: string;
  count: number;
  /** Singular and plural: ["check", "checks"]. */
  noun: [string, string];
  onClear: () => void;
  children: ReactNode;
}) {
  if (count === 0) return null;
  return (
    <div className="pointer-events-none sticky bottom-6 z-(--z-sticky) mt-4 flex justify-center">
      <div
        role="toolbar"
        aria-label={label}
        className="pointer-events-auto flex max-w-full flex-wrap items-center gap-1.5 rounded-lg border bg-popover py-1.5 pr-1.5 pl-3 shadow-lg"
      >
        <span className="mr-1.5 font-medium tabular-nums">
          {count} {count === 1 ? noun[0] : noun[1]} selected
        </span>
        {children}
        <Button size="icon-sm" variant="ghost" aria-label="Clear selection" onClick={onClear}>
          <X />
        </Button>
      </div>
    </div>
  );
}

/** A rule or count under a table's rows, in the strip LoadMore uses: "Online means it called in within the last 2 minutes." */
export function TableNote({ children }: { children: ReactNode }) {
  return <div className="flex min-h-11 items-center border-t px-4 py-2 type-meta text-faint">{children}</div>;
}

/** Cursor pagination under a DataTable: how many rows are shown, and more. */
export function LoadMore({
  shown,
  hasMore,
  loading,
  onLoad,
}: {
  shown: number;
  hasMore: boolean;
  loading?: boolean;
  onLoad: () => void;
}) {
  if (!hasMore && shown < 25) return null;
  return (
    <div className="flex h-11 items-center justify-between gap-4 border-t px-4 type-meta text-faint">
      <span className="tabular-nums">
        Showing {shown}
        {hasMore ? "" : ", all loaded"}
      </span>
      {hasMore && (
        <Button variant="outline" size="sm" onClick={onLoad} disabled={loading}>
          {loading && <Spinner />}
          Load more
        </Button>
      )}
    </div>
  );
}
