import { Link, createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { FlaskConical } from "lucide-react";
import { checkQuery, checkTestsQuery, visualComparisonsQuery } from "#/api/queries";
import type { CheckTest } from "#/api/queries";
import { DataTable, rowLink } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { FLAKY_PERCENT, StatusBadge, TEXT } from "#/components/app/status";
import { testTitle } from "#/components/app/suites";
import { Button } from "#/components/ui/button";
import { count, ms, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/tests")({
  loader: async ({ context, params }) => {
    const check = await context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId));
    // Only a browser check's script is made of tests.
    if (check.kind !== "browser") throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tests") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TestsTab,
});

function TestsTab() {
  const { org, project, checkId } = Route.useParams();
  const tests = useQuery(checkTestsQuery(org, project, checkId));
  const visual = useQuery(visualComparisonsQuery(org, project, { check: checkId }));
  return (
    <>
      <PanelToolbar description="Each test in the script over the check's latest 50 runs. Flaky means it failed, then passed on a retry.">
        {(visual.data?.summary.total ?? 0) > 0 && (
          <Button variant="outline" size="sm" asChild>
            <Link to="/$org/$project/checks/$checkId/visual" params={{ org, project, checkId }}>
              Visual review
            </Link>
          </Button>
        )}
      </PanelToolbar>
      <DataTable<CheckTest>
        label="Tests"
        density="compact"
        rows={tests.data}
        loading={tests.isPending}
        error={tests.error}
        onRetry={() => void tests.refetch()}
        rowKey={(test) => test.testId}
        empty={
          <EmptyState
            icon={FlaskConical}
            title="No tests recorded yet"
            description="Each test in the script is listed here after the check's first run."
          />
        }
        columns={[
          { id: "latest", header: "Latest", width: "w-28", cell: (test) => <StatusBadge status={test.latest} /> },
          {
            id: "test",
            header: "Test",
            grow: true,
            cell: (test) => (
              <Link
                to="/$org/$project/checks/$checkId/tests/$testId"
                params={{ org, project, checkId, testId: test.testId }}
                className={`truncate ${rowLink}`}
              >
                {testTitle(test.titlePath)}
              </Link>
            ),
          },
          {
            id: "flaky",
            header: "Flake rate",
            align: "end",
            cell: (test) => (
              <span className={test.stats.flakeRate * 100 >= FLAKY_PERCENT ? TEXT.warn : "text-muted-foreground"}>
                {percent(test.stats.flakeRate * 100)}
              </span>
            ),
          },
          {
            id: "failed",
            header: "Failed",
            align: "end",
            hideBelow: "sm",
            cell: (test) => (test.stats.failed > 0 ? count(test.stats.failed) : null),
          },
          { id: "runs", header: "Runs", align: "end", hideBelow: "md", cell: (test) => count(test.stats.runs) },
          { id: "median", header: "Median", align: "end", cell: (test) => ms(test.stats.medianMs) },
        ]}
      />
    </>
  );
}
