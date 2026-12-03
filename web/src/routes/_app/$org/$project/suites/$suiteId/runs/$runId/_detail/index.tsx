import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { AlertTriangle, ChevronDown, ChevronRight, FolderTree, ListChecks, Tag, X } from "lucide-react";
import { useMemo, useState } from "react";
import { cn } from "cn";
import { z } from "zod";
import { suiteRunQuery, suiteTestsQuery } from "#/api/queries";
import type { SuiteAttempt, SuiteTest } from "#/api/queries";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { StatusBadge, StatusDot, TEXT, toneOf } from "#/components/app/status";
import { Attempts, normalizeErrorSignature } from "#/components/app/suites";
import { SegmentedControl } from "#/components/app/toolbar";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { count, ms } from "#/lib/format";
import { testTitle } from "#/lib/suites";

const FILTERS = ["failed", "flaky", "slow", "all"] as const;
type Filter = (typeof FILTERS)[number];

const VIEWS = ["tree", "clusters", "flat"] as const;
type ViewMode = (typeof VIEWS)[number];

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/_detail/")({
  validateSearch: z.object({
    filter: z.enum(FILTERS).optional(),
    view: z.enum(VIEWS).optional(),
    tag: z.string().optional(),
    configProject: z.string().optional(),
    test: z.string().optional(),
  }),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TestsTab,
});

function shown(tests: SuiteTest[], filter: Filter, tag?: string, configProject?: string): SuiteTest[] {
  let list = tests;
  if (tag) {
    list = list.filter((test) => test.tags.includes(tag));
  }
  if (configProject) {
    list = list.filter((test) => test.configProject === configProject);
  }
  switch (filter) {
    case "failed":
      return list.filter((test) => test.outcome === "failed" || test.outcome === "muted");
    case "flaky":
      return list.filter((test) => test.outcome === "flaky");
    case "slow":
      return [...list].sort((a, b) => (b.durationMs ?? -1) - (a.durationMs ?? -1));
    case "all":
      return list;
  }
}

function formatTag(tag: string): string {
  return tag.startsWith("@") ? tag : `@${tag}`;
}

function TestBadges({
  tags,
  configProject,
  activeTag,
  activeProject,
  onSelectTag,
  onSelectProject,
}: {
  tags: readonly string[];
  configProject: string;
  activeTag?: string;
  activeProject?: string;
  onSelectTag?: (tag: string) => void;
  onSelectProject?: (project: string) => void;
}) {
  if (!configProject && tags.length === 0) return null;
  return (
    <span className="inline-flex flex-wrap items-center gap-1">
      {configProject && (
        <Badge
          variant={activeProject === configProject ? "default" : "secondary"}
          className={cn(
            "h-4.5 px-1.5 font-mono text-[10px] font-normal",
            onSelectProject && "cursor-pointer hover:opacity-80",
          )}
          onClick={
            onSelectProject
              ? (event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  onSelectProject(configProject);
                }
              : undefined
          }
        >
          {configProject}
        </Badge>
      )}
      {tags.map((tag) => (
        <Badge
          key={tag}
          variant={activeTag === tag ? "default" : "outline"}
          className={cn(
            "h-4.5 px-1.5 font-mono text-[10px] font-normal text-muted-foreground",
            activeTag === tag && "text-primary-foreground",
            onSelectTag && "cursor-pointer hover:text-foreground",
          )}
          onClick={
            onSelectTag
              ? (event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  onSelectTag(tag);
                }
              : undefined
          }
        >
          {formatTag(tag)}
        </Badge>
      ))}
    </span>
  );
}

type TreeBranch = {
  id: string;
  label: string;
  sublabel?: string;
  children: Map<string, TreeBranch>;
  tests: SuiteTest[];
  passed: number;
  failed: number;
  flaky: number;
  skipped: number;
  durationMs: number;
};

function makeBranch(id: string, label: string, sublabel?: string): TreeBranch {
  return {
    id,
    label,
    sublabel,
    children: new Map(),
    tests: [],
    passed: 0,
    failed: 0,
    flaky: 0,
    skipped: 0,
    durationMs: 0,
  };
}

function accumulate(branch: TreeBranch, test: SuiteTest): void {
  if (test.outcome === "passed") branch.passed += 1;
  else if (test.outcome === "failed" || test.outcome === "muted") branch.failed += 1;
  else if (test.outcome === "flaky") branch.flaky += 1;
  else if (test.outcome === "skipped") branch.skipped += 1;
  branch.durationMs += test.durationMs ?? 0;
}

function buildTestTree(tests: SuiteTest[], mode: string): TreeBranch[] {
  const roots = new Map<string, TreeBranch>();
  for (const test of tests) {
    const segments =
      mode === "bdd"
        ? test.titlePath.length > 1
          ? test.titlePath.slice(0, -1)
          : [test.file || "Features"]
        : [test.file || "Tests", ...test.titlePath.slice(0, -1)];

    let currentMap = roots;
    let currentBranch: TreeBranch | undefined;
    let pathKey = "";
    for (let i = 0; i < segments.length; i++) {
      const seg = segments[i]!;
      pathKey = pathKey ? `${pathKey}::${seg}` : seg;
      let branch = currentMap.get(seg);
      if (!branch) {
        branch = makeBranch(pathKey, seg, mode === "bdd" && i === 0 ? test.file : undefined);
        currentMap.set(seg, branch);
      }
      accumulate(branch, test);
      currentBranch = branch;
      currentMap = branch.children;
    }
    if (currentBranch) {
      currentBranch.tests.push(test);
    }
  }
  return [...roots.values()].sort((a, b) => b.failed - a.failed || a.label.localeCompare(b.label));
}

function TreeNode({
  branch,
  depth,
  onSelectTest,
  activeTag,
  activeProject,
  onSelectTag,
  onSelectProject,
}: {
  branch: TreeBranch;
  depth: number;
  onSelectTest: (testId: string) => void;
  activeTag?: string;
  activeProject?: string;
  onSelectTag: (tag: string) => void;
  onSelectProject: (project: string) => void;
}) {
  const [open, setOpen] = useState(true);
  const childBranches = [...branch.children.values()].sort(
    (a, b) => b.failed - a.failed || a.label.localeCompare(b.label),
  );

  return (
    <div className={cn(depth > 0 && "ml-4 border-l pl-3")}>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-center gap-2 rounded-md px-2.5 py-2 text-left hover:bg-muted/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
      >
        {open ? (
          <ChevronDown className="size-4 shrink-0 text-muted-foreground" />
        ) : (
          <ChevronRight className="size-4 shrink-0 text-muted-foreground" />
        )}
        <span className="min-w-0 flex-1 truncate font-medium text-foreground">{branch.label}</span>
        {branch.sublabel && branch.sublabel !== branch.label && (
          <span className="hidden max-w-52 shrink-0 truncate font-mono type-meta text-faint lg:inline">
            {branch.sublabel}
          </span>
        )}
        <span className="flex shrink-0 items-center gap-2 type-meta tabular-nums">
          {branch.failed > 0 && <span className={cn("font-medium", TEXT.bad)}>{count(branch.failed)} failed</span>}
          {branch.flaky > 0 && <span className={cn("font-medium", TEXT.warn)}>{count(branch.flaky)} flaky</span>}
          {branch.passed > 0 && <span className={TEXT.ok}>{count(branch.passed)} passed</span>}
          {branch.skipped > 0 && <span className="text-faint">{count(branch.skipped)} skipped</span>}
          <span className="w-16 text-right font-mono text-faint">{ms(branch.durationMs)}</span>
        </span>
      </button>
      {open && (
        <div className="flex flex-col">
          {childBranches.map((child) => (
            <TreeNode
              key={child.id}
              branch={child}
              depth={depth + 1}
              onSelectTest={onSelectTest}
              activeTag={activeTag}
              activeProject={activeProject}
              onSelectTag={onSelectTag}
              onSelectProject={onSelectProject}
            />
          ))}
          {branch.tests.length > 0 && (
            <ul className="ml-4 flex flex-col divide-y border-l pl-3">
              {branch.tests.map((test) => {
                const leafTitle = test.titlePath[test.titlePath.length - 1] ?? testTitle(test.titlePath);
                return (
                  <li key={test.testId}>
                    <button
                      type="button"
                      onClick={() => onSelectTest(test.testId)}
                      className="flex w-full items-center gap-3 rounded-md px-2.5 py-2 text-left hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                    >
                      <StatusDot tone={toneOf(test.outcome)} className="size-2 shrink-0" />
                      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="truncate text-sm font-medium text-foreground">{leafTitle}</span>
                          <TestBadges
                            tags={test.tags}
                            configProject={test.configProject}
                            activeTag={activeTag}
                            activeProject={activeProject}
                            onSelectTag={onSelectTag}
                            onSelectProject={onSelectProject}
                          />
                        </div>
                        {test.error && test.outcome !== "passed" && test.outcome !== "flaky" && (
                          <span className={cn("truncate type-meta", TEXT.bad)}>{test.error.split("\n")[0]}</span>
                        )}
                      </div>
                      <span className="shrink-0 font-mono type-meta text-muted-foreground tabular-nums">
                        {ms(test.durationMs)}
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}

type ErrorCluster = {
  signature: string;
  sample: string;
  tests: SuiteTest[];
};

function buildErrorClusters(tests: SuiteTest[]): ErrorCluster[] {
  const map = new Map<string, ErrorCluster>();
  for (const test of tests) {
    if (!test.error && test.outcome !== "failed" && test.outcome !== "muted") continue;
    const raw = test.error ?? "Failed without an error message";
    const signature = normalizeErrorSignature(raw);
    const existing = map.get(signature);
    if (existing) {
      existing.tests.push(test);
    } else {
      map.set(signature, { signature, sample: raw.split("\n")[0] ?? raw, tests: [test] });
    }
  }
  return [...map.values()].sort((a, b) => b.tests.length - a.tests.length || a.signature.localeCompare(b.signature));
}

function ErrorClusterCard({
  cluster,
  onSelectTest,
  activeTag,
  activeProject,
  onSelectTag,
  onSelectProject,
}: {
  cluster: ErrorCluster;
  onSelectTest: (testId: string) => void;
  activeTag?: string;
  activeProject?: string;
  onSelectTag: (tag: string) => void;
  onSelectProject: (project: string) => void;
}) {
  const [open, setOpen] = useState(true);
  return (
    <Panel className="overflow-hidden">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-start gap-3 border-b bg-sunken/40 px-4 py-3 text-left hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
      >
        {open ? (
          <ChevronDown className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
        ) : (
          <ChevronRight className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
        )}
        <div className="min-w-0 flex-1">
          <div className={cn("font-mono type-meta break-words", TEXT.bad)}>{cluster.signature}</div>
        </div>
        <Badge variant="outline" className={cn("shrink-0 border-bad/40 tabular-nums", TEXT.bad)}>
          {count(cluster.tests.length)} {cluster.tests.length === 1 ? "test" : "tests"} affected
        </Badge>
      </button>
      {open && (
        <ul className="divide-y">
          {cluster.tests.map((test) => (
            <li key={test.testId}>
              <button
                type="button"
                onClick={() => onSelectTest(test.testId)}
                className="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <StatusBadge status={test.outcome} className="shrink-0" />
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="truncate font-medium text-foreground">{testTitle(test.titlePath)}</span>
                    <TestBadges
                      tags={test.tags}
                      configProject={test.configProject}
                      activeTag={activeTag}
                      activeProject={activeProject}
                      onSelectTag={onSelectTag}
                      onSelectProject={onSelectProject}
                    />
                  </div>
                  <span className="truncate font-mono type-meta text-faint">
                    {test.line ? `${test.file}:${test.line}` : test.file}
                  </span>
                </div>
                <span className="shrink-0 font-mono type-meta text-muted-foreground tabular-nums">
                  {ms(test.durationMs)}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  );
}

function TestsTab() {
  const { org, project, suiteId, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  const tests = useQuery(suiteTestsQuery(org, project, runId));
  const filter: Filter = search.filter ?? (run.counts.failed > 0 ? "failed" : run.counts.flaky > 0 ? "flaky" : "all");
  const defaultView: ViewMode = run.mode === "bdd" ? "tree" : "flat";
  const view: ViewMode = search.view ?? defaultView;
  const activeTag = search.tag;
  const activeProject = search.configProject;
  const rows = useMemo(
    () => (tests.data ? shown(tests.data, filter, activeTag, activeProject) : undefined),
    [tests.data, filter, activeTag, activeProject],
  );
  const allTags = useMemo(() => [...new Set((tests.data ?? []).flatMap((t) => t.tags))].sort(), [tests.data]);
  const allConfigProjects = useMemo(
    () => [...new Set((tests.data ?? []).map((t) => t.configProject).filter(Boolean))].sort(),
    [tests.data],
  );
  const tree = useMemo(() => (rows ? buildTestTree(rows, run.mode) : []), [rows, run.mode]);
  const clusters = useMemo(() => (rows ? buildErrorClusters(rows) : []), [rows]);
  const selected = tests.data?.find((test) => test.testId === search.test);
  const running = run.status === "running";
  const artifactUrl = (attempt: SuiteAttempt, name: string) =>
    `/api/v1/orgs/${org}/projects/${project}/suite-runs/${runId}/results/${attempt.resultId}/artifacts/${name}`;

  const selectTest = (testId: string) =>
    void navigate({ search: (previous) => ({ ...previous, test: testId }), replace: true });
  const toggleTag = (tag: string) =>
    void navigate({
      search: (previous) => ({ ...previous, tag: previous.tag === tag ? undefined : tag }),
      replace: true,
    });
  const toggleConfigProject = (configProject: string) =>
    void navigate({
      search: (previous) => ({
        ...previous,
        configProject: previous.configProject === configProject ? undefined : configProject,
      }),
      replace: true,
    });

  const columns: Column<SuiteTest>[] = [
    { id: "outcome", header: "Outcome", width: "w-28", cell: (test) => <StatusBadge status={test.outcome} /> },
    {
      id: "test",
      header: "Test",
      grow: true,
      cell: (test) => (
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <Link
            from={Route.fullPath}
            to="."
            search={(previous) => ({ ...previous, test: test.testId })}
            replace
            className={`min-w-0 truncate ${rowLink}`}
          >
            {testTitle(test.titlePath)}
          </Link>
          <TestBadges
            tags={test.tags}
            configProject={test.configProject}
            activeTag={activeTag}
            activeProject={activeProject}
            onSelectTag={toggleTag}
            onSelectProject={toggleConfigProject}
          />
        </div>
      ),
    },
    {
      id: "detail",
      header: "Failure or file",
      hideBelow: "lg",
      // Beside the run's rail the main column is narrow at 1280: the test's
      // name keeps the room it needs to read.
      width: "w-56 max-w-56 2xl:w-96 2xl:max-w-96",
      cell: (test) =>
        test.error && test.outcome !== "passed" && test.outcome !== "flaky" ? (
          <Truncate className={TEXT.bad}>
            {test.outcome === "failed" && test.onBaseline && (
              <span className={test.onBaseline === "failed" ? "text-muted-foreground" : "font-medium"}>
                {test.onBaseline === "failed" ? "Fails on the default branch too · " : "New failure · "}
              </span>
            )}
            {test.error.split("\n")[0]}
          </Truncate>
        ) : (
          <Truncate className="font-mono type-meta text-muted-foreground">
            {test.line ? `${test.file}:${test.line}` : test.file}
          </Truncate>
        ),
    },
    {
      id: "attempts",
      header: "Attempts",
      align: "end",
      hideBelow: "2xl",
      cell: (test) => (test.attempts.length > 1 ? count(test.attempts.length) : null),
    },
    { id: "duration", header: "Duration", align: "end", cell: (test) => ms(test.durationMs) },
  ];

  const hasFacets = allTags.length > 0 || allConfigProjects.length > 0;

  return (
    <>
      <PanelToolbar description="Select a test for its steps, stack trace, attempts and artifacts.">
        <div className="flex flex-wrap items-center gap-2">
          <SegmentedControl
            label="Tests"
            size="sm"
            value={filter}
            onChange={(next) => navigate({ search: (previous) => ({ ...previous, filter: next }), replace: true })}
            items={[
              { value: "failed", label: "Failed", tone: "bad", count: run.counts.failed },
              { value: "flaky", label: "Flaky", tone: "warn", count: run.counts.flaky },
              { value: "slow", label: "Slowest" },
              { value: "all", label: "All", count: run.counts.total },
            ]}
          />
          <SegmentedControl
            label="View"
            size="sm"
            value={view}
            onChange={(next) =>
              navigate({
                search: (previous) => ({ ...previous, view: next === defaultView ? undefined : next }),
                replace: true,
              })
            }
            items={[
              { value: "tree", label: "Tree" },
              { value: "clusters", label: "Error clusters" },
              { value: "flat", label: "Flat" },
            ]}
          />
        </div>
      </PanelToolbar>
      {hasFacets && (
        <div className="mb-3 flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter by project or tag">
          <Tag className="size-3.5 text-faint" aria-hidden />
          {allConfigProjects.map((proj) => {
            const active = activeProject === proj;
            return (
              <Button
                key={`proj-${proj}`}
                type="button"
                variant={active ? "default" : "secondary"}
                size="sm"
                aria-pressed={active}
                className="h-6 px-2 font-mono text-xs"
                onClick={() => toggleConfigProject(proj)}
              >
                {proj}
              </Button>
            );
          })}
          {allTags.map((tag) => {
            const active = activeTag === tag;
            return (
              <Button
                key={`tag-${tag}`}
                type="button"
                variant={active ? "default" : "outline"}
                size="sm"
                aria-pressed={active}
                className="h-6 px-2 font-mono text-xs"
                onClick={() => toggleTag(tag)}
              >
                {formatTag(tag)}
              </Button>
            );
          })}
          {(activeTag || activeProject) && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-6 gap-1 px-2 text-xs text-muted-foreground"
              onClick={() =>
                void navigate({
                  search: (previous) => ({ ...previous, tag: undefined, configProject: undefined }),
                  replace: true,
                })
              }
            >
              <X className="size-3" /> Clear
            </Button>
          )}
        </div>
      )}
      {view === "flat" && (
        <DataTable
          label="Tests"
          rows={rows}
          rowKey={(test) => test.testId}
          loading={tests.isPending}
          error={tests.error}
          onRetry={() => void tests.refetch()}
          columns={columns}
          skeletonRows={6}
          empty={
            <EmptyState
              icon={ListChecks}
              title={filter === "failed" ? "No failed tests" : filter === "flaky" ? "No flaky tests" : "No tests"}
              description={running ? "Results appear here as each test finishes." : undefined}
            />
          }
        />
      )}
      {view === "tree" &&
        (tests.isPending ? (
          <PanelSkeleton />
        ) : tree.length === 0 ? (
          <Panel>
            <EmptyState
              icon={FolderTree}
              title={filter === "failed" ? "No failed tests" : filter === "flaky" ? "No flaky tests" : "No tests"}
              description={running ? "Results appear here as each test finishes." : undefined}
            />
          </Panel>
        ) : (
          <Panel className="flex flex-col gap-1 p-2">
            {tree.map((branch) => (
              <TreeNode
                key={branch.id}
                branch={branch}
                depth={0}
                onSelectTest={selectTest}
                activeTag={activeTag}
                activeProject={activeProject}
                onSelectTag={toggleTag}
                onSelectProject={toggleConfigProject}
              />
            ))}
          </Panel>
        ))}
      {view === "clusters" &&
        (tests.isPending ? (
          <PanelSkeleton />
        ) : clusters.length === 0 ? (
          <Panel>
            <EmptyState
              icon={AlertTriangle}
              title="No error clusters"
              description="No failing tests match the current filters."
            />
          </Panel>
        ) : (
          <div className="flex flex-col gap-3">
            {clusters.map((cluster) => (
              <ErrorClusterCard
                key={cluster.signature}
                cluster={cluster}
                onSelectTest={selectTest}
                activeTag={activeTag}
                activeProject={activeProject}
                onSelectTag={toggleTag}
                onSelectProject={toggleConfigProject}
              />
            ))}
          </div>
        ))}
      <Sheet
        open={!!selected}
        onOpenChange={(open) =>
          !open && navigate({ search: (previous) => ({ ...previous, test: undefined }), replace: true })
        }
      >
        <SheetContent className="w-full overflow-y-auto sm:max-w-2xl">
          {selected && (
            <>
              <SheetHeader>
                <SheetTitle className="flex items-center gap-2">
                  <StatusDot tone={toneOf(selected.outcome)} />
                  {testTitle(selected.titlePath)}
                </SheetTitle>
                <SheetDescription className="flex flex-wrap items-center gap-2 font-mono type-meta">
                  <span>{selected.line ? `${selected.file}:${selected.line}` : selected.file}</span>
                  <TestBadges tags={selected.tags} configProject={selected.configProject} />
                </SheetDescription>
              </SheetHeader>
              <div className="flex flex-col gap-4 px-4 pb-6">
                <Attempts
                  attempts={selected.attempts}
                  artifactUrl={artifactUrl}
                  detailScope={{ org, project, runId }}
                />
                <Button variant="outline" size="sm" className="self-start" asChild>
                  <Link
                    to="/$org/$project/suites/$suiteId/tests/$testId"
                    params={{ org, project, suiteId, testId: selected.testId }}
                  >
                    History across runs
                  </Link>
                </Button>
              </div>
            </>
          )}
        </SheetContent>
      </Sheet>
    </>
  );
}
