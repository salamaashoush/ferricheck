import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { QueryKey } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "#/api/client";

/** A mutation that reports failure as a toast, success as one when given a
 * message, and refreshes the queries it made stale. */
export function useAction<TInput, TOutput>(
  run: (input: TInput) => Promise<TOutput>,
  options: {
    success?: string | ((output: TOutput) => string);
    invalidates?: QueryKey[];
    onSuccess?: (output: TOutput) => void;
  } = {},
) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: run,
    onSuccess: async (output) => {
      if (options.success)
        toast.success(typeof options.success === "function" ? options.success(output) : options.success);
      await Promise.all((options.invalidates ?? []).map((queryKey) => queryClient.invalidateQueries({ queryKey })));
      options.onSuccess?.(output);
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
}
