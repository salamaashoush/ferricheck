import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { queryOptions, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import {
  BellOff,
  Bell,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  Layers,
  ListChecks,
  MoreHorizontal,
} from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import { z } from "zod";
import { api, errorMessage, load, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, suiteQuery } from "#/api/queries";
import type { SuiteTestStat, SuiteTestsView } from "#/api/queries";
import { DataTable, TableNote, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { MuteDialog } from "#/components/app/mute-dialog";
import { Panel, Section } from "#/components/app/page";
import { StatusBadge, TEXT } from "#/components/app/status";
import { RecentOutcomesDots } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { TRIAGE_CATEGORY_META, parseIssueLink } from "#/components/app/triage";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Skeleton } from "#/components/ui/skeleton";
import { useAction } from "#/hooks/use-action";
import { count, ms } from "#/lib/format";
import { testTitle } from "#/lib/suites";

const VIEWS = ["flaky", "failing", "slowest", "all"] as const;
const WINDOWS = ["7", "14", "30", "90"] as const;
type DaysWindow = (typeof WINDOWS)[number];
const CLUSTER_WINDOWS = ["7", "14", "30"] as const;
type ClusterDaysWindow = (typeof CLUSTER_WINDOWS)[number];

function suiteClustersQuery(org: string, project: string, id: string, days: number, branch: string | undefined) {
  return queryOptions({
    queryKey: [...keys.org(org), "suites", project, id, "clusters", days, branch ?? null],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suites/{id}/clusters", {
          params: { path: { org, project, id }, query: { days, branch } },
        }),
      ),
  });
}

function suiteTestsWindowQuery(
  org: string,
  project: string,
  id: string,
  view: SuiteTestsView,
  days: number,
  branch: string | undefined,
) {
  return queryOptions({
    queryKey: [...keys.suites(org), "suite", id, "tests", view, days, branch ?? null],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests", {
          params: { path: { org, project, id }, query: { view, branch, days } },
        }),
      ),
  });
}

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/_detail/tests")({
  validateSearch: z.object({
    view: z.enum(VIEWS).optional(),
    days: z.enum(WINDOWS).optional(),
  }),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tests") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TestsTab,
});

function rate(value: number): string {
  if (value === 0) return "0%";
  const percent = value * 100;
  return `${percent < 10 ? percent.toFixed(1) : Math.round(percent)}%`;
}

const EMPTY: Record<SuiteTestsView, string> = {
  flaky: "No flaky tests",
  failing: "No failing tests",
  slowest: "No passing runs yet",
  all: "No runs yet",
};

function TestsTab() {
  const { org, project, suiteId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const view: SuiteTestsView = search.view ?? "flaky";
  const days: DaysWindow = search.days ?? "30";
  const { data: suite } = useSuspenseQuery(suiteQuery(org, project, suiteId));
  const tests = useQuery(suiteTestsWindowQuery(org, project, suiteId, view, Number(days), undefined));
  const canMute = suite.can.includes("suites.run");
  const [muting, setMuting] = useState<SuiteTestStat | null>(null);
  const on = suite.defaultBranch ? `on ${suite.defaultBranch}` : "on every branch";
  const mute = useAction(
    (input: { test: string; reason: string; days: number }) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute", {
          params: { path: { org, project, id: input.test } },
          body: { reason: input.reason, days: input.days },
        }),
      ),
    { success: "Test muted", invalidates: [keys.suites(org)], inline: true },
  );
  const unmute = useAction(
    (test: string) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute", {
          params: { path: { org, project, id: test } },
        }),
      ),
    { success: "Test unmuted", invalidates: [keys.suites(org)] },
  );

  const columns: Column<SuiteTestStat>[] = [
    {
      id: "test",
      header: "Test",
      grow: true,
      cell: (test) => (
        <Link
          to="/$org/$project/suites/$suiteId/tests/$testId"
          params={{ org, project, suiteId, testId: test.testId }}
          className={`block truncate ${rowLink}`}
        >
          {testTitle(test.titlePath)}
        </Link>
      ),
    },
    {
      id: "file",
      header: "File",
      width: "w-64 max-w-64",
      hideBelow: "xl",
      cell: (test) => (
        <Truncate className="font-mono type-meta text-muted-foreground">
          {test.line ? `${test.file}:${test.line}` : test.file}
        </Truncate>
      ),
    },
    {
      id: "mute",
      header: "Mute",
      width: "w-36",
      hideBelow: "md",
      cell: (test) =>
        test.mute && (
          <span className="inline-flex items-baseline gap-1.5">
            <StatusBadge status="muted" />
            <span className="type-meta text-faint">
              until <Timestamp iso={test.mute.until} absolute />
            </span>
          </span>
        ),
    },
    { id: "runs", header: "Runs", align: "end", hideBelow: "sm", cell: (test) => count(test.runs) },
    {
      id: "recent",
      header: "Recent",
      width: "w-36",
      hideBelow: "md",
      cell: (test) => <RecentOutcomesDots outcomes={test.recentOutcomes} />,
    },
    {
      id: "failRate",
      header: "Failed",
      align: "end",
      cell: (test) => <span className={test.failed > 0 ? TEXT.bad : undefined}>{rate(test.failRate)}</span>,
    },
    {
      id: "flakeRate",
      header: "Flaky",
      align: "end",
      cell: (test) => <span className={test.flaky > 0 ? TEXT.warn : undefined}>{rate(test.flakeRate)}</span>,
    },
    {
      id: "transitions",
      header: "Changes",
      align: "end",
      hideBelow: "lg",
      cell: (test) => (test.transitions > 0 ? count(test.transitions) : null),
    },
    { id: "p50", header: "Median", align: "end", hideBelow: "sm", cell: (test) => ms(test.p50Ms) },
    { id: "p95", header: "p95", align: "end", hideBelow: "lg", cell: (test) => ms(test.p95Ms) },
    ...(canMute
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-10",
            cell: (test: SuiteTestStat) => (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Actions for ${testTitle(test.titlePath)}`}
                    className={aboveRowLink}
                  >
                    <MoreHorizontal />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  {test.mute ? (
                    <DropdownMenuItem onSelect={() => unmute.mutate(test.testId)}>
                      <Bell /> Unmute test
                    </DropdownMenuItem>
                  ) : (
                    <DropdownMenuItem onSelect={() => setMuting(test)}>
                      <BellOff /> Mute test…
                    </DropdownMenuItem>
                  )}
                </DropdownMenuContent>
              </DropdownMenu>
            ),
          } satisfies Column<SuiteTestStat>,
        ]
      : []),
  ];

  return (
    <>
      <PanelToolbar description={`How each test has gone ${on} over ${days} days.`}>
        <div className="flex flex-wrap items-center gap-2">
          <SegmentedControl
            label="Tests"
            size="sm"
            value={view}
            onChange={(next) =>
              void navigate({
                search: (prev) => ({ ...prev, view: next === "flaky" ? undefined : next }),
                replace: true,
              })
            }
            items={[
              { value: "flaky", label: "Flaky", tone: "warn" },
              { value: "failing", label: "Failing", tone: "bad" },
              { value: "slowest", label: "Slowest" },
              { value: "all", label: "All" },
            ]}
          />
          <SegmentedControl
            label="Timeframe"
            size="sm"
            value={days}
            onChange={(next) =>
              void navigate({
                search: (prev) => ({ ...prev, days: next === "30" ? undefined : next }),
                replace: true,
              })
            }
            items={[
              { value: "7", label: "7d" },
              { value: "14", label: "14d" },
              { value: "30", label: "30d" },
              { value: "90", label: "90d" },
            ]}
          />
        </div>
      </PanelToolbar>
      <DataTable
        label="Tests"
        rows={tests.data?.items}
        rowKey={(test) => test.testId}
        loading={tests.isPending}
        error={tests.error}
        onRetry={() => void tests.refetch()}
        columns={columns}
        skeletonRows={6}
        empty={
          <EmptyState
            variant="inline"
            icon={ListChecks}
            title={EMPTY[view]}
            description={`${EMPTY[view]} ${on} in ${days} days.`}
          />
        }
        footer={
          !canMute &&
          (tests.data?.items.length ?? 0) > 0 && (
            <TableNote>Only project members who can run suites mute tests.</TableNote>
          )
        }
      />
      <FailureClustersSection org={org} project={project} suiteId={suiteId} branch={suite.defaultBranch ?? undefined} />
      <MuteDialog
        kind="test"
        open={muting !== null}
        onOpenChange={(open) => !open && setMuting(null)}
        subject={muting ? testTitle(muting.titlePath) : "test"}
        onMute={({ until, reason }) =>
          mute.mutateAsync({
            test: muting?.testId ?? "",
            reason: reason ?? "",
            days: Math.round((Date.parse(until) - Date.now()) / 86_400_000),
          })
        }
      />
    </>
  );
}

function FailureClustersSection({
  org,
  project,
  suiteId,
  branch,
}: {
  org: string;
  project: string;
  suiteId: string;
  branch: string | undefined;
}) {
  const [clusterDays, setClusterDays] = useState<ClusterDaysWindow>("14");
  const [expanded, setExpanded] = useState(true);
  const clusters = useQuery(suiteClustersQuery(org, project, suiteId, Number(clusterDays), branch));
  const items = clusters.data?.clusters ?? [];

  return (
    <Section
      id="failure-clusters"
      title={
        <span className="inline-flex items-center gap-2">
          <button
            type="button"
            aria-expanded={expanded}
            aria-controls="failure-clusters-body"
            onClick={() => setExpanded((open) => !open)}
            className="inline-flex items-center gap-1.5 rounded-sm text-left hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
          >
            {expanded ? (
              <ChevronDown className="size-4 shrink-0 text-muted-foreground" aria-hidden />
            ) : (
              <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden />
            )}
            <span>Failure clusters</span>
          </button>
          {clusters.data && items.length > 0 && (
            <Badge variant="secondary" className="font-mono text-xs tabular-nums">
              {count(items.length)}
            </Badge>
          )}
        </span>
      }
      description="Recurring errors grouped by normalized failure fingerprint across recent suite runs."
      actions={
        <SegmentedControl
          label="Failure clusters timeframe"
          size="sm"
          value={clusterDays}
          onChange={setClusterDays}
          items={[
            { value: "7", label: "7d" },
            { value: "14", label: "14d" },
            { value: "30", label: "30d" },
          ]}
        />
      }
    >
      {expanded && (
        <div id="failure-clusters-body">
          {clusters.isPending ? (
            <Panel className="divide-y" aria-busy="true" aria-label="Loading failure clusters">
              {Array.from({ length: 3 }, (_, index) => (
                <div key={index} className="flex flex-col gap-2.5 p-4">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <Skeleton className="h-5 w-24" />
                      <Skeleton className="h-5 w-20" />
                      <Skeleton className="h-5 w-16" />
                    </div>
                    <Skeleton className="h-4 w-36" />
                  </div>
                  <Skeleton className="h-12 w-full rounded-md" />
                </div>
              ))}
            </Panel>
          ) : clusters.error ? (
            <InlineAlert
              tone="bad"
              title="Could not load failure clusters"
              action={
                <Button variant="outline" size="sm" onClick={() => void clusters.refetch()}>
                  Retry
                </Button>
              }
            >
              {errorMessage(clusters.error)}
            </InlineAlert>
          ) : items.length === 0 ? (
            <Panel>
              <EmptyState
                variant="inline"
                icon={Layers}
                title="No recurring failure clusters"
                description={`No recurring failure clusters in the last ${clusterDays} days.`}
              />
            </Panel>
          ) : (
            <Panel className="divide-y">
              {items.map((cluster) => (
                <FailureClusterRow key={cluster.fingerprint} cluster={cluster} />
              ))}
            </Panel>
          )}
        </div>
      )}
    </Section>
  );
}

function FailureClusterRow({ cluster }: { cluster: Schemas["FailureCluster"] }) {
  const triageMeta = cluster.triageCategory ? TRIAGE_CATEGORY_META[cluster.triageCategory] : null;
  const TriageIcon = triageMeta?.icon;
  const trimmedUrl = cluster.issueUrl?.trim() ?? "";
  const parsedIssue = trimmedUrl ? parseIssueLink(trimmedUrl) : null;
  const shortFingerprint = cluster.fingerprint.slice(0, 8);

  return (
    <div className="flex flex-col gap-2.5 p-4">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="outline" className="border-bad/30 bg-bad-subtle font-mono text-bad-foreground tabular-nums">
            {count(cluster.occurrences)} {cluster.occurrences === 1 ? "occurrence" : "occurrences"}
          </Badge>
          <span className="type-meta text-muted-foreground tabular-nums">
            {count(cluster.affectedTests)} {cluster.affectedTests === 1 ? "test" : "tests"} affected
          </span>
          <Badge
            variant="secondary"
            title={`Fingerprint: ${cluster.fingerprint}`}
            className="font-mono text-[11px] text-muted-foreground"
          >
            {shortFingerprint}
          </Badge>
          {triageMeta && TriageIcon && (
            <span
              className={cn(
                "inline-flex items-center gap-1 rounded-sm border px-2 py-0.5 text-xs leading-tight font-medium whitespace-nowrap",
                triageMeta.badgeClass,
              )}
            >
              <TriageIcon className="size-3.5 shrink-0" aria-hidden />
              {triageMeta.label}
            </span>
          )}
          {parsedIssue && (
            <a
              href={trimmedUrl}
              target="_blank"
              rel="noopener noreferrer"
              title={trimmedUrl}
              className="inline-flex items-center gap-1 rounded-sm border border-border bg-card px-2 py-0.5 font-mono text-xs leading-tight text-link whitespace-nowrap hover:bg-muted hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            >
              {parsedIssue.label}
              <ExternalLink className="size-2.5 shrink-0" aria-hidden />
            </a>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 type-meta text-faint">
          <span>
            First seen <Timestamp iso={cluster.firstSeenAt} />
          </span>
          <span aria-hidden>·</span>
          <span>
            Last seen <Timestamp iso={cluster.lastSeenAt} />
          </span>
        </div>
      </div>
      <pre className="max-h-40 overflow-x-auto overflow-y-auto rounded-md border bg-sunken/60 px-3 py-2 font-mono text-xs leading-relaxed break-words whitespace-pre-wrap text-foreground">
        {cluster.sampleError}
      </pre>
    </div>
  );
}
