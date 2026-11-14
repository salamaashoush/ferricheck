import { useState } from "react";

let next = 0;
const fresh = () => `row-${next++}`;

/**
 * A key per row of an editable list that stays with the row, so removing a
 * middle row does not hand its inputs' focus and local state to the row
 * below. Rows carry no id of their own (they are the values the API takes),
 * so a row keeps its key while it is the same value, and an edited row,
 * a new value where an old one was, takes the key of the one it replaced.
 */
export function useRowKeys<T>(rows: readonly T[]): string[] {
  const [state, setState] = useState(() => ({ rows, keys: rows.map(fresh) }));
  if (state.rows === rows) return state.keys;
  const keys = match(state.rows, state.keys, rows);
  setState({ rows, keys });
  return keys;
}

/** The keys for `rows`, given the keys `before` had. */
export function match<T>(before: readonly T[], keys: readonly string[], rows: readonly T[]): string[] {
  const taken = new Set<number>();
  const found = rows.map((row) => {
    const at = before.findIndex((candidate, index) => !taken.has(index) && Object.is(candidate, row));
    if (at < 0) return undefined;
    taken.add(at);
    return keys[at];
  });
  const left = keys.filter((_, index) => !taken.has(index));
  return found.map((key) => key ?? left.shift() ?? fresh());
}
