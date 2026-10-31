import { createFileRoute } from "@tanstack/react-router";
import { statusComponentsQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { Components } from "./-components";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(statusComponentsQuery(params.org, params.pageId)),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ComponentsTab,
});

function ComponentsTab() {
  const { org, pageId } = Route.useParams();
  return <Components org={org} page={pageId} />;
}
