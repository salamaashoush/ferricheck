import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Activity } from "lucide-react";
import { z } from "zod";
import { locationsQuery, orgRunsQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader } from "#/components/app/page";
import { RunsTable } from "#/components/app/runs-table";
import { PageSkeleton } from "#/components/app/skeletons";
import { SegmentedControl, Toolbar } from "#/components/app/toolbar";

export const Route = createFileRoute("/_app/$org/runs/")({
  validateSearch: z.object({ status: z.enum(["all", "failures"]).default("failures") }),
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationsQuery(params.org)),
  head: () => ({ meta: [{ title: "Runs · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Runs,
});

function Runs() {
  const { org } = Route.useParams();
  const { status } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const runs = useInfiniteQuery(orgRunsQuery(org, status === "failures" ? "failures" : undefined));
  return (
    <Page>
      <PageHeader title="Runs" description="Every result from every check, newest first." />
      <Toolbar>
        <SegmentedControl
          label="Runs"
          value={status}
          onChange={(value) => navigate({ search: { status: value }, replace: true })}
          items={[
            { value: "failures", label: "Failures", tone: "bad" },
            { value: "all", label: "All" },
          ]}
        />
      </Toolbar>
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
        empty={
          <EmptyState
            icon={Activity}
            title={status === "failures" ? "No failed runs" : "No runs yet"}
            description={
              status === "failures"
                ? "Nothing has failed in the retained history. Switch to All to see every run."
                : "Runs appear here as soon as a check runs."
            }
          />
        }
      />
    </Page>
  );
}
