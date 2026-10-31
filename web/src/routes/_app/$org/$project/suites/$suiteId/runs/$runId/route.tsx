import { createFileRoute } from "@tanstack/react-router";
import { suiteRunQuery } from "#/api/queries";
import { suiteRunName } from "#/components/app/suites";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/suites/$runId")({
  loader: async ({ context, params, location }) => {
    const run = await inProject(context, location, params, { kind: "suite_run", id: params.runId }, () =>
      context.queryClient.ensureQueryData(suiteRunQuery(params.org, params.project, params.runId)),
    );
    return { crumb: suiteRunName(run) };
  },
});
