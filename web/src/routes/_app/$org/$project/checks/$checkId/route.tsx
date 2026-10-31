import { createFileRoute } from "@tanstack/react-router";
import { checkQuery } from "#/api/queries";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId")({
  loader: async ({ context, params, location }) => {
    const check = await inProject(context, location, params, { kind: "check", id: params.checkId }, () =>
      context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId)),
    );
    return { crumb: check.name };
  },
});
