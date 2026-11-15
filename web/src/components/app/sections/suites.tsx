import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { FlaskConical, Workflow } from "lucide-react";
import { useRef, useState } from "react";
import { suiteRunsQuery, suitesQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { SavedViews, replacing } from "#/components/app/saved-views";
import { NewInProject, ProjectFilter, projectColumn, useProjectNames } from "#/components/app/scope";
import { SUITE_RUN_COLUMNS, SuiteRunsTable, SuitesTable } from "#/components/app/suites";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { facetOf, suiteRunsSearch } from "#/lib/search";
import type { SuiteRunsSearch, SuitesSearch } from "#/lib/search";

/** A text search that asks the server once typing settles, not per key. */
function useSettled(initial: string | undefined, set: (value: string | undefined) => void) {
  const [text, setText] = useState(initial ?? "");
  const pending = useRef<ReturnType<typeof setTimeout>>(undefined);
  const onChange = (value: string) => {
    setText(value);
    clearTimeout(pending.current);
    pending.current = setTimeout(() => set(value.trim() || undefined), 300);
  };
  return [text, onChange] as const;
}

/** Set up CI: the project's page, or at organization level a choice of project. */
export function SetUpCi({ org, project }: { org: string; project: string | null }) {
  return (
    <NewInProject
      org={org}
      project={project}
      action="suites.run"
      label="Set up CI"
      size="sm"
      icon={<Workflow className="size-4" />}
      href={(slug) => `/${org}/${slug}/suites/setup`}
    />
  );
}

/** Suites: a project's, or with `project` null every reached project's, with a Project facet. */
export function SuitesPanel({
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
  const [text, onText] = useSettled(search.q, (q) => set({ q }));
  const facet = facetOf(project, search.project);
  const names = useProjectNames(org);
  const suites = useQuery(
    suitesQuery(org, project, { q: search.q, status: search.status === "all" ? undefined : search.status }, facet),
  );
  const filtered = search.status !== "all" || !!search.q || facet.length > 0;
  const clear = () => {
    onText("");
    set({ status: "all", q: undefined, project: undefined });
  };
  const listed = (suites.data?.length ?? 0) > 0;
  return (
    <>
      <PanelToolbar
        description={
          project
            ? "Every suite this project runs, each by its default branch's latest run."
            : "Every project's suites you can see, failing first. Each opens in its project."
        }
      >
        {listed && <SetUpCi org={org} project={project} />}
      </PanelToolbar>
      <div className="mb-3">
        <FilterBar active={(search.q ? 1 : 0) + facet.length} onClear={clear}>
          <SegmentedControl
            label="Status"
            value={search.status}
            onChange={(status) => set({ status })}
            items={[
              { value: "all", label: "All" },
              { value: "failed", label: "Failed", tone: "bad" },
              { value: "passed", label: "Passed", tone: "ok" },
              { value: "none", label: "No runs", tone: "neutral" },
            ]}
          />
          <SearchField value={text} onChange={onText} placeholder="Search suites" label="Suite" />
          {!project && <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />}
        </FilterBar>
      </div>
      <SuitesTable
        org={org}
        suites={suites.data}
        loading={suites.isPending}
        error={suites.error}
        onRetry={() => void suites.refetch()}
        projectColumn={project ? undefined : projectColumn(org, names, (suite) => suite.projectSlug)}
        empty={
          filtered ? (
            <EmptyState
              icon={FlaskConical}
              title="No suites match these filters"
              description={search.q ? `No suite's name or source has "${search.q}".` : undefined}
              action={
                <Button variant="outline" size="sm" onClick={clear}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={FlaskConical}
              title="No suites yet"
              description="A suite is a directory of ferridriver tests. It appears with its first run from a terminal in that directory, or from CI."
              action={
                <div className="flex w-full flex-col items-center gap-4">
                  <CodeBlock
                    language="shell"
                    code={project ? `ferricheck run --project ${project}` : "ferricheck run"}
                    label="Copy the command"
                    className="w-full text-left"
                  />
                  <SetUpCi org={org} project={project} />
                </div>
              }
            />
          )
        }
      />
    </>
  );
}

/**
 * Suite runs, newest first: a suite's when `suite` is given, else a
 * project's or every reached project's, with a Project facet.
 */
export function SuiteRunsPanel({
  org,
  project,
  suite,
  search,
  onSearch: set,
  description,
}: {
  org: string;
  project: string | null;
  suite?: string;
  search: SuiteRunsSearch;
  onSearch: (patch: Partial<SuiteRunsSearch>) => void;
  description: string;
}) {
  const [branch, onBranch] = useSettled(search.branch, (value) => set({ branch: value }));
  const facet = facetOf(project, search.project);
  const names = useProjectNames(org);
  const runs = useInfiniteQuery(
    suiteRunsQuery(
      org,
      project,
      { suite, branch: search.branch, status: search.status === "all" ? undefined : search.status },
      facet,
    ),
  );
  const filtered = search.status !== "all" || !!search.branch || facet.length > 0;
  const clear = () => {
    onBranch("");
    set({ status: "all", branch: undefined, project: undefined });
  };
  return (
    <>
      <PanelToolbar description={description} />
      <div className="mb-3">
        <FilterBar
          active={(search.branch ? 1 : 0) + facet.length}
          onClear={clear}
          end={
            !suite && (
              <SavedViews
                org={org}
                project={project}
                list="suite_runs"
                search={search}
                blank={suiteRunsSearch.parse({})}
                onApply={(next) => {
                  onBranch(typeof next.branch === "string" ? next.branch : "");
                  set(replacing(search, next));
                }}
                columns={project ? SUITE_RUN_COLUMNS : [...SUITE_RUN_COLUMNS, { id: "project", label: "Project" }]}
              />
            )
          }
        >
          <SegmentedControl
            label="Status"
            value={search.status}
            onChange={(status) => set({ status })}
            items={[
              { value: "all", label: "All" },
              { value: "running", label: "Running", tone: "info" },
              { value: "failed", label: "Failed", tone: "bad" },
              { value: "passed", label: "Passed", tone: "ok" },
              { value: "not_judged", label: "Not judged", tone: "neutral" },
              { value: "cancelled", label: "Cancelled", tone: "neutral" },
            ]}
          />
          <SearchField value={branch} onChange={onBranch} placeholder="Search branches" label="Branch" />
          {!project && <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />}
        </FilterBar>
      </div>
      <SuiteRunsTable
        org={org}
        showSuite={!suite}
        projectColumn={project ? undefined : projectColumn(org, names, (run) => run.projectSlug)}
        hidden={suite ? undefined : search.cols}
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
              description={search.branch ? `Nothing ran on a branch starting "${search.branch}".` : undefined}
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
              description="Each ferricheck run of a suite lands here, newest first."
            />
          )
        }
      />
    </>
  );
}
