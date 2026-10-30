import { createFileRoute, notFound } from "@tanstack/react-router";
import { runQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { HttpTiming } from "./-evidence";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/runs/$runId/timing")({
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.runId));
    if (run.checkKind !== "http" || !run.detail.exchange) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Timing") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: TimingTab,
});

function TimingTab() {
  const { org, runId } = Route.useParams();
  const page = useRunPage(org, runId);
  return <HttpTiming run={page.run} context={page.context} />;
}
