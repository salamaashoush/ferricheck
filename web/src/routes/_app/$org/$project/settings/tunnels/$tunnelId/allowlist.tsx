import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { projectsQuery, tunnelQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { SettingsCard } from "#/components/app/settings";
import { Allowlist, useTunnelProject } from "./-parts";

export const Route = createFileRoute("/_app/$org/settings/tunnels/$tunnelId/allowlist")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tunnel", "Allowlist") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: AllowlistTab,
});

function AllowlistTab() {
  const { org, tunnelId } = Route.useParams();
  const project = useTunnelProject(org, tunnelId);
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const admin = projects.find((p) => p.id === tunnel.projectId)?.can.includes("tunnels.edit") ?? false;
  if (admin && !tunnel.closedAt) return <Allowlist org={org} tunnel={tunnel} />;
  return (
    <SettingsCard id="allowlist" title="Allowed hosts and ports" description="What jobs may reach through the tunnel.">
      {tunnel.allowlist.length > 0 ? (
        <ul className="flex flex-col gap-1">
          {tunnel.allowlist.map((entry) => (
            <li key={entry} className="font-mono type-meta">
              {entry}
            </li>
          ))}
        </ul>
      ) : (
        <EmptyState variant="inline" title="Nothing." description="An empty allowlist reaches nothing." />
      )}
    </SettingsCard>
  );
}
