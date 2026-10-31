import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { checkQuery, checkStatsQuery, locationNamesQuery } from "#/api/queries";
import type { Check } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { DataTable } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { ms, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/locations")({
  loader: async ({ context, params }) => {
    const check = await context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId));
    // A heartbeat is pinged from outside; it runs nowhere, so the tab does not exist.
    if (check.kind === "heartbeat") throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Check", "Locations") }] }),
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
  return (
    <>
      <PanelToolbar description={`Where the check runs, with uptime and p95 over the last ${WINDOW[window]}.`} />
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
) {
  const state = (id: string) => check.states.find((s) => s.locationId === id);
  return [
    {
      id: "location",
      header: "Location",
      cell: (id: string) => <span className="font-medium">{locationName.get(id) ?? "Unknown"}</span>,
    },
    { id: "status", header: "Status", cell: (id: string) => <StatusBadge status={state(id)?.status ?? "pending"} /> },
    {
      id: "uptime",
      header: "Uptime",
      align: "end" as const,
      cell: (id: string) => percent(perLocation.get(id)?.uptime),
    },
    {
      id: "p95",
      header: "p95",
      align: "end" as const,
      hideBelow: "sm" as const,
      cell: (id: string) => ms(perLocation.get(id)?.p95Ms),
    },
    {
      id: "last",
      header: "Last run",
      align: "end" as const,
      hideBelow: "md" as const,
      cell: (id: string) => {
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
