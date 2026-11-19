import { createFileRoute, stripSearchParams, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Activity } from "lucide-react";
import { z } from "zod";
import { checkQuery, checkRunsQuery, locationNamesQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { RunHours } from "#/components/app/run-hours";
import { RunsTable } from "#/components/app/runs-table";
import { SegmentedControl } from "#/components/app/toolbar";
import { useRights } from "#/hooks/use-rights";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/")({
  validateSearch: z.object({ runs: z.enum(["all", "failures", "flaky"]).default("all") }),
  search: { middlewares: [stripSearchParams({ runs: "all" })] },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: RunsTab,
});

function RunsTab() {
  const { org, project, checkId } = Route.useParams();
  const { runs: filter } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: check } = useSuspenseQuery(checkQuery(org, project, checkId));
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const runs = useInfiniteQuery(checkRunsQuery(org, project, checkId, filter));
  const locationName = new Map(locations.map((l) => [l.id, l.name]));
  const runnable = useRights(org).project(check.projectId, "checks.run");
  return (
    <>
      <PanelToolbar description="Every recent result, newest first; older history keeps the failures and the runs either side of each change of status. A run opens with what failed and the evidence for it.">
        <SegmentedControl
          label="Runs"
          size="sm"
          value={filter}
          onChange={(value) =>
            void navigate({ search: (prev) => ({ ...prev, runs: value }), replace: true, resetScroll: false })
          }
          items={[
            { value: "all", label: "All" },
            { value: "failures", label: "Failures" },
            { value: "flaky", label: "Flaky" },
          ]}
        />
      </PanelToolbar>
      <RunsTable
        org={org}
        runs={runs.data?.pages.flatMap((page) => page.items)}
        locationName={locationName}
        loading={runs.isPending}
        error={runs.error}
        onRetry={() => void runs.refetch()}
        pages={{
          hasMore: !!runs.hasNextPage,
          loading: runs.isFetchingNextPage,
          onLoad: () => void runs.fetchNextPage(),
        }}
        empty={
          <EmptyState
            icon={Activity}
            title={filter === "failures" ? "No failed runs" : filter === "flaky" ? "No flaky runs" : "No runs yet"}
            description={
              filter === "failures"
                ? "Every run in the history passed."
                : filter === "flaky"
                  ? "No run has needed a retry to pass."
                  : check.kind === "heartbeat"
                    ? "A run is recorded each time the job pings, or misses its deadline."
                    : runnable
                      ? "The first run starts within one interval, or now with Run now."
                      : "The first run starts within one interval."
            }
          />
        }
      />
      {filter === "all" && <RunHours org={org} project={project} checkId={checkId} />}
    </>
  );
}
