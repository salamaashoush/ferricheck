import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { statusPageQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { Components } from "./-editor";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Status page") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ComponentsTab,
});

function ComponentsTab() {
  const { org, pageId } = Route.useParams();
  const { data: page } = useSuspenseQuery(statusPageQuery(org, pageId));
  return <Components org={org} page={page} />;
}
