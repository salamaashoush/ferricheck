import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Activity, ArrowRight, Pencil, Zap } from "lucide-react";
import { z } from "zod";
import {
  checkQuery,
  checkRunsQuery,
  checkStatsQuery,
  checkTestsQuery,
  environmentsQuery,
  locationNamesQuery,
  tunnelQuery,
  visualComparisonsQuery,
  vitalsQuery,
} from "#/api/queries";
import type { Check, CheckTest } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { CheckMenu, useCheckActions } from "#/components/app/check-actions";
import { CheckHistory } from "#/components/app/check-history";
import {
  ChartLegend,
  LatencyChart,
  RunsChart,
  UptimeBars,
  VitalsChart,
  latencyLegend,
  runsLegend,
  vitalsLegend,
} from "#/components/app/charts";
import { checkTarget, schedule } from "#/components/app/check-columns";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, rowLink } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { RunsTable } from "#/components/app/runs-table";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { FLAKY_PERCENT, KindIcon, StatusBadge, StatusDot, TEXT, kindLabel } from "#/components/app/status";
import { testTitle } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { count, interval, ms, percent, when } from "#/lib/format";

const WINDOWS = ["24h", "7d", "30d", "90d"] as const;

export const Route = createFileRoute("/_app/$org/checks/$checkId/")({
  validateSearch: z.object({
    window: z.enum(WINDOWS).default("24h"),
    runs: z.enum(["all", "failures", "flaky"]).default("all"),
  }),
  loaderDeps: ({ search }) => ({ window: search.window }),
  loader: async ({ context, params, deps }) => {
    const [check] = await Promise.all([
      context.queryClient.ensureQueryData(checkQuery(params.org, params.checkId)),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
      context.queryClient.prefetchQuery(checkStatsQuery(params.org, params.checkId, deps.window)),
    ]);
    if (check.tunnelId) await context.queryClient.prefetchQuery(tunnelQuery(params.org, check.tunnelId));
    return { name: check.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.name ?? "Check"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: CheckDetail,
});

function AssertionList({ assertions }: { assertions: Schemas["Assertion"][] }) {
  if (assertions.length === 0) return null;
  return (
    <div>
      <div className="mb-1 type-label text-faint">Fails when any of these does not hold</div>
      <ul className="flex flex-col gap-1">
        {assertions.map((a, i) => (
          <li key={i} className="font-mono type-meta">
            {a.source.replaceAll("_", " ")} {a.property && <span className="text-muted-foreground">{a.property} </span>}
            {a.comparison.replaceAll("_", " ")} {a.target}
          </li>
        ))}
      </ul>
    </div>
  );
}

function Definition({ check }: { check: Check }) {
  switch (check.kind) {
    case "http":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Request",
                value: (
                  <span className="font-mono type-meta break-all">{`${check.config.method ?? "GET"} ${check.config.url}`}</span>
                ),
              },
              { label: "Timeout", value: ms(check.timeoutMs) },
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "tcp":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Address",
                value: <span className="font-mono type-meta">{`${check.config.host}:${check.config.port}`}</span>,
              },
              { label: "Timeout", value: ms(check.timeoutMs) },
              ...(check.config.send
                ? [
                    {
                      label: "Sends",
                      value: <span className="font-mono type-meta break-all">{check.config.send}</span>,
                    },
                  ]
                : []),
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "browser":
      return <CodeBlock code={check.config.script} language="typescript" label="Copy script" />;
    case "performance":
      return (
        <KeyValue
          columns={2}
          items={[
            { label: "Page", value: <span className="font-mono type-meta break-all">{check.config.url}</span> },
            { label: "Device", value: <span className="capitalize">{check.config.device ?? "desktop"}</span> },
            {
              label: "Budgets",
              value:
                (check.config.budgets ?? [])
                  .map((b) => `${b.metric.replace("_", " ").toUpperCase()} at most ${b.max}`)
                  .join(", ") || "None",
            },
          ]}
        />
      );
    case "dns":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Query",
                value: (
                  <span className="font-mono type-meta break-all">{`${check.config.recordType ?? "A"} ${check.config.name}`}</span>
                ),
              },
              {
                label: "Asks",
                value: check.config.nameserver ? (
                  <span className="font-mono type-meta">{check.config.nameserver}</span>
                ) : (
                  "The runner's resolver"
                ),
              },
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "ssl":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Server",
                value: (
                  <span className="font-mono type-meta">{`${check.config.host}:${check.config.port ?? 443}`}</span>
                ),
              },
              { label: "Verifies as", value: check.config.serverName ?? check.config.host },
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "accessibility": {
      const limits = check.config.maxViolations;
      const allowed = (["critical", "serious", "moderate", "minor"] as const)
        .filter((impact) => limits?.[impact] != null)
        .map((impact) => `${impact} at most ${limits?.[impact]}`)
        .join(", ");
      const quality = check.config.pageQuality;
      return (
        <KeyValue
          columns={2}
          items={[
            { label: "Page", value: <span className="font-mono type-meta break-all">{check.config.url}</span> },
            { label: "Device", value: check.config.device ?? "Desktop" },
            {
              label: "Standards",
              value: (check.config.tags ?? []).length > 0 ? (check.config.tags ?? []).join(", ") : "Every rule",
            },
            { label: "Violations allowed", value: allowed || "Any number" },
            ...((check.config.ignoreRules ?? []).length > 0
              ? [
                  {
                    label: "Ignores",
                    value: <span className="font-mono type-meta">{(check.config.ignoreRules ?? []).join(", ")}</span>,
                  },
                ]
              : []),
            ...(quality
              ? [
                  {
                    label: "Page quality",
                    value:
                      [
                        quality.seo != null && `SEO at least ${quality.seo}`,
                        quality.bestPractices != null && `best practices at least ${quality.bestPractices}`,
                      ]
                        .filter(Boolean)
                        .join(", ") || "Reported",
                  },
                ]
              : []),
          ]}
        />
      );
    }
    case "multistep":
      return (
        <ol className="flex flex-col gap-2">
          {check.config.steps.map((step, i) => (
            <li key={i} className="flex flex-col gap-0.5">
              <span>
                <span className="mr-2 text-faint tabular-nums">{i + 1}</span>
                {step.name}
              </span>
              <span className="pl-5 font-mono type-meta break-all text-muted-foreground">
                {`${step.method ?? "GET"} ${step.url}`}
                {(step.extract ?? []).length > 0 && `, sets ${(step.extract ?? []).map((e) => e.name).join(", ")}`}
              </span>
            </li>
          ))}
        </ol>
      );
    case "heartbeat":
      return check.pingUrl ? (
        <div className="flex flex-col gap-3">
          <p className="text-muted-foreground">
            Expected every {interval(check.config.periodSeconds)}, with {check.config.graceSeconds ?? 0} seconds grace.
            Ping this URL when your job succeeds, or <code className="font-mono type-meta">/fail</code> after it when it
            fails.
          </p>
          <CodeBlock code={`curl -fsS --retry 3 ${check.pingUrl}`} label="Copy command" />
        </div>
      ) : null;
  }
}

/** One entry per day for the last 90, so days without runs show as no data. */
function ninetyDays(series: Schemas["Point"][]) {
  const byDay = new Map(series.map((point) => [point.at.slice(0, 10), point.uptime]));
  const today = new Date();
  return Array.from({ length: 90 }, (_, i) => {
    const date = new Date(Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate() - 89 + i));
    const day = date.toISOString().slice(0, 10);
    return { day, uptime: byDay.get(day) ?? null };
  });
}

/** "Failing in 2 of 3 locations": where the status comes from, in words. */
function where(check: Check) {
  const bad = check.states.filter((s) => s.status === "failing" || s.status === "degraded").length;
  const total = check.kind === "heartbeat" ? 0 : check.locations.length;
  if (check.status === "failing" || check.status === "degraded") {
    const word = check.status === "failing" ? "Failing" : "Degraded";
    return total > 1 ? `${word} in ${bad || 1} of ${total} locations` : word;
  }
  return undefined;
}

function CheckDetail() {
  const { org, checkId } = Route.useParams();
  const { window, runs: runFilter } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: check } = useSuspenseQuery(checkQuery(org, checkId));
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const stats = useQuery(checkStatsQuery(org, checkId, window));
  const history = useQuery(checkStatsQuery(org, checkId, "90d"));
  const vitals = useQuery({ ...vitalsQuery(org, checkId, window), enabled: check.kind === "performance" });
  const runs = useInfiniteQuery(checkRunsQuery(org, checkId, runFilter));
  const tests = useQuery({ ...checkTestsQuery(org, checkId), enabled: check.kind === "browser" });
  const visual = useQuery({ ...visualComparisonsQuery(org, { check: checkId }), enabled: check.kind === "browser" });
  const unreviewed = visual.data?.summary.unreviewed ?? 0;
  const { runNow } = useCheckActions(org, check);
  const locationName = new Map(locations.map((l) => [l.id, l.name]));
  const environment = useQuery({ ...environmentsQuery(org), enabled: Boolean(check.environmentId) }).data?.find(
    (e) => e.id === check.environmentId,
  );
  const tunnel = useQuery({ ...tunnelQuery(org, check.tunnelId ?? ""), enabled: Boolean(check.tunnelId) }).data;
  const muted = check.mutedUntil && new Date(check.mutedUntil) > new Date();
  const daily = window === "30d" || window === "90d";
  const perLocation = new Map((stats.data?.locations ?? []).map((l) => [l.locationId, l]));
  const total = stats.data?.total;
  const days = ninetyDays(history.data?.series ?? []);

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={check.status} className="size-2.5" />}
        title={check.name}
        meta={[
          <StatusBadge key="status" status={check.enabled ? check.status : "paused"} label={where(check)} />,
          <>
            <KindIcon kind={check.kind} /> {kindLabel(check.kind)}
          </>,
          <span key="target" className="hidden truncate font-mono type-meta sm:inline">
            {checkTarget(check)}
          </span>,
          check.kind !== "heartbeat" && schedule(check),
          environment && (
            <span key="environment" className="font-mono type-meta">
              in {environment.name}
            </span>
          ),
          tunnel && (
            <Link
              key="tunnel"
              to="/$org/settings/tunnels/$tunnelId"
              params={{ org, tunnelId: tunnel.id }}
              className="hover:text-foreground"
            >
              through tunnel <span className="font-mono type-meta">{tunnel.name}</span>
            </Link>
          ),
          ...check.tags.map((tag) => (
            <span key={tag} className="rounded-sm border px-1 type-meta">
              {tag}
            </span>
          )),
        ]}
        actions={
          <>
            {check.kind !== "heartbeat" && (
              <Button variant="outline" onClick={() => runNow.mutate(undefined)} disabled={runNow.isPending}>
                <Zap /> Run now
              </Button>
            )}
            <Button variant="outline" asChild>
              <Link to="/$org/checks/$checkId/edit" params={{ org, checkId }}>
                <Pencil /> Edit
              </Link>
            </Button>
            <CheckMenu
              org={org}
              check={check}
              onDeleted={() => void navigate({ to: "/$org/checks", params: { org } })}
            />
          </>
        }
      />

      {(check.openIncident || muted || unreviewed > 0) && (
        <div className="mb-6 flex flex-col gap-2">
          {check.openIncident && (
            <InlineAlert
              tone="bad"
              title="Incident open"
              action={
                <Link
                  to="/$org/incidents/$incidentId"
                  params={{ org, incidentId: check.openIncident }}
                  className="inline-flex items-center gap-1 font-medium text-link"
                >
                  See what failed and who is on it <ArrowRight className="size-3.5" />
                </Link>
              }
            >
              {check.locations.length > 1 && where(check)}
            </InlineAlert>
          )}
          {unreviewed > 0 && (
            <InlineAlert
              tone="warn"
              title={`${unreviewed} ${unreviewed === 1 ? "screenshot changed" : "screenshots changed"}`}
              action={
                <Link
                  to="/$org/checks/$checkId/visual"
                  params={{ org, checkId }}
                  className="inline-flex items-center gap-1 font-medium text-link"
                >
                  Review screenshots <ArrowRight className="size-3.5" />
                </Link>
              }
            >
              Approve a change to make it the baseline, or reject it as a regression.
            </InlineAlert>
          )}
          {muted && (
            <InlineAlert tone="warn" title={`Alerts muted until ${when(check.mutedUntil)}`}>
              {check.muteReason ? `${check.muteReason}${check.mutedBy ? `, ${check.mutedBy}` : ""}. ` : ""}
              The check keeps running; nobody is notified.
            </InlineAlert>
          )}
        </div>
      )}

      <Section
        id="performance"
        title="Performance"
        actions={
          <SegmentedControl
            label="Time range"
            size="sm"
            value={window}
            onChange={(value) => navigate({ search: (prev) => ({ ...prev, window: value }), replace: true })}
            items={WINDOWS.map((w) => ({ value: w, label: w }))}
          />
        }
      >
        <StatStrip
          loading={stats.isPending}
          items={[
            {
              label: "Uptime",
              value: percent(total?.uptime),
              tone: total?.uptime != null && total.uptime < 99 ? "bad" : undefined,
              sub: total ? `${count(total.failures)} failed runs` : undefined,
            },
            { label: "p50", value: ms(total?.p50Ms), sub: `average ${ms(total?.avgMs)}` },
            {
              label: "p95",
              value: ms(total?.p95Ms),
              tone: check.degradedMs && total?.p95Ms && total.p95Ms > check.degradedMs ? "warn" : undefined,
              sub: check.degradedMs ? `degraded above ${ms(check.degradedMs)}` : `p99 ${ms(total?.p99Ms)}`,
            },
            {
              label: "Runs",
              value: total ? count(total.runs) : "—",
              sub: total ? `${count(total.degraded)} degraded` : undefined,
            },
            {
              label: "Flaky",
              value: percent(total?.flakeRate),
              tone: total?.flakeRate != null && total.flakeRate >= FLAKY_PERCENT ? "warn" : undefined,
              sub: total ? `${count(total.flaky)} passed only on a retry` : undefined,
            },
          ]}
        />
      </Section>

      <div className="mt-8 grid grid-cols-1 gap-x-6 gap-y-8 lg:grid-cols-2">
        <div>
          <Section id="latency" title="Response time" actions={<ChartLegend items={latencyLegend(check.degradedMs)} />}>
            <Panel className="px-2 pt-3 pb-1">
              {stats.data ? (
                <LatencyChart series={stats.data.series} daily={daily} budget={check.degradedMs} />
              ) : (
                <Skeleton className="h-52" />
              )}
            </Panel>
          </Section>
        </div>
        <div>
          <Section id="outcomes" title="Runs" actions={<ChartLegend items={runsLegend} />}>
            <Panel className="px-2 pt-3 pb-1">
              {stats.data ? (
                <RunsChart series={stats.data.series} daily={daily} className="h-52" />
              ) : (
                <Skeleton className="h-52" />
              )}
            </Panel>
          </Section>
        </div>
      </div>

      {check.kind === "performance" && (
        <Section id="vitals" title="Paint timings" actions={<ChartLegend items={vitalsLegend} />}>
          <Panel className="px-2 pt-3 pb-1">
            {vitals.data ? <VitalsChart points={vitals.data} /> : <Skeleton className="h-52" />}
          </Panel>
        </Section>
      )}

      <Section
        id="uptime"
        title="Uptime, 90 days"
        actions={
          history.data && (
            <span className="text-muted-foreground tabular-nums">{percent(history.data.total.uptime)}</span>
          )
        }
      >
        <Panel className="p-4">
          {history.data ? (
            <>
              <UptimeBars days={days} />
              <div className="mt-2 flex justify-between type-meta text-faint">
                <span>90 days ago</span>
                <span>Today</span>
              </div>
            </>
          ) : (
            <Skeleton className="h-8" />
          )}
        </Panel>
      </Section>

      <div className="mt-8 grid grid-cols-1 gap-x-6 gap-y-8 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        {check.kind !== "heartbeat" && (
          <Section id="locations" title="Locations">
            <DataTable
              label="Locations"
              rows={check.locations}
              rowKey={(id) => id}
              columns={locationColumns(check, locationName, perLocation)}
            />
          </Section>
        )}
        <div className={check.kind === "heartbeat" ? "lg:col-span-2" : undefined}>
          <Section
            id="definition"
            title="Definition"
            actions={
              <Link
                to="/$org/checks/$checkId/edit"
                params={{ org, checkId }}
                className="text-muted-foreground hover:text-foreground"
              >
                Edit
              </Link>
            }
          >
            <Panel className="p-4">
              <Definition check={check} />
            </Panel>
          </Section>
        </div>
      </div>

      {check.kind === "browser" && (tests.data?.length ?? 0) > 0 && (
        <Section
          id="tests"
          title="Tests"
          description="Each test in the script over the check's latest 50 runs. Flaky means it failed, then passed on a retry."
          actions={
            (visual.data?.summary.total ?? 0) > 0 && (
              <Button variant="outline" asChild>
                <Link to="/$org/checks/$checkId/visual" params={{ org, checkId }}>
                  Visual review
                </Link>
              </Button>
            )
          }
        >
          <DataTable<CheckTest>
            label="Tests"
            density="compact"
            rows={tests.data}
            rowKey={(test) => test.testId}
            columns={[
              { id: "latest", header: "Latest", width: "w-28", cell: (test) => <StatusBadge status={test.latest} /> },
              {
                id: "test",
                header: "Test",
                grow: true,
                cell: (test) => (
                  <Link
                    to="/$org/suites/tests/$testId"
                    params={{ org, testId: test.testId }}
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
        </Section>
      )}

      <Section id="history" title="History" description="Every saved definition, newest first.">
        <CheckHistory org={org} check={check} />
      </Section>

      <Section
        id="runs"
        title="Recent runs"
        actions={
          <SegmentedControl
            label="Runs"
            size="sm"
            value={runFilter}
            onChange={(value) => navigate({ search: (prev) => ({ ...prev, runs: value }), replace: true })}
            items={[
              { value: "all", label: "All" },
              { value: "failures", label: "Failures" },
              { value: "flaky", label: "Flaky" },
            ]}
          />
        }
      >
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
              title={
                runFilter === "failures" ? "No failed runs" : runFilter === "flaky" ? "No flaky runs" : "No runs yet"
              }
              description={
                runFilter === "failures"
                  ? "Every run in the history passed."
                  : runFilter === "flaky"
                    ? "No run has needed a retry to pass."
                    : check.kind === "heartbeat"
                      ? "A run is recorded each time the job pings, or misses its deadline."
                      : "The first run starts within one interval, or now with Run now."
              }
            />
          }
        />
      </Section>
    </Page>
  );
}

function locationColumns(
  check: Check,
  locationName: Map<string, string>,
  perLocation: Map<string, Schemas["LocationStats"]>,
) {
  const state = (id: string) => check.states.find((s) => s.locationId === id);
  return [
    {
      id: "location",
      header: "Location",
      cell: (id: string) => <span className="font-medium">{locationName.get(id) ?? "Unknown"}</span>,
    },
    { id: "status", header: "Status", cell: (id: string) => <StatusBadge status={state(id)?.status ?? "pending"} /> },
    {
      id: "uptime",
      header: "Uptime",
      align: "end" as const,
      cell: (id: string) => percent(perLocation.get(id)?.uptime),
    },
    {
      id: "p95",
      header: "p95",
      align: "end" as const,
      hideBelow: "sm" as const,
      cell: (id: string) => ms(perLocation.get(id)?.p95Ms),
    },
    {
      id: "last",
      header: "Last run",
      align: "end" as const,
      hideBelow: "md" as const,
      cell: (id: string) => {
        const s = state(id);
        return s ? (
          <Timestamp iso={s.lastRunAt} className="text-muted-foreground" />
        ) : (
          <span className="text-faint">Pending</span>
        );
      },
    },
  ];
}
