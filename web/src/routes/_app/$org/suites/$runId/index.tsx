import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight, ArrowUpRight, ListChecks } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, orgQuery, suiteRunQuery, suiteTestsQuery } from "#/api/queries";
import type { SuiteAttempt, SuiteRun, SuiteTest } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot, TEXT, toneOf } from "#/components/app/status";
import { Attempts, SuiteDuration, SuiteProgress, suiteRunName, testTitle } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { FilterBar } from "#/components/app/filter-bar";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { useAction } from "#/hooks/use-action";
import { count, ms } from "#/lib/format";

const FILTERS = ["failed", "flaky", "slow", "all"] as const;
type Filter = (typeof FILTERS)[number];

export const Route = createFileRoute("/_app/$org/suites/$runId/")({
  validateSearch: z.object({
    filter: z.enum(FILTERS).optional(),
    test: z.string().optional(),
  }),
  loader: async ({ context, params }) => {
    const [run] = await Promise.all([
      context.queryClient.ensureQueryData(suiteRunQuery(params.org, params.runId)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]);
    return { name: suiteRunName(run) };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.name ?? "Suite run"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: SuiteRunDetail,
});

const MODE: Record<string, string> = { test: "Specs", bdd: "Features" };

function verdictAlert(run: SuiteRun) {
  const { failed, flaky } = run.counts;
  switch (run.status) {
    case "failed":
      return (
        <InlineAlert
          tone="bad"
          title={failed > 0 ? `${count(failed)} ${failed === 1 ? "test" : "tests"} failed` : "Failed"}
        >
          {run.reason}
        </InlineAlert>
      );
    case "not_judged":
      return (
        <InlineAlert tone="neutral" title="Not judged: the platform could not run every test">
          {run.reason}
        </InlineAlert>
      );
    case "cancelled":
      return (
        <InlineAlert tone="neutral" title="Cancelled">
          {run.reason}
        </InlineAlert>
      );
    case "passed":
      return flaky > 0 ? (
        <InlineAlert tone="warn" title={`Passed, with ${count(flaky)} flaky ${flaky === 1 ? "test" : "tests"}`}>
          They failed first and passed on a retry.
        </InlineAlert>
      ) : null;
    default:
      return run.reason ? <InlineAlert tone="info" title={run.reason} /> : null;
  }
}

/** Where the run's screenshots stand, with the way to their review. */
function ScreenshotsAlert({ org, runId, visual }: { org: string; runId: string; visual: Schemas["VisualSummary"] }) {
  const outstanding = visual.unreviewed + visual.missing;
  const link = (
    <Link
      to="/$org/suites/$runId/visual"
      params={{ org, runId }}
      className="inline-flex items-center gap-1 font-medium text-link"
    >
      {outstanding > 0 ? "Review screenshots" : "Open visual review"} <ArrowRight className="size-3.5" />
    </Link>
  );
  if (outstanding > 0)
    return (
      <InlineAlert
        tone={visual.missing > 0 ? "bad" : "warn"}
        title={`${count(outstanding)} ${outstanding === 1 ? "screenshot needs" : "screenshots need"} review`}
        action={link}
      >
        {[
          visual.changed > 0 && `${count(visual.changed)} changed`,
          visual.new > 0 && `${count(visual.new)} new`,
          visual.missing > 0 && `${count(visual.missing)} not taken`,
        ]
          .filter(Boolean)
          .join(", ")}
      </InlineAlert>
    );
  if (visual.rejected > 0)
    return (
      <InlineAlert
        tone="bad"
        title={`${count(visual.rejected)} screenshot ${visual.rejected === 1 ? "change was" : "changes were"} rejected`}
        action={link}
      />
    );
  const changes = visual.changed + visual.new;
  return (
    <InlineAlert
      tone="ok"
      title={
        changes > 0
          ? changes === 1
            ? "The screenshot change is approved"
            : `All ${count(changes)} screenshot changes are approved`
          : visual.total === 1
            ? "The screenshot matches its baseline"
            : `All ${count(visual.total)} screenshots match their baselines`
      }
      action={link}
    />
  );
}

function shown(tests: SuiteTest[], filter: Filter): SuiteTest[] {
  switch (filter) {
    case "failed":
      return tests.filter((test) => test.outcome === "failed");
    case "flaky":
      return tests.filter((test) => test.outcome === "flaky");
    case "slow":
      return [...tests].sort((a, b) => (b.durationMs ?? -1) - (a.durationMs ?? -1));
    case "all":
      return tests;
  }
}

function SuiteRunDetail() {
  const { org, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const queryClient = useQueryClient();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, runId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const tests = useQuery(suiteTestsQuery(org, runId));
  const filter: Filter = search.filter ?? (run.counts.failed > 0 ? "failed" : run.counts.flaky > 0 ? "flaky" : "all");
  const rows = tests.data ? shown(tests.data, filter) : undefined;
  const selected = tests.data?.find((test) => test.testId === search.test);
  const running = run.status === "running";
  const cancel = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/suite-runs/{id}/cancel", { params: { path: { org, id: runId } } })),
    {
      success: "Suite run cancelled",
      invalidates: [keys.suites(org)],
      onSuccess: () => void queryClient.invalidateQueries({ queryKey: suiteRunQuery(org, runId).queryKey }),
    },
  );
  const artifactUrl = (attempt: SuiteAttempt, name: string) =>
    `/api/v1/orgs/${org}/suite-runs/${runId}/results/${attempt.resultId}/artifacts/${name}`;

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
      width: "w-96 max-w-96",
      cell: (test) =>
        test.error && test.outcome !== "passed" && test.outcome !== "flaky" ? (
          <Truncate className={TEXT.bad}>{test.error.split("\n")[0]}</Truncate>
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
      hideBelow: "sm",
      cell: (test) => (test.attempts.length > 1 ? count(test.attempts.length) : null),
    },
    { id: "duration", header: "Duration", align: "end", cell: (test) => ms(test.durationMs) },
  ];

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={run.status} className="size-2.5" />}
        title={suiteRunName(run)}
        badge={<StatusBadge status={run.status} />}
        meta={[
          run.project,
          run.ci.commit && <span className="font-mono type-meta">{run.ci.commit.slice(0, 7)}</span>,
          MODE[run.mode],
          <span key="when">
            Started <Timestamp iso={run.createdAt} />
          </span>,
          <SuiteDuration key="duration" run={run} />,
        ]}
        actions={
          running &&
          organization.role !== "viewer" && (
            <ConfirmDialog
              title="Cancel this suite run?"
              description="No more tests are handed out, and the workers running some stop at once. The run ends without a verdict."
              action="Cancel run"
              onConfirm={() => cancel.mutate(undefined)}
            >
              <Button variant="outline" disabled={cancel.isPending}>
                Cancel run
              </Button>
            </ConfirmDialog>
          )
        }
      />
      <DetailLayout>
        <DetailMain>
          <Section id="progress">
            <div className="flex flex-col gap-3">
              {verdictAlert(run)}
              {run.visual && <ScreenshotsAlert org={org} runId={runId} visual={run.visual} />}
              <SuiteProgress counts={run.counts} />
              <StatStrip
                items={[
                  { label: "Passed", value: count(run.counts.passed), sub: `of ${count(run.counts.total)} tests` },
                  {
                    label: "Failed",
                    value: count(run.counts.failed),
                    tone: run.counts.failed > 0 ? "bad" : undefined,
                  },
                  {
                    label: "Flaky",
                    value: count(run.counts.flaky),
                    tone: run.counts.flaky > 0 ? "warn" : undefined,
                    sub: "Failed, then passed on a retry",
                  },
                  {
                    label: running ? "Pending" : "Skipped",
                    value: count(running ? run.counts.pending : run.counts.skipped),
                  },
                ]}
              />
            </div>
          </Section>
          <Section id="tests" title="Tests">
            <FilterBar>
              <SegmentedControl
                label="Tests"
                value={filter}
                onChange={(next) => navigate({ search: (previous) => ({ ...previous, filter: next }), replace: true })}
                items={[
                  { value: "failed", label: "Failed", tone: "bad", count: run.counts.failed },
                  { value: "flaky", label: "Flaky", tone: "warn", count: run.counts.flaky },
                  { value: "slow", label: "Slowest" },
                  { value: "all", label: "All", count: run.counts.total },
                ]}
              />
            </FilterBar>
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
          </Section>
          <Section id="units" title="Units" description="Groups of tests, each handed to one worker as it frees up.">
            <DataTable
              label="Units"
              density="compact"
              rows={run.units}
              rowKey={(unit) => unit.id}
              columns={[
                {
                  id: "ordinal",
                  header: "Unit",
                  width: "w-16",
                  cell: (unit) => <span className="tabular-nums">{unit.ordinal}</span>,
                },
                { id: "status", header: "Status", width: "w-28", cell: (unit) => <StatusBadge status={unit.status} /> },
                {
                  id: "error",
                  header: "Note",
                  grow: true,
                  cell: (unit) => (
                    <span className="truncate text-muted-foreground" title={unit.error ?? undefined}>
                      {unit.error ?? (unit.delivery > 1 ? `Delivery ${unit.delivery}, after a lost worker` : null)}
                    </span>
                  ),
                },
                {
                  id: "runner",
                  header: "Worker",
                  hideBelow: "md",
                  cell: (unit) => <span className="text-muted-foreground">{unit.runner}</span>,
                },
                { id: "tests", header: "Tests", align: "end", cell: (unit) => count(unit.tests) },
                {
                  id: "duration",
                  header: "Duration",
                  align: "end",
                  hideBelow: "sm",
                  cell: (unit) =>
                    unit.startedAt ? (
                      <SuiteDuration
                        run={{ createdAt: unit.startedAt, startedAt: unit.startedAt, finishedAt: unit.finishedAt }}
                      />
                    ) : null,
                },
              ]}
            />
          </Section>
        </DetailMain>
        <DetailRail>
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  { label: "Project", value: run.project },
                  ...(run.environment ? [{ label: "Environment", value: run.environment }] : []),
                  { label: "Pool", value: run.location },
                  { label: "Runs", value: `${MODE[run.mode]} with ferridriver ${run.mode}` },
                  ...(run.ci.repository ? [{ label: "Repository", value: run.ci.repository }] : []),
                  ...(run.ci.branch ? [{ label: "Branch", value: run.ci.branch }] : []),
                  ...(run.ci.commit
                    ? [
                        {
                          label: "Commit",
                          value: <span className="font-mono type-meta break-all">{run.ci.commit}</span>,
                        },
                      ]
                    : []),
                  ...(run.ci.buildId
                    ? [
                        {
                          label: "CI build",
                          value: run.ci.url ? (
                            <a href={run.ci.url} target="_blank" rel="noreferrer" className="text-link hover:underline">
                              {[run.ci.provider, run.ci.buildId].filter(Boolean).join(" ")}
                              {(run.ci.attempt ?? 1) > 1 ? `, attempt ${run.ci.attempt}` : ""}
                              <ArrowUpRight className="ml-0.5 inline size-3.5" />
                            </a>
                          ) : (
                            [run.ci.provider, run.ci.buildId].filter(Boolean).join(" ")
                          ),
                        },
                      ]
                    : []),
                  ...(run.createdBy ? [{ label: "Started by", value: run.createdBy }] : []),
                  { label: "Created", value: <Timestamp iso={run.createdAt} absolute /> },
                  ...(run.finishedAt
                    ? [{ label: "Finished", value: <Timestamp iso={run.finishedAt} absolute /> }]
                    : []),
                  {
                    label: "Settings",
                    value: [
                      `${run.workers} ${run.workers === 1 ? "worker" : "workers"} per unit`,
                      run.retries != null && `${run.retries} ${run.retries === 1 ? "retry" : "retries"}`,
                      run.maxFailures != null && `stops after ${run.maxFailures} failures`,
                      run.browser,
                    ]
                      .filter(Boolean)
                      .join(", "),
                  },
                  ...(run.labels.length > 0 ? [{ label: "Labels", value: run.labels.join(", ") }] : []),
                  { label: "Source", value: <span className="break-all">{run.source}</span> },
                  { label: "Run ID", value: <span className="font-mono type-meta break-all">{run.id}</span> },
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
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
                  <Link to="/$org/suites/tests/$testId" params={{ org, testId: selected.testId }}>
                    History across runs
                  </Link>
                </Button>
              </div>
            </>
          )}
        </SheetContent>
      </Sheet>
    </Page>
  );
}
