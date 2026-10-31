import { createFileRoute } from "@tanstack/react-router";
import { suiteRunQuery } from "#/api/queries";
import { suiteRunName } from "#/components/app/suites";

export const Route = createFileRoute("/_app/$org/$project/suites/$runId")({
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(suiteRunQuery(params.org, params.project, params.runId));
    return { crumb: suiteRunName(run) };
  },
});
