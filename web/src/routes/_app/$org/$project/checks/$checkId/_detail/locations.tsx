import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { checkQuery, checkStatsQuery, locationNamesQuery } from "#/api/queries";
import type { Check } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { ChartLegend, LocationLatencyChart, locationLatencyLegend } from "#/components/app/charts";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { Panel } from "#/components/app/page";
import { FLAKY_PERCENT, StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { count, ms, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/locations")({
  loader: async ({ context, params }) => {
    const check = await context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId));
    // A heartbeat is pinged from outside; it runs nowhere, so the tab does not exist.
    if (check.kind === "heartbeat") throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Locations") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: LocationsTab,
});

const WINDOW: Record<string, string> = { "24h": "24 hours", "7d": "7 days", "30d": "30 days", "90d": "90 days" };

function LocationsTab() {
  const { org, project, checkId } = Route.useParams();
  const { window } = Route.useSearch();
  const { data: check } = useSuspenseQuery(checkQuery(org, project, checkId));
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const stats = useQuery(checkStatsQuery(org, project, checkId, window));
  const locationName = new Map(locations.map((l) => [l.id, l.name]));
  const perLocation = new Map((stats.data?.locations ?? []).map((l) => [l.locationId, l]));

  const latencyRows = check.locations
    .map((id) => {
      const s = perLocation.get(id);
      return {
        name: locationName.get(id) ?? "Unknown",
        p50Ms: s?.p50Ms,
        p95Ms: s?.p95Ms,
        p99Ms: s?.p99Ms,
      };
    })
    .filter((row) => row.p50Ms != null || row.p95Ms != null || row.p99Ms != null);

  return (
    <>
      <PanelToolbar
        description={`Where the check runs, comparing uptime, percentiles and reliability over the last ${WINDOW[window]}.`}
      />
      {latencyRows.length > 0 && (
        <Panel className="mb-4 px-4 pt-3 pb-2">
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <h3 className="type-subheading">Latency comparison</h3>
            <ChartLegend items={locationLatencyLegend} />
          </div>
          <LocationLatencyChart locations={latencyRows} />
        </Panel>
      )}
      <DataTable
        label="Locations"
        rows={check.locations}
        rowKey={(id) => id}
        columns={locationColumns(check, locationName, perLocation)}
      />
    </>
  );
}

function locationColumns(
  check: Check,
  locationName: Map<string, string>,
  perLocation: Map<string, Schemas["LocationStats"]>,
): Column<string>[] {
  const state = (id: string) => check.states.find((s) => s.locationId === id);
  return [
    {
      id: "location",
      header: "Location",
      grow: true,
      cell: (id) => <span className="font-medium">{locationName.get(id) ?? "Unknown"}</span>,
    },
    { id: "status", header: "Status", cell: (id) => <StatusBadge status={state(id)?.status ?? "pending"} /> },
    {
      id: "runs",
      header: "Runs",
      align: "end",
      hideBelow: "md",
      cell: (id) => {
        const s = perLocation.get(id);
        return <span className="text-muted-foreground">{s ? count(s.runs) : "—"}</span>;
      },
    },
    {
      id: "failures",
      header: "Failures",
      align: "end",
      hideBelow: "md",
      cell: (id) => {
        const s = perLocation.get(id);
        if (!s) return <span className="text-faint">—</span>;
        return (
          <span className={s.failures > 0 ? "text-bad-foreground" : "text-muted-foreground"}>{count(s.failures)}</span>
        );
      },
    },
    {
      id: "uptime",
      header: "Uptime",
      align: "end",
      cell: (id) => {
        const u = perLocation.get(id)?.uptime;
        return <span className={u != null && u < 99 ? "text-bad-foreground" : undefined}>{percent(u)}</span>;
      },
    },
    {
      id: "p50",
      header: "p50",
      align: "end",
      hideBelow: "sm",
      cell: (id) => <span className="text-muted-foreground">{ms(perLocation.get(id)?.p50Ms)}</span>,
    },
    {
      id: "p95",
      header: "p95",
      align: "end",
      hideBelow: "sm",
      cell: (id) => ms(perLocation.get(id)?.p95Ms),
    },
    {
      id: "p99",
      header: "p99",
      align: "end",
      hideBelow: "lg",
      cell: (id) => <span className="text-muted-foreground">{ms(perLocation.get(id)?.p99Ms)}</span>,
    },
    {
      id: "flakeRate",
      header: "Flake rate",
      align: "end",
      hideBelow: "xl",
      cell: (id) => {
        const rate = perLocation.get(id)?.flakeRate;
        return (
          <span className={rate != null && rate >= FLAKY_PERCENT ? "text-warn-foreground" : "text-muted-foreground"}>
            {percent(rate)}
          </span>
        );
      },
    },
    {
      id: "last",
      header: "Last run",
      align: "end",
      hideBelow: "lg",
      cell: (id) => {
        const s = state(id);
        return s ? (
          <Timestamp iso={s.lastRunAt} className="text-muted-foreground" />
        ) : (
          <span className="text-faint">Pending</span>
        );
      },
    },
  ];
}
