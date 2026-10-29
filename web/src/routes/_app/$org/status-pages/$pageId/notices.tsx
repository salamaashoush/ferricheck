import { createFileRoute } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { Notices } from "./-editor";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/notices")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Status page", "Notices") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: NoticesTab,
});

function NoticesTab() {
  const { org, pageId } = Route.useParams();
  return <Notices org={org} page={pageId} />;
}
