import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { runnerConnectionsQuery, runnerQuery } from "#/api/queries";
import type { Runner } from "#/api/queries";
import { DataTable, TableNote } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { ONLINE_RULE } from "#/components/app/locations";
import { Elapsed, Timestamp } from "#/components/app/time";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/runners/$runnerId/connections")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Runner", "Connections") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ConnectionsTab,
});

function ConnectionsTab() {
  const { org, locationId, runnerId } = Route.useParams();
  const { data: runner } = useSuspenseQuery(runnerQuery(org, locationId, runnerId));
  return <Connections org={org} runner={runner} />;
}

function Connections({ org, runner }: { org: string; runner: Runner }) {
  const connections = useQuery(runnerConnectionsQuery(org, runner.locationId, runner.id));
  return (
    <>
      <PanelToolbar description="Each stretch it was connected, newest first." />
      <DataTable
        density="compact"
        footer={<TableNote>{`The last 30 days. ${ONLINE_RULE}`}</TableNote>}
        label="Connections"
        rows={connections.data?.items}
        loading={connections.isPending}
        error={connections.error}
        rowKey={(c) => c.connectedAt}
        empty={<EmptyState variant="inline" title="It has not connected in the last 30 days." />}
        columns={[
          {
            id: "from",
            header: "Connected",
            grow: true,
            cell: (c) => <Timestamp iso={c.connectedAt} absolute className="text-foreground" />,
          },
          {
            id: "to",
            header: "Until",
            width: "w-56",
            cell: (c) =>
              c.disconnectedAt ? (
                <Timestamp iso={c.disconnectedAt} absolute className="text-muted-foreground" />
              ) : (
                <span className="text-ok-foreground">Connected now</span>
              ),
          },
          {
            id: "for",
            header: "For",
            align: "end",
            width: "w-24",
            cell: (c) => <Elapsed from={c.connectedAt} to={c.disconnectedAt} className="text-muted-foreground" />,
          },
          {
            id: "version",
            header: "Version",
            align: "end",
            hideBelow: "sm",
            width: "w-24",
            cell: (c) =>
              c.version ? <span className="font-mono type-meta text-muted-foreground">v{c.version}</span> : "",
          },
        ]}
      />
    </>
  );
}
