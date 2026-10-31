import { Link, createFileRoute } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { FolderKanban, Plus } from "lucide-react";
import { useState } from "react";
import type { Schemas } from "#/api/client";
import { incidentsQuery, membersQuery, orgQuery, overviewQuery, projectsQuery } from "#/api/queries";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { NewProjectDialog, NewProjectForm } from "#/components/app/new-project";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { ProjectsTable, projectTrouble, sortProjects } from "#/components/app/projects-table";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge } from "#/components/app/status";
import { Elapsed } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { count, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/")({
  staticData: { crumb: "Overview" },
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(overviewQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Overview · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="dashboard" />,
  component: Overview,
});

function plural(n: number, word: string) {
  return `${count(n)} ${word}${n === 1 ? "" : "s"}`;
}

/** Names in a sentence: "A", "A and B", "A, B and C". */
function list(names: string[]) {
  return names.length <= 1 ? (names[0] ?? "") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
}

/** The organization's owners and admins, whom someone with no project asks. */
function Admins({ org }: { org: string }) {
  const members = useQuery(membersQuery(org));
  const admins = (members.data ?? []).filter((m) => (m.role === "owner" || m.role === "admin") && !m.suspended);
  if (admins.length === 0) return "An admin of the organization can add you to one.";
  return `${list(admins.map((m) => m.name))} ${admins.length === 1 ? "is its admin and" : "are its admins and"} can add you to one.`;
}

function NoProject({ org, organization }: { org: string; organization: Schemas["Organization"] }) {
  if (!organization.can.includes("projects.create")) {
    return (
      <Page>
        <PageHeader title="Overview" />
        <Panel>
          <EmptyState
            icon={FolderKanban}
            title={`You have not been added to a project in ${organization.name} yet.`}
            description={<Admins org={org} />}
          />
        </Panel>
      </Page>
    );
  }
  return (
    <Page>
      <PageHeader title="Overview" />
      <Panel className="mx-auto max-w-xl p-6 md:p-8">
        <div className="mb-6 flex flex-col gap-1.5">
          <h2 className="type-card-title">Create your first project</h2>
          <p className="type-prose text-muted-foreground">
            A project is one team's or product's monitoring: its checks, suites, configuration and who may change them.
            Every page and deploy file names it.
          </p>
        </div>
        <NewProjectForm org={org} orgName={organization.name} />
      </Panel>
    </Page>
  );
}

function incidentColumns(org: string, projects: Schemas["Project"][]): Column<Schemas["Incident"]>[] {
  const name = new Map(projects.map((p) => [p.slug, p.name]));
  return [
    { id: "status", header: "Status", width: "w-32", cell: (i) => <StatusBadge status={i.status} /> },
    {
      id: "incident",
      header: "Incident",
      grow: true,
      cell: (i) => (
        <Link
          to="/$org/$project/incidents/$incidentId"
          params={{ org, project: i.projectSlug, incidentId: i.id }}
          className={`block truncate ${rowLink}`}
        >
          {i.checkName ?? i.title}
        </Link>
      ),
    },
    {
      id: "project",
      header: "Project",
      width: "w-48",
      hideBelow: "sm",
      cell: (i) => (
        <Link
          to="/$org/$project"
          params={{ org, project: i.projectSlug }}
          className={`block truncate text-muted-foreground hover:text-foreground ${aboveRowLink}`}
        >
          {name.get(i.projectSlug) ?? i.projectSlug}
        </Link>
      ),
    },
    {
      id: "cause",
      header: "Cause",
      hideBelow: "lg",
      width: "w-72 max-w-72",
      cell: (i) => (i.cause ? <Truncate className="text-muted-foreground">{i.cause}</Truncate> : null),
    },
    {
      id: "duration",
      header: "Open for",
      align: "end",
      width: "w-28",
      cell: (i) => <Elapsed from={i.openedAt} to={i.resolvedAt} />,
    },
  ];
}

function Overview() {
  const { org } = Route.useParams();
  const { data: overview } = useSuspenseQuery(overviewQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const incidents = useInfiniteQuery(incidentsQuery(org, null, "open"));
  const [creating, setCreating] = useState(false);

  if (projects.length === 0) return <NoProject org={org} organization={organization} />;

  // Archived projects are retired and run nothing; All projects lists them.
  const live = projects.filter((p) => !p.archivedAt);
  const sorted = sortProjects(live);
  const failing = sorted.filter((p) => p.status === "failing");
  const degraded = sorted.filter((p) => p.status === "degraded");
  const monitored = live.filter((p) => p.status !== "empty").length;
  const open = incidents.data?.pages.flatMap((page) => page.items).slice(0, 10);
  const create = organization.can.includes("projects.create");
  const { checks, last7d } = overview;
  const reach = plural(live.length, "project");

  return (
    <Page>
      <PageHeader title="Overview" meta={[`${reach} you reach`, plural(checks.total, "check")]} />

      {failing.length > 0 ? (
        <InlineAlert tone="bad" title={`${plural(failing.length, "project")} failing`}>
          {list(failing.slice(0, 3).map(projectTrouble))}
          {failing.length > 3 && ` and ${failing.length - 3} more`}
        </InlineAlert>
      ) : degraded.length > 0 ? (
        <InlineAlert tone="warn" title={`${plural(degraded.length, "project")} degraded`}>
          {list(degraded.slice(0, 3).map(projectTrouble))}
          {degraded.length > 3 && ` and ${degraded.length - 3} more`}
        </InlineAlert>
      ) : (
        <InlineAlert
          tone="ok"
          title={monitored > 0 ? `All ${plural(monitored, "project")} passing` : "Nothing is monitored yet"}
        >
          {monitored < live.length && `${live.length - monitored} with nothing to monitor yet.`}
        </InlineAlert>
      )}

      <div className="mt-4">
        <StatStrip
          items={[
            {
              label: "Projects failing",
              value: `${count(failing.length)} of ${count(live.length)}`,
              tone: failing.length > 0 ? "bad" : undefined,
              sub: degraded.length > 0 ? `${count(degraded.length)} degraded` : "none degraded",
            },
            {
              label: "Open incidents",
              value: count(overview.openIncidents),
              tone: overview.openIncidents > 0 ? "bad" : undefined,
              sub: `across the ${reach}`,
            },
            {
              label: "Checks failing",
              value: `${count(checks.failing)} of ${count(checks.total)}`,
              tone: checks.failing > 0 ? "bad" : undefined,
              sub: `${count(checks.degraded)} degraded, ${count(checks.paused)} paused`,
            },
            { label: "Uptime, 7 days", value: percent(last7d.uptime), sub: `${count(last7d.runs)} runs` },
          ]}
        />
      </div>

      <Section
        id="projects"
        title="Projects"
        actions={
          <>
            <Link to="/$org/projects" params={{ org }} className="text-muted-foreground hover:text-foreground">
              View all
            </Link>
            {create && (
              <Button size="sm" variant="outline" onClick={() => setCreating(true)}>
                <Plus /> New project
              </Button>
            )}
          </>
        }
      >
        <ProjectsTable
          org={org}
          projects={live}
          role={false}
          empty={
            <EmptyState
              variant="inline"
              title="Every project is archived"
              description="All projects lists them under Archived."
            />
          }
        />
      </Section>

      <Section
        id="incidents"
        title="Open incidents"
        actions={
          <Link to="/$org/incidents" params={{ org }} className="text-muted-foreground hover:text-foreground">
            View all
          </Link>
        }
      >
        <DataTable
          label="Open incidents"
          rows={open}
          loading={incidents.isPending}
          error={incidents.error}
          onRetry={() => void incidents.refetch()}
          rowKey={(incident) => incident.id}
          columns={incidentColumns(org, projects)}
          empty={<EmptyState variant="inline" title="No open incidents" description={`in the ${reach} you reach.`} />}
        />
      </Section>
      {create && <NewProjectDialog org={org} orgName={organization.name} open={creating} onOpenChange={setCreating} />}
    </Page>
  );
}
