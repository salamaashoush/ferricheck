import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Download, ListChecks } from "lucide-react";
import { z } from "zod";
import { slaReportQuery } from "#/api/queries";
import type { SlaParams, SlaReport } from "#/api/queries";
import { DataTable, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { TimeZonePicker } from "#/components/app/maintenance-form";
import { Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { KindIcon, StatusBadge } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Toolbar } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { count, ms, percent } from "#/lib/format";
import { fromZonedInput } from "#/lib/time-zone";

const TARGETS = [99, 99.5, 99.9, 99.95, 99.99];
const DATE = /^\d{4}-\d{2}-\d{2}$/;

const searchSchema = z.object({
  month: z
    .string()
    .regex(/^\d{4}-\d{2}$/)
    .optional(),
  from: z.string().regex(DATE).optional(),
  to: z.string().regex(DATE).optional(),
  target: z.number().min(0).max(100).optional(),
  tz: z.string().optional(),
});

type Search = z.infer<typeof searchSchema>;

export const Route = createFileRoute("/_app/$org/reports")({
  validateSearch: searchSchema,
  loaderDeps: ({ search }) => search,
  loader: ({ context, params, deps }) => context.queryClient.prefetchQuery(slaReportQuery(params.org, query(deps))),
  staticData: { crumb: "Reports" },
  head: () => ({ meta: [{ title: "Reports · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Reports,
});

const dayAfter = (date: string) => new Date(Date.parse(`${date}T00:00:00Z`) + 86_400_000).toISOString().slice(0, 10);

/** What the API is asked: a custom range runs from the first day's midnight to the end of the last, in the zone. */
function query(search: Search): SlaParams {
  const timezone = search.tz ?? "UTC";
  const target = search.target ?? 99.9;
  if (search.from && search.to && search.from <= search.to) {
    return {
      from: fromZonedInput(`${search.from}T00:00`, timezone),
      to: fromZonedInput(`${dayAfter(search.to)}T00:00`, timezone),
      target,
      timezone,
    };
  }
  return { month: search.month ?? currentMonth(), target, timezone };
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

/** "62%" of the budget left, or how far past it the range went. */
function budget(value: number | null | undefined): string {
  if (value == null) return "";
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

function Reports() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const params = query(search);
  const report = useQuery({ ...slaReportQuery(org, params), placeholderData: keepPreviousData });
  const data = report.data;
  const custom = search.from !== undefined;
  const months = recentMonths();
  const period = custom ? "custom" : (search.month ?? months[0]!.value);
  const csv = `/api/v1/orgs/${org}/reports/sla.csv?${new URLSearchParams(
    Object.entries(params).map(([key, value]) => [key, String(value)]),
  )}`;
  const set = (change: Partial<Search>) => navigate({ search: (prev) => ({ ...prev, ...change }), replace: true });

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
          <Link to="/$org/checks/$checkId" params={{ org, checkId: check.checkId }} className={`truncate ${rowLink}`}>
            {check.name}
          </Link>
        </div>
      ),
    },
    {
      id: "project",
      header: "Project",
      hideBelow: "lg",
      cell: (check) => <span className="text-muted-foreground">{check.project}</span>,
    },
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
        description="Availability from every check's runs, with maintenance windows left out, against a target."
        actions={
          <Button variant="outline" asChild>
            <a href={csv} download>
              <Download /> Export CSV
            </a>
          </Button>
        }
      />
      <Toolbar>
        <Select
          value={period}
          onValueChange={(value) =>
            value === "custom"
              ? set({ month: undefined, from: `${months[0]!.value}-01`, to: new Date().toISOString().slice(0, 10) })
              : set({ month: value, from: undefined, to: undefined })
          }
        >
          <SelectTrigger aria-label="Period" className="w-44">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {months.map((month) => (
              <SelectItem key={month.value} value={month.value}>
                {month.label}
              </SelectItem>
            ))}
            <SelectItem value="custom">Custom range</SelectItem>
          </SelectContent>
        </Select>
        {custom && (
          <>
            <Input
              type="date"
              aria-label="From"
              className="w-40"
              value={search.from}
              max={search.to}
              onChange={(event) => DATE.test(event.target.value) && set({ from: event.target.value })}
            />
            <Input
              type="date"
              aria-label="To"
              className="w-40"
              value={search.to}
              min={search.from}
              onChange={(event) => DATE.test(event.target.value) && set({ to: event.target.value })}
            />
          </>
        )}
        <Select value={String(params.target)} onValueChange={(value) => set({ target: Number(value) })}>
          <SelectTrigger aria-label="Target" className="w-32">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {TARGETS.map((target) => (
              <SelectItem key={target} value={String(target)}>
                {target}% target
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <div className="w-56">
          <TimeZonePicker value={params.timezone ?? "UTC"} onChange={(tz) => set({ tz })} />
        </div>
      </Toolbar>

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
              description="Reports fill in once checks run. Create one to start monitoring a URL."
            />
          }
        />
      </Section>
    </Page>
  );
}
