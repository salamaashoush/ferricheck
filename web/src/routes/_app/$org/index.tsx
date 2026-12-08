import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowUpRight, FolderKanban, LayoutGrid, List, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { z } from "zod";
import type { Schemas } from "#/api/client";
import {
  deletedProjectsQuery,
  incidentsQuery,
  locationsQuery,
  membersQuery,
  orgQuery,
  overviewQuery,
  projectsQuery,
} from "#/api/queries";
import { ChartLegend, LatencyChart, RunsChart, latencyLegend, runsLegend } from "#/components/app/charts";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { InlineAlert } from "#/components/app/inline-alert";
import { NewProjectDialog, NewProjectForm } from "#/components/app/new-project";
import { Page, PageHeader, Panel } from "#/components/app/page";
import { RestoreProject, daysLeft } from "#/components/app/project-lifecycle";
import {
  LastSuiteRun,
  ProjectsTable,
  ROLE_LABEL,
  checksPassing,
  projectTrouble,
  sortProjects,
} from "#/components/app/projects-table";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot, projectTone, statusLabel } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { count, ms, percent } from "#/lib/format";
import { ACTIVE, incidentRef } from "#/lib/incidents";

const STATES = ["active", "archived", "deleted"] as const;
type State = (typeof STATES)[number];

export const Route = createFileRoute("/_app/$org/")({
  validateSearch: z.object({
    q: z.string().optional(),
    create: z.boolean().optional(),
    state: z.enum(STATES).optional(),
    view: z.enum(["grid", "list"]).optional(),
  }),
  staticData: { crumb: "Projects", section: "home" },
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(overviewQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  pendingComponent: () => <PageSkeleton template="dashboard" />,
  component: Projects,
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
        <PageHeader title="Projects" />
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
      <PageHeader title="Projects" />
      <Panel className="max-w-xl p-6 md:p-8">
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

/** A project as a card: its status, proportional health bar, checks, incidents, latest suite run and quick links. */
function ProjectCard({ org, project }: { org: string; project: Schemas["Project"] }) {
  const { passing, total } = checksPassing(project);
  const failing = project.counts.failingChecks;
  const degraded = project.counts.degradedChecks;
  const incidents = project.counts.openIncidents;
  const quickLinkClass =
    "relative z-10 rounded-sm text-muted-foreground transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none";
  return (
    <li className="relative flex min-w-0 flex-col gap-4 rounded-lg border bg-card p-5 transition-colors hover:border-border-strong focus-within:ring-2 focus-within:ring-ring">
      <div className="flex min-w-0 items-start gap-2.5">
        <StatusDot tone={projectTone(project.status)} className="mt-2" />
        <div className="min-w-0 flex-1">
          <Link
            to="/$org/$project"
            params={{ org, project: project.slug }}
            className="block truncate type-card-title outline-none after:absolute after:inset-0 after:rounded-lg"
          >
            {project.name}
            <span className="sr-only">, {statusLabel(project.status)}</span>
          </Link>
          <p className="truncate font-mono type-meta text-faint">{project.slug}</p>
        </div>
        {project.archivedAt ? (
          <Badge variant="outline">Archived</Badge>
        ) : (
          <span className="shrink-0 type-meta text-muted-foreground">{ROLE_LABEL[project.role]}</span>
        )}
      </div>
      <div
        className="flex h-1.5 w-full overflow-hidden rounded-full bg-muted"
        aria-label={
          total > 0
            ? `${count(passing)} passing, ${count(degraded)} degraded, ${count(failing)} failing of ${count(total)} checks`
            : "No checks"
        }
      >
        {total > 0 && passing > 0 && <span className="bg-uptime-ok" style={{ width: `${(passing / total) * 100}%` }} />}
        {total > 0 && degraded > 0 && <span className="bg-warn" style={{ width: `${(degraded / total) * 100}%` }} />}
        {total > 0 && failing > 0 && <span className="bg-bad" style={{ width: `${(failing / total) * 100}%` }} />}
      </div>
      <dl className="grid grid-cols-2 gap-3">
        <div className="min-w-0">
          <dt className="type-meta text-muted-foreground">Checks passing</dt>
          <dd className={passing < total ? "tabular-nums" : "text-muted-foreground tabular-nums"}>
            {count(passing)} of {count(total)}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="type-meta text-muted-foreground">Open incidents</dt>
          <dd className={incidents > 0 ? "text-bad-foreground tabular-nums" : "text-faint tabular-nums"}>
            {count(incidents)}
          </dd>
        </div>
        <div className="col-span-2 min-w-0">
          <dt className="type-meta text-muted-foreground">Latest suite run</dt>
          <dd className="min-w-0">
            <LastSuiteRun project={project} />
          </dd>
        </div>
      </dl>
      <div className="-mx-5 -mb-1 flex items-center gap-3 border-t px-5 pt-3 type-meta">
        <Link to="/$org/$project/checks" params={{ org, project: project.slug }} className={quickLinkClass}>
          Checks
        </Link>
        <Link to="/$org/$project/incidents" params={{ org, project: project.slug }} className={quickLinkClass}>
          Incidents
        </Link>
        <Link to="/$org/$project/settings" params={{ org, project: project.slug }} className={quickLinkClass}>
          Settings
        </Link>
      </div>
    </li>
  );
}

function incidentColumns(org: string, names: Map<string, string>): Column<Schemas["Incident"]>[] {
  return [
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (i) => <StatusBadge status={i.status} />,
    },
    {
      id: "incident",
      header: "Incident",
      grow: true,
      cell: (i) => (
        <span className="flex min-w-0 flex-col">
          <Link
            to="/$org/$project/incidents/$incidentId"
            params={{ org, project: i.projectSlug, incidentId: i.id }}
            className={`block truncate ${rowLink}`}
          >
            <span className="text-muted-foreground tabular-nums">{incidentRef(i)}</span> {i.title}
          </Link>
          <Truncate className={`type-meta text-muted-foreground ${aboveRowLink}`}>
            {names.get(i.projectSlug) ?? i.projectSlug}
          </Truncate>
        </span>
      ),
    },
    {
      id: "duration",
      header: "Open for",
      align: "end",
      width: "w-24",
      cell: (i) => <Elapsed from={i.openedAt} to={i.resolvedAt} />,
    },
  ];
}

function deletedColumns(org: string): Column<Schemas["DeletedProject"]>[] {
  return [
    {
      id: "name",
      header: "Project",
      grow: true,
      cell: (p) => (
        <span className="flex min-w-0 items-baseline gap-2">
          <span className="truncate font-medium">{p.name}</span>
          <span className="hidden truncate font-mono type-meta text-faint sm:inline">{p.slug}</span>
        </span>
      ),
    },
    {
      id: "deleted",
      header: "Deleted",
      hideBelow: "md",
      width: "w-64",
      cell: (p) => (
        <span className="text-muted-foreground">
          <Timestamp iso={p.deletedAt} />
          {p.deletedBy && ` by ${p.deletedBy}`}
        </span>
      ),
    },
    {
      id: "left",
      header: "Purged in",
      align: "end",
      width: "w-28",
      cell: (p) => {
        const days = daysLeft(p);
        return (
          <span className="tabular-nums" suppressHydrationWarning>
            {days === 1 ? "1 day" : `${days} days`}
          </span>
        );
      },
    },
    {
      id: "restore",
      header: <span className="sr-only">Restore</span>,
      align: "end",
      width: "w-32",
      cell: (p) => <RestoreProject org={org} project={p} />,
    },
  ];
}

/** Compact 24h runs + response time summary across the organization. */
function OrgTelemetry({ overview }: { overview: Schemas["Overview"] }) {
  const { last24h, series } = overview;
  const hasLatency = series.some((point) => point.p50Ms != null || point.p95Ms != null);
  if (last24h.runs === 0 && !hasLatency) return null;
  return (
    <div className="mb-8 grid grid-cols-1 gap-4 lg:grid-cols-2">
      <Panel className="px-4 pt-3.5 pb-2">
        <div className="mb-2 flex flex-wrap items-baseline justify-between gap-2">
          <div className="flex flex-wrap items-baseline gap-2">
            <h2 className="type-subheading">Runs, 24h</h2>
            <span className="type-meta text-muted-foreground tabular-nums">
              {plural(last24h.runs, "run")}
              {last24h.failures > 0 && <span className="text-bad-foreground"> · {count(last24h.failures)} failed</span>}
            </span>
          </div>
          <ChartLegend items={runsLegend()} />
        </div>
        <RunsChart series={series} className="h-32" />
      </Panel>
      <Panel className="px-4 pt-3.5 pb-2">
        <div className="mb-2 flex flex-wrap items-baseline justify-between gap-2">
          <div className="flex flex-wrap items-baseline gap-2">
            <h2 className="type-subheading">Response time, 24h</h2>
            {last24h.p50Ms != null && (
              <span className="type-meta text-muted-foreground tabular-nums">
                p50 {ms(last24h.p50Ms)}
                {last24h.p95Ms != null && ` · p95 ${ms(last24h.p95Ms)}`}
              </span>
            )}
          </div>
          {hasLatency && <ChartLegend items={latencyLegend()} />}
        </div>
        {hasLatency ? (
          <LatencyChart series={series} className="h-32" />
        ) : (
          <EmptyState variant="inline" title="No latency data in the last 24 hours." />
        )}
      </Panel>
    </div>
  );
}

/** The side column: how the projects are doing, and what is open across them. */
function Health({ org, projects }: { org: string; projects: Schemas["Project"][] }) {
  const { data: overview } = useSuspenseQuery(overviewQuery(org));
  const incidents = useInfiniteQuery(incidentsQuery(org, null, ACTIVE));
  const locations = useQuery(locationsQuery(org));
  const names = new Map(projects.map((p) => [p.slug, p.name]));
  const live = projects.filter((p) => !p.archivedAt);
  const failing = sortProjects(live).filter((p) => p.status === "failing");
  const open = incidents.data?.pages.flatMap((page) => page.items).slice(0, 6);
  const { checks, last7d } = overview;
  const enabledChecks = Math.max(0, checks.total - checks.paused);
  const offlineLocations = (locations.data ?? []).filter(
    (location) => location.attention || (location.runnersOnline === 0 && (location.checks > 0 || location.queued > 0)),
  );
  const rows: {
    label: string;
    value: string;
    bad: boolean;
    note?: string;
    to?: "/$org/checks" | "/$org/incidents";
    search?: { status: "failing" };
  }[] = [
    {
      label: "Projects failing",
      value: `${count(failing.length)} of ${count(live.length)}`,
      bad: failing.length > 0,
      note: failing.length > 0 ? list(failing.slice(0, 2).map(projectTrouble)) : undefined,
    },
    {
      label: "Checks failing",
      value: `${count(checks.failing)} of ${count(checks.total)}`,
      bad: checks.failing > 0,
      to: "/$org/checks",
      search: { status: "failing" },
    },
    {
      label: "Open incidents",
      value: count(overview.openIncidents),
      bad: overview.openIncidents > 0,
      to: "/$org/incidents",
    },
    { label: "Uptime, 7 days", value: percent(last7d.uptime), bad: false },
  ];
  return (
    <aside aria-label="Health" className="flex min-w-0 flex-col gap-8">
      <section aria-labelledby="health-title">
        <h2 id="health-title" className="mb-3 type-heading">
          Health
        </h2>
        <dl className="divide-y overflow-hidden rounded-lg border bg-card">
          {rows.map((row) => {
            const inner = (
              <>
                <div className="flex items-baseline justify-between gap-3">
                  <dt className="inline-flex items-center gap-1 text-muted-foreground">
                    {row.label}
                    {row.to && <ArrowUpRight className="size-3 text-faint" aria-hidden />}
                  </dt>
                  <dd className={row.bad ? "font-medium text-bad-foreground tabular-nums" : "font-medium tabular-nums"}>
                    {row.value}
                  </dd>
                </div>
                {row.note && <p className="truncate type-meta text-muted-foreground">{row.note}</p>}
              </>
            );
            return row.to ? (
              <div key={row.label} className="relative transition-colors hover:bg-accent/50">
                <Link
                  to={row.to}
                  params={{ org }}
                  search={row.search}
                  className="flex flex-col gap-0.5 px-4 py-3 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
                >
                  {inner}
                </Link>
              </div>
            ) : (
              <div key={row.label} className="flex flex-col gap-0.5 px-4 py-3">
                {inner}
              </div>
            );
          })}
        </dl>
        {enabledChecks > 0 && offlineLocations.length > 0 && (
          <InlineAlert
            tone="warn"
            className="mt-3"
            title={
              offlineLocations.length === 1
                ? `No online runners at ${offlineLocations[0]!.name}`
                : `${count(offlineLocations.length)} locations have no online runners`
            }
            action={
              <Link
                to="/$org/locations"
                params={{ org }}
                className="inline-flex items-center gap-1 font-medium text-link hover:underline"
              >
                Locations
                <ArrowUpRight className="size-3.5" aria-hidden />
              </Link>
            }
          >
            {offlineLocations.length > 1
              ? `${list(offlineLocations.slice(0, 2).map((l) => l.name))}${offlineLocations.length > 2 ? ` and ${offlineLocations.length - 2} more` : ""}. Checks assigned there stay pending until a runner connects.`
              : "Checks assigned there stay pending until a runner connects."}
          </InlineAlert>
        )}
      </section>
      <section aria-labelledby="open-incidents-title">
        <div className="mb-3 flex items-baseline justify-between gap-3">
          <h2 id="open-incidents-title" className="type-heading">
            Open incidents
          </h2>
          <Link to="/$org/incidents" params={{ org }} className="text-muted-foreground hover:text-foreground">
            View all
          </Link>
        </div>
        <DataTable
          label="Open incidents"
          rows={open}
          loading={incidents.isPending}
          error={incidents.error}
          onRetry={() => void incidents.refetch()}
          rowKey={(incident) => incident.id}
          columns={incidentColumns(org, names)}
          empty={<EmptyState variant="inline" title="No open incidents" />}
        />
      </section>
    </aside>
  );
}

/**
 * The organization's home: its projects, worst first, as cards or a list,
 * with the open incidents and how they are doing beside them.
 */
function Projects() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: overview } = useSuspenseQuery(overviewQuery(org));
  const deleted = useQuery(deletedProjectsQuery(org));
  const [query, setQuery] = useState(search.q ?? "");
  const [creating, setCreating] = useCreateDialog();
  const create = organization.can.includes("projects.create");
  const restorable = deleted.data ?? [];
  if (projects.length === 0 && restorable.length === 0) return <NoProject org={org} organization={organization} />;

  const state: State = search.state ?? "active";
  const view = search.view ?? "grid";
  const needle = search.q?.toLowerCase();
  const matches = (p: { name: string; slug: string }) =>
    !needle || p.name.toLowerCase().includes(needle) || p.slug.includes(needle);
  const active = projects.filter((p) => !p.archivedAt);
  const archived = projects.filter((p) => p.archivedAt);
  const shown = sortProjects((state === "archived" ? archived : active).filter(matches));
  const set = (patch: Partial<typeof search>) =>
    void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true });
  const clear = () => {
    setQuery("");
    set({ q: undefined });
  };
  const noMatch = (
    <EmptyState
      icon={FolderKanban}
      title={`No project matches "${search.q}"`}
      description="Search by a project's name or slug."
      action={
        <Button variant="outline" size="sm" onClick={clear}>
          Clear filters
        </Button>
      }
    />
  );
  const empty =
    state === "archived" ? (
      <EmptyState
        icon={FolderKanban}
        title="No archived project"
        description="An archived project keeps its history and runs nothing, for a product that is retired."
      />
    ) : (
      <EmptyState
        icon={FolderKanban}
        title="Every project is archived"
        description="Archived lists them; restore one to run it again."
      />
    );
  return (
    <Page>
      <PageHeader
        title="Projects"
        meta={[`${plural(active.length, "project")} you reach`]}
        actions={
          create && (
            <Button onClick={() => setCreating(true)}>
              <Plus /> New project
            </Button>
          )
        }
      />
      <OrgTelemetry overview={overview} />
      <div className="grid grid-cols-1 gap-x-8 gap-y-10 xl:grid-cols-[minmax(0,1fr)_320px]">
        <div className="min-w-0">
          <FilterBar active={search.q ? 1 : 0} onClear={clear}>
            <SearchField
              value={query}
              onChange={(value) => {
                setQuery(value);
                set({ q: value || undefined });
              }}
              placeholder="Search projects"
              label="Filter projects"
            />
            <SegmentedControl
              label="Projects to show"
              value={state}
              onChange={(next) => set({ state: next === "active" ? undefined : next })}
              items={[
                { value: "active", label: "Active", count: active.length },
                {
                  value: "archived",
                  label: "Archived",
                  count: archived.length,
                },
                {
                  value: "deleted",
                  label: "Recently deleted",
                  count: restorable.length,
                },
              ]}
            />
            {state !== "deleted" && (
              <ToggleGroup
                type="single"
                variant="outline"
                size="sm"
                className="ml-auto"
                aria-label="Show projects as"
                value={view}
                onValueChange={(next) => next && set({ view: next === "grid" ? undefined : (next as "list") })}
              >
                <ToggleGroupItem value="grid" aria-label="Grid">
                  <LayoutGrid />
                </ToggleGroupItem>
                <ToggleGroupItem value="list" aria-label="List">
                  <List />
                </ToggleGroupItem>
              </ToggleGroup>
            )}
          </FilterBar>
          {state === "deleted" ? (
            <DataTable
              label="Recently deleted projects"
              rows={deleted.data?.filter(matches)}
              loading={deleted.isPending}
              error={deleted.error}
              onRetry={() => void deleted.refetch()}
              rowKey={(p) => p.id}
              columns={deletedColumns(org)}
              footer={
                restorable.length > 0 && (
                  <p className="border-t px-4 py-3 type-meta text-muted-foreground">
                    Each is purged 30 days after it was deleted, with its runs and stored artifacts. Its admins and the
                    organization's admins can restore it until then.
                  </p>
                )
              }
              empty={
                needle ? (
                  noMatch
                ) : (
                  <EmptyState
                    icon={Trash2}
                    title="No recently deleted project"
                    description="A project its admins delete stays here for 30 days, to restore."
                  />
                )
              }
            />
          ) : view === "list" ? (
            <ProjectsTable org={org} projects={shown} empty={needle ? noMatch : empty} />
          ) : shown.length > 0 ? (
            <ul aria-label="Projects" className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,20rem),1fr))] gap-4">
              {shown.map((project) => (
                <ProjectCard key={project.id} org={org} project={project} />
              ))}
            </ul>
          ) : (
            <Panel>{needle ? noMatch : empty}</Panel>
          )}
        </div>
        <Health org={org} projects={projects} />
      </div>
      {create && <NewProjectDialog org={org} orgName={organization.name} open={creating} onOpenChange={setCreating} />}
    </Page>
  );
}
