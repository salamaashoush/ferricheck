import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useMemo, useState } from "react";
import { ListChecks, Plus } from "lucide-react";
import { z } from "zod";
import { checksQuery, environmentsQuery } from "#/api/queries";
import { CheckBulkBar } from "#/components/app/check-bulk";
import { checkColumns, sortChecks } from "#/components/app/check-columns";
import { KIND_GROUPS } from "#/components/app/check-form/kind-picker";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { Page, PageHeader } from "#/components/app/page";
import {
  NewInProject,
  ProjectFilter,
  facetOf,
  projectColumn,
  projectFacet,
  useProjectNames,
} from "#/components/app/scope";
import { KindIcon, kindLabel } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";

const STATUSES = ["all", "failing", "degraded", "passing", "paused", "pending"] as const;
const KINDS = KIND_GROUPS.flatMap((group) => group.kinds) as [CheckKind, ...CheckKind[]];
const list = z.array(z.string()).optional().catch(undefined);

export const checksSearch = z.object({
  q: z.string().optional(),
  status: z.enum(STATUSES).default("all"),
  kind: z.array(z.enum(KINDS)).optional().catch(undefined),
  tag: list,
  project: projectFacet,
  sort: z.enum(["name", "uptime", "last"]).optional(),
  desc: z.boolean().optional(),
});

export type ChecksSearch = z.infer<typeof checksSearch>;

/** Checks: a project's, or with `project` null every project's the caller reaches, with a Project facet. */
export function ChecksSection({
  org,
  project,
  filters,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  filters: ChecksSearch;
  onSearch: (patch: Partial<ChecksSearch>) => void;
}) {
  const facet = facetOf(project, filters.project);
  const { data: checks } = useSuspenseQuery(checksQuery(org, project, facet));
  const [query, setQuery] = useState(filters.q ?? "");
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const can = useRights(org);
  const names = useProjectNames(org);
  const environments = useQuery({ ...environmentsQuery(org, project ?? ""), enabled: Boolean(project) }).data;
  const environmentName = useMemo(() => new Map((environments ?? []).map((e) => [e.id, e.name])), [environments]);

  const visible = useMemo(() => {
    const q = filters.q?.toLowerCase();
    const matching = checks
      .filter((check) => filters.status === "all" || check.status === filters.status)
      .filter((check) => !filters.kind?.length || filters.kind.includes(check.kind))
      .filter((check) => !filters.tag?.length || check.tags.some((tag) => filters.tag!.includes(tag)))
      .filter((check) => !q || check.name.toLowerCase().includes(q) || check.tags.some((tag) => tag.includes(q)));
    return sortChecks(matching, filters.sort && { id: filters.sort, desc: filters.desc ?? false });
  }, [checks, filters]);

  // Only what is on screen stays selected, so a filter never hides a target.
  const chosen = useMemo(() => visible.filter((check) => selected.has(check.id)), [visible, selected]);

  const counts = useMemo(() => {
    const result: Record<string, number> = { all: checks.length };
    for (const check of checks) {
      result[check.status] = (result[check.status] ?? 0) + 1;
      result[`kind:${check.kind}`] = (result[`kind:${check.kind}`] ?? 0) + 1;
      for (const tag of check.tags) result[`tag:${tag}`] = (result[`tag:${tag}`] ?? 0) + 1;
    }
    return result;
  }, [checks]);
  const tags = useMemo(() => [...new Set(checks.flatMap((check) => check.tags))].sort(), [checks]);

  const active = [filters.kind?.length, filters.tag?.length, filters.q, facet.length].filter(Boolean).length;
  const filtered = active > 0 || filters.status !== "all";
  const clear = () => {
    setQuery("");
    set({ q: undefined, status: "all", kind: undefined, tag: undefined, project: undefined });
  };
  const many = (values: string[]) => (values.length > 0 ? values : undefined);
  const newCheck = (
    <NewInProject
      org={org}
      project={project}
      action="checks.edit"
      label="New check"
      icon={<Plus />}
      href={(slug) => `/${org}/${slug}/checks/new`}
    />
  );
  const columns = checkColumns({
    org,
    environmentName,
    onTag: (tag) => set({ tag: [...new Set([...(filters.tag ?? []), tag])] }),
  });
  if (!project)
    columns.splice(
      2,
      0,
      projectColumn(org, names, (check) => check.projectSlug),
    );
  const selectable = project !== null && (can.project(project, "checks.edit") || can.project(project, "checks.run"));

  return (
    <Page size="wide">
      <PageHeader
        title="Checks"
        description={
          project
            ? "Everything ferricheck runs for you, worst first."
            : "Every project's checks you can see, worst first. Each opens in its project."
        }
        actions={newCheck}
      />

      {(checks.length > 0 || facet.length > 0) && (
        <FilterBar active={active} onClear={clear}>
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
          <SearchField
            value={query}
            onChange={(value) => {
              setQuery(value);
              set({ q: value || undefined });
            }}
            placeholder="Search checks"
            label="Filter checks"
          />
          {!project && <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />}
          <FacetFilter
            title="Kind"
            options={KINDS.filter((kind) => counts[`kind:${kind}`]).map((kind) => ({
              value: kind,
              label: kindLabel(kind),
              count: counts[`kind:${kind}`],
              icon: <KindIcon kind={kind} />,
            }))}
            value={filters.kind ?? []}
            onChange={(kind) => set({ kind: many(kind) as CheckKind[] | undefined })}
          />
          {tags.length > 0 && (
            <FacetFilter
              title="Tag"
              options={tags.map((tag) => ({ value: tag, label: tag, count: counts[`tag:${tag}`] }))}
              value={filters.tag ?? []}
              onChange={(tag) => set({ tag: many(tag) })}
            />
          )}
        </FilterBar>
      )}

      <DataTable
        label="Checks"
        selection={selectable ? { selected, onChange: setSelected } : undefined}
        rows={visible}
        rowKey={(check) => check.id}
        columns={columns}
        sort={filters.sort && { id: filters.sort, desc: filters.desc ?? false }}
        onSort={(sort) => set({ sort: sort.id as ChecksSearch["sort"], desc: sort.desc })}
        empty={
          checks.length === 0 && !filtered ? (
            <EmptyState
              icon={ListChecks}
              title="No checks yet"
              description="Create one to start monitoring a URL, an API, a port or a sign-in flow."
              action={newCheck}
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
      {project && <CheckBulkBar org={org} project={project} checks={chosen} onClear={() => setSelected(new Set())} />}
    </Page>
  );
}
