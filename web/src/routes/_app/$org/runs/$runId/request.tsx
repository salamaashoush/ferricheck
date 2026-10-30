import { createFileRoute, notFound } from "@tanstack/react-router";
import { runQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { HttpRequest, hasRequestTab } from "./-evidence";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/runs/$runId/request")({
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.runId));
    if (!hasRequestTab(run)) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Request") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: RequestTab,
});

function RequestTab() {
  const { org, runId } = Route.useParams();
  const page = useRunPage(org, runId);
  return <HttpRequest run={page.run} />;
}
