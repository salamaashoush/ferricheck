import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Activity } from "lucide-react";
import { locationNamesQuery, projectRunsQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { Page, PageHeader } from "#/components/app/page";
import { RUN_COLUMNS, RunsTable } from "#/components/app/runs-table";
import { SavedViews, replacing } from "#/components/app/saved-views";
import { ProjectFilter, projectColumn, useProjectNames } from "#/components/app/scope";
import { SegmentedControl } from "#/components/app/toolbar";
import { facetOf, runsSearch } from "#/lib/search";
import type { RunsSearch } from "#/lib/search";

const EMPTY = {
  failures: {
    title: "No failed runs",
    description: "Nothing has failed in the retained history. Switch to All to see every run.",
  },
  flaky: {
    title: "No flaky runs",
    description: "No check has needed a retry to pass in the retained history.",
  },
  all: { title: "No runs yet", description: "Runs appear here as soon as a check runs." },
};

/** Runs: a project's, or with `project` null every project's the caller reaches, with a Project facet. */
export function RunsSection({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: RunsSearch;
  onSearch: (patch: Partial<RunsSearch>) => void;
}) {
  const { status } = search;
  const facet = facetOf(project, search.project);
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const names = useProjectNames(org);
  const runs = useInfiniteQuery(projectRunsQuery(org, project, status, facet));
  return (
    <Page>
      <PageHeader
        title="Runs"
        description={
          project
            ? "Every result from every check, newest first."
            : "Every result from every project's checks you can see, newest first."
        }
      />
      <FilterBar
        active={facet.length}
        onClear={() => set({ project: undefined })}
        end={
          <SavedViews
            org={org}
            project={project}
            list="runs"
            search={search}
            blank={runsSearch.parse({})}
            onApply={(next) => set(replacing(search, next))}
            columns={project ? RUN_COLUMNS : [...RUN_COLUMNS, { id: "project", label: "Project" }]}
          />
        }
      >
        <SegmentedControl
          label="Runs"
          value={status}
          onChange={(value) => set({ status: value })}
          items={[
            { value: "failures", label: "Failures", tone: "bad" },
            { value: "flaky", label: "Flaky", tone: "warn" },
            { value: "all", label: "All" },
          ]}
        />
        {!project && <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />}
      </FilterBar>
      <RunsTable
        org={org}
        showCheck
        projectColumn={project ? undefined : projectColumn(org, names, (run) => run.projectSlug, { hideBelow: "lg" })}
        runs={runs.data?.pages.flatMap((page) => page.items)}
        hidden={search.cols}
        locationName={new Map(locations.map((l) => [l.id, l.name]))}
        loading={runs.isPending}
        error={runs.error}
        onRetry={() => void runs.refetch()}
        pages={{
          hasMore: !!runs.hasNextPage,
          loading: runs.isFetchingNextPage,
          onLoad: () => void runs.fetchNextPage(),
        }}
        empty={<EmptyState icon={Activity} title={EMPTY[status].title} description={EMPTY[status].description} />}
      />
    </Page>
  );
}
