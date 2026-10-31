import { createFileRoute } from "@tanstack/react-router";
import { checkQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId")({
  loader: async ({ context, params }) => {
    const check = await context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId));
    return { crumb: check.name };
  },
});
