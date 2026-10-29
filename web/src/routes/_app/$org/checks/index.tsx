import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useMemo, useState } from "react";
import { CircleDot, ListChecks, Plus, Sparkles, X } from "lucide-react";
import { z } from "zod";
import { checksQuery, environmentsQuery, locationsQuery, projectsQuery } from "#/api/queries";
import { CheckBulkBar } from "#/components/app/check-bulk";
import { checkColumns, sortChecks } from "#/components/app/check-columns";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { kindLabel } from "#/components/app/status";
import { SearchField, SegmentedControl, Toolbar } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const STATUSES = ["all", "failing", "degraded", "passing", "paused", "pending"] as const;
const KINDS = ["http", "tcp", "browser", "performance", "heartbeat"] as const;

const search = z.object({
  q: z.string().optional(),
  status: z.enum(STATUSES).default("all"),
  kind: z.enum(["all", ...KINDS]).default("all"),
  project: z.string().optional(),
  tag: z.string().optional(),
  sort: z.enum(["name", "uptime", "last"]).optional(),
  desc: z.boolean().optional(),
});

export const Route = createFileRoute("/_app/$org/checks/")({
  validateSearch: search,
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(checksQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Checks · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Checks,
});

type Filters = z.infer<typeof search>;

function Checks() {
  const { org } = Route.useParams();
  const filters = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const [query, setQuery] = useState(filters.q ?? "");
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const locationName = useMemo(() => new Map(locations.map((l) => [l.id, l.name])), [locations]);
  const environments = useQuery(environmentsQuery(org)).data;
  const environmentName = useMemo(() => new Map((environments ?? []).map((e) => [e.id, e.name])), [environments]);

  const set = (patch: Partial<Filters>) => navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true });

  const visible = useMemo(() => {
    const q = filters.q?.toLowerCase();
    const matching = checks
      .filter((check) => filters.status === "all" || check.status === filters.status)
      .filter((check) => filters.kind === "all" || check.kind === filters.kind)
      .filter((check) => !filters.project || check.projectId === filters.project)
      .filter((check) => !filters.tag || check.tags.includes(filters.tag))
      .filter((check) => !q || check.name.toLowerCase().includes(q) || check.tags.some((tag) => tag.includes(q)));
    return sortChecks(matching, filters.sort && { id: filters.sort, desc: filters.desc ?? false });
  }, [checks, filters]);

  // Only what is on screen stays selected, so a filter never hides a target.
  const chosen = useMemo(() => visible.map((check) => check.id).filter((id) => selected.has(id)), [visible, selected]);

  const counts = useMemo(() => {
    const result: Record<string, number> = { all: checks.length };
    for (const check of checks) result[check.status] = (result[check.status] ?? 0) + 1;
    return result;
  }, [checks]);

  const filtered =
    filters.status !== "all" || filters.kind !== "all" || !!filters.project || !!filters.tag || !!filters.q;
  const clear = () => {
    setQuery("");
    set({ q: undefined, status: "all", kind: "all", project: undefined, tag: undefined });
  };

  return (
    <Page>
      <PageHeader
        title="Checks"
        description="Everything ferricheck runs for you, worst first."
        actions={
          <>
            <Button variant="outline" asChild>
              <Link to="/$org/recordings" params={{ org }} search={{ create: true }}>
                <CircleDot /> Record
              </Link>
            </Button>
            <Button variant="outline" asChild>
              <Link to="/$org/drafts" params={{ org }}>
                <Sparkles /> Write with AI
              </Link>
            </Button>
            <Button asChild>
              <Link to="/$org/checks/new" params={{ org }}>
                <Plus /> New check
              </Link>
            </Button>
          </>
        }
      />

      {checks.length > 0 && (
        <Toolbar
          end={
            <>
              <Select value={filters.kind} onValueChange={(kind) => set({ kind: kind as Filters["kind"] })}>
                <SelectTrigger aria-label="Kind" className="w-36">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">All kinds</SelectItem>
                  {KINDS.map((kind) => (
                    <SelectItem key={kind} value={kind}>
                      {kindLabel(kind)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              {projects.length > 1 && (
                <Select
                  value={filters.project ?? "all"}
                  onValueChange={(project) => set({ project: project === "all" ? undefined : project })}
                >
                  <SelectTrigger aria-label="Project" className="w-40">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="all">All projects</SelectItem>
                    {projects.map((project) => (
                      <SelectItem key={project.id} value={project.id}>
                        {project.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
            </>
          }
        >
          <SearchField
            value={query}
            onChange={(value) => {
              setQuery(value);
              set({ q: value || undefined });
            }}
            placeholder="Filter by name or tag"
            label="Filter checks"
          />
          <SegmentedControl
            label="Status"
            value={filters.status === "pending" ? "all" : filters.status}
            onChange={(status) => set({ status })}
            items={[
              { value: "all", label: "All", count: counts.all },
              { value: "failing", label: "Failing", count: counts.failing ?? 0, tone: "bad" },
              { value: "degraded", label: "Degraded", count: counts.degraded ?? 0, tone: "warn" },
              { value: "passing", label: "Passing", count: counts.passing ?? 0, tone: "ok" },
              { value: "paused", label: "Paused", count: counts.paused ?? 0, tone: "neutral" },
            ]}
          />
          {filters.tag && (
            <Button variant="outline" size="sm" onClick={() => set({ tag: undefined })}>
              Tag: {filters.tag} <X />
            </Button>
          )}
        </Toolbar>
      )}

      {chosen.length > 0 && <CheckBulkBar org={org} ids={chosen} onClear={() => setSelected(new Set())} />}

      <DataTable
        label="Checks"
        selection={{ selected, onChange: setSelected }}
        rows={visible}
        rowKey={(check) => check.id}
        columns={checkColumns({ org, locationName, environmentName, onTag: (tag) => set({ tag }) })}
        sort={filters.sort && { id: filters.sort, desc: filters.desc ?? false }}
        onSort={(sort) => set({ sort: sort.id as Filters["sort"], desc: sort.desc })}
        empty={
          checks.length === 0 ? (
            <EmptyState
              icon={ListChecks}
              title="No checks yet"
              description="Create one to start monitoring a URL, an API, a port or a sign-in flow."
              action={
                <Button asChild>
                  <Link to="/$org/checks/new" params={{ org }}>
                    <Plus /> New check
                  </Link>
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={ListChecks}
              title={filters.q ? `No checks match "${filters.q}"` : "No checks match these filters"}
              description="Clear the filters to see every check."
              action={
                filtered && (
                  <Button variant="outline" size="sm" onClick={clear}>
                    Clear filters
                  </Button>
                )
              }
            />
          )
        }
      />
    </Page>
  );
}
