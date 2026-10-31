import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { tunnelQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { Agents, useTunnelProject } from "./-parts";

export const Route = createFileRoute("/_app/$org/settings/tunnels/$tunnelId/")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tunnel") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: AgentsTab,
});

function AgentsTab() {
  const { org, tunnelId } = Route.useParams();
  const project = useTunnelProject(org, tunnelId);
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  return <Agents tunnel={tunnel} />;
}
