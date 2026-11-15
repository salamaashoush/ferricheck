import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import type { RunSummary } from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { FlakyMark, StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { ms } from "#/lib/format";
import { runStatus } from "#/lib/runs";

function trigger(run: RunSummary) {
  const parts = [run.trigger.charAt(0).toUpperCase() + run.trigger.slice(1)];
  if (run.attempt > 0) parts.push(`retry ${run.attempt}`);
  if (run.inMaintenance) parts.push("maintenance");
  return parts.join(", ");
}

/** The run history's columns a reader may hide; the check and when it ran name the row. */
export const RUN_COLUMNS = [
  { id: "result", label: "Result" },
  { id: "location", label: "Location" },
  { id: "trigger", label: "Trigger" },
  { id: "duration", label: "Duration" },
];

/** Run history: newest first, one row per result, the row opens the run. */
export function RunsTable({
  org,
  runs,
  locationName,
  loading,
  error,
  onRetry,
  showCheck = false,
  empty,
  pages,
  bare = false,
  projectColumn,
  hidden,
}: {
  org: string;
  runs: RunSummary[] | undefined;
  locationName: Map<string, string>;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  showCheck?: boolean;
  empty: ReactNode;
  pages?: { hasMore: boolean; loading: boolean; onLoad: () => void };
  /** Inside a settings card, which gives it the frame. */
  bare?: boolean;
  /** At organization level, the run's project after its check. */
  projectColumn?: Column<RunSummary>;
  /** Columns the reader chose not to see, by id. */
  hidden?: readonly string[];
}) {
  const columns: Column<RunSummary>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (run) => (
        <span className="inline-flex items-center gap-2">
          <StatusBadge status={runStatus(run)} />
          {run.flaky && <FlakyMark why="Passed only on a retry after a failed attempt" className={aboveRowLink} />}
        </span>
      ),
    },
    ...(showCheck
      ? [
          {
            id: "check",
            header: "Check",
            width: "w-56 max-w-56",
            cell: (run: RunSummary) => (
              <Link
                to="/$org/$project/runs/$runId"
                params={{ org, project: run.projectSlug, runId: run.id }}
                className={`block truncate ${rowLink}`}
              >
                {run.checkName}
              </Link>
            ),
          },
        ]
      : []),
    ...(projectColumn ? [projectColumn] : []),
    {
      id: "result",
      header: "Result",
      grow: true,
      hideBelow: "md",
      cell: (run) => (run.error ? <Truncate className="text-muted-foreground">{run.error}</Truncate> : null),
    },
    {
      id: "location",
      header: "Location",
      hideBelow: "lg",
      width: "w-32 max-w-32",
      cell: (run) => (
        <Truncate className="text-muted-foreground">
          {run.locationId ? (locationName.get(run.locationId) ?? "Unknown") : "Control plane"}
        </Truncate>
      ),
    },
    {
      id: "trigger",
      header: "Trigger",
      hideBelow: "xl",
      width: "w-32",
      cell: (run) => <span className="text-muted-foreground">{trigger(run)}</span>,
    },
    { id: "duration", header: "Duration", align: "end", width: "w-24", cell: (run) => ms(run.durationMs) },
    {
      id: "started",
      header: "Started",
      align: "end",
      width: "w-32",
      cell: (run) =>
        showCheck ? (
          <Timestamp iso={run.startedAt} className={`text-muted-foreground ${aboveRowLink}`} />
        ) : (
          <Link
            to="/$org/$project/runs/$runId"
            params={{ org, project: run.projectSlug, runId: run.id }}
            className={`${rowLink} font-normal`}
          >
            <Timestamp iso={run.startedAt} />
          </Link>
        ),
    },
  ];
  return (
    <DataTable
      label="Runs"
      bare={bare}
      density="compact"
      rows={runs}
      rowKey={(run) => run.id}
      loading={loading}
      error={error}
      onRetry={onRetry}
      columns={columns}
      hidden={hidden}
      empty={empty}
      skeletonRows={8}
      footer={
        pages &&
        runs && <LoadMore shown={runs.length} hasMore={pages.hasMore} loading={pages.loading} onLoad={pages.onLoad} />
      }
    />
  );
}
