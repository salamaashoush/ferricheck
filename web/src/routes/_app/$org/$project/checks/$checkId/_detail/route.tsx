import { Link, Outlet, createFileRoute, stripSearchParams, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { ArrowRight, MapPin, Pause, Pencil, Play, Zap } from "lucide-react";
import { z } from "zod";
import {
  checkAccessibilityTrendsQuery,
  checkMetricsQuery,
  checkQuery,
  checkStatsQuery,
  checkTestsQuery,
  checkTimingsQuery,
  environmentsQuery,
  locationNamesQuery,
  tunnelQuery,
  visualComparisonsQuery,
  vitalsQuery,
} from "#/api/queries";
import type { Check } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { CheckMenu, useCheckActions } from "#/components/app/check-actions";
import { useRights } from "#/hooks/use-rights";
import {
  AccessibilityTrendsChart,
  ChartLegend,
  CustomMetricsChart,
  HttpTimingsChart,
  LatencyChart,
  RunsChart,
  UptimeBars,
  VitalsChart,
  httpTimingsLegend,
  latencyLegend,
  runsLegend,
} from "#/components/app/charts";
import { ChangeEventMarkerStrip, useWindowChangeEvents } from "#/components/app/charts/change-events-markers";
import { bucketChangeEvents, changeEventWindowBounds } from "#/components/app/charts/change-events-overlay";
import { checkTarget, schedule } from "#/components/app/check-columns";
import { DetailTabs } from "#/components/app/detail-tabs";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { CoveringSloPills } from "#/components/app/slos";
import { StatStrip } from "#/components/app/stat";
import { FLAKY_PERCENT, KindIcon, StatusBadge, StatusDot, kindLabel } from "#/components/app/status";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { count, ms, percent, when } from "#/lib/format";

const WINDOWS = ["24h", "7d", "30d", "90d"] as const;
const SHARED = ["window", "location"] as const;

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail")({
  validateSearch: z.object({
    window: z.enum(WINDOWS).default("24h"),
    location: z.string().optional(),
  }),
  search: { middlewares: [stripSearchParams({ window: "24h" })] },
  loaderDeps: ({ search }) => ({
    window: search.window,
    location: search.location,
  }),
  // ensureQueryData answers from the cache, so the loader re-running on every
  // tab switch never refetches what the header and summary already show.
  loader: async ({ context, params, deps }) => {
    const queries = context.queryClient;
    const [check] = await Promise.all([
      queries.ensureQueryData(checkQuery(params.org, params.project, params.checkId)),
      queries.ensureQueryData(locationNamesQuery(params.org)),
      queries
        .ensureQueryData(checkStatsQuery(params.org, params.project, params.checkId, deps.window, deps.location))
        .catch(() => undefined),
    ]);
    if (check.tunnelId)
      await queries.ensureQueryData(tunnelQuery(params.org, params.project, check.tunnelId)).catch(() => undefined);
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: CheckDetail,
});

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
  const { org, project, checkId } = Route.useParams();
  const { window, location } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: check } = useSuspenseQuery(checkQuery(org, project, checkId));
  const { data: locationNames } = useSuspenseQuery(locationNamesQuery(org));
  const stats = useQuery(checkStatsQuery(org, project, checkId, window, location));
  const history = useQuery(checkStatsQuery(org, project, checkId, "90d", location));
  const vitals = useQuery({
    ...vitalsQuery(org, project, checkId, window),
    enabled: check.kind === "performance",
  });
  const a11yTrends = useQuery({
    ...checkAccessibilityTrendsQuery(org, project, checkId, window, location),
    enabled: check.kind === "accessibility",
  });
  const timings = useQuery({
    ...checkTimingsQuery(org, project, checkId, window, location),
    enabled: check.kind === "http",
  });
  const customMetrics = useQuery({
    ...checkMetricsQuery(org, project, checkId, window),
    enabled: check.kind === "browser",
  });
  const metricBudgets = check.kind === "browser" ? (check.config.metricBudgets ?? []) : [];
  const showCustomMetrics =
    check.kind === "browser" && ((customMetrics.data?.length ?? 0) > 0 || metricBudgets.length > 0);
  const tests = useQuery({
    ...checkTestsQuery(org, project, checkId),
    enabled: check.kind === "browser",
  });
  const visual = useQuery({
    ...visualComparisonsQuery(org, project, { check: checkId }),
    enabled: check.kind === "browser",
  });
  const unreviewed = visual.data?.summary.unreviewed ?? 0;
  const { runNow, toggle } = useCheckActions(org, check);
  const can = useRights(org);
  const environment = useQuery({
    ...environmentsQuery(org, project),
    enabled: Boolean(check.environmentId),
  }).data?.find((e) => e.id === check.environmentId);
  const tunnel = useQuery({
    ...tunnelQuery(org, project, check.tunnelId ?? ""),
    enabled: Boolean(check.tunnelId),
  }).data;
  const muted = check.mutedUntil && new Date(check.mutedUntil) > new Date();
  const daily = window === "30d" || window === "90d";
  const total = stats.data?.total;
  const days = ninetyDays(history.data?.series ?? []);
  const locationById = new Map(locationNames.map((l) => [l.id, l.name]));
  const locationOptions = Array.from(
    new Set([...check.locations, ...(stats.data?.locations.map((l) => l.locationId) ?? [])]),
  );
  const showLocationFilter = check.kind !== "heartbeat" && locationOptions.length > 1;
  const filteredVitals =
    vitals.data && location ? vitals.data.filter((point) => point.locationId === location) : vitals.data;
  const series = stats.data?.series;
  const hasSeries = Boolean(series && series.length > 0);
  const changeBounds = useMemo(() => (series && series.length > 0 ? changeEventWindowBounds(series) : null), [series]);
  const changeEvents = useWindowChangeEvents({
    org,
    project,
    sinceIso: changeBounds?.sinceIso,
    untilIso: changeBounds?.untilIso,
    enabled: hasSeries && Boolean(changeBounds),
  });
  const changesInWindow = useMemo(
    () => (series && changeEvents.data ? bucketChangeEvents(series, changeEvents.data).inWindow : []),
    [series, changeEvents.data],
  );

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
            <Link
              key="environment"
              to="/$org/$project/variables"
              params={{ org, project }}
              search={{ environment: environment.name }}
              className="hover:text-foreground"
            >
              in <span className="font-mono type-meta">{environment.name}</span>
            </Link>
          ),
          tunnel && (
            <Link
              key="tunnel"
              to="/$org/$project/tunnels/$tunnelId"
              params={{ org, project: tunnel.projectSlug, tunnelId: tunnel.id }}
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
            {check.kind !== "heartbeat" && can.project(check.projectId, "checks.run") && (
              <Button variant="outline" onClick={() => runNow.mutate(undefined)} disabled={runNow.isPending}>
                <Zap /> Run now
              </Button>
            )}
            {can.project(check.projectId, "checks.edit") && (
              <Button variant="outline" onClick={() => toggle.mutate(undefined)} disabled={toggle.isPending}>
                {check.enabled ? <Pause /> : <Play />}
                {check.enabled ? "Pause" : "Resume"}
              </Button>
            )}
            {can.project(check.projectId, "checks.edit") && (
              <Button variant="outline" asChild>
                <Link to="/$org/$project/checks/$checkId/edit" params={{ org, project, checkId }}>
                  <Pencil /> Edit
                </Link>
              </Button>
            )}
            <CheckMenu
              org={org}
              check={check}
              onDeleted={() =>
                void navigate({
                  to: "/$org/$project/checks",
                  params: { org, project },
                })
              }
              onMoved={(to) =>
                void navigate({
                  to: "/$org/$project/checks/$checkId",
                  params: { org, project: to, checkId },
                })
              }
            />
          </>
        }
      />

      <CoveringSloPills org={org} project={project} checkId={checkId} className="mb-4" />

      {(check.openIncident || muted || unreviewed > 0) && (
        <div className="mb-6 flex flex-col gap-2">
          {check.openIncident && (
            <InlineAlert
              tone="bad"
              title="Incident open"
              action={
                <Link
                  to="/$org/$project/incidents/$incidentId"
                  params={{ org, project, incidentId: check.openIncident }}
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
                  to="/$org/$project/checks/$checkId/visual"
                  params={{ org, project, checkId }}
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
          <div className="flex flex-wrap items-center gap-2">
            {showLocationFilter && (
              <Select
                value={location ?? "all"}
                onValueChange={(value) =>
                  void navigate({
                    search: (prev) => ({
                      ...prev,
                      location: value === "all" ? undefined : value,
                    }),
                    replace: true,
                  })
                }
              >
                <SelectTrigger size="sm" aria-label="Filter by location" className="min-w-36">
                  <MapPin className="size-3.5 text-muted-foreground" />
                  <SelectValue placeholder="All locations" />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">All locations</SelectItem>
                  {locationOptions.map((id) => (
                    <SelectItem key={id} value={id}>
                      {locationById.get(id) ?? "Unknown"}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
            <SegmentedControl
              label="Time range"
              size="sm"
              value={window}
              onChange={(value) =>
                navigate({
                  search: (prev) => ({ ...prev, window: value }),
                  replace: true,
                })
              }
              items={WINDOWS.map((w) => ({ value: w, label: w }))}
            />
          </div>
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
            {
              label: "p50",
              value: ms(total?.p50Ms),
              sub: `average ${ms(total?.avgMs)}`,
            },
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

      <div className="mt-6 grid grid-cols-1 gap-x-6 gap-y-6 lg:grid-cols-2">
        <div>
          <Section
            id="latency"
            title="Response time"
            actions={<ChartLegend items={latencyLegend(check.degradedMs, changesInWindow.length)} />}
          >
            <Panel className="px-2 pt-3 pb-1">
              {stats.data ? (
                <LatencyChart
                  series={stats.data.series}
                  daily={daily}
                  budget={check.degradedMs}
                  changeEvents={changeEvents.data}
                  showChangeStrip={false}
                  className="h-44"
                />
              ) : (
                <Skeleton className="h-44" />
              )}
            </Panel>
          </Section>
        </div>
        <div>
          <Section id="outcomes" title="Runs" actions={<ChartLegend items={runsLegend(changesInWindow.length)} />}>
            <Panel className="px-2 pt-3 pb-1">
              {stats.data ? (
                <RunsChart
                  series={stats.data.series}
                  daily={daily}
                  changeEvents={changeEvents.data}
                  showChangeStrip={false}
                  className="h-44"
                />
              ) : (
                <Skeleton className="h-44" />
              )}
            </Panel>
          </Section>
        </div>
      </div>

      {changesInWindow.length > 0 && (
        <Panel className="mt-3 px-2 py-1.5">
          <ChangeEventMarkerStrip events={changesInWindow} className="mt-0 border-t-0 py-0.5" />
        </Panel>
      )}

      {check.kind === "performance" && (
        <Section id="vitals" title="Performance & Lighthouse trends">
          <Panel className="px-2 pt-3 pb-2">
            {filteredVitals ? <VitalsChart points={filteredVitals} daily={daily} /> : <Skeleton className="h-64" />}
          </Panel>
        </Section>
      )}

      {check.kind === "accessibility" && (
        <Section id="accessibility-trends" title="Accessibility & audit trends">
          <Panel className="px-2 pt-3 pb-2">
            {a11yTrends.data ? (
              <AccessibilityTrendsChart points={a11yTrends.data} daily={daily} />
            ) : (
              <Skeleton className="h-64" />
            )}
          </Panel>
        </Section>
      )}

      {check.kind === "http" && (
        <Section id="timings" title="HTTP timing breakdown" actions={<ChartLegend items={httpTimingsLegend} />}>
          <Panel className="px-2 pt-3 pb-2">
            {timings.data ? <HttpTimingsChart points={timings.data} daily={daily} /> : <Skeleton className="h-52" />}
          </Panel>
        </Section>
      )}

      {showCustomMetrics && (
        <Section id="custom-metrics" title="Custom metrics">
          <Panel className="overflow-hidden pt-3">
            {customMetrics.data ? (
              <CustomMetricsChart metrics={customMetrics.data} budgets={metricBudgets} daily={daily} />
            ) : (
              <div className="px-3 pb-3">
                <Skeleton className="h-56" />
              </div>
            )}
          </Panel>
        </Section>
      )}

      <Panel className="mt-6 p-4">
        <div className="mb-2 flex items-center justify-between">
          <h2 className="type-subheading">Uptime, 90 days</h2>
          {history.data && (
            <span className="text-muted-foreground tabular-nums">{percent(history.data.total.uptime)}</span>
          )}
        </div>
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

      <DetailTabs
        label="Check"
        shared={SHARED}
        tabs={[
          {
            label: "Runs",
            to: "/$org/$project/checks/$checkId",
            params: { org, project, checkId },
          },
          {
            label: "Locations",
            to: "/$org/$project/checks/$checkId/locations",
            params: { org, project, checkId },
            count: check.locations.length,
            hidden: check.kind === "heartbeat",
          },
          {
            label: "Definition",
            to: "/$org/$project/checks/$checkId/definition",
            params: { org, project, checkId },
          },
          {
            label: "Values",
            to: "/$org/$project/checks/$checkId/values",
            params: { org, project, checkId },
            count: check.reads.length,
            hidden: check.reads.length === 0,
          },
          {
            label: "Tests",
            to: "/$org/$project/checks/$checkId/tests",
            params: { org, project, checkId },
            count: tests.data?.length,
            hidden: check.kind !== "browser",
          },
          {
            label: "History",
            to: "/$org/$project/checks/$checkId/history",
            params: { org, project, checkId },
          },
          {
            label: "Alerts",
            to: "/$org/$project/checks/$checkId/alerts",
            params: { org, project, checkId },
          },
        ]}
      >
        <Outlet />
      </DetailTabs>
    </Page>
  );
}
