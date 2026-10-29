import { Outlet, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { KeyRound, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, orgQuery, projectsQuery, tunnelQuery } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { ConfirmDialog } from "#/components/app/dialog";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusDot } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { TokenReveal, TunnelStatus } from "#/components/app/tunnels";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";

export const Route = createFileRoute("/_app/$org/settings/tunnels/$tunnelId")({
  loader: async ({ context, params }) => {
    const [tunnel] = await Promise.all([
      context.queryClient.ensureQueryData(tunnelQuery(params.org, params.tunnelId)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]);
    return { crumb: tunnel.name };
  },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: TunnelPage,
});

function TunnelPage() {
  const { org, tunnelId } = Route.useParams();
  const navigate = useNavigate();
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, tunnelId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const params = { org, tunnelId };
  const [token, setToken] = useState<string>();
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const open = !tunnel.closedAt;
  const project = projects.find((p) => p.id === tunnel.projectId);
  const rotate = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/tunnels/{id}/token", { params: { path: { org, id: tunnelId } } })),
    {
      success: "Token rotated",
      invalidates: [keys.tunnels(org)],
      onSuccess: (rotated) => setToken(rotated.token),
      inline: true,
    },
  );
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/tunnels/{id}", { params: { path: { org, id: tunnelId } } })),
    {
      success: tunnel.ephemeral ? `${tunnel.name} closed` : `${tunnel.name} deleted`,
      invalidates: [keys.tunnels(org)],
      onSuccess: () => {
        if (!tunnel.ephemeral)
          void navigate({ to: "/$org/settings/tunnels", params: { org }, search: { project: tunnel.projectId } });
      },
      inline: true,
    },
  );
  return (
    <>
      <PageHeader
        lead={<StatusDot status={tunnel.closedAt ? "cancelled" : tunnel.connected ? "online" : "offline"} />}
        title={<span className="font-mono">{tunnel.name}</span>}
        meta={[
          <TunnelStatus key="status" tunnel={tunnel} />,
          tunnel.ephemeral && "Opened for one run",
          project?.name,
          !tunnel.ephemeral && `${tunnel.checks} ${tunnel.checks === 1 ? "check" : "checks"}`,
          tunnel.closedAt ? (
            <span key="closed">
              closed <Timestamp iso={tunnel.closedAt} />
            </span>
          ) : (
            <span key="rotated">
              token issued <Timestamp iso={tunnel.tokenRotatedAt} />
            </span>
          ),
        ]}
        actions={
          admin &&
          open && (
            <>
              {!tunnel.ephemeral && (
                <ConfirmDialog
                  title={`Rotate the token of ${tunnel.name}?`}
                  description="Agents using the current token are disconnected at once and refused from then on. Start them again with the new one."
                  action="Rotate token"
                  onConfirm={() => rotate.mutateAsync(undefined)}
                >
                  <Button variant="outline" disabled={rotate.isPending}>
                    <KeyRound /> Rotate token
                  </Button>
                </ConfirmDialog>
              )}
              <ConfirmDialog
                title={tunnel.ephemeral ? `Close ${tunnel.name}?` : `Delete ${tunnel.name}?`}
                description={
                  tunnel.ephemeral
                    ? "Its agent is dropped and the run's jobs reach nothing through it. What it carried stays listed."
                    : "Its agents are dropped and its token stops working. A tunnel checks still use cannot be deleted; move them off it first."
                }
                action={tunnel.ephemeral ? "Close tunnel" : "Delete tunnel"}
                onConfirm={() => remove.mutateAsync(undefined)}
              >
                <Button variant="ghost" className="text-destructive-foreground" disabled={remove.isPending}>
                  <Trash2 /> {tunnel.ephemeral ? "Close" : "Delete"}
                </Button>
              </ConfirmDialog>
            </>
          )
        }
      />

      {token && (
        <SettingsCard
          id="token"
          title="New token"
          description="Agents with the old token were disconnected. Start them again with this one."
        >
          <TokenReveal title={`New token for ${tunnel.name}`} name={tunnel.name} token={token} />
        </SettingsCard>
      )}

      <DetailTabs
        label="Tunnel"
        tabs={[
          { label: "Agents", to: "/$org/settings/tunnels/$tunnelId", params, count: tunnel.agents.length },
          {
            label: "Allowlist",
            to: "/$org/settings/tunnels/$tunnelId/allowlist",
            params,
            count: tunnel.allowlist.length,
          },
          { label: "Traffic", to: "/$org/settings/tunnels/$tunnelId/traffic", params },
        ]}
      >
        <Outlet />
      </DetailTabs>
    </>
  );
}
