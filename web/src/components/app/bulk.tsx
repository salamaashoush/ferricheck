import type { QueryKey } from "@tanstack/react-query";
import { errorMessage } from "#/api/client";
import { useAction } from "#/hooks/use-action";

const counted = (n: number, [one, many]: [string, string]) => `${n} ${n === 1 ? one : many}`;

/**
 * One action taken on each selected row, for lists whose API has no bulk
 * endpoint: every row is tried, and a row refused does not stop the rest.
 * It confirms "3 incidents acknowledged"; a refusal fails the action with
 * how many went through and the first reason.
 */
export function useEachAction<T>(
  act: (item: T) => Promise<unknown>,
  { noun, done, invalidates }: { noun: [string, string]; done: string; invalidates: QueryKey[] },
) {
  return useAction(
    async (items: T[]) => {
      const results = await Promise.allSettled(items.map(act));
      const refused = results.filter((result): result is PromiseRejectedResult => result.status === "rejected");
      if (refused.length > 0)
        throw new Error(
          `${items.length - refused.length} of ${counted(items.length, noun)} ${done}. ${errorMessage(refused[0]!.reason)}`,
        );
      return items.length;
    },
    { success: (n) => `${counted(n, noun)} ${done}`, invalidates },
  );
}
