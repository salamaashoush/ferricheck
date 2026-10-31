import { Link } from "@tanstack/react-router";
import { keepPreviousData, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Download, ListChecks, Plus } from "lucide-react";
import { useMemo } from "react";
import { z } from "zod";
import { projectsQuery, slaReportQuery } from "#/api/queries";
import type { SlaParams, SlaReport } from "#/api/queries";
import { DataTable, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { DateRangeFilter, FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { Page, PageHeader, Section } from "#/components/app/page";
import { NewInProject } from "#/components/app/scope";
import { StatStrip } from "#/components/app/stat";
import { KindIcon, StatusBadge } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { count, ms, percent } from "#/lib/format";
import { fromZonedInput, timeZones } from "#/lib/time-zone";

const TARGETS = [99, 99.5, 99.9, 99.95, 99.99];
const DATE = /^\d{4}-\d{2}-\d{2}$/;

export const reportsSearch = z.object({
  month: z
    .string()
    .regex(/^\d{4}-\d{2}$/)
    .optional(),
  from: z.string().regex(DATE).optional(),
  to: z.string().regex(DATE).optional(),
  target: z.number().min(0).max(100).optional(),
  tz: z.string().optional(),
  project: z.array(z.string()).optional().catch(undefined),
});

export type ReportsSearch = z.infer<typeof reportsSearch>;
type Search = ReportsSearch;

const dayAfter = (date: string) => new Date(Date.parse(`${date}T00:00:00Z`) + 86_400_000).toISOString().slice(0, 10);

/** What the API is asked: a custom range runs from the first day's midnight to the end of the last, in the zone. */
export function reportQuery(search: Search): SlaParams {
  const timezone = search.tz ?? "UTC";
  const target = search.target ?? 99.9;
  const project = search.project?.length ? search.project : undefined;
  if (search.from && search.to && search.from <= search.to) {
    return {
      from: fromZonedInput(`${search.from}T00:00`, timezone),
      to: fromZonedInput(`${dayAfter(search.to)}T00:00`, timezone),
      target,
      timezone,
      project,
    };
  }
  return { month: search.month ?? currentMonth(), target, timezone, project };
}

function currentMonth(now = new Date()): string {
  return now.toISOString().slice(0, 7);
}

/** This month and the eleven before it, newest first. */
function recentMonths(now = new Date()): { value: string; label: string }[] {
  const format = new Intl.DateTimeFormat("en", { month: "long", year: "numeric", timeZone: "UTC" });
  return Array.from({ length: 12 }, (_, back) => {
    const month = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - back, 1));
    return { value: month.toISOString().slice(0, 7), label: format.format(month) };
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
  const data = report.data;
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
          onChange={([month]) => set({ month: month ?? months[0]!.value, from: undefined, to: undefined })}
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
