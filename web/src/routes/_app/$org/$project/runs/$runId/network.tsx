import { createFileRoute, notFound } from "@tanstack/react-router";
import { runNetworkQuery, runQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { NetworkSection } from "./-evidence";
import { useRunPage } from "./-shared";
import { hasLog } from "./-tabs";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/network")({
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId));
    if (!hasLog(run)) throw notFound();
    const network = await context.queryClient.ensureQueryData(
      runNetworkQuery(params.org, params.project, params.runId),
    );
    if (!network?.entries?.length) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Network") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: NetworkTab,
});

function NetworkTab() {
  const { org, project, runId } = Route.useParams();
  const { step } = Route.useSearch();
  const page = useRunPage(org, project, runId);
  return <NetworkSection entries={page.network?.entries ?? []} stepId={step} browser={page.browser} />;
}
