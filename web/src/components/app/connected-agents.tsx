import { Bot, Unplug } from "lucide-react";
import type { Schemas } from "#/api/client";
import { scopeSummary } from "#/lib/scopes";
import { useConnectAgent } from "#/components/app/connect-agent";
import { ConfirmDialog } from "#/components/app/dialog";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

type Agent = Schemas["ConnectedAgent"];

/** The scopes it holds: in the one organization an admin's list shows,
 * else what its person asked for. */
function Access({ agent, by }: { agent: Agent; by: "organization" | "person" }) {
  const scopes = by === "person" ? (agent.organizations[0]?.scopes ?? agent.scopes) : agent.scopes;
  const shown = scopeSummary(scopes);
  const label = shown.length <= 2 ? shown.join(", ") : `${shown.slice(0, 2).join(", ")} +${shown.length - 2}`;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className="truncate font-mono type-meta text-muted-foreground">{label}</span>
      </TooltipTrigger>
      <TooltipContent className="max-w-72">{scopes.join(", ")}</TooltipContent>
    </Tooltip>
  );
}

/** The organizations whose agent policy stops it now. */
export function blockedIn(agent: Agent) {
  return agent.organizations.filter((o) => o.blocked);
}

function State({ agent }: { agent: Agent }) {
  const blocked = blockedIn(agent);
  if (blocked.length === 0) return <StatusBadge status="connected" />;
  const everywhere = blocked.length === agent.organizations.length;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span
          tabIndex={0}
          className="rounded-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        >
          <StatusBadge status="blocked" label={everywhere ? "Blocked" : "Partly blocked"} tone="warn" />
        </span>
      </TooltipTrigger>
      <TooltipContent className="max-w-72">{blocked.map((o) => `${o.blocked}.`).join(" ")}</TooltipContent>
    </Tooltip>
  );
}

const reaches = (o: Agent["organizations"][number]) => (o.project ? `${o.name} / ${o.project}` : o.name);

/** What tells this agent apart: the machine it runs on, the host vouching for its name, or where it returns to. */
export function agentSource(agent: Pick<Agent, "clientHost" | "redirectHost" | "deviceName">) {
  if (agent.deviceName) return `on ${agent.deviceName}`;
  if (agent.clientHost) return agent.clientHost;
  return agent.redirectHost ? `Self-registered, returns to ${agent.redirectHost}` : "Signed in with a code";
}

/**
 * Connected agents as a bare table: the account's (`by: "organization"`,
 * each person's own in every organization) or an organization's (`by:
 * "person"`, everyone's there).
 */
export function ConnectedAgentsTable({
  agents,
  by,
  onDisconnect,
}: {
  agents: Agent[];
  by: "organization" | "person";
  onDisconnect: (agent: Agent) => Promise<unknown>;
}) {
  const connect = useConnectAgent();
  const columns: Column<Agent>[] = [
    { id: "status", header: "Status", width: "w-28", cell: (agent) => <State agent={agent} /> },
    {
      id: "agent",
      header: "Agent",
      grow: true,
      cell: (agent) => (
        <span className="flex min-w-0 items-baseline gap-2">
          <span className="shrink-0 font-medium">{agent.clientName}</span>
          <Truncate className="text-muted-foreground">{agentSource(agent)}</Truncate>
        </span>
      ),
    },
    by === "organization"
      ? {
          id: "organization",
          header: "Organizations",
          hideBelow: "sm",
          width: "w-48",
          cell: (agent) => (
            <Truncate className="text-muted-foreground">{agent.organizations.map(reaches).join(", ")}</Truncate>
          ),
        }
      : {
          id: "person",
          header: "Authorized by",
          hideBelow: "sm",
          width: "w-40",
          cell: (agent) => (
            <Truncate className="text-muted-foreground">{agent.mine ? "You" : agent.user.name}</Truncate>
          ),
        },
    {
      id: "access",
      header: "Access",
      hideBelow: "2xl",
      width: "w-44",
      cell: (agent) => <Access agent={agent} by={by} />,
    },
    {
      id: "used",
      header: "Last used",
      align: "end",
      hideBelow: "lg",
      width: "w-28",
      cell: (agent) =>
        agent.lastUsedAt ? (
          <Timestamp iso={agent.lastUsedAt} className="text-muted-foreground" />
        ) : (
          <span className="text-faint">Never</span>
        ),
    },
    {
      id: "connected",
      header: "Connected",
      align: "end",
      hideBelow: "xl",
      width: "w-28",
      cell: (agent) => <Timestamp iso={agent.createdAt} className="text-muted-foreground" />,
    },
    {
      id: "revoke",
      header: <span className="sr-only">Disconnect</span>,
      width: "w-10",
      cell: (agent) => (
        <ConfirmDialog
          title={`Disconnect ${agent.clientName}?`}
          description={
            by === "organization"
              ? `Its tokens stop working at once, in ${agent.organizations.map((o) => o.name).join(", ")}; it has to ask again to reconnect.`
              : agent.mine
                ? "It stops working in this organization at once; it has to ask again to reconnect here."
                : `It stops working in this organization at once. ${agent.user.name} has to connect it again to use it here.`
          }
          action="Disconnect agent"
          onConfirm={() => onDisconnect(agent)}
        >
          <Button variant="ghost" size="icon-sm" aria-label={`Disconnect ${agent.clientName}`}>
            <Unplug />
          </Button>
        </ConfirmDialog>
      ),
    },
  ];
  return (
    <DataTable
      bare
      label="Connected agents"
      rows={agents}
      rowKey={(agent) => agent.id}
      empty={
        <EmptyState
          icon={Bot}
          title="No agents connected"
          description={
            by === "organization"
              ? "Connect a coding agent to let it check, run and fix what you monitor, as you."
              : "Nobody here has connected an agent yet. Connect one to give it ferricheck's tools."
          }
          action={
            <Button size="sm" onClick={connect}>
              Connect an agent
            </Button>
          }
        />
      }
      columns={columns}
    />
  );
}
