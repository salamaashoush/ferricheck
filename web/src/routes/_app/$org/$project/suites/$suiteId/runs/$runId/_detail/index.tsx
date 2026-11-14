import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ListChecks } from "lucide-react";
import { z } from "zod";
import { suiteRunQuery, suiteTestsQuery } from "#/api/queries";
import type { SuiteAttempt, SuiteTest } from "#/api/queries";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { StatusBadge, StatusDot, TEXT, toneOf } from "#/components/app/status";
import { Attempts } from "#/components/app/suites";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { count, ms } from "#/lib/format";
import { testTitle } from "#/lib/suites";

const FILTERS = ["failed", "flaky", "slow", "all"] as const;
type Filter = (typeof FILTERS)[number];

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/_detail/")({
  validateSearch: z.object({
    filter: z.enum(FILTERS).optional(),
    test: z.string().optional(),
  }),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TestsTab,
});

function shown(tests: SuiteTest[], filter: Filter): SuiteTest[] {
  switch (filter) {
    case "failed":
      return tests.filter((test) => test.outcome === "failed" || test.outcome === "muted");
    case "flaky":
      return tests.filter((test) => test.outcome === "flaky");
    case "slow":
      return [...tests].sort((a, b) => (b.durationMs ?? -1) - (a.durationMs ?? -1));
    case "all":
      return tests;
  }
}

function TestsTab() {
  const { org, project, suiteId, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  const tests = useQuery(suiteTestsQuery(org, project, runId));
  const filter: Filter = search.filter ?? (run.counts.failed > 0 ? "failed" : run.counts.flaky > 0 ? "flaky" : "all");
  const rows = tests.data ? shown(tests.data, filter) : undefined;
  const selected = tests.data?.find((test) => test.testId === search.test);
  const running = run.status === "running";
  const artifactUrl = (attempt: SuiteAttempt, name: string) =>
    `/api/v1/orgs/${org}/projects/${project}/suite-runs/${runId}/results/${attempt.resultId}/artifacts/${name}`;

  const columns: Column<SuiteTest>[] = [
    { id: "outcome", header: "Outcome", width: "w-28", cell: (test) => <StatusBadge status={test.outcome} /> },
    {
      id: "test",
      header: "Test",
      grow: true,
      cell: (test) => (
        <Link
          from={Route.fullPath}
          to="."
          search={(previous) => ({ ...previous, test: test.testId })}
          replace
          className={`block truncate ${rowLink}`}
        >
          {testTitle(test.titlePath)}
        </Link>
      ),
    },
    {
      id: "detail",
      header: "Failure or file",
      hideBelow: "lg",
      // Beside the run's rail the main column is narrow at 1280: the test's
      // name keeps the room it needs to read.
      width: "w-56 max-w-56 2xl:w-96 2xl:max-w-96",
      cell: (test) =>
        test.error && test.outcome !== "passed" && test.outcome !== "flaky" ? (
          <Truncate className={TEXT.bad}>
            {test.outcome === "failed" && test.onBaseline && (
              <span className={test.onBaseline === "failed" ? "text-muted-foreground" : "font-medium"}>
                {test.onBaseline === "failed" ? "Fails on the default branch too · " : "New failure · "}
              </span>
            )}
            {test.error.split("\n")[0]}
          </Truncate>
        ) : (
          <Truncate className="font-mono type-meta text-muted-foreground">
            {test.line ? `${test.file}:${test.line}` : test.file}
          </Truncate>
        ),
    },
    {
      id: "attempts",
      header: "Attempts",
      align: "end",
      hideBelow: "2xl",
      cell: (test) => (test.attempts.length > 1 ? count(test.attempts.length) : null),
    },
    { id: "duration", header: "Duration", align: "end", cell: (test) => ms(test.durationMs) },
  ];

  return (
    <>
      <PanelToolbar description="Select a test for its attempts and files.">
        <SegmentedControl
          label="Tests"
          size="sm"
          value={filter}
          onChange={(next) => navigate({ search: (previous) => ({ ...previous, filter: next }), replace: true })}
          items={[
            { value: "failed", label: "Failed", tone: "bad", count: run.counts.failed },
            { value: "flaky", label: "Flaky", tone: "warn", count: run.counts.flaky },
            { value: "slow", label: "Slowest" },
            { value: "all", label: "All", count: run.counts.total },
          ]}
        />
      </PanelToolbar>
      <DataTable
        label="Tests"
        rows={rows}
        rowKey={(test) => test.testId}
        loading={tests.isPending}
        error={tests.error}
        onRetry={() => void tests.refetch()}
        columns={columns}
        skeletonRows={6}
        empty={
          <EmptyState
            icon={ListChecks}
            title={filter === "failed" ? "No failed tests" : filter === "flaky" ? "No flaky tests" : "No tests"}
            description={running ? "Results appear here as each test finishes." : undefined}
          />
        }
      />
      <Sheet
        open={!!selected}
        onOpenChange={(open) =>
          !open && navigate({ search: (previous) => ({ ...previous, test: undefined }), replace: true })
        }
      >
        <SheetContent className="w-full overflow-y-auto sm:max-w-xl">
          {selected && (
            <>
              <SheetHeader>
                <SheetTitle className="flex items-center gap-2">
                  <StatusDot tone={toneOf(selected.outcome)} />
                  {testTitle(selected.titlePath)}
                </SheetTitle>
                <SheetDescription className="font-mono type-meta">
                  {selected.line ? `${selected.file}:${selected.line}` : selected.file}
                </SheetDescription>
              </SheetHeader>
              <div className="flex flex-col gap-4 px-4 pb-6">
                <Attempts attempts={selected.attempts} artifactUrl={artifactUrl} />
                <Button variant="outline" size="sm" className="self-start" asChild>
                  <Link
                    to="/$org/$project/suites/$suiteId/tests/$testId"
                    params={{ org, project, suiteId, testId: selected.testId }}
                  >
                    History across runs
                  </Link>
                </Button>
              </div>
            </>
          )}
        </SheetContent>
      </Sheet>
    </>
  );
}
