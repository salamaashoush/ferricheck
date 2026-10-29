import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { statusPageQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { DeletePage, Settings } from "./-editor";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/settings")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Status page", "Settings") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: SettingsTab,
});

function SettingsTab() {
  const { org, pageId } = Route.useParams();
  const { data: page } = useSuspenseQuery(statusPageQuery(org, pageId));
  return (
    <>
      <Settings org={org} page={page} />
      <DeletePage org={org} page={page} />
    </>
  );
}
