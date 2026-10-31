import { Link } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { History } from "lucide-react";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import { keys, locationNamesQuery, projectsQuery, testQuery } from "#/api/queries";
import type { TestDetail } from "#/api/queries";
import { ChartLegend, TestDurationChart, testDurationLegend } from "#/components/app/charts";
import { DataTable, rowLink } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { MuteDialog } from "#/components/app/mute-dialog";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { testTitle } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { useAction } from "#/hooks/use-action";
import { count, ms } from "#/lib/format";

type HistoryRun = TestDetail["history"][number];

function rate(value: number): string {
  const percent = value * 100;
  return `${percent < 10 && percent > 0 ? percent.toFixed(1) : Math.round(percent)}%`;
}

/** Where a run of the test lives: its suite run, or a browser check's run. */
function RunLink({ org, project, test, run }: { org: string; project: string; test: TestDetail; run: HistoryRun }) {
  const className = `shrink-0 font-normal ${rowLink}`;
  if (run.suiteRunId && test.suiteId) {
    return (
      <Link
        to="/$org/$project/suites/$suiteId/runs/$runId"
        params={{ org, project, suiteId: test.suiteId, runId: run.suiteRunId }}
        search={{ test: test.id }}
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
        search={{ test: test.id }}
        className={className}
      >
        <Timestamp iso={run.createdAt} />
      </Link>
    );
  }
  return <Timestamp iso={run.createdAt} />;
}

/**
 * A test's history across runs: a suite's under its suite, a browser
 * check's under its check, each run linked where it lives.
 */
export function TestPage({ org, project, testId }: { org: string; project: string; testId: string }) {
  const { data: test } = useSuspenseQuery(testQuery(org, project, testId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const canMute = test.suiteId != null && projects.some((p) => p.id === test.projectId && p.can.includes("suites.run"));
  const [muting, setMuting] = useState(false);
  const mute = useAction(
    (input: { reason: string; days: number }) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute", {
          params: { path: { org, project, id: testId } },
          body: input,
        }),
      ),
    { success: "Test muted", invalidates: [keys.suites(org)], inline: true },
  );
  const unmute = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute", {
          params: { path: { org, project, id: testId } },
        }),
      ),
    { success: "Test unmuted", invalidates: [keys.suites(org)] },
  );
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
          test.suiteId && (
            <Link
              key="suite"
              to="/$org/$project/suites/$suiteId"
              params={{ org, project, suiteId: test.suiteId }}
              className="text-link hover:underline"
            >
              {test.suiteName ?? "Suite"}
            </Link>
          ),
          test.branch && <span key="branch">On {test.branch}</span>,
          ...test.tags,
        ]}
        actions={
          canMute &&
          (test.mute ? (
            <Button variant="outline" disabled={unmute.isPending} onClick={() => unmute.mutate(undefined)}>
              Unmute test
            </Button>
          ) : (
            <Button variant="outline" onClick={() => setMuting(true)}>
              Mute test
            </Button>
          ))
        }
      />
      {test.mute && (
        <InlineAlert
          tone="neutral"
          title={`Muted until ${new Date(test.mute.until).toLocaleDateString(undefined, { month: "short", day: "numeric" })}`}
        >
          {test.mute.by ? `${test.mute.by}: ${test.mute.reason}` : test.mute.reason} Its failures fail no run started
          while the mute lasts.
        </InlineAlert>
      )}
      <MuteDialog
        kind="test"
        open={muting}
        onOpenChange={setMuting}
        subject={testTitle(test.titlePath)}
        onMute={({ until, reason }) =>
          mute.mutateAsync({
            reason: reason ?? "",
            days: Math.round((Date.parse(until) - Date.now()) / 86_400_000),
          })
        }
      />
      <DetailLayout>
        <DetailMain>
          <Section id="stats">
            <StatStrip
              items={[
                {
                  label: "Runs",
                  value: count(test.stats.runs),
                  sub: test.branch ? `The most recent 50 on ${test.branch}` : "The most recent 50",
                },
                {
                  label: "Flake rate",
                  value: rate(test.stats.flakeRate),
                  tone: flaky ? "warn" : undefined,
                  sub: `${count(test.stats.flaky)} flaky`,
                },
                {
                  label: "Fail rate",
                  value: rate(test.stats.failRate),
                  tone: test.stats.failed > 0 ? "bad" : undefined,
                  sub: `${count(test.stats.failed)} failed, ${count(test.stats.transitions)} ${test.stats.transitions === 1 ? "change" : "changes"}`,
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
                      <RunLink org={org} project={project} test={test} run={run} />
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
