import { createFileRoute } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { locationNamesQuery, runnerRunsQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { RunsTable } from "#/components/app/runs-table";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/runners/$runnerId/")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Runner") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: RunsTab,
});

function RunsTab() {
  const { org, runnerId } = Route.useParams();
  const runs = useQuery(runnerRunsQuery(org, runnerId));
  const names = useQuery(locationNamesQuery(org));
  return (
    <>
      <PanelToolbar description="The last check runs it ran." />
      <RunsTable
        org={org}
        showCheck
        runs={runs.data?.items}
        loading={runs.isPending}
        error={runs.error}
        onRetry={() => void runs.refetch()}
        locationName={new Map((names.data ?? []).map((l) => [l.id, l.name]))}
        empty={<EmptyState variant="inline" title="No runs yet." />}
      />
    </>
  );
}
