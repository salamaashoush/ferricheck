import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Bot, Unplug } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { agentsQuery, keys } from "#/api/queries";
import { scopeSummary } from "#/lib/scopes";
import { CodeBlock } from "#/components/app/code-block";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Narrow, PageHeader, Section } from "#/components/app/page";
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
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/agents/{id}", { params: { path: { org, id } } })),
    { success: "Agent disconnected", invalidates: [[...keys.org(org), "agents"]] },
  );
  return (
    <Narrow>
      <PageHeader
        title="Connected agents"
        description="MCP clients a person signed in to ferricheck. Each acts as that person in this organization, with the scopes they picked and never more than their role allows."
      />
      <Section
        id="connect"
        title="Connect an agent"
        description="Add the MCP endpoint to the agent. It opens ferricheck in your browser, where you pick the organization and the scopes."
      >
        <CodeBlock label="Copy MCP command" code={`claude mcp add --transport http ferricheck ${origin}/mcp`} />
      </Section>
      <Section id="agents" title="Agents">
        <DataTable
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
                <div className="flex min-w-0 flex-col">
                  <span className="truncate font-medium">{agent.clientName}</span>
                  <span className="truncate type-meta text-faint">
                    {agent.clientHost ?? `Self-registered, returns to ${agent.redirectHost}`}
                  </span>
                </div>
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
                <Confirm
                  title={`Disconnect ${agent.clientName}?`}
                  description="Its tokens stop working at once; it has to ask again to reconnect."
                  action="Disconnect agent"
                  onConfirm={() => revoke.mutate(agent.id)}
                >
                  <Button variant="ghost" size="icon-sm" aria-label={`Disconnect ${agent.clientName}`}>
                    <Unplug />
                  </Button>
                </Confirm>
              ),
            },
          ]}
        />
      </Section>
    </Narrow>
  );
}
