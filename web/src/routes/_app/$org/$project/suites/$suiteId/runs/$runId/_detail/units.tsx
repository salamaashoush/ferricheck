import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { suiteRunQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { StatusBadge } from "#/components/app/status";
import { SuiteDuration } from "#/components/app/suites";
import { count, ms } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/_detail/units")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Units") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: UnitsTab,
});

function UnitsTab() {
  const { org, project, runId } = Route.useParams();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  return (
    <>
      <PanelToolbar description="Groups of tests, each handed to one worker as it frees up, planned from their recent passes." />
      <DataTable
        label="Units"
        density="compact"
        rows={run.units}
        rowKey={(unit) => unit.id}
        columns={[
          {
            id: "ordinal",
            header: "Unit",
            width: "w-16",
            cell: (unit) => <span className="tabular-nums">{unit.ordinal}</span>,
          },
          { id: "status", header: "Status", width: "w-28", cell: (unit) => <StatusBadge status={unit.status} /> },
          {
            id: "error",
            header: "Note",
            grow: true,
            cell: (unit) => (
              <span className="truncate text-muted-foreground" title={unit.error ?? undefined}>
                {unit.error ?? (unit.delivery > 1 ? `Delivery ${unit.delivery}, after a lost worker` : null)}
              </span>
            ),
          },
          {
            id: "runner",
            header: "Worker",
            hideBelow: "md",
            width: "w-48 max-w-48",
            cell: (unit) =>
              unit.runnerId ? (
                <Link
                  to="/$org/locations/$locationId/runners/$runnerId"
                  params={{ org, locationId: run.location.id, runnerId: unit.runnerId }}
                  className="block truncate text-muted-foreground hover:text-foreground"
                >
                  <Truncate>{unit.runner ?? "Runner"}</Truncate>
                </Link>
              ) : (
                <span className="text-muted-foreground">{unit.runner}</span>
              ),
          },
          { id: "tests", header: "Tests", align: "end", cell: (unit) => count(unit.tests) },
          { id: "planned", header: "Planned", align: "end", hideBelow: "sm", cell: (unit) => ms(unit.plannedMs) },
          {
            id: "duration",
            header: "Took",
            align: "end",
            hideBelow: "sm",
            cell: (unit) =>
              unit.startedAt ? (
                <SuiteDuration
                  run={{ createdAt: unit.startedAt, startedAt: unit.startedAt, finishedAt: unit.finishedAt }}
                />
              ) : null,
          },
        ]}
      />
    </>
  );
}
