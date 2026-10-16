import { Link, useNavigate } from "@tanstack/react-router";
import type { RunSummary } from "#/api/queries";
import { StatusBadge } from "#/components/app/status";
import { Skeleton } from "#/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ago, ms } from "#/lib/format";

export function RunsTable({
  org,
  runs,
  locationName,
  loading,
  showCheck = false,
}: {
  org: string;
  runs: RunSummary[];
  locationName: Map<string, string>;
  loading?: boolean;
  showCheck?: boolean;
}) {
  const navigate = useNavigate();
  if (loading) return <Skeleton className="h-40" />;
  if (runs.length === 0) return <p className="py-8 text-center text-sm text-muted-foreground">No runs yet.</p>;
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Status</TableHead>
          {showCheck && <TableHead>Check</TableHead>}
          <TableHead>When</TableHead>
          <TableHead className="hidden md:table-cell">Location</TableHead>
          <TableHead className="hidden md:table-cell">Trigger</TableHead>
          <TableHead className="text-right">Duration</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {runs.map((run) => (
          <TableRow
            key={run.id}
            className="cursor-pointer"
            onClick={() => void navigate({ to: "/$org/runs/$runId", params: { org, runId: run.id } })}
          >
            <TableCell>
              <Link
                to="/$org/runs/$runId"
                params={{ org, runId: run.id }}
                onClick={(event) => event.stopPropagation()}
                aria-label={`Run ${run.status} ${ago(run.startedAt)}`}
              >
                <StatusBadge status={run.status} />
              </Link>
            </TableCell>
            {showCheck && <TableCell className="font-medium">{run.checkName}</TableCell>}
            <TableCell>
              <div className="text-sm">{ago(run.startedAt)}</div>
              {run.error && <div className="max-w-md truncate text-xs text-muted-foreground">{run.error}</div>}
            </TableCell>
            <TableCell className="hidden text-muted-foreground md:table-cell">
              {run.locationId ? (locationName.get(run.locationId) ?? "Control plane") : "—"}
            </TableCell>
            <TableCell className="hidden text-muted-foreground capitalize md:table-cell">
              {run.trigger}
              {run.attempt > 0 && ` · retry ${run.attempt}`}
              {run.inMaintenance && " · maintenance"}
            </TableCell>
            <TableCell className="text-right tabular-nums">{ms(run.durationMs)}</TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
