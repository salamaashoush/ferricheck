import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { FlaskConical } from "lucide-react";
import { useRef, useState } from "react";
import { z } from "zod";
import { projectsQuery, suiteRunsQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { SuiteRunsTable } from "#/components/app/suites";
import { SearchField, SegmentedControl, Toolbar } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const STATUSES = ["all", "failed", "passed", "running", "not_judged", "cancelled"] as const;

export const Route = createFileRoute("/_app/$org/suites/")({
  validateSearch: z.object({
    status: z.enum(STATUSES).default("all"),
    project: z.string().optional(),
    branch: z.string().optional(),
  }),
  loader: ({ context, params }) => context.queryClient.ensureQueryData(projectsQuery(params.org)),
  head: () => ({ meta: [{ title: "Suites · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Suites,
});

function Suites() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [branch, setBranch] = useState(search.branch ?? "");
  const set = (next: Partial<typeof search>) =>
    void navigate({ search: (previous) => ({ ...previous, ...next }), replace: true });

  // Typing a branch name asks the server once it settles, not per key.
  const pending = useRef<ReturnType<typeof setTimeout>>(undefined);
  const onBranch = (value: string) => {
    setBranch(value);
    clearTimeout(pending.current);
    pending.current = setTimeout(() => set({ branch: value.trim() || undefined }), 300);
  };

  const runs = useInfiniteQuery(
    suiteRunsQuery(org, {
      project: search.project,
      branch: search.branch,
      status: search.status === "all" ? undefined : search.status,
    }),
  );
  const filtered = search.status !== "all" || !!search.project || !!search.branch;
  return (
    <Page>
      <PageHeader
        title="Suites"
        description="Test suites run from CI with ferricheck run, each spread across a pool's workers."
      />
      <Toolbar>
        <SearchField value={branch} onChange={onBranch} placeholder="Branch" label="Branch" />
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
        {projects.length > 1 && (
          <Select
            value={search.project ?? "all"}
            onValueChange={(project) => set({ project: project === "all" ? undefined : project })}
          >
            <SelectTrigger aria-label="Project" className="w-44">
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
      </Toolbar>
      <SuiteRunsTable
        org={org}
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
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    onBranch("");
                    set({ status: "all", project: undefined, branch: undefined });
                  }}
                >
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
