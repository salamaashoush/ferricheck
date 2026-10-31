import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight, Plus, Sparkles } from "lucide-react";
import { checksQuery, locationsQuery, overviewQuery, projectsQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { ChartLegend, RunsChart, runsLegend } from "#/components/app/charts";
import { checkColumns, sortChecks } from "#/components/app/check-columns";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { QuickStart } from "#/components/app/quick-start";
import { useRights } from "#/hooks/use-rights";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Elapsed, Timestamp } from "#/components/app/time";
import { count, ms, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/")({
  staticData: { crumb: "Overview" },
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(overviewQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(checksQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Overview · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="dashboard" />,
  component: Overview,
});

function plural(n: number, word: string) {
  return `${count(n)} ${word}${n === 1 ? "" : "s"}`;
}

function Overview() {
  const { org, project } = Route.useParams();
  const { data: overview } = useSuspenseQuery(overviewQuery(org, project));
  const { data: checks } = useSuspenseQuery(checksQuery(org, project));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const can = useRights(org);

  if (checks.length === 0 && !can.project(project, "checks.edit")) {
    return (
      <Page>
        <PageHeader title="Overview" />
        <Panel>
          <EmptyState
            icon={Plus}
            title="No checks yet"
            description="Nothing is monitored in this project yet, and only its members can add checks."
          />
        </Panel>
      </Page>
    );
  }

  if (checks.length === 0) {
    return (
      <Page>
        <PageHeader title="Overview" />
        <Panel>
          <EmptyState
            icon={Plus}
            title="Monitor your first site"
            description="Paste an address to check it every five minutes. For more, build a check by hand or describe a user journey and let AI write a browser check for it."
            action={
              <div className="flex w-full flex-col items-center gap-4">
                <QuickStart org={org} project={project} />
                <div className="flex flex-wrap justify-center gap-2">
                  <Button variant="outline" size="sm" asChild>
                    <Link to="/$org/$project/checks/new" params={{ org, project }}>
                      <Plus /> New check
                    </Link>
                  </Button>
                  <Button variant="outline" size="sm" asChild>
                    <Link to="/$org/$project/drafts" params={{ org, project }}>
                      <Sparkles /> Write one with AI
                    </Link>
                  </Button>
                </div>
              </div>
            }
          />
        </Panel>
      </Page>
    );
  }

  const { checks: counts, last24h, last7d } = overview;
  const attention = sortChecks(checks).filter((c) => c.status === "failing" || c.status === "degraded");
  const shown = sortChecks(checks).slice(0, 10);
  const columns = checkColumns({ org, actions: false }).filter((c) =>
    ["name", "status", "uptime", "duration", "last"].includes(c.id),
  );

  return (
    <Page>
      <PageHeader title="Overview" meta={[plural(counts.total, "check"), plural(locations.length, "location")]} />

      {attention.length > 0 ? (
        <InlineAlert
          tone={counts.failing > 0 ? "bad" : "warn"}
          title={[
            counts.failing > 0 && `${plural(counts.failing, "check")} failing`,
            counts.degraded > 0 && `${counts.degraded} degraded`,
          ]
            .filter(Boolean)
            .join(", ")}
          action={
            overview.openIncidents > 0 && (
              <Link
                to="/$org/incidents"
                params={{ org }}
                className="inline-flex items-center gap-1 font-medium text-link"
              >
                {plural(overview.openIncidents, "open incident")} <ArrowRight className="size-3.5" />
              </Link>
            )
          }
        >
          <span className="hidden md:inline">
            {attention
              .slice(0, 3)
              .map((c) => c.name)
              .join(", ")}
            {attention.length > 3 && ` and ${attention.length - 3} more`}
          </span>
        </InlineAlert>
      ) : (
        <InlineAlert tone="ok" title={`All ${plural(counts.total - counts.paused, "check")} passing`}>
          {counts.paused > 0 && `${counts.paused} paused.`}
        </InlineAlert>
      )}

      <div className="mt-4">
        <StatStrip
          items={[
            {
              label: "Availability, 24h",
              value: percent(last24h.uptime),
              sub: `${percent(last7d.uptime)} over 7 days`,
            },
            { label: "p95 response, 24h", value: ms(last24h.p95Ms), sub: `p50 ${ms(last24h.p50Ms)}` },
            {
              label: "Runs, 24h",
              value: count(last24h.runs),
              sub: last24h.failures > 0 ? `${count(last24h.failures)} failed` : "none failed",
            },
            {
              label: "Open incidents",
              value: count(overview.openIncidents),
              tone: overview.openIncidents > 0 ? "bad" : undefined,
              sub: `${counts.failing} failing, ${counts.degraded} degraded`,
            },
          ]}
        />
      </div>

      <Section
        id="incidents"
        title="Recent incidents"
        actions={
          <Link to="/$org/incidents" params={{ org }} className="text-muted-foreground hover:text-foreground">
            View all
          </Link>
        }
      >
        <DataTable
          label="Recent incidents"
          rows={overview.recentIncidents}
          rowKey={(incident) => incident.id}
          columns={incidentColumns(org, checks)}
          empty={
            <EmptyState
              variant="inline"
              title="No incidents yet."
              description="They open when a check keeps failing."
            />
          }
        />
      </Section>

      <Section
        id="checks"
        title={attention.length > 0 ? "Checks, worst first" : "Checks"}
        actions={
          <Link
            to="/$org/$project/checks"
            params={{ org, project }}
            className="text-muted-foreground hover:text-foreground"
          >
            {checks.length > shown.length ? `View all ${count(checks.length)}` : "View all"}
          </Link>
        }
      >
        <DataTable label="Checks" rows={shown} rowKey={(check) => check.id} columns={columns} />
      </Section>

      <Section id="runs" title="Runs, last 24 hours" actions={<ChartLegend items={runsLegend} />}>
        <Panel className="px-2 pt-3 pb-1">
          <RunsChart series={overview.series} />
        </Panel>
      </Section>
    </Page>
  );
}

function incidentColumns(org: string, checks: { id: string; name: string }[]): Column<Schemas["IncidentBrief"]>[] {
  const name = new Map(checks.map((c) => [c.id, c.name]));
  return [
    { id: "status", header: "Status", width: "w-32", cell: (i) => <StatusBadge status={i.status} /> },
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
          {i.checkId ? (name.get(i.checkId) ?? "Deleted check") : i.title}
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
