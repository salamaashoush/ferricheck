import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight, Plus } from "lucide-react";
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
      <PageHeader title="Overview" meta={[plural(counts.total, "check"), plural(locations.length, "location")]} />

      <StatusLine
        org={org}
        project={project}
        counts={counts}
        openIncidents={overview.openIncidents}
        attention={attention.map((c) => c.name)}
        archived={Boolean(current?.archivedAt)}
      />

      <div className={counts.total > 0 ? "mt-4" : undefined}>
        <StatStrip
          items={[
            {
              label: "Checks passing",
              value: `${count(counts.passing)} of ${count(counts.total)}`,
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
              sub: last24h.uptime == null ? "No runs in the last 24 hours" : `${percent(last24h.uptime)} over 24 hours`,
            },
            {
              label: "Suite pass rate, 30 days",
              value:
                overview.suiteRuns.finished > 0
                  ? percent((overview.suiteRuns.passed / overview.suiteRuns.finished) * 100)
                  : "—",
              sub:
                overview.suiteRuns.finished > 0
                  ? `${plural(overview.suiteRuns.finished, "run")} on the default branch`
                  : "No runs on the default branch",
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
                can.project(project, "checks.edit") && (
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

      <Section id="runs" title="Runs, last 24 hours" actions={last24h.runs > 0 && <ChartLegend items={runsLegend} />}>
        {last24h.runs > 0 ? (
          <Panel className="px-2 pt-3 pb-1">
            <RunsChart series={overview.series} />
          </Panel>
        ) : (
          <Panel>
            <EmptyState variant="inline" title="No runs in the last 24 hours." />
          </Panel>
        )}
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
