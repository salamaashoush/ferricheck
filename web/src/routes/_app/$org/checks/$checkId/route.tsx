import { createFileRoute } from "@tanstack/react-router";
import { checkQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/checks/$checkId")({
  loader: async ({ context, params }) => {
    const check = await context.queryClient.ensureQueryData(checkQuery(params.org, params.checkId));
    return { crumb: check.name };
  },
});
