import { createFileRoute, notFound } from "@tanstack/react-router";
import { runQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ValuesTable } from "#/components/app/run-values";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/values")({
  // Runs recorded before values were kept, and runs that read none, have no tab.
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId));
    if (!run.values?.values.length) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Values") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ValuesTab,
});

function ValuesTab() {
  const { org, project, runId } = Route.useParams();
  const { run } = useRunPage(org, project, runId);
  const values = run.values!;
  return (
    <>
      <PanelToolbar
        description={
          values.environment
            ? `What the run read, as checks in ${values.environment} do: each name, where its value came from and which version. Secrets show their version, never their value.`
            : "What the run read: each name, where its value came from and which version. Secrets show their version, never their value."
        }
      />
      <ValuesTable
        org={org}
        project={project}
        label="Values the run read"
        environment={values.environment}
        values={values.values}
      />
    </>
  );
}
