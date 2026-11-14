import { Fragment } from "react";
import type { ReactNode } from "react";
import { useRowKeys } from "#/hooks/use-row-keys";

/** An editable list's rows, each keyed by `useRowKeys` rather than by its index. */
export function KeyedRows<T>({
  rows,
  children,
}: {
  rows: readonly T[];
  children: (row: T, index: number) => ReactNode;
}) {
  const keys = useRowKeys(rows);
  return rows.map((row, index) => <Fragment key={keys[index]}>{children(row, index)}</Fragment>);
}
