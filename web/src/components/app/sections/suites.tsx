import { useInfiniteQuery } from "@tanstack/react-query";
import { FlaskConical } from "lucide-react";
import { useRef, useState } from "react";
import { z } from "zod";
import { suiteRunsQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { Page, PageHeader } from "#/components/app/page";
import { ProjectFilter, facetOf, projectColumn, projectFacet, useProjectNames } from "#/components/app/scope";
import { SuiteRunsTable } from "#/components/app/suites";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";

const STATUSES = ["all", "failed", "passed", "running", "not_judged", "cancelled"] as const;

export const suitesSearch = z.object({
  status: z.enum(STATUSES).default("all"),
  branch: z.string().optional(),
  project: projectFacet,
});

export type SuitesSearch = z.infer<typeof suitesSearch>;

/** Suite runs: a project's, or with `project` null every project's the caller reaches, with a Project facet. */
export function SuitesSection({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: SuitesSearch;
  onSearch: (patch: Partial<SuitesSearch>) => void;
}) {
  const [branch, setBranch] = useState(search.branch ?? "");
  const facet = facetOf(project, search.project);
  const names = useProjectNames(org);

  // Typing a branch name asks the server once it settles, not per key.
  const pending = useRef<ReturnType<typeof setTimeout>>(undefined);
  const onBranch = (value: string) => {
    setBranch(value);
    clearTimeout(pending.current);
    pending.current = setTimeout(() => set({ branch: value.trim() || undefined }), 300);
  };

  const runs = useInfiniteQuery(
    suiteRunsQuery(
      org,
      project,
      { branch: search.branch, status: search.status === "all" ? undefined : search.status },
      facet,
    ),
  );
  const filtered = search.status !== "all" || !!search.branch || facet.length > 0;
  const clear = () => {
    onBranch("");
    set({ status: "all", branch: undefined, project: undefined });
  };
  return (
    <Page size="wide">
      <PageHeader
        title="Suites"
        description={
          project
            ? "Test suites run from CI with ferricheck run, each spread across a pool's workers."
            : "Every project's suite runs you can see, newest first. Each opens in its project."
        }
      />
      <FilterBar active={(search.branch ? 1 : 0) + facet.length} onClear={clear}>
        <SegmentedControl
          label="Status"
          value={search.status}
          onChange={(status) => set({ status })}
          items={[
            { value: "all", label: "All" },
            { value: "failed", label: "Failed", tone: "bad" },
            { value: "passed", label: "Passed", tone: "ok" },
            { value: "running", label: "Running", tone: "info" },
            { value: "not_judged", label: "Not judged", tone: "neutral" },
          ]}
        />
        <SearchField value={branch} onChange={onBranch} placeholder="Search branches" label="Branch" />
        {!project && <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />}
      </FilterBar>
      <SuiteRunsTable
        org={org}
        projectColumn={project ? undefined : projectColumn(org, names, (run) => run.projectSlug)}
        runs={runs.data?.pages.flatMap((page) => page.items)}
        loading={runs.isPending}
        error={runs.error}
        onRetry={() => void runs.refetch()}
        pages={{
          hasMore: !!runs.hasNextPage,
          loading: runs.isFetchingNextPage,
          onLoad: () => void runs.fetchNextPage(),
        }}
        empty={
          filtered ? (
            <EmptyState
              icon={FlaskConical}
              title="No suite runs match these filters"
              description={search.branch ? `Nothing ran on branch "${search.branch}" with these filters.` : undefined}
              action={
                <Button variant="outline" size="sm" onClick={clear}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={FlaskConical}
              title="No suite runs yet"
              description="Run ferricheck run in a ferridriver project, locally or in CI, to start one."
            />
          )
        }
      />
    </Page>
  );
}
