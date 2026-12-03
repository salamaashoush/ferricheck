import { keepPreviousData, useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { useMemo, useState } from "react";
import { ListChecks, Plus, Radar } from "lucide-react";
import { checksPageQuery, environmentsQuery } from "#/api/queries";
import { CheckBulkBar } from "#/components/app/check-bulk";
import { checkColumns } from "#/components/app/check-columns";
import { DataTable, LoadMore } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { SavedViews, hideable, replacing } from "#/components/app/saved-views";
import { Page, PageHeader } from "#/components/app/page";
import { NewInProject, ProjectFilter, projectColumn, useProjectNames } from "#/components/app/scope";
import { KindIcon, kindLabel } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useUrlProbe } from "#/components/app/url-probe";
import { useRights } from "#/hooks/use-rights";
import { CHECK_KINDS } from "#/lib/check-kinds";
import { Button } from "#/components/ui/button";
import { checksPageFilter, checksSearch, facetOf } from "#/lib/search";
import type { ChecksSearch } from "#/lib/search";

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
  const pages = useInfiniteQuery({
    ...checksPageQuery(org, project, facet, checksPageFilter(filters)),
    placeholderData: keepPreviousData,
  });
  const visible = useMemo(() => pages.data?.pages.flatMap((page) => page.items) ?? [], [pages.data]);
  const counts = pages.data?.pages[0]?.counts;
  const [query, setQuery] = useState(filters.q ?? "");
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const can = useRights(org);
  const openUrlProbe = useUrlProbe();
  const names = useProjectNames(org);
  const environments = useQuery({ ...environmentsQuery(org, project ?? ""), enabled: Boolean(project) }).data;
  const environmentName = useMemo(() => new Map((environments ?? []).map((e) => [e.id, e.name])), [environments]);

  // Only what is on screen stays selected, so a filter never hides a target.
  const chosen = useMemo(() => visible.filter((check) => selected.has(check.id)), [visible, selected]);

  const total = counts?.all ?? 0;
  const tags = useMemo(() => Object.keys(counts?.tags ?? {}).sort(), [counts]);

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
  const canProbe = project !== null && (can.project(project, "checks.run") || can.project(project, "checks.edit"));
  const headerActions = (
    <>
      {canProbe && (
        <Button variant="outline" onClick={() => openUrlProbe({ org, project })}>
          <Radar /> Probe URL
        </Button>
      )}
      {newCheck}
    </>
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
    <Page>
      <PageHeader
        title="Checks"
        description={
          project
            ? "Everything ferricheck runs for you, worst first."
            : "Every project's checks you can see, worst first. Each opens in its project."
        }
        actions={headerActions}
      />

      {(total > 0 || facet.length > 0) && (
        <FilterBar
          active={active}
          onClear={clear}
          end={
            <SavedViews
              org={org}
              project={project}
              list="checks"
              search={filters}
              blank={checksSearch.parse({})}
              onApply={(next) => {
                setQuery(typeof next.q === "string" ? next.q : "");
                set(replacing(filters, next));
              }}
              columns={hideable(columns)}
            />
          }
        >
          <SegmentedControl
            label="Status"
            value={filters.status === "pending" && (counts?.pending ?? 0) === 0 ? "all" : filters.status}
            onChange={(status) => set({ status })}
            items={[
              { value: "all", label: "All", count: total },
              { value: "failing", label: "Failing", count: counts?.failing ?? 0, tone: "bad" },
              { value: "degraded", label: "Degraded", count: counts?.degraded ?? 0, tone: "warn" },
              { value: "passing", label: "Passing", count: counts?.passing ?? 0, tone: "ok" },
              ...((counts?.pending ?? 0) > 0 || filters.status === "pending"
                ? [{ value: "pending" as const, label: "Pending", count: counts?.pending ?? 0, tone: "info" as const }]
                : []),
              { value: "paused", label: "Paused", count: counts?.paused ?? 0, tone: "neutral" },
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
            options={CHECK_KINDS.filter((kind) => counts?.kinds[kind]).map((kind) => ({
              value: kind,
              label: kindLabel(kind),
              count: counts?.kinds[kind],
              icon: <KindIcon kind={kind} />,
            }))}
            value={filters.kind ?? []}
            onChange={(kind) => set({ kind: many(kind) as CheckKind[] | undefined })}
          />
          {tags.length > 0 && (
            <FacetFilter
              title="Tag"
              options={tags.map((tag) => ({ value: tag, label: tag, count: counts?.tags[tag] }))}
              value={filters.tag ?? []}
              onChange={(tag) => set({ tag: many(tag) })}
            />
          )}
        </FilterBar>
      )}

      <DataTable
        label="Checks"
        selection={selectable ? { selected, onChange: setSelected } : undefined}
        rows={pages.data ? visible : undefined}
        loading={pages.isPending}
        error={pages.error}
        onRetry={() => void pages.refetch()}
        rowKey={(check) => check.id}
        columns={columns}
        hidden={filters.cols}
        sort={filters.sort && { id: filters.sort, desc: filters.desc ?? false }}
        onSort={(sort) => set({ sort: sort.id as ChecksSearch["sort"], desc: sort.desc })}
        footer={
          pages.data && (
            <LoadMore
              shown={visible.length}
              hasMore={!!pages.hasNextPage}
              loading={pages.isFetchingNextPage}
              onLoad={() => void pages.fetchNextPage()}
            />
          )
        }
        empty={
          total === 0 && !filtered ? (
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
