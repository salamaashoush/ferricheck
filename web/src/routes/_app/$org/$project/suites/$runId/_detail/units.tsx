import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { suiteRunQuery } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { StatusBadge } from "#/components/app/status";
import { SuiteDuration } from "#/components/app/suites";
import { count } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/suites/$runId/_detail/units")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Suite run", "Units") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: UnitsTab,
});

function UnitsTab() {
  const { org, project, runId } = Route.useParams();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  return (
    <>
      <PanelToolbar description="Groups of tests, each handed to one worker as it frees up." />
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
            cell: (unit) => <span className="text-muted-foreground">{unit.runner}</span>,
          },
          { id: "tests", header: "Tests", align: "end", cell: (unit) => count(unit.tests) },
          {
            id: "duration",
            header: "Duration",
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
