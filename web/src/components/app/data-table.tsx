import { ArrowDown, ArrowUp, CircleAlert } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { sentence } from "#/api/client";
import { EmptyState } from "#/components/app/empty-state";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";

export type Column<T> = {
  id: string;
  header: ReactNode;
  cell: (row: T) => ReactNode;
  /** Numbers align to the end. */
  align?: "start" | "end";
  /** Hidden on screens narrower than this breakpoint. */
  hideBelow?: "sm" | "md" | "lg";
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

const HIDE = { sm: "hidden sm:table-cell", md: "hidden md:table-cell", lg: "hidden lg:table-cell" } as const;

/**
 * Stretches a link over its row, so the whole row opens the record while
 * keyboard focus, middle-click and screen readers see one real anchor. Cells
 * with their own controls sit above it with `relative z-10`.
 */
export const rowLink =
  "font-medium after:absolute after:inset-0 after:content-[''] focus-visible:outline-none focus-visible:after:rounded-[inherit] focus-visible:after:ring-2 focus-visible:after:ring-ring focus-visible:after:ring-inset";

/** Puts a cell's own buttons and menus above the row link. */
export const aboveRowLink = "relative z-10";

export function DataTable<T>({
  label,
  columns,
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
  footerWhenEmpty = false,
  skeletonRows = 5,
  selection,
  bare = false,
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
  footer?: ReactNode;
  /** Keeps the footer under the empty state: an add form, not a pager. */
  footerWhenEmpty?: boolean;
  skeletonRows?: number;
  /** Adds a checkbox to every row, for actions on several at once. */
  selection?: Selection;
  /** Drops the table's own border, for a table that fills a card which has one. */
  bare?: boolean;
}) {
  const height = density === "compact" ? "h-9" : "h-11";
  const frame = bare ? "overflow-hidden bg-card" : "overflow-hidden rounded-lg border bg-card";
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
    return (
      <div className={frame}>
        {empty}
        {footerWhenEmpty && footer}
      </div>
    );
  }
  return (
    <div className={frame}>
      <Table aria-label={label} aria-busy={loading || undefined}>
        <TableHeader className="bg-sunken">
          <TableRow className="hover:bg-transparent">
            {selection && (
              <TableHead scope="col" className="h-10 w-10 pr-0 pl-4">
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
                    "h-10 px-3 type-label text-muted-foreground first:pl-4 last:pr-4",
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
        <TableBody>
          {loading || !rows
            ? Array.from({ length: skeletonRows }, (_, i) => (
                <TableRow key={i} className={cn(height, "hover:bg-transparent")}>
                  {selection && <TableCell className="w-10 pr-0 pl-4" />}
                  {columns.map((column) => (
                    <TableCell
                      key={column.id}
                      className={cn("px-3 py-1 first:pl-4 last:pr-4", column.hideBelow && HIDE[column.hideBelow])}
                    >
                      <Skeleton className={cn("h-3.5", column.align === "end" ? "ml-auto w-12" : "w-24")} />
                    </TableCell>
                  ))}
                </TableRow>
              ))
            : rows.map((row) => (
                <TableRow
                  key={rowKey(row)}
                  className={cn("relative", height)}
                  data-state={selection?.selected.has(rowKey(row)) ? "selected" : undefined}
                >
                  {selection && (
                    <TableCell className="w-10 pr-0 pl-4">
                      <Checkbox
                        aria-label="Select row"
                        className={aboveRowLink}
                        checked={selection.selected.has(rowKey(row))}
                        onCheckedChange={(checked) => {
                          const next = new Set(selection.selected);
                          if (checked) next.add(rowKey(row));
                          else next.delete(rowKey(row));
                          selection.onChange(next);
                        }}
                      />
                    </TableCell>
                  )}
                  {columns.map((column) => (
                    <TableCell
                      key={column.id}
                      className={cn(
                        "px-3 py-1 first:pl-4 last:pr-4",
                        column.align === "end" && "text-right tabular-nums",
                        column.hideBelow && HIDE[column.hideBelow],
                        column.width,
                        column.grow && "w-full max-w-0",
                        column.className,
                      )}
                    >
                      {column.cell(row)}
                    </TableCell>
                  ))}
                </TableRow>
              ))}
        </TableBody>
      </Table>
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
    <div className="flex items-center justify-between gap-4 border-t px-4 py-2 type-meta text-faint">
      <span className="tabular-nums">
        Showing {shown}
        {hasMore ? "" : ", all loaded"}
      </span>
      {hasMore && (
        <Button variant="ghost" size="sm" onClick={onLoad} disabled={loading}>
          {loading && <Spinner />}
          Load more
        </Button>
      )}
    </div>
  );
}
