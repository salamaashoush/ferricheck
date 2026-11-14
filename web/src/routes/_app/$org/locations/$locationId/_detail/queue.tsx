import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { locationQuery, locationQueueQuery, orgQuery } from "#/api/queries";
import { DataTable, TableNote } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { needs, plural } from "#/components/app/locations";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { managesLocations } from "#/lib/locations";

export const Route = createFileRoute("/_app/$org/locations/$locationId/_detail/queue")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!managesLocations(organization)) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Queue") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: QueueTab,
});

function QueueTab() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const queue = useQuery(locationQueueQuery(org, locationId));
  const online = location.runnersOnline > 0;
  return (
    <>
      <PanelToolbar description="Work due here that no runner has taken yet, by what it needs." />
      <DataTable
        density="compact"
        label="Waiting work"
        rows={queue.data}
        loading={queue.isPending}
        error={queue.error}
        onRetry={() => void queue.refetch()}
        rowKey={(row) => `${row.kind}-${row.browser}-${row.browsers?.join()}-${row.labels.join()}-${row.priority}`}
        empty={<EmptyState variant="inline" title="Nothing waiting." description="Runners here keep up." />}
        footer={
          location.maxRunning != null && (
            <TableNote>
              {`Runners here hold at most ${plural(location.maxRunning, "job")} at once and hold ${location.running} now; work past the cap waits here.`}
            </TableNote>
          )
        }
        columns={[
          { id: "needs", header: "Needs", grow: true, cell: (row) => needs(row) },
          {
            id: "queued",
            header: "Queued",
            align: "end",
            width: "w-20",
            cell: (row) => <span className="tabular-nums">{row.queued}</span>,
          },
          {
            id: "oldest",
            header: "Waiting since",
            align: "end",
            hideBelow: "sm",
            cell: (row) =>
              row.oldestDueAt ? <Timestamp iso={row.oldestDueAt} className="text-muted-foreground" /> : "",
          },
          {
            id: "runner",
            header: "A runner here",
            width: "w-36",
            cell: (row) =>
              !online ? (
                <span className="text-muted-foreground">None online</span>
              ) : row.capped && row.satisfiable ? (
                <span className="text-muted-foreground">Held by the cap</span>
              ) : row.satisfiable ? (
                <span className="text-muted-foreground">Can run it</span>
              ) : (
                <StatusBadge status="degraded" label="None can" />
              ),
          },
        ]}
      />
    </>
  );
}
