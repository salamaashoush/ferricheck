import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { ArrowRightLeft } from "lucide-react";
import { z } from "zod";
import { tunnelQuery, tunnelTrafficQuery } from "#/api/queries";
import type { TrafficFilter } from "#/api/queries";
import { DataTable, TableNote } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { size } from "#/components/app/run/common";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { streamColumns } from "./-parts";

const WINDOWS = { "1h": 3_600_000, "24h": 86_400_000, "7d": 7 * 86_400_000 } as const;
type Window = keyof typeof WINDOWS;
const WINDOW_LABEL: Record<Window, string> = { "1h": "Last hour", "24h": "Last 24 hours", "7d": "Last 7 days" };

/** Which outcomes a filter keeps: what failed is everything but a connection made. */
const OUTCOME = {
  all: undefined,
  failed: "refused,unreachable,no_agent,timeout",
  refused: "refused",
} as const;
type Outcome = keyof typeof OUTCOME;

export const Route = createFileRoute("/_app/$org/$project/settings/tunnels/$tunnelId/_detail/traffic")({
  validateSearch: z.object({
    window: z.enum(["1h", "24h", "7d"]).optional(),
    outcome: z.enum(["all", "failed", "refused"]).optional(),
    q: z.string().optional(),
  }),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tunnel", "Traffic") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TrafficTab,
});

function TrafficTab() {
  const { org, project, tunnelId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const period: Window = search.window ?? "24h";
  const outcome: Outcome = search.outcome ?? "all";
  const host = search.q?.trim() || undefined;
  // The window is taken when the filter changes, so polling keeps one key.
  const filter = useMemo<TrafficFilter>(
    () => ({
      since: new Date(Date.now() - WINDOWS[period]).toISOString(),
      outcome: OUTCOME[outcome],
      host,
    }),
    [period, outcome, host],
  );
  const traffic = useInfiniteQuery(tunnelTrafficQuery(org, project, tunnelId, filter));
  const rows = traffic.data?.pages.flatMap((page) => page.items);
  const totals = traffic.data?.pages[0]?.totals;
  const filtered = outcome !== "all" || Boolean(host) || period !== "24h";
  const setSearch = (next: { window?: Window; outcome?: Outcome; q?: string }) =>
    void navigate({ search: (prev) => ({ ...prev, ...next }), replace: true });
  return (
    <>
      <PanelToolbar description="What jobs sent through the tunnel, one row per job, target and outcome, newest first. Kept 7 days." />
      <div className="mb-3">
        <FilterBar
          active={(outcome !== "all" ? 1 : 0) + (host ? 1 : 0) + (period !== "24h" ? 1 : 0)}
          onClear={() => setSearch({ window: undefined, outcome: undefined, q: undefined })}
        >
          <Select
            value={period}
            onValueChange={(value) => setSearch({ window: value === "24h" ? undefined : (value as Window) })}
          >
            <SelectTrigger aria-label="Window" size="sm" className="w-40">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(Object.keys(WINDOWS) as Window[]).map((value) => (
                <SelectItem key={value} value={value}>
                  {WINDOW_LABEL[value]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <SegmentedControl
            label="Outcome"
            size="sm"
            value={outcome}
            onChange={(value) => setSearch({ outcome: value === "all" ? undefined : value })}
            items={[
              { value: "all" as const, label: "All" },
              { value: "failed" as const, label: "Failed" },
              { value: "refused" as const, label: "Refused" },
            ]}
          />
          <SearchField
            value={search.q ?? ""}
            onChange={(q) => setSearch({ q: q || undefined })}
            placeholder="Search target"
            label="Search target"
          />
        </FilterBar>
      </div>
      <DataTable
        label="Traffic"
        density="compact"
        rows={rows}
        loading={traffic.isPending}
        error={traffic.error}
        onRetry={() => void traffic.refetch()}
        rowKey={(stream) => stream.id}
        columns={streamColumns(org, project)}
        footer={
          totals &&
          totals.connections > 0 && (
            <TableNote>
              <span className="flex w-full flex-wrap items-center justify-between gap-3">
                <span>
                  {`${WINDOW_LABEL[period]}: ${totals.connections} ${totals.connections === 1 ? "connection" : "connections"}, ${totals.failed} failed, ${size(totals.bytesUp)} up, ${size(totals.bytesDown)} down.`}
                </span>
                {traffic.hasNextPage && (
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={traffic.isFetchingNextPage}
                    onClick={() => void traffic.fetchNextPage()}
                  >
                    {traffic.isFetchingNextPage && <Spinner />}
                    Load more
                  </Button>
                )}
              </span>
            </TableNote>
          )
        }
        empty={
          filtered ? (
            <EmptyState
              variant="inline"
              title="Nothing matches this filter."
              action={
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setSearch({ window: undefined, outcome: undefined, q: undefined })}
                >
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={ArrowRightLeft}
              title="No traffic yet"
              description={
                tunnel.ephemeral
                  ? "The run's tests have sent nothing through it."
                  : "Checks, suites and sessions that use the tunnel show here once they connect."
              }
            />
          )
        }
      />
    </>
  );
}
