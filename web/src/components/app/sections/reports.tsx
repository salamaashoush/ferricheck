import { Link } from "@tanstack/react-router";
import { keepPreviousData, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Download, ListChecks, Plus } from "lucide-react";
import { useMemo } from "react";
import type { Schemas } from "#/api/client";
import { projectsQuery, reliabilityReportQuery, slaReportQuery } from "#/api/queries";
import type { SlaReport } from "#/api/queries";
import { BurnDownChart } from "#/components/app/charts";
import { DataTable, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { DateRangeFilter, FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { NewInProject } from "#/components/app/scope";
import { StatStrip } from "#/components/app/stat";
import { KindIcon, StatusBadge } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { count, month, ms, percent } from "#/lib/format";
import { timeZones } from "#/lib/time-zone";
import { reportQuery } from "#/lib/search";
import type { ReportsSearch } from "#/lib/search";

type Search = ReportsSearch;

const TARGETS = [99, 99.5, 99.9, 99.95, 99.99];

const FAILURE_CAUSE_LABELS: Record<string, string> = {
  timeout: "Timeout",
  http_status: "HTTP 5xx / Status",
  assertion: "Assertion",
  dns: "DNS",
  connect: "Connection",
  tls: "TLS",
  element_not_found: "Element not found",
  navigation: "Navigation",
  script_error: "Script error",
  page_crash: "Page crash",
  budget: "Performance budget",
  heartbeat_missed: "Heartbeat missed",
  runner: "Runner",
};

function failureCauseLabel(kind: string): string {
  return FAILURE_CAUSE_LABELS[kind] ?? kind.charAt(0).toUpperCase() + kind.slice(1).replaceAll("_", " ");
}

function reportDays(search: Search): number {
  if (search.from && search.to) {
    const start = Date.parse(search.from);
    const end = Date.parse(search.to);
    if (!Number.isNaN(start) && !Number.isNaN(end) && end >= start) {
      return Math.max(1, Math.min(365, Math.round((end - start) / 86_400_000) + 1));
    }
  }
  return 30;
}

/** This month and the eleven before it, newest first. */
function recentMonths(now = new Date()): { value: string; label: string }[] {
  return Array.from({ length: 12 }, (_, back) => {
    const value = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - back, 1)).toISOString().slice(0, 7);
    return { value, label: month(value) };
  });
}

type Figures = SlaReport["overall"];

/** "62%" of the budget left, or how far past it the range went: "120% over", then "216× over" past ten times. */
function budget(value: number | null | undefined): string {
  if (value == null) return "";
  if (value <= -10) return `${count(Math.round(1 - value))}× over`;
  if (value < 0) return `${Math.ceil(-value * 100)}% over`;
  return `${Math.floor(value * 100)}%`;
}

function apdexTone(value: number | null | undefined): "bad" | "warn" | undefined {
  if (value == null) return undefined;
  if (value < 0.7) return "bad";
  if (value < 0.85) return "warn";
  return undefined;
}

function Met({ figures }: { figures: Figures }) {
  if (figures.met == null) return null;
  return <StatusBadge status={figures.met ? "passed" : "failed"} label={figures.met ? "Met" : "Missed"} />;
}

/** The figure columns every table shares, after its own leading ones. */
function figureColumns<T extends Figures>(): Column<T>[] {
  return [
    {
      id: "availability",
      header: "Availability",
      align: "end",
      cell: (row) => (
        <span className={row.met === false ? "text-bad-foreground" : undefined}>
          {row.availability == null ? "" : percent(row.availability)}
        </span>
      ),
    },
    {
      id: "p95",
      header: "p95",
      align: "end",
      hideBelow: "lg",
      cell: (row) => <span className="text-muted-foreground">{row.p95Ms == null ? "" : ms(row.p95Ms)}</span>,
    },
    {
      id: "apdex",
      header: "Apdex",
      align: "end",
      hideBelow: "xl",
      cell: (row) => {
        if (row.apdex == null) return null;
        const tone = apdexTone(row.apdex);
        return (
          <span
            className={
              tone === "bad"
                ? "text-bad-foreground"
                : tone === "warn"
                  ? "text-warn-foreground"
                  : "text-muted-foreground"
            }
          >
            {row.apdex.toFixed(3)}
          </span>
        );
      },
    },
    {
      id: "budget",
      header: "Budget left",
      align: "end",
      hideBelow: "sm",
      cell: (row) => (
        <span className={(row.budgetRemaining ?? 0) < 0 ? "text-bad-foreground" : "text-muted-foreground"}>
          {budget(row.budgetRemaining)}
        </span>
      ),
    },
    {
      id: "downtime",
      header: "Downtime",
      align: "end",
      hideBelow: "md",
      cell: (row) => (
        <span className="text-muted-foreground">
          {row.downtimeMinutes == null ? "" : ms(row.downtimeMinutes * 60_000)}
        </span>
      ),
    },
    { id: "met", header: "Target", width: "w-24", cell: (row) => <Met figures={row} /> },
  ];
}

/** Availability against a target: every project's checks, or inside a project its own. */
export function ReportsSection({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: Search;
  onSearch: (patch: Partial<Search>) => void;
}) {
  const params = reportQuery(project ? { ...search, project: [project] } : search);
  const report = useQuery({ ...slaReportQuery(org, params), placeholderData: keepPreviousData });
  const days = reportDays(search);
  const reliabilityProject = project ?? (search.project?.length === 1 ? search.project[0] : undefined);
  const reliability = useQuery({
    ...reliabilityReportQuery(org, days, reliabilityProject),
    placeholderData: keepPreviousData,
  });
  const data = report.data;
  const rel = reliability.data;
  const custom = search.from !== undefined;
  const months = recentMonths();
  const zones = useMemo(() => timeZones().map((zone) => ({ value: zone, label: zone })), []);
  const period = custom ? "custom" : (search.month ?? months[0]!.value);
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const csv = `/api/v1/orgs/${org}/reports/sla.csv?${new URLSearchParams(
    Object.entries(params).flatMap(([key, value]): [string, string][] =>
      value === undefined ? [] : Array.isArray(value) ? value.map((v) => [key, v]) : [[key, String(value)]],
    ),
  )}`;
  const named = project ? [project] : (search.project ?? []);
  const scope = named.length
    ? new Intl.ListFormat("en").format(named.map((slug) => projects.find((p) => p.slug === slug)?.name ?? slug))
    : null;

  const withRuns = data?.checks.filter((check) => check.availability != null) ?? [];
  const missed = withRuns.filter((check) => check.met === false).length;
  const overall = data?.overall;
  const targetPct = params.target ?? 99.9;
  const burnDown = data?.burnDown ?? [];
  const byLocation = data?.byLocation ?? [];
  const failureCauses = rel?.failureCauses ?? [];
  const totalCauseCount = failureCauses.reduce((sum, item) => sum + item.count, 0);

  const checkColumns: Column<SlaReport["checks"][number]>[] = [
    {
      id: "check",
      header: "Check",
      grow: true,
      cell: (check) => (
        <div className="flex min-w-0 items-center gap-2">
          <KindIcon kind={check.kind as CheckKind} className="shrink-0" />
          <Link
            to="/$org/$project/checks/$checkId"
            params={{ org, project: check.projectSlug, checkId: check.checkId }}
            className={`truncate ${rowLink}`}
          >
            {check.name}
          </Link>
        </div>
      ),
    },
    ...(project
      ? []
      : [
          {
            id: "project",
            header: "Project",
            hideBelow: "lg" as const,
            cell: (check: SlaReport["checks"][number]) => (
              <span className="text-muted-foreground">{check.project}</span>
            ),
          },
        ]),
    {
      id: "runs",
      header: "Runs",
      align: "end",
      hideBelow: "md",
      cell: (check) => <span className="text-muted-foreground">{check.runs ? count(check.runs) : ""}</span>,
    },
    ...figureColumns<SlaReport["checks"][number]>(),
  ];
  const tagColumns: Column<SlaReport["tags"][number]>[] = [
    { id: "tag", header: "Tag", grow: true, cell: (tag) => <span className="font-medium">{tag.tag}</span> },
    { id: "checks", header: "Checks", align: "end", cell: (tag) => count(tag.checks) },
    ...figureColumns<SlaReport["tags"][number]>(),
  ];
  const locationColumns: Column<Schemas["LocationSlaRow"]>[] = [
    {
      id: "location",
      header: "Location",
      grow: true,
      cell: (loc) => <span className="font-medium">{loc.locationName}</span>,
    },
    {
      id: "runs",
      header: "Runs",
      align: "end",
      hideBelow: "md",
      cell: (loc) => <span className="text-muted-foreground">{count(loc.runs)}</span>,
    },
    {
      id: "failures",
      header: "Failures",
      align: "end",
      hideBelow: "sm",
      cell: (loc) => (
        <span className={loc.failures > 0 ? "text-bad-foreground" : "text-muted-foreground"}>
          {count(loc.failures)}
        </span>
      ),
    },
    {
      id: "availability",
      header: "Availability",
      align: "end",
      cell: (loc) => (
        <span className={loc.uptime < targetPct ? "text-bad-foreground" : undefined}>{percent(loc.uptime)}</span>
      ),
    },
    {
      id: "p95",
      header: "p95",
      align: "end",
      hideBelow: "sm",
      cell: (loc) => <span className="text-muted-foreground">{ms(loc.p95Ms)}</span>,
    },
    {
      id: "met",
      header: "Target",
      width: "w-24",
      cell: (loc) => (
        <StatusBadge
          status={loc.uptime >= targetPct ? "passed" : "failed"}
          label={loc.uptime >= targetPct ? "Met" : "Missed"}
        />
      ),
    },
  ];

  return (
    <Page>
      <PageHeader
        title="Reports"
        description={
          scope
            ? `Availability of ${scope}'s checks, with maintenance windows left out, against a target.`
            : "Availability from every check's runs, with maintenance windows left out, against a target."
        }
        actions={
          <Button variant="outline" asChild>
            <a href={csv} download>
              <Download /> Export CSV
            </a>
          </Button>
        }
      />
      <FilterBar>
        <FacetFilter
          title="Month"
          multiple={false}
          options={months}
          value={custom ? [] : [period]}
          onChange={([picked]) => set({ month: picked ?? months[0]!.value, from: undefined, to: undefined })}
        />
        <DateRangeFilter
          title="Custom range"
          value={custom ? { from: search.from, to: search.to } : {}}
          onChange={(range) =>
            range.from
              ? set({ month: undefined, from: range.from, to: range.to ?? range.from })
              : set({ from: undefined, to: undefined })
          }
        />
        <FacetFilter
          title="Target"
          multiple={false}
          options={TARGETS.map((target) => ({ value: String(target), label: `${target}%` }))}
          value={[String(params.target)]}
          onChange={([target]) => set({ target: target ? Number(target) : undefined })}
        />
        {!project && projects.length > 1 && (
          <FacetFilter
            title="Project"
            options={projects.map((p) => ({ value: p.slug, label: p.name }))}
            value={search.project ?? []}
            onChange={(value) => set({ project: value.length > 0 ? value : undefined })}
          />
        )}
        <FacetFilter
          title="Time zone"
          multiple={false}
          options={zones}
          value={[params.timezone ?? "UTC"]}
          onChange={([tz]) => set({ tz: tz && tz !== "UTC" ? tz : undefined })}
        />
      </FilterBar>

      <StatStrip
        loading={!data}
        items={[
          {
            label: "Availability",
            value: percent(overall?.availability),
            sub: `Target ${params.target}%`,
            tone: overall?.met === false ? "bad" : undefined,
          },
          {
            label: "Error budget left",
            value: overall?.budgetRemaining == null ? "—" : budget(overall.budgetRemaining),
            sub: data ? `${ms(data.budgetMinutes * 60_000)} of failure allowed` : undefined,
            tone:
              (overall?.budgetRemaining ?? 1) < 0 ? "bad" : (overall?.budgetRemaining ?? 1) < 0.25 ? "warn" : undefined,
          },
          {
            label: "Meeting the target",
            value: `${withRuns.length - missed} of ${withRuns.length}`,
            sub: "Checks with runs",
            tone: missed > 0 ? "bad" : undefined,
          },
          {
            label: "Downtime",
            value: overall?.downtimeMinutes == null ? "—" : ms(overall.downtimeMinutes * 60_000),
            sub: "Estimated from failed runs",
          },
        ]}
      />

      <Section
        id="reliability"
        title="Reliability & incident metrics"
        description={`Incident response speed over the last ${days} ${days === 1 ? "day" : "days"}, alongside overall Apdex and latency.`}
      >
        <div className="flex flex-col gap-4">
          <StatStrip
            loading={!rel && reliability.isPending}
            items={[
              {
                label: "MTTR",
                value: rel?.mttrSeconds != null ? ms(rel.mttrSeconds * 1000) : "—",
                sub: "Mean time to resolve",
              },
              {
                label: "MTTA",
                value: rel?.mttaSeconds != null ? ms(rel.mttaSeconds * 1000) : "—",
                sub: "Mean time to acknowledge",
              },
              {
                label: "Incidents",
                value: rel ? count(rel.incidentsTotal) : "—",
                sub: rel ? `${count(rel.incidentsOpen)} open, ${count(rel.incidentsResolved)} resolved` : undefined,
                tone: (rel?.incidentsOpen ?? 0) > 0 ? "bad" : undefined,
              },
              {
                label: "Apdex",
                value: overall?.apdex != null ? overall.apdex.toFixed(3) : "—",
                sub: "Satisfaction score (0–1)",
                tone: apdexTone(overall?.apdex),
              },
              {
                label: "p95 Latency",
                value: ms(overall?.p95Ms),
                sub: overall?.p50Ms != null ? `p50 ${ms(overall.p50Ms)}` : undefined,
              },
            ]}
          />

          {failureCauses.length > 0 && (
            <Panel className="p-4">
              <div className="mb-3 flex items-center justify-between gap-2">
                <h3 className="type-subheading">Failure cause distribution</h3>
                <span className="type-meta text-muted-foreground tabular-nums">
                  {count(totalCauseCount)} failed {totalCauseCount === 1 ? "run" : "runs"}
                </span>
              </div>
              <ul className="flex flex-col gap-2.5">
                {failureCauses.map((cause) => {
                  const pct = totalCauseCount > 0 ? (cause.count / totalCauseCount) * 100 : 0;
                  return (
                    <li key={cause.kind} className="flex flex-col gap-1">
                      <div className="flex items-baseline justify-between gap-3">
                        <span className="font-medium">{failureCauseLabel(cause.kind)}</span>
                        <span className="type-meta text-muted-foreground tabular-nums">
                          {count(cause.count)} ({pct.toFixed(1)}%)
                        </span>
                      </div>
                      <div aria-hidden className="h-2 w-full overflow-hidden rounded-full bg-muted">
                        <div className="h-full rounded-full bg-bad" style={{ width: `${Math.max(pct, 1)}%` }} />
                      </div>
                    </li>
                  );
                })}
              </ul>
            </Panel>
          )}
        </div>
      </Section>

      {burnDown.length > 0 && (
        <Section
          id="burn-down"
          title="Error budget burn-down"
          description="Daily remaining error budget across the selected range."
        >
          <Panel className="px-2 pt-3 pb-2">
            <BurnDownChart points={burnDown} />
          </Panel>
        </Section>
      )}

      {byLocation.length > 0 && (
        <Section
          id="locations"
          title="By location"
          description="Availability and p95 latency grouped by runner location."
        >
          <DataTable
            label="Availability by location"
            rows={byLocation}
            rowKey={(loc) => loc.locationId}
            loading={!data && report.isPending}
            error={report.error}
            onRetry={() => void report.refetch()}
            columns={locationColumns}
          />
        </Section>
      )}

      <Section id="tags" title="By tag" description="Each tag is the mean of its checks with runs.">
        <DataTable
          label="Availability by tag"
          rows={data?.tags}
          rowKey={(tag) => tag.tag}
          loading={!data && report.isPending}
          error={report.error}
          onRetry={() => void report.refetch()}
          columns={tagColumns}
          empty={
            <EmptyState
              variant="inline"
              title="No tagged checks."
              description="Tag checks by service or team to report on them together."
            />
          }
        />
      </Section>

      <Section id="checks" title="By check">
        <DataTable
          label="Availability by check"
          rows={data?.checks}
          rowKey={(check) => check.checkId}
          loading={!data && report.isPending}
          error={report.error}
          onRetry={() => void report.refetch()}
          columns={checkColumns}
          empty={
            <EmptyState
              icon={ListChecks}
              title="No checks yet"
              description="A report measures each check's availability against a target; it fills in once checks run."
              action={
                <NewInProject
                  org={org}
                  project={project}
                  action="checks.edit"
                  label="New check"
                  icon={<Plus />}
                  size="sm"
                  href={(slug) => `/${org}/${slug}/checks/new`}
                />
              }
            />
          }
        />
      </Section>
    </Page>
  );
}
