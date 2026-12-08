import { Link, createFileRoute } from "@tanstack/react-router";
import {
  useInfiniteQuery,
  useQueries,
  useQuery,
  useSuspenseInfiniteQuery,
  useSuspenseQuery,
} from "@tanstack/react-query";
import {
  ArrowRight,
  ArrowUpRight,
  GitCommitHorizontal,
  MonitorPlay,
  Plus,
  Radar,
  Sparkles,
  Target,
  Zap,
} from "lucide-react";
import { useMemo } from "react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  agentRunsQuery,
  browserSessionsQuery,
  keys,
  meQuery,
  overviewQuery,
  projectLocationsQuery,
  projectsQuery,
  setupQuery,
  sloStatusQuery,
  slosQuery,
  suiteRunsQuery,
  worstChecksQuery,
} from "#/api/queries";
import { ChartLegend, LatencyChart, RunsChart, latencyLegend, runsLegend } from "#/components/app/charts";
import { ChangeEventMarkerStrip, useWindowChangeEvents } from "#/components/app/charts/change-events-markers";
import { bucketChangeEvents, changeEventWindowBounds } from "#/components/app/charts/change-events-overlay";
import { CodeBlock } from "#/components/app/code-block";
import { DocsLink } from "#/components/app/docs-link";
import { checkColumns } from "#/components/app/check-columns";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { QuickStart } from "#/components/app/quick-start";
import { SetupGuidePage, SetupGuideSection, useSetupGuide } from "#/components/app/setup-guide";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { DOT, StatusBadge, TEXT } from "#/components/app/status";
import { SuiteRunsTable } from "#/components/app/suites";
import { useUrlProbe } from "#/components/app/url-probe";
import { Button } from "#/components/ui/button";
import { Elapsed, Timestamp } from "#/components/app/time";
import { count, ms, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/")({
  staticData: { crumb: "Overview", section: "home" },
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(overviewQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(worstChecksQuery(params.org, params.project, SHOWN)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
      context.queryClient.ensureInfiniteQueryData(suiteRunsQuery(params.org, params.project, {})),
      context.queryClient.ensureQueryData(setupQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(meQuery),
    ]),
  pendingComponent: () => <PageSkeleton template="dashboard" />,
  component: Overview,
});

/** The checks the overview lists, worst first. */
const SHOWN = 10;

function plural(n: number, word: string) {
  return `${count(n)} ${word}${n === 1 ? "" : "s"}`;
}

function seriesWindowLabel(series: readonly { at: string }[]): string {
  const times = series.map((point) => Date.parse(point.at)).filter((t) => Number.isFinite(t));
  if (times.length < 2) return "in window";
  times.sort((a, b) => a - b);
  let minStep = Number.POSITIVE_INFINITY;
  for (let i = 1; i < times.length; i++) {
    const diff = times[i]! - times[i - 1]!;
    if (diff > 0 && diff < minStep) minStep = diff;
  }
  const stepMs = Number.isFinite(minStep) ? minStep : 60 * 60 * 1000;
  const spanMs = times[times.length - 1]! - times[0]! + stepMs;
  const hours = Math.round(spanMs / (60 * 60 * 1000));
  if (hours <= 48) return `in ${hours}h`;
  const days = Math.round(spanMs / (24 * 60 * 60 * 1000));
  return `in ${days}d`;
}

function Overview() {
  const { org, project } = Route.useParams();
  const { data: overview } = useSuspenseQuery(overviewQuery(org, project));
  const { data: worst } = useSuspenseQuery(worstChecksQuery(org, project, SHOWN));
  const shown = worst.items;
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const suiteRuns = useSuspenseInfiniteQuery(suiteRunsQuery(org, project, {}));
  const suites = suiteRuns.data.pages.flatMap((page) => page.items);
  const can = useRights(org);
  const openUrlProbe = useUrlProbe();

  const current = projects.find((p) => p.slug === project);
  const empty = worst.counts.all === 0 && overview.suiteRuns.finished === 0 && suites.length === 0;
  const guide = useSetupGuide(org, project);
  const slos = useQuery({ ...slosQuery(org, project), enabled: !empty });
  const enabledSlos = useMemo(() => (slos.data ?? []).filter((slo) => slo.enabled), [slos.data]);
  const sloStatuses = useQueries({
    queries: enabledSlos.map((slo) => sloStatusQuery(org, project, slo.id)),
  });
  const evaluatedSlos = sloStatuses.filter((status) => status.isSuccess);
  const evaluatedCount = evaluatedSlos.length;
  const pendingCount = sloStatuses.filter((status) => status.isPending).length;
  const errorCount = sloStatuses.filter((status) => status.isError).length;
  const burningSlos = evaluatedSlos.filter((status) => status.data.evaluation.activeSeverity != null);
  const hasCriticalBurn = burningSlos.some((status) => {
    const severity = status.data.evaluation.activeSeverity;
    return severity === "critical" || severity === "major";
  });
  const healthySlos = evaluatedCount - burningSlos.length;

  const changeBounds = useMemo(
    () => (overview.series.length > 0 ? changeEventWindowBounds(overview.series) : null),
    [overview.series],
  );
  const changeEvents = useWindowChangeEvents({
    org,
    project,
    sinceIso: changeBounds?.sinceIso,
    untilIso: changeBounds?.untilIso,
    enabled: !empty && overview.series.length > 0 && Boolean(changeBounds),
  });
  const changesInWindow = useMemo(
    () =>
      overview.series.length > 0 && changeEvents.data
        ? bucketChangeEvents(overview.series, changeEvents.data).inWindow
        : [],
    [overview.series, changeEvents.data],
  );

  const agentRuns = useInfiniteQuery({
    ...agentRunsQuery(org, project),
    enabled: !empty,
  });
  const activeAgentRuns = useMemo(
    () =>
      (agentRuns.data?.pages[0]?.items ?? []).filter(
        (run) => run.status === "queued" || run.status === "running" || run.status === "paused",
      ),
    [agentRuns.data],
  );
  const liveSessions = useInfiniteQuery({
    ...browserSessionsQuery(org, project, { status: "live" }),
    enabled: !empty,
  });
  const activeSessionsCount = liveSessions.data?.pages[0]?.items.length ?? 0;
  const visibleSignals = [
    enabledSlos.length > 0,
    changesInWindow.length > 0,
    activeAgentRuns.length > 0,
    activeSessionsCount > 0,
  ].filter(Boolean).length;
  const showSignals = visibleSignals > 0;
  const signalsGridClass =
    visibleSignals <= 1
      ? "grid-cols-1"
      : visibleSignals === 2
        ? "grid-cols-1 sm:grid-cols-2"
        : visibleSignals === 3
          ? "grid-cols-1 sm:grid-cols-3"
          : "grid-cols-1 sm:grid-cols-2 lg:grid-cols-4";
  const changeWindowLabel = useMemo(() => seriesWindowLabel(overview.series), [overview.series]);
  const runFailing = useAction(
    (ids: string[]) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/checks/bulk", {
          params: { path: { org, project } },
          body: { ids, action: "run", tags: [] },
        }),
      ),
    {
      success: (result) => `Queued ${plural(result.jobs.length, "run")}`,
      invalidates: [keys.checks(org), [...keys.org(org), "overview"]],
    },
  );

  // Full-page setup guide only when the project is completely empty; once checks
  // exist (even while pending their first run), show the operational dashboard.
  if (empty && guide.open && current) {
    return (
      <Page>
        <SetupGuidePage org={org} project={current} />
      </Page>
    );
  }

  if (empty && !can.project(project, "checks.edit")) {
    return (
      <Page>
        <PageHeader title="Overview" />
        <Panel>
          <EmptyState
            icon={Plus}
            title="No checks yet"
            description={
              current?.archivedAt
                ? "Nothing was monitored in this project before it was archived."
                : "Nothing is monitored in this project yet, and only its members can add checks."
            }
          />
        </Panel>
      </Page>
    );
  }

  if (empty) {
    return (
      <Page>
        <PageHeader title="Overview" description={current?.description || undefined} />
        <Panel>
          <EmptyState
            icon={Plus}
            title="Monitor your first site"
            description="Paste an address to check it every five minutes. For more, build a check by hand, record a journey in a browser, or describe one and let AI write a browser check for it."
            action={
              <div className="flex w-full flex-col items-center gap-4">
                <QuickStart org={org} project={project} />
                <p className="type-meta text-muted-foreground">
                  Or build one:{" "}
                  <Link to="/$org/$project/checks/new" params={{ org, project }} className="text-link hover:underline">
                    New check
                  </Link>
                  {" · "}
                  <Link
                    to="/$org/$project/sessions"
                    params={{ org, project }}
                    search={{ create: true, preset: "recording" }}
                    className="text-link hover:underline"
                  >
                    Record a journey
                  </Link>
                  {" · "}
                  <button
                    type="button"
                    onClick={() => openUrlProbe({ org, project })}
                    className="text-link hover:underline"
                  >
                    Probe a URL
                  </button>
                  {" · "}
                  <Link
                    to="/$org/$project/agent-runs"
                    params={{ org, project }}
                    search={{ create: true }}
                    className="text-link hover:underline"
                  >
                    Write a check with AI
                  </Link>
                </p>
              </div>
            }
          />
        </Panel>
        <Section
          id="deploy"
          title="Deploy from code"
          description="Or keep the project's checks in a repository: this file, beside your code, deploys into this project."
        >
          <CodeBlock
            label="Copy ferricheck.toml"
            code={`project = "${project}"\n\n[[check]]\nkey = "home"\nname = "Home page"\nkind = "http"\nintervalSeconds = 300\nconfig = { url = "https://example.com/" }\n`}
          />
          <p className="mt-3 max-w-[72ch] text-muted-foreground">
            Then run <code className="font-mono type-meta">ferricheck deploy</code> in that directory.{" "}
            <DocsLink to="/docs/get-started/from-code">Quickstart from code</DocsLink> installs the CLI and signs it in.
          </p>
        </Section>
      </Page>
    );
  }

  const { checks: counts, last24h, last7d } = overview;
  const attention = shown.filter((c) => c.status === "failing" || c.status === "degraded");
  const failingIds = shown.filter((c) => c.status === "failing" && c.kind !== "heartbeat").map((c) => c.id);
  const columns = checkColumns({ org, actions: true }).filter((c) =>
    ["status", "name", "recent", "uptime", "duration", "last", "actions"].includes(c.id),
  );
  const activeIncidents = overview.recentIncidents.filter((incident) => incident.status !== "resolved");
  const hasLatency = overview.series.some((point) => point.p50Ms != null || point.p95Ms != null);
  const canEdit = can.project(project, "checks.edit");
  const canRun = can.project(project, "checks.run");
  const canSession = can.project(project, "sessions.run");
  const statLinkClass =
    "after:absolute after:inset-0 focus-visible:outline-none focus-visible:after:ring-2 focus-visible:after:ring-ring focus-visible:after:ring-inset";

  const headerActions = (
    <>
      {(canRun || canEdit) && (
        <Button variant="outline" size="sm" onClick={() => openUrlProbe({ org, project })}>
          <Radar /> Probe URL
        </Button>
      )}
      {counts.failing > 0 && failingIds.length > 0 && canRun ? (
        <Button
          variant="outline"
          size="sm"
          disabled={runFailing.isPending}
          onClick={() => runFailing.mutate(failingIds)}
        >
          <Zap /> Run failing
        </Button>
      ) : (
        canSession && (
          <Button variant="outline" size="sm" asChild>
            <Link to="/$org/$project/sessions" params={{ org, project }} search={{ create: true }}>
              <MonitorPlay /> New session
            </Link>
          </Button>
        )
      )}
      {canEdit && (
        <Button size="sm" asChild>
          <Link to="/$org/$project/checks/new" params={{ org, project }}>
            <Plus /> New check
          </Link>
        </Button>
      )}
    </>
  );

  return (
    <Page>
      <PageHeader
        title="Overview"
        meta={[plural(counts.total, "check"), plural(locations.length, "location")]}
        actions={headerActions}
      />

      <StatusLine
        org={org}
        project={project}
        counts={counts}
        openIncidents={overview.openIncidents}
        attention={attention.map((c) => c.name)}
        archived={Boolean(current?.archivedAt)}
      />

      <div
        className={`${counts.total > 0 ? "mt-4 " : ""}[&>dl>div]:relative [&>dl>div:has(a)]:transition-colors [&>dl>div:has(a)]:hover:bg-accent/50`}
      >
        <StatStrip
          items={[
            {
              label: "Checks passing",
              value: (
                <Link to="/$org/$project/checks" params={{ org, project }} className={statLinkClass}>
                  {count(counts.passing)} of {count(counts.total)}
                </Link>
              ),
              aside: <ArrowUpRight className="size-3.5 text-faint" aria-hidden />,
              tone: counts.failing > 0 ? "bad" : undefined,
              sub:
                [
                  counts.failing > 0 && `${counts.failing} failing`,
                  counts.pending > 0 && `${counts.pending} waiting`,
                  counts.paused > 0 && `${counts.paused} paused`,
                ]
                  .filter(Boolean)
                  .join(", ") || (last24h.p95Ms == null ? "No runs today" : `p95 ${ms(last24h.p95Ms)} today`),
            },
            {
              label: "Uptime, 7 days",
              value: percent(last7d.uptime),
              sub: last24h.uptime == null ? "No runs in 24 hours" : `${percent(last24h.uptime)} over 24 hours`,
            },
            {
              label: "Suite pass rate, 30 days",
              value: (
                <Link to="/$org/$project/suites" params={{ org, project }} className={statLinkClass}>
                  {overview.suiteRuns.finished > 0
                    ? percent((overview.suiteRuns.passed / overview.suiteRuns.finished) * 100)
                    : "—"}
                </Link>
              ),
              aside: <ArrowUpRight className="size-3.5 text-faint" aria-hidden />,
              sub:
                overview.suiteRuns.finished > 0
                  ? `${plural(overview.suiteRuns.finished, "run")} on the default branch`
                  : "No runs in 30 days",
            },
            {
              label: "Open incidents",
              value: (
                <Link to="/$org/$project/incidents" params={{ org, project }} className={statLinkClass}>
                  {count(overview.openIncidents)}
                </Link>
              ),
              aside: <ArrowUpRight className="size-3.5 text-faint" aria-hidden />,
              tone: overview.openIncidents > 0 ? "bad" : undefined,
              sub: `${counts.failing} failing, ${counts.degraded} degraded`,
            },
          ]}
        />
      </div>

      {showSignals && (
        <section aria-label="Operational signals" className="mt-4">
          <div className={cn("grid gap-3", signalsGridClass)}>
            {enabledSlos.length > 0 && (
              <Link
                to="/$org/$project/slos"
                params={{ org, project }}
                className={cn(
                  "flex items-center justify-between gap-3 rounded-lg border bg-card px-3.5 py-2.5 transition-colors hover:border-border-strong hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                  hasCriticalBurn ? "border-bad/40" : burningSlos.length > 0 ? "border-warn/40" : undefined,
                )}
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5 type-meta text-muted-foreground">
                    <Target className="size-3.5 shrink-0" aria-hidden />
                    <span>SLOs</span>
                  </div>
                  <div className="mt-0.5 flex items-center gap-1.5 text-sm font-medium tabular-nums">
                    <span
                      aria-hidden
                      className={cn(
                        "size-2 shrink-0 rounded-full",
                        hasCriticalBurn
                          ? DOT.bad
                          : burningSlos.length > 0
                            ? DOT.warn
                            : pendingCount > 0 || errorCount > 0 || evaluatedCount === 0
                              ? DOT.neutral
                              : DOT.ok,
                      )}
                    />
                    {burningSlos.length > 0 ? (
                      <span className="truncate">
                        {healthySlos > 0 && (
                          <>
                            {count(healthySlos)} healthy{" · "}
                          </>
                        )}
                        <span className={hasCriticalBurn ? TEXT.bad : TEXT.warn}>
                          {count(burningSlos.length)} burning
                        </span>
                        {errorCount > 0 && (
                          <span className="text-muted-foreground">
                            {" · "}
                            {count(errorCount)} unavailable
                          </span>
                        )}
                      </span>
                    ) : pendingCount > 0 ? (
                      <span className="truncate text-muted-foreground">Evaluating...</span>
                    ) : evaluatedCount === 0 ? (
                      <span className="truncate text-muted-foreground">Status unavailable</span>
                    ) : (
                      <span className="truncate">
                        {count(healthySlos)} healthy
                        {errorCount > 0 && (
                          <span className="text-muted-foreground">
                            {" · "}
                            {count(errorCount)} unavailable
                          </span>
                        )}
                      </span>
                    )}
                  </div>
                </div>
                <ArrowUpRight className="size-3.5 shrink-0 text-faint" aria-hidden />
              </Link>
            )}
            {changesInWindow.length > 0 && (
              <Link
                to="/$org/$project/change-events"
                params={{ org, project }}
                className="flex items-center justify-between gap-3 rounded-lg border bg-card px-3.5 py-2.5 transition-colors hover:border-border-strong hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5 type-meta text-muted-foreground">
                    <GitCommitHorizontal className="size-3.5 shrink-0" aria-hidden />
                    <span>Change events</span>
                  </div>
                  <div className="mt-0.5 truncate text-sm font-medium tabular-nums">
                    {plural(changesInWindow.length, "change")} {changeWindowLabel}
                  </div>
                </div>
                <ArrowUpRight className="size-3.5 shrink-0 text-faint" aria-hidden />
              </Link>
            )}
            {activeAgentRuns.length > 0 && (
              <Link
                to="/$org/$project/agent-runs"
                params={{ org, project }}
                className="flex items-center justify-between gap-3 rounded-lg border bg-card px-3.5 py-2.5 transition-colors hover:border-border-strong hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5 type-meta text-muted-foreground">
                    <Sparkles className="size-3.5 shrink-0" aria-hidden />
                    <span>Agent runs</span>
                  </div>
                  <div className="mt-0.5 flex items-center gap-1.5 text-sm font-medium tabular-nums">
                    <span aria-hidden className={cn("size-2 shrink-0 rounded-full", DOT.info)} />
                    <span className="truncate">{plural(activeAgentRuns.length, "active run")}</span>
                  </div>
                </div>
                <ArrowUpRight className="size-3.5 shrink-0 text-faint" aria-hidden />
              </Link>
            )}
            {activeSessionsCount > 0 && (
              <Link
                to="/$org/$project/sessions"
                params={{ org, project }}
                className="flex items-center justify-between gap-3 rounded-lg border bg-card px-3.5 py-2.5 transition-colors hover:border-border-strong hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5 type-meta text-muted-foreground">
                    <MonitorPlay className="size-3.5 shrink-0" aria-hidden />
                    <span>Browser sessions</span>
                  </div>
                  <div className="mt-0.5 flex items-center gap-1.5 text-sm font-medium tabular-nums">
                    <span aria-hidden className={cn("size-2 shrink-0 rounded-full", DOT.ok)} />
                    <span className="truncate">{plural(activeSessionsCount, "live session")}</span>
                  </div>
                </div>
                <ArrowUpRight className="size-3.5 shrink-0 text-faint" aria-hidden />
              </Link>
            )}
          </div>
        </section>
      )}

      {overview.openIncidents > 0 && (
        <Section
          id="incidents"
          title="Open incidents"
          actions={
            <Link
              to="/$org/$project/incidents"
              params={{ org, project }}
              className="text-muted-foreground hover:text-foreground"
            >
              View all
            </Link>
          }
        >
          <DataTable
            label="Open incidents"
            rows={activeIncidents.length > 0 ? activeIncidents : overview.recentIncidents}
            rowKey={(incident) => incident.id}
            columns={incidentColumns(org)}
          />
        </Section>
      )}

      <Section
        id="checks"
        title={attention.length > 0 ? "Checks, worst first" : "Checks"}
        actions={
          <Link
            to="/$org/$project/checks"
            params={{ org, project }}
            className="text-muted-foreground hover:text-foreground"
          >
            {worst.counts.all > shown.length ? `View all ${count(worst.counts.all)}` : "View all"}
          </Link>
        }
      >
        <DataTable
          label="Checks"
          rows={shown}
          rowKey={(check) => check.id}
          columns={columns}
          empty={
            <EmptyState
              variant="inline"
              title="No checks yet."
              description="A check runs on a schedule and opens an incident when it keeps failing."
              action={
                canEdit && (
                  <Button size="sm" variant="outline" asChild className="ml-auto">
                    <Link to="/$org/$project/checks/new" params={{ org, project }}>
                      <Plus /> New check
                    </Link>
                  </Button>
                )
              }
            />
          }
        />
      </Section>

      <div className="mt-10 grid grid-cols-1 gap-6 lg:grid-cols-2">
        <section id="runs" aria-labelledby="runs-title" className="min-w-0">
          <div className="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
            <h2 id="runs-title" className="type-heading">
              Runs, last 24 hours
            </h2>
            {last24h.runs > 0 && <ChartLegend items={runsLegend(changesInWindow.length)} />}
          </div>
          {last24h.runs > 0 ? (
            <Panel className="px-2 pt-3 pb-1">
              <RunsChart
                series={overview.series}
                changeEvents={changeEvents.data}
                showChangeStrip={false}
                className="h-48"
              />
            </Panel>
          ) : (
            <Panel>
              <EmptyState variant="inline" title="No runs in the last 24 hours." />
            </Panel>
          )}
        </section>

        <section id="latency" aria-labelledby="latency-title" className="min-w-0">
          <div className="mb-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
            <h2 id="latency-title" className="type-heading">
              Response time, last 24 hours
            </h2>
            {hasLatency && <ChartLegend items={latencyLegend(undefined, changesInWindow.length)} />}
          </div>
          {hasLatency ? (
            <Panel className="px-2 pt-3 pb-1">
              <LatencyChart
                series={overview.series}
                changeEvents={changeEvents.data}
                showChangeStrip={false}
                className="h-48"
              />
            </Panel>
          ) : (
            <Panel>
              <EmptyState variant="inline" title="No latency data in the last 24 hours." />
            </Panel>
          )}
        </section>
      </div>

      {changesInWindow.length > 0 && (
        <Panel className="mt-3 px-2 py-1.5">
          <ChangeEventMarkerStrip events={changesInWindow} className="mt-0 border-t-0 py-0.5" />
        </Panel>
      )}

      <Section
        id="suites"
        title="Latest suite runs"
        actions={
          <Link
            to="/$org/$project/suites"
            params={{ org, project }}
            className="text-muted-foreground hover:text-foreground"
          >
            View all
          </Link>
        }
      >
        <SuiteRunsTable
          org={org}
          runs={suites.slice(0, 5)}
          empty={
            <EmptyState
              variant="inline"
              title="No suite runs yet."
              description={
                <>
                  <code className="font-mono type-meta">ferricheck run</code> in CI runs a suite here.
                </>
              }
            />
          }
        />
      </Section>

      {current && <SetupGuideSection org={org} project={current} />}
    </Page>
  );
}

/**
 * The overview's one-line answer to "is anything broken". It is never green
 * while an incident is open or a check has yet to run, and says nothing when
 * there is nothing to judge.
 */
function StatusLine({
  org,
  project,
  counts,
  openIncidents,
  attention,
  archived,
}: {
  org: string;
  project: string;
  counts: Schemas["StatusCounts"];
  openIncidents: number;
  attention: string[];
  archived: boolean;
}) {
  if (counts.total === 0) return null;
  const incidents = openIncidents > 0 && (
    <Link
      to="/$org/$project/incidents"
      params={{ org, project }}
      className="inline-flex items-center gap-1 font-medium text-link"
    >
      {plural(openIncidents, "open incident")} <ArrowRight className="size-3.5" />
    </Link>
  );
  const others = joined([
    counts.passing > 0 && `${count(counts.passing)} passing`,
    counts.pending > 0 && `${count(counts.pending)} waiting for a first run`,
    counts.paused > 0 && `${count(counts.paused)} paused`,
  ]);

  if (attention.length > 0) {
    return (
      <InlineAlert
        tone={counts.failing > 0 ? "bad" : "warn"}
        title={joined([
          counts.failing > 0 && `${plural(counts.failing, "check")} failing`,
          counts.degraded > 0 && `${counts.degraded} degraded`,
        ])}
        action={incidents}
      >
        <span className="hidden md:inline">
          {attention.slice(0, 3).join(", ")}
          {attention.length > 3 && ` and ${attention.length - 3} more`}
        </span>
      </InlineAlert>
    );
  }
  if (openIncidents > 0) {
    return (
      <InlineAlert tone="bad" title={`${plural(openIncidents, "incident")} still open`} action={incidents}>
        {others && `Checks: ${others}.`}
      </InlineAlert>
    );
  }
  if (counts.paused === counts.total) {
    return (
      <InlineAlert tone="neutral" title="Every check is paused">
        {archived
          ? "Archiving paused them; restoring the project resumes them."
          : `${plural(counts.paused, "check")} run nowhere until resumed.`}
      </InlineAlert>
    );
  }
  if (counts.pending > 0) {
    return (
      <InlineAlert
        tone="info"
        title={`${plural(counts.pending, "check")} waiting for ${counts.pending === 1 ? "its" : "their"} first run`}
      >
        {joined([
          counts.passing > 0 && `${count(counts.passing)} passing`,
          counts.paused > 0 && `${count(counts.paused)} paused`,
        ])}
      </InlineAlert>
    );
  }
  return (
    <InlineAlert tone="ok" title={`All ${plural(counts.total - counts.paused, "check")} passing`}>
      {counts.paused > 0 && `${counts.paused} paused.`}
    </InlineAlert>
  );
}

function joined(parts: (string | false)[]): string {
  return parts.filter(Boolean).join(", ");
}

function incidentColumns(org: string): Column<Schemas["IncidentBrief"]>[] {
  return [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (i) => <StatusBadge status={i.status} />,
    },
    {
      id: "incident",
      header: "Incident",
      width: "w-60 max-w-60",
      cell: (i) => (
        <Link
          to="/$org/$project/incidents/$incidentId"
          params={{ org, project: i.projectSlug, incidentId: i.id }}
          className={`block truncate ${rowLink}`}
        >
          {i.checkId ? (i.checkName ?? "Deleted check") : i.title}
        </Link>
      ),
    },
    {
      id: "cause",
      header: "Cause",
      grow: true,
      hideBelow: "md",
      cell: (i) =>
        i.checkId ? (
          <Truncate className="text-muted-foreground">{i.title.replace(/^.*? is failing: /, "")}</Truncate>
        ) : null,
    },
    {
      id: "duration",
      header: "Duration",
      align: "end",
      hideBelow: "sm",
      width: "w-28",
      cell: (i) => <Elapsed from={i.openedAt} to={i.resolvedAt} />,
    },
    {
      id: "opened",
      header: "Opened",
      align: "end",
      width: "w-32",
      cell: (i) => <Timestamp iso={i.openedAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
