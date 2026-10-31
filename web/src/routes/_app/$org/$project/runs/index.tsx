import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Activity } from "lucide-react";
import { z } from "zod";
import { locationNamesQuery, projectRunsQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader } from "#/components/app/page";
import { RunsTable } from "#/components/app/runs-table";
import { PageSkeleton } from "#/components/app/skeletons";
import { FilterBar } from "#/components/app/filter-bar";
import { SegmentedControl } from "#/components/app/toolbar";

export const Route = createFileRoute("/_app/$org/$project/runs/")({
  validateSearch: z.object({ status: z.enum(["all", "failures", "flaky"]).default("failures") }),
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
  head: () => ({ meta: [{ title: "Runs · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Runs,
});

const EMPTY = {
  failures: {
    title: "No failed runs",
    description: "Nothing has failed in the retained history. Switch to All to see every run.",
  },
  flaky: {
    title: "No flaky runs",
    description: "No check has needed a retry to pass in the retained history.",
  },
  all: { title: "No runs yet", description: "Runs appear here as soon as a check runs." },
};

function Runs() {
  const { org, project } = Route.useParams();
  const { status } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const runs = useInfiniteQuery(projectRunsQuery(org, project, status));
  return (
    <Page>
      <PageHeader title="Runs" description="Every result from every check, newest first." />
      <FilterBar>
        <SegmentedControl
          label="Runs"
          value={status}
          onChange={(value) => navigate({ search: { status: value }, replace: true })}
          items={[
            { value: "failures", label: "Failures", tone: "bad" },
            { value: "flaky", label: "Flaky", tone: "warn" },
            { value: "all", label: "All" },
          ]}
        />
      </FilterBar>
      <RunsTable
        org={org}
        showCheck
        runs={runs.data?.pages.flatMap((page) => page.items)}
        locationName={new Map(locations.map((l) => [l.id, l.name]))}
        loading={runs.isPending}
        error={runs.error}
        onRetry={() => void runs.refetch()}
        pages={{
          hasMore: !!runs.hasNextPage,
          loading: runs.isFetchingNextPage,
          onLoad: () => void runs.fetchNextPage(),
        }}
        empty={<EmptyState icon={Activity} title={EMPTY[status].title} description={EMPTY[status].description} />}
      />
    </Page>
  );
}
