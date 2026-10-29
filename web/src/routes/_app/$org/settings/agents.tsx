import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Bot, Unplug } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { agentsQuery, keys } from "#/api/queries";
import { scopeSummary } from "#/lib/scopes";
import { CodeBlock } from "#/components/app/code-block";
import { ConfirmDialog } from "#/components/app/dialog";
import { DataTable, Truncate } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

export const Route = createFileRoute("/_app/$org/settings/agents")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(agentsQuery(params.org)),
  staticData: { crumb: "Connected agents" },
  head: () => ({ meta: [{ title: "Connected agents · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Agents,
});

function Access({ agent }: { agent: Schemas["ConnectedAgent"] }) {
  const shown = scopeSummary(agent.scopes);
  const label = shown.length <= 2 ? shown.join(", ") : `${shown.slice(0, 2).join(", ")} +${shown.length - 2}`;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className="truncate font-mono type-meta text-muted-foreground">{label}</span>
      </TooltipTrigger>
      <TooltipContent className="max-w-72">{agent.scopes.join(", ")}</TooltipContent>
    </Tooltip>
  );
}

function Agents() {
  const { org } = Route.useParams();
  const { data: agents } = useSuspenseQuery(agentsQuery(org));
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const someoneElse = agents.some((agent) => !agent.mine);
  const revoke = useAction(
    (id: string) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/agents/{id}", {
          params: { path: { org, id } },
        }),
      ),
    {
      success: "Agent disconnected",
      invalidates: [[...keys.org(org), "agents"]],
      inline: true,
    },
  );
  return (
    <>
      <PageHeader
        title="Connected agents"
        description="MCP clients a person signed in to ferricheck. Each acts as that person in this organization, with the scopes they picked and never more than their role allows."
      />
      <SettingsCard
        id="connect"
        title="Connect an agent"
        description="Add the MCP endpoint to the agent. It opens ferricheck in your browser, where you pick the organization and the scopes."
      >
        <CodeBlock label="Copy MCP command" code={`claude mcp add --transport http ferricheck ${origin}/mcp`} />
      </SettingsCard>
      <SettingsCard
        id="agents"
        title="Agents"
        description="Disconnect an agent you no longer use; its tokens stop working at once."
        hint={`${agents.length} ${agents.length === 1 ? "agent" : "agents"}`}
        list={
          <DataTable
            bare
            label="Connected agents"
            rows={agents}
            rowKey={(agent) => agent.id}
            empty={
              <EmptyState
                icon={Bot}
                title="No agents connected"
                description="Add ferricheck to an agent with the command above and sign in when it asks."
              />
            }
            columns={[
              {
                id: "agent",
                header: "Agent",
                grow: true,
                cell: (agent) => (
                  <span className="flex min-w-0 items-baseline gap-2">
                    <span className="shrink-0 font-medium">{agent.clientName}</span>
                    <Truncate className="text-muted-foreground">
                      {agent.clientHost ?? `Self-registered, returns to ${agent.redirectHost}`}
                    </Truncate>
                  </span>
                ),
              },
              ...(someoneElse
                ? [
                    {
                      id: "person",
                      header: "Authorized by",
                      hideBelow: "sm" as const,
                      cell: (agent: Schemas["ConnectedAgent"]) => (
                        <span className="truncate text-muted-foreground">{agent.mine ? "You" : agent.user.name}</span>
                      ),
                    },
                  ]
                : []),
              {
                id: "access",
                header: "Access",
                cell: (agent) => <Access agent={agent} />,
              },
              {
                id: "used",
                header: "Last used",
                align: "end",
                hideBelow: "md",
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
                cell: (agent) => <Timestamp iso={agent.createdAt} className="text-muted-foreground" />,
              },
              {
                id: "revoke",
                header: <span className="sr-only">Disconnect</span>,
                width: "w-10",
                cell: (agent) => (
                  <ConfirmDialog
                    title={`Disconnect ${agent.clientName}?`}
                    description="Its tokens stop working at once; it has to ask again to reconnect."
                    action="Disconnect agent"
                    onConfirm={() => revoke.mutateAsync(agent.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Disconnect ${agent.clientName}`}>
                      <Unplug />
                    </Button>
                  </ConfirmDialog>
                ),
              },
            ]}
          />
        }
      />
    </>
  );
}
