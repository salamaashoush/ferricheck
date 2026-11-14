import { describe, expect, test } from "bun:test";
import { match } from "#/hooks/use-row-keys";

describe("keys for an editable list's rows", () => {
  const a = { name: "A" };
  const b = { name: "B" };
  const c = { name: "C" };
  const keys = ["k0", "k1", "k2"];

  test("removing a middle row keeps the keys of the rows that stay", () => {
    expect(match([a, b, c], keys, [a, c])).toEqual(["k0", "k2"]);
  });

  test("an edited row keeps the key of the row it replaced", () => {
    expect(match([a, b, c], keys, [a, { name: "B2" }, c])).toEqual(["k0", "k1", "k2"]);
  });

  test("a moved row takes its key with it", () => {
    expect(match([a, b, c], keys, [c, a, b])).toEqual(["k2", "k0", "k1"]);
  });

  test("an added row gets a key of its own", () => {
    const next = match([a, b], ["k0", "k1"], [a, b, c]);
    expect(next.slice(0, 2)).toEqual(["k0", "k1"]);
    expect(next[2]).not.toBe("k0");
    expect(next[2]).not.toBe("k1");
  });

  test("equal values, as blank strings, are told apart by position", () => {
    expect(match(["", "", ""], keys, ["", ""])).toEqual(["k0", "k1"]);
  });
});
