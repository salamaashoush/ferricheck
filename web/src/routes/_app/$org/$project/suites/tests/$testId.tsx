import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { History } from "lucide-react";
import { locationNamesQuery, testQuery } from "#/api/queries";
import type { TestDetail } from "#/api/queries";
import { ChartLegend, TestDurationChart, testDurationLegend } from "#/components/app/charts";
import { DataTable, rowLink } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { testTitle } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { count, ms } from "#/lib/format";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/suites/tests/$testId")({
  loader: async ({ context, params, location }) => {
    const test = await inProject(context, location, params, { kind: "test", id: params.testId }, () =>
      context.queryClient.ensureQueryData(testQuery(params.org, params.project, params.testId)),
    );
    return { crumb: testTitle(test.titlePath) };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Test"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: TestPage,
});

type HistoryRun = TestDetail["history"][number];

function rate(value: number): string {
  const percent = value * 100;
  return `${percent < 10 && percent > 0 ? percent.toFixed(1) : Math.round(percent)}%`;
}

/** Where a run of the test lives: its suite run, or a browser check's run. */
function RunLink({ org, testId, run }: { org: string; testId: string; run: HistoryRun }) {
  const { project } = Route.useParams();
  const className = `shrink-0 font-normal ${rowLink}`;
  if (run.suiteRunId) {
    return (
      <Link
        to="/$org/$project/suites/$runId"
        params={{ org, project, runId: run.suiteRunId }}
        search={{ test: testId }}
        className={className}
      >
        <Timestamp iso={run.createdAt} />
      </Link>
    );
  }
  if (run.runId) {
    return (
      <Link
        to="/$org/$project/runs/$runId/tests"
        params={{ org, project, runId: run.runId }}
        search={{ test: testId }}
        className={className}
      >
        <Timestamp iso={run.createdAt} />
      </Link>
    );
  }
  return <Timestamp iso={run.createdAt} />;
}

function TestPage() {
  const { org, project, testId } = Route.useParams();
  const { data: test } = useSuspenseQuery(testQuery(org, project, testId));
  const monitor = test.checkId != null;
  const { data: locations } = useQuery({ ...locationNamesQuery(org), enabled: monitor });
  const locationName = (id: string | null | undefined) => locations?.find((l) => l.id === id)?.name ?? "";
  const latest = test.history[0];
  const trend = [...test.history].reverse().map((run) => ({
    at: run.createdAt,
    durationMs: run.durationMs ?? null,
    failed: run.outcome === "failed",
  }));
  const flaky = test.stats.flaky > 0;
  return (
    <Page>
      <PageHeader
        lead={latest && <StatusDot status={latest.outcome} className="size-2.5" />}
        title={testTitle(test.titlePath)}
        badge={latest && <StatusBadge status={latest.outcome} />}
        meta={[
          <span key="file" className="font-mono type-meta">
            {test.line ? `${test.file}:${test.line}` : test.file}
          </span>,
          test.configProject && `Project ${test.configProject}`,
          test.checkId && (
            <Link
              key="check"
              to="/$org/$project/checks/$checkId"
              params={{ org, project, checkId: test.checkId }}
              className="text-link hover:underline"
            >
              {test.checkName ?? "Check"}
            </Link>
          ),
          ...test.tags,
        ]}
      />
      <DetailLayout>
        <DetailMain>
          <Section id="stats">
            <StatStrip
              items={[
                { label: "Runs", value: count(test.stats.runs), sub: "The most recent 50" },
                {
                  label: "Flake rate",
                  value: rate(test.stats.flakeRate),
                  tone: flaky ? "warn" : undefined,
                  sub: `${count(test.stats.flaky)} flaky`,
                },
                {
                  label: "Failed",
                  value: count(test.stats.failed),
                  tone: test.stats.failed > 0 ? "bad" : undefined,
                },
                { label: "Median", value: ms(test.stats.medianMs), sub: "Of passing attempts" },
              ]}
            />
          </Section>
          {trend.length > 1 && (
            <Section id="trend" title="Duration" actions={<ChartLegend items={testDurationLegend} />}>
              <Panel className="px-4 pt-4 pb-2">
                <TestDurationChart runs={trend} />
              </Panel>
            </Section>
          )}
          <Section id="history" title="History">
            <DataTable<HistoryRun>
              label="Runs of this test"
              density="compact"
              rows={test.history}
              rowKey={(run) => run.suiteRunId ?? run.runId ?? run.createdAt}
              empty={
                <EmptyState
                  icon={History}
                  title="No runs yet"
                  description={monitor ? "The check has not run this test yet." : "This test has not run in a suite."}
                />
              }
              columns={[
                {
                  id: "outcome",
                  header: "Outcome",
                  width: "w-28",
                  cell: (run) => <StatusBadge status={run.outcome} />,
                },
                {
                  id: "when",
                  header: "Run",
                  grow: true,
                  cell: (run) => (
                    <div className="flex min-w-0 items-baseline gap-3">
                      <RunLink org={org} testId={test.id} run={run} />
                      {run.error && (
                        <span className="hidden truncate text-muted-foreground lg:inline">
                          {run.error.split("\n")[0]}
                        </span>
                      )}
                    </div>
                  ),
                },
                monitor
                  ? {
                      id: "location",
                      header: "Location",
                      hideBelow: "md",
                      cell: (run) => <span className="text-muted-foreground">{locationName(run.locationId)}</span>,
                    }
                  : {
                      id: "branch",
                      header: "Branch",
                      hideBelow: "md",
                      cell: (run) => (
                        <span className="text-muted-foreground">
                          {run.branch}
                          {run.commit && <span className="ml-2 font-mono type-meta">{run.commit.slice(0, 7)}</span>}
                        </span>
                      ),
                    },
                {
                  id: "attempts",
                  header: "Attempts",
                  align: "end",
                  hideBelow: "sm",
                  cell: (run) => (run.attempts > 1 ? count(run.attempts) : null),
                },
                { id: "duration", header: "Duration", align: "end", cell: (run) => ms(run.durationMs) },
              ]}
            />
          </Section>
        </DetailMain>
        <DetailRail>
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  { label: "Title path", value: test.titlePath.join(" › ") },
                  ...(test.checkId
                    ? [
                        {
                          label: "Check",
                          value: (
                            <Link
                              to="/$org/$project/checks/$checkId"
                              params={{ org, project, checkId: test.checkId }}
                              className="text-link hover:underline"
                            >
                              {test.checkName ?? "Check"}
                            </Link>
                          ),
                        },
                      ]
                    : [{ label: "Source", value: <span className="break-all">{test.source}</span> }]),
                  ...(test.tags.length > 0 ? [{ label: "Tags", value: test.tags.join(", ") }] : []),
                  { label: "Stable ID", value: <span className="font-mono type-meta break-all">{test.stableId}</span> },
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}
