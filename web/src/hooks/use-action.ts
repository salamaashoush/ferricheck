import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { QueryKey } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "#/api/client";

/**
 * A mutation that confirms success in a toast when given a message and
 * refreshes the queries it made stale. A failure is a toast too, unless the
 * action is a form's save (`inline`): then the form shows it with
 * `ActionError`, in the section whose action failed (DESIGN.md, Toast).
 */
export function useAction<TInput, TOutput>(
  run: (input: TInput) => Promise<TOutput>,
  options: {
    /** The toast, from what the action returned and what it was given ("STRIPE_KEY deleted"). */
    success?: string | ((output: TOutput, input: TInput) => string);
    invalidates?: QueryKey[];
    onSuccess?: (output: TOutput) => void;
    inline?: boolean;
  } = {},
) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: run,
    onSuccess: async (output, input) => {
      if (options.success)
        toast.success(typeof options.success === "function" ? options.success(output, input) : options.success);
      await Promise.all((options.invalidates ?? []).map((queryKey) => queryClient.invalidateQueries({ queryKey })));
      options.onSuccess?.(output);
    },
    onError: (error) => {
      if (!options.inline) toast.error(errorMessage(error));
    },
  });
}
