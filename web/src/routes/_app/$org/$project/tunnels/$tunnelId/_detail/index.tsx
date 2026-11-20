import { mintsTunnelKeys } from "#/lib/tunnels";
import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Cable } from "lucide-react";
import { z } from "zod";
import { cn } from "cn";
import { projectsQuery, tunnelAgentsQuery, tunnelQuery } from "#/api/queries";
import type { TunnelAgent } from "#/api/queries";
import { DataTable, TableNote } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { plural } from "#/components/app/locations";
import { Timestamp } from "#/components/app/time";
import {
  AgentMenu,
  AgentStatus,
  AgentVersionBadge,
  DEGRADED_RULE,
  ONLINE_RULE,
  StartedAs,
  managesTunnels,
} from "#/components/app/tunnels";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Label } from "#/components/ui/label";

export const Route = createFileRoute("/_app/$org/$project/tunnels/$tunnelId/_detail/")({
  validateSearch: z.object({ removed: z.boolean().optional() }),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: AgentsTab,
});

/** Why an agent left, in words, once it has. */
const LEFT: Record<string, string> = {
  goodbye: "said goodbye",
  lost: "went silent",
  kicked: "disconnected by an admin",
  key_revoked: "its key was revoked",
};

function AgentsTab() {
  const { org, project, tunnelId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const admin = managesTunnels(projects.find((p) => p.id === tunnel.projectId));
  const removed = search.removed ?? false;
  const agents = useQuery(tunnelAgentsQuery(org, project, tunnelId, removed));
  const add = mintsTunnelKeys(projects.find((p) => p.id === tunnel.projectId)) &&
    !tunnel.ephemeral &&
    !tunnel.closedAt && (
      <Button asChild size="sm">
        <Link to="/$org/$project/tunnels/$tunnelId/agents/new" params={{ org, project, tunnelId }}>
          Add an agent
        </Link>
      </Button>
    );
  const rows = agents.data ?? [];
  const online = rows.filter((agent) => agent.status === "online").length;
  return (
    <>
      <PanelToolbar description="Machines running ferricheck tunnel with this tunnel's keys. Each connects out on its own and shares the traffic.">
        <div className="flex items-center gap-2">
          <Checkbox
            id="agents-removed"
            checked={removed}
            onCheckedChange={(checked) =>
              void navigate({ search: (prev) => ({ ...prev, removed: checked === true || undefined }), replace: true })
            }
          />
          <Label htmlFor="agents-removed" className="font-normal">
            Show removed
          </Label>
        </div>
      </PanelToolbar>
      <DataTable<TunnelAgent>
        label="Agents"
        rows={agents.data}
        loading={agents.isPending}
        error={agents.error}
        onRetry={() => void agents.refetch()}
        rowKey={(agent) => agent.agentId}
        footer={
          rows.length > 0 && (
            <TableNote>
              {`${plural(rows.length, "agent")}, ${online} online. ${ONLINE_RULE} ${tunnel.status === "degraded" ? DEGRADED_RULE : ""} Agents that left are listed for 30 days.`}
            </TableNote>
          )
        }
        empty={
          <EmptyState
            icon={Cable}
            title={tunnel.ephemeral ? "No agent" : "No agent has connected yet"}
            description={
              tunnel.ephemeral
                ? "The run's own agent connects from where ferricheck run started."
                : "Start one on a machine inside the network with one of this tunnel's keys. It shows here as soon as it connects."
            }
            action={add}
          />
        }
        columns={[
          { id: "status", header: "Status", width: "w-36", cell: (agent) => <AgentStatus agent={agent} /> },
          {
            id: "agent",
            header: "Agent",
            grow: true,
            cell: (agent) => (
              <span className="flex min-w-0 flex-col">
                <span className="flex min-w-0 items-center gap-2">
                  <span className={cn("truncate font-medium", agent.status === "removed" && "text-muted-foreground")}>
                    {agent.hostname ?? "Unnamed host"}
                  </span>
                  <AgentVersionBadge agent={agent} />
                </span>
                <span className="flex min-w-0 items-center gap-2">
                  <StartedAs agent={agent} tunnel={tunnel} />
                  {(agent.address || agent.allowlist) && (
                    <span className="truncate type-meta text-muted-foreground">
                      {[
                        agent.address && `from ${agent.address}`,
                        agent.allowlist && `reaches only ${agent.allowlist.join(", ")}`,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  )}
                </span>
              </span>
            ),
          },
          {
            id: "version",
            header: "Version",
            hideBelow: "sm",
            cell: (agent) =>
              agent.version ? <span className="font-mono type-meta text-muted-foreground">v{agent.version}</span> : "",
          },
          {
            id: "sockets",
            header: "Sockets",
            align: "end",
            hideBelow: "sm",
            cell: (agent) => (
              <span className={cn("tabular-nums", agent.status === "online" ? undefined : "text-muted-foreground")}>
                {`${agent.sockets} of ${agent.socketsWanted}`}
              </span>
            ),
          },
          {
            id: "key",
            header: "Key",
            hideBelow: "lg",
            cell: (agent) => <span className="truncate text-muted-foreground">{agent.keyName ?? "Revoked key"}</span>,
          },
          {
            id: "since",
            header: "Since",
            align: "end",
            hideBelow: "md",
            cell: (agent) =>
              agent.disconnectedAt ? (
                <span className="text-muted-foreground" title={agent.reason ? LEFT[agent.reason] : undefined}>
                  <Timestamp iso={agent.disconnectedAt} />
                </span>
              ) : (
                <Timestamp iso={agent.connectedAt} className="text-muted-foreground" />
              ),
          },
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-10",
            cell: (agent) => (admin ? <AgentMenu org={org} project={project} tunnel={tunnel} agent={agent} /> : null),
          },
        ]}
      />
    </>
  );
}
