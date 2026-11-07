import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight, FileChartColumn, Plus } from "lucide-react";
import {
  checksQuery,
  meQuery,
  projectLocationsQuery,
  overviewQuery,
  projectsQuery,
  setupQuery,
  suiteRunsQuery,
} from "#/api/queries";
import type { Schemas } from "#/api/client";
import { ChartLegend, RunsChart, runsLegend } from "#/components/app/charts";
import { CodeBlock } from "#/components/app/code-block";
import { DocsLink } from "#/components/app/docs-link";
import { checkColumns, sortChecks } from "#/components/app/check-columns";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { QuickStart } from "#/components/app/quick-start";
import { SetupGuidePage, SetupGuideSection, useSetupGuide } from "#/components/app/setup-guide";
import { useRights } from "#/hooks/use-rights";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge } from "#/components/app/status";
import { SuiteRunsTable } from "#/components/app/suites";
import { Button } from "#/components/ui/button";
import { Elapsed, Timestamp } from "#/components/app/time";
import { count, ms, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/")({
  staticData: { crumb: "Overview", section: "home" },
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(overviewQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(checksQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
      context.queryClient.ensureInfiniteQueryData(suiteRunsQuery(params.org, params.project, {})),
      context.queryClient.ensureQueryData(setupQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(meQuery),
    ]),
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
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const suiteRuns = useSuspenseInfiniteQuery(suiteRunsQuery(org, project, {}));
  const suites = suiteRuns.data.pages.flatMap((page) => page.items);
  const can = useRights(org);

  const current = projects.find((p) => p.slug === project);
  const empty = checks.length === 0 && overview.suiteRuns.finished === 0 && suites.length === 0;
  const guide = useSetupGuide(org, project);

  // The guide is the whole page until the first run arrives; from then the
  // dashboard says how the checks are, with the steps left under it.
  const waiting = empty || checks.every((check) => check.status === "pending");
  if (waiting && guide.open && current) {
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
                  <Link
                    to="/$org/$project/drafts"
                    params={{ org, project }}
                    search={{ create: true }}
                    className="text-link hover:underline"
                  >
                    Write one with AI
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
  const attention = sortChecks(checks).filter((c) => c.status === "failing" || c.status === "degraded");
  const shown = sortChecks(checks).slice(0, 10);
  const columns = checkColumns({ org, actions: false }).filter((c) =>
    ["name", "status", "uptime", "duration", "last"].includes(c.id),
  );

  return (
    <Page>
      <PageHeader
        title="Overview"
        meta={[plural(counts.total, "check"), plural(locations.length, "location")]}
        actions={
          <Button variant="outline" asChild>
            <Link to="/$org/$project/reports" params={{ org, project }}>
              <FileChartColumn /> SLA report
            </Link>
          </Button>
        }
      />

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
                to="/$org/$project/incidents"
                params={{ org, project }}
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
      ) : counts.total > 0 && counts.paused === counts.total ? (
        <InlineAlert tone="neutral" title="Every check is paused">
          {current?.archivedAt
            ? "Archiving paused them; restoring the project resumes them."
            : `${plural(counts.paused, "check")} run nowhere until resumed.`}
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
              label: "Checks passing",
              value: `${count(counts.passing)} of ${count(counts.total)}`,
              tone: counts.failing > 0 ? "bad" : undefined,
              sub:
                [counts.failing > 0 && `${counts.failing} failing`, counts.paused > 0 && `${counts.paused} paused`]
                  .filter(Boolean)
                  .join(", ") || `p95 ${ms(last24h.p95Ms)} today`,
            },
            {
              label: "Uptime, 7 days",
              value: percent(last7d.uptime),
              sub: `${percent(last24h.uptime)} over 24 hours`,
            },
            {
              label: "Suite pass rate, 30 days",
              value:
                overview.suiteRuns.finished > 0
                  ? percent(overview.suiteRuns.passed / overview.suiteRuns.finished)
                  : "None",
              sub:
                overview.suiteRuns.finished > 0
                  ? `${plural(overview.suiteRuns.finished, "run")} on the default branch`
                  : "no runs on the default branch",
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

      {current && <SetupGuideSection org={org} project={current} />}

      <Section
        id="incidents"
        title="Recent incidents"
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
