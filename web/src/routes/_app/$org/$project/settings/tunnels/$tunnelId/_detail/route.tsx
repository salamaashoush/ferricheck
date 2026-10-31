import { Link, Outlet, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { Cable } from "lucide-react";
import { projectsQuery, tunnelQuery } from "#/api/queries";
import type { Tunnel } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { plural } from "#/components/app/locations";
import { Panel } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { Timestamp } from "#/components/app/time";
import { TunnelHeader, managesTunnels } from "#/components/app/tunnels";
import { Button } from "#/components/ui/button";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/settings/tunnels/$tunnelId/_detail")({
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: TunnelDetail,
});

const percent = (share: number) => `${Math.round(share * 100)}%`;

/** The one thing about the tunnel that needs a look, if anything does. */
function Condition({ org, project, tunnel, admin }: { org: string; project: string; tunnel: Tunnel; admin: boolean }) {
  const add = admin && !tunnel.ephemeral && (
    <Button asChild variant="outline" size="sm">
      <Link to="/$org/$project/settings/tunnels/$tunnelId/agents/new" params={{ org, project, tunnelId: tunnel.id }}>
        Add an agent
      </Link>
    </Button>
  );
  if (tunnel.status === "closed" && tunnel.closedAt) {
    return (
      <InlineAlert
        tone="neutral"
        title={
          <>
            The run ended <Timestamp iso={tunnel.closedAt} />
          </>
        }
      >
        Its key was revoked and it takes no agent. What it carried stays listed for 7 days.
      </InlineAlert>
    );
  }
  if (tunnel.status === "offline") {
    const since = tunnel.offlineSince ?? tunnel.lastConnectedAt;
    return (
      <InlineAlert
        tone={tunnel.attention ? "bad" : "neutral"}
        title={
          since ? (
            <>
              No agent since <Timestamp iso={since} />
            </>
          ) : (
            "No agent connected"
          )
        }
        action={add}
      >
        {tunnel.checks > 0
          ? `${plural(tunnel.checks, "check")} through it ${tunnel.checks === 1 ? "is" : "are"} not judged until an agent is back.${tunnel.offlineAlertedAt ? " Admins were told." : ""}`
          : tunnel.ephemeral
            ? "The run's tests reach nothing through it."
            : "No check goes through it, so nothing is waiting on it."}
      </InlineAlert>
    );
  }
  if (tunnel.status === "never_connected") {
    return (
      <InlineAlert
        tone={tunnel.offlineAlertedAt ? "bad" : "info"}
        title={tunnel.attention ? "No agent has ever connected" : "Waiting for an agent to connect"}
        action={add}
      >
        {tunnel.attention
          ? `${plural(tunnel.checks, "check")} through it ${tunnel.checks === 1 ? "is" : "are"} not judged until one does.`
          : "Start an agent inside the network with one of its keys. It shows here as soon as it connects."}
      </InlineAlert>
    );
  }
  if (tunnel.status === "degraded") {
    const share = tunnel.windowConnections >= 5 && tunnel.failureShare > 0.2;
    return (
      <InlineAlert
        tone="warn"
        title={
          tunnel.shortAgents > 0
            ? `${plural(tunnel.shortAgents, "agent")} ${tunnel.shortAgents === 1 ? "holds" : "hold"} fewer sockets than ${tunnel.shortAgents === 1 ? "it" : "they"} asked for`
            : `${percent(tunnel.failureShare)} of the last 15 minutes' connections failed`
        }
      >
        {tunnel.shortAgents > 0
          ? `${tunnel.sockets} of ${plural(tunnel.socketsWanted, "socket")} are open, so the traffic rides on fewer than planned.${share ? ` ${percent(tunnel.failureShare)} of recent connections were unreachable or timed out, too.` : ""}`
          : "They were unreachable or timed out from the agent's side: the agent is up, the hosts did not answer. Traffic shows which."}
      </InlineAlert>
    );
  }
  if (tunnel.outdatedAgents > 0) {
    return (
      <InlineAlert
        tone="warn"
        title={`${plural(tunnel.outdatedAgents, "agent")} ${tunnel.outdatedAgents === 1 ? "runs" : "run"} an older ferricheck`}
      >
        Upgrade {tunnel.outdatedAgents === 1 ? "it" : "them"} by starting the new image or binary with the same key.
      </InlineAlert>
    );
  }
  return null;
}

function TunnelDetail() {
  const { org, project, tunnelId } = Route.useParams();
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const owner = projects.find((p) => p.id === tunnel.projectId);
  const admin = managesTunnels(owner);
  const params = { org, project, tunnelId };
  const empty = tunnel.status === "never_connected";
  return (
    <>
      <TunnelHeader org={org} project={project} projectName={owner?.name} tunnel={tunnel} admin={admin} />
      <div className="flex flex-col gap-6">
        <Condition org={org} project={project} tunnel={tunnel} admin={admin} />
        {empty && !tunnel.ephemeral ? (
          <Panel>
            <EmptyState
              icon={Cable}
              title="No agent yet"
              description="An agent is a ferricheck process you start inside the network. It connects out to ferricheck and opens this tunnel's connections there."
              action={
                admin && (
                  <Button asChild size="sm">
                    <Link to="/$org/$project/settings/tunnels/$tunnelId/agents/new" params={params}>
                      Add an agent
                    </Link>
                  </Button>
                )
              }
            />
          </Panel>
        ) : (
          <StatStrip
            items={[
              {
                label: "Agents",
                value: tunnel.agentsOnline,
                tone: tunnel.status === "offline" && tunnel.attention ? "bad" : undefined,
                sub:
                  tunnel.agentsOnline > 0
                    ? `${tunnel.sockets} of ${plural(tunnel.socketsWanted, "socket")}`
                    : tunnel.lastConnectedAt
                      ? `last connected ${ago(tunnel.lastConnectedAt)}`
                      : "never connected",
              },
              {
                label: "Connections",
                value: tunnel.recent.connections,
                sub: "in the last hour",
              },
              {
                label: "Failed",
                value: tunnel.recent.failed,
                tone: tunnel.recent.failed > 0 && tunnel.attention ? "bad" : undefined,
                sub:
                  tunnel.recent.noAgent > 0
                    ? `${tunnel.recent.noAgent} with no agent`
                    : tunnel.recent.refused > 0
                      ? `${tunnel.recent.refused} outside the allowlist`
                      : "in the last hour",
              },
              tunnel.ephemeral
                ? {
                    label: "Allowlist",
                    value: tunnel.allowlist.length,
                    sub: "entries the run reaches",
                  }
                : {
                    label: "Checks",
                    value: tunnel.checks,
                    sub: tunnel.checks > 0 ? "go through it" : "none yet",
                  },
            ]}
          />
        )}
      </div>
      <DetailTabs
        label="Tunnel"
        tabs={[
          { label: "Agents", to: "/$org/$project/settings/tunnels/$tunnelId", params, count: tunnel.agentsOnline },
          { label: "Traffic", to: "/$org/$project/settings/tunnels/$tunnelId/traffic", params },
          {
            label: "Checks",
            to: "/$org/$project/settings/tunnels/$tunnelId/checks",
            params,
            count: tunnel.checks,
            hidden: tunnel.ephemeral,
          },
          {
            label: "Keys",
            to: "/$org/$project/settings/tunnels/$tunnelId/keys",
            params,
            count: tunnel.keys,
            hidden: tunnel.ephemeral,
          },
          {
            label: "Settings",
            to: "/$org/$project/settings/tunnels/$tunnelId/settings",
            params,
            hidden: tunnel.ephemeral,
          },
        ]}
      >
        <Outlet />
      </DetailTabs>
    </>
  );
}
