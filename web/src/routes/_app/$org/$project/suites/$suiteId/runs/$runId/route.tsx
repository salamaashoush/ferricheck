import { createFileRoute, notFound } from "@tanstack/react-router";
import { suiteRunQuery } from "#/api/queries";
import { suiteRunName } from "#/components/app/suites";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId")({
  loader: async ({ context, params, location }) => {
    const run = await inProject(context, location, params, { kind: "suite_run", id: params.runId }, () =>
      context.queryClient.ensureQueryData(suiteRunQuery(params.org, params.project, params.runId)),
    );
    // A run is only ever under its own suite.
    if (run.suite.id !== params.suiteId) throw notFound();
    return { crumb: suiteRunName(run) };
  },
});
