import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRightLeft } from "lucide-react";
import { tunnelQuery, tunnelStreamsQuery } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { streamColumns, useTunnelProject } from "./-parts";

export const Route = createFileRoute("/_app/$org/settings/tunnels/$tunnelId/traffic")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tunnel", "Traffic") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TrafficTab,
});

function TrafficTab() {
  const { org, tunnelId } = Route.useParams();
  const project = useTunnelProject(org, tunnelId);
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const streams = useQuery(tunnelStreamsQuery(org, project, tunnelId));
  return (
    <>
      <PanelToolbar description="What jobs sent through the tunnel, one row per job, target and outcome, newest first." />
      <DataTable
        label="Recent traffic"
        density="compact"
        rows={streams.data}
        loading={streams.isPending}
        error={streams.error}
        onRetry={() => void streams.refetch()}
        rowKey={(stream) => `${stream.jobId}-${stream.host}-${stream.port}-${stream.outcome}`}
        columns={streamColumns(org, project)}
        empty={
          <EmptyState
            icon={ArrowRightLeft}
            title="No traffic yet"
            description={
              tunnel.ephemeral
                ? "The run's tests have sent nothing through it."
                : "Checks, suites and sessions that use the tunnel show here once they connect."
            }
          />
        }
      />
    </>
  );
}
