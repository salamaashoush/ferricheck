import { useInfiniteQuery } from "@tanstack/react-query";
import { checkHistoryQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { DataTable, LoadMore } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { Section } from "#/components/app/page";
import { Timestamp } from "#/components/app/time";
import { count, ms, percent } from "#/lib/format";

type Hour = Schemas["HistoryHour"];

const COLUMNS: Column<Hour>[] = [
  { id: "hour", header: "Hour", grow: true, cell: (hour) => <Timestamp iso={hour.hour} absolute /> },
  { id: "runs", header: "Runs", align: "end", width: "w-20", cell: (hour) => count(hour.runs) },
  {
    id: "failures",
    header: "Failures",
    align: "end",
    width: "w-24",
    cell: (hour) => <span className={hour.failures > 0 ? "text-destructive" : undefined}>{count(hour.failures)}</span>,
  },
  { id: "uptime", header: "Uptime", align: "end", width: "w-24", cell: (hour) => percent(hour.uptime) },
  { id: "p50", header: "p50", align: "end", width: "w-24", hideBelow: "md", cell: (hour) => ms(hour.p50Ms) },
  { id: "p95", header: "p95", align: "end", width: "w-24", hideBelow: "md", cell: (hour) => ms(hour.p95Ms) },
  { id: "p99", header: "p99", align: "end", width: "w-24", hideBelow: "lg", cell: (hour) => ms(hour.p99Ms) },
  {
    id: "notJudged",
    header: "Not judged",
    align: "end",
    width: "w-28",
    hideBelow: "lg",
    cell: (hour) => <span className="text-muted-foreground">{count(hour.notJudged)}</span>,
  },
];

/**
 * A check's history hour by hour, from where every run is no longer kept
 * back; the runs above it hold the failures and the runs either side of
 * each change of status that far back. Shown once there is an hour.
 */
export function RunHours({ org, project, checkId }: { org: string; project: string; checkId: string }) {
  const hours = useInfiniteQuery(checkHistoryQuery(org, project, checkId));
  const rows = hours.data?.pages.flatMap((page) => page.items);
  if (!rows?.length) return null;
  return (
    <Section
      id="run-hours"
      title="Hour by hour"
      description="Every run of each hour, from its rollup, for the rest of the run history."
    >
      <DataTable
        label="Hour by hour"
        density="compact"
        rows={rows}
        rowKey={(hour) => hour.hour}
        error={hours.error}
        onRetry={() => void hours.refetch()}
        columns={COLUMNS}
        footer={
          <LoadMore
            shown={rows.length}
            hasMore={!!hours.hasNextPage}
            loading={hours.isFetchingNextPage}
            onLoad={() => void hours.fetchNextPage()}
          />
        }
      />
    </Section>
  );
}
