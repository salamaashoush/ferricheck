import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import { myAgentsQuery } from "#/api/queries";
import { ConnectedAgentsTable, blockedIn } from "#/components/app/connected-agents";
import { useConnectAgent } from "#/components/app/connect-agent";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";

export const Route = createFileRoute("/_app/account/agents")({
  loader: ({ context }) => context.queryClient.ensureQueryData(myAgentsQuery),
  staticData: { crumb: "Connected agents" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: MyAgents,
});

function MyAgents() {
  const { data: agents } = useSuspenseQuery(myAgentsQuery);
  const connect = useConnectAgent();
  const revoke = useAction((id: string) => unwrap(api.DELETE("/api/v1/me/agents/{id}", { params: { path: { id } } })), {
    success: "Agent disconnected",
    invalidates: [myAgentsQuery.queryKey],
    inline: true,
  });
  const blocked = agents.filter((agent) => blockedIn(agent).length > 0).length;
  return (
    <>
      <PageHeader
        title="Connected agents"
        description="Coding agents and the CLI you signed in, with the organizations each acts in. Each acts as you, with the scopes you picked, never more than your role in each allows."
      />
      <SettingsCard
        title="Your agents"
        description="Disconnect one you no longer use; its tokens stop working at once."
        headerActions={
          agents.length > 0 ? (
            <Button size="sm" onClick={connect}>
              Connect an agent
            </Button>
          ) : undefined
        }
        hint={
          agents.length > 0
            ? `${agents.length} ${agents.length === 1 ? "agent" : "agents"}${blocked > 0 ? `, ${blocked} stopped by an organization's policy` : ""}`
            : undefined
        }
        list={
          <ConnectedAgentsTable
            agents={agents}
            by="organization"
            onDisconnect={(agent) => revoke.mutateAsync(agent.id)}
          />
        }
      />
    </>
  );
}
