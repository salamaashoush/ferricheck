import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { tunnelQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { Agents } from "./-parts";

export const Route = createFileRoute("/_app/$org/$project/settings/tunnels/$tunnelId/")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tunnel") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: AgentsTab,
});

function AgentsTab() {
  const { org, project, tunnelId } = Route.useParams();
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  return <Agents tunnel={tunnel} />;
}
