import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  BellOff,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  FolderTree,
  ListChecks,
  SlidersHorizontal,
  Tag,
  X,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { cn } from "cn";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { keys, suiteRunQuery, suiteTestsQuery } from "#/api/queries";
import type { SuiteAttempt, SuiteTest, TriageCategory } from "#/api/queries";
import { DataTable, SelectionBar, Truncate, rowLink } from "#/components/app/data-table";
import type { Column, Selection } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { StatusBadge, StatusDot, TEXT, toneOf } from "#/components/app/status";
import { Attempts, normalizeErrorSignature } from "#/components/app/suites";
import { SegmentedControl } from "#/components/app/toolbar";
import {
  TRIAGE_CATEGORIES,
  TriageBadge,
  TriageEditor,
  computeTriageCounts,
  isTriageableOutcome,
} from "#/components/app/triage";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { Textarea } from "#/components/ui/textarea";
import { useAction } from "#/hooks/use-action";
import { count, ms } from "#/lib/format";
import { testTitle } from "#/lib/suites";

const FILTERS = ["failed", "flaky", "slow", "all"] as const;
type Filter = (typeof FILTERS)[number];

const VIEWS = ["tree", "clusters", "flat"] as const;
type ViewMode = (typeof VIEWS)[number];

const TRIAGE_FILTERS = [
  "untriaged",
  "product_bug",
  "automation_bug",
  "environment",
  "flaky",
  "to_investigate",
] as const;
type TriageFilter = (typeof TRIAGE_FILTERS)[number];

const BULK_LIMIT = 200;

const MUTE_PRESETS = [
  { value: "1", label: "1d" },
  { value: "7", label: "7d" },
  { value: "14", label: "14d" },
  { value: "30", label: "30d" },
  { value: "custom", label: "Custom" },
] as const;
type MutePreset = (typeof MUTE_PRESETS)[number]["value"];

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/_detail/")({
  validateSearch: z.object({
    filter: z.enum(FILTERS).optional(),
    view: z.enum(VIEWS).optional(),
    tag: z.string().optional(),
    configProject: z.string().optional(),
    triage: z.enum(TRIAGE_FILTERS).optional(),
    test: z.string().optional(),
  }),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TestsTab,
});

function rowSelectionKey(test: SuiteTest): string {
  return test.testId || `${test.file}::${test.titlePath.join("::")}`;
}

function chunkIds(ids: readonly string[], size = BULK_LIMIT): string[][] {
  const chunks: string[][] = [];
  for (let i = 0; i < ids.length; i += size) {
    chunks.push(ids.slice(i, i + size));
  }
  return chunks;
}

function shown(
  tests: SuiteTest[],
  filter: Filter,
  tag?: string,
  configProject?: string,
  triageFilter?: TriageFilter,
): SuiteTest[] {
  let list = tests;
  if (tag) {
    list = list.filter((test) => test.tags.includes(tag));
  }
  if (configProject) {
    list = list.filter((test) => test.configProject === configProject);
  }
  if (triageFilter) {
    list = list.filter((test) => {
      if (!isTriageableOutcome(test.outcome)) return false;
      if (triageFilter === "untriaged") return !test.triage?.category;
      return test.triage?.category === triageFilter;
    });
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
            "relative z-10 h-4.5 px-1.5 font-mono text-[10px] font-normal",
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
            "relative z-10 h-4.5 px-1.5 font-mono text-[10px] font-normal text-muted-foreground",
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
  canSelect,
  selectedIds,
  onToggleSelect,
}: {
  branch: TreeBranch;
  depth: number;
  onSelectTest: (testId: string) => void;
  activeTag?: string;
  activeProject?: string;
  onSelectTag: (tag: string) => void;
  onSelectProject: (project: string) => void;
  canSelect: boolean;
  selectedIds: ReadonlySet<string>;
  onToggleSelect: (testId: string) => void;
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
              canSelect={canSelect}
              selectedIds={selectedIds}
              onToggleSelect={onToggleSelect}
            />
          ))}
          {branch.tests.length > 0 && (
            <ul className="ml-4 flex flex-col divide-y border-l pl-3">
              {branch.tests.map((test) => {
                const leafTitle = test.titlePath[test.titlePath.length - 1] ?? testTitle(test.titlePath);
                const hasId = Boolean(test.testId);
                const checked = hasId && selectedIds.has(test.testId);
                return (
                  <li
                    key={rowSelectionKey(test)}
                    className={cn(
                      "flex items-center gap-2 rounded-md px-2.5 py-2 hover:bg-muted/40",
                      checked && "bg-accent/50",
                    )}
                  >
                    {canSelect && (
                      <Checkbox
                        aria-label={`Select ${leafTitle}`}
                        disabled={!hasId}
                        checked={checked}
                        onCheckedChange={() => hasId && onToggleSelect(test.testId)}
                        className="shrink-0"
                      />
                    )}
                    <button
                      type="button"
                      onClick={() => hasId && onSelectTest(test.testId)}
                      className="flex min-w-0 flex-1 items-center gap-3 rounded-sm text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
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
                    </button>
                    <TriageBadge triage={test.triage} compact className="shrink-0" />
                    <span className="shrink-0 font-mono type-meta text-muted-foreground tabular-nums">
                      {ms(test.durationMs)}
                    </span>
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
      map.set(signature, {
        signature,
        sample: raw.split("\n")[0] ?? raw,
        tests: [test],
      });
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
  canSelect,
  selectedIds,
  onToggleSelect,
  onToggleClusterSelect,
}: {
  cluster: ErrorCluster;
  onSelectTest: (testId: string) => void;
  activeTag?: string;
  activeProject?: string;
  onSelectTag: (tag: string) => void;
  onSelectProject: (project: string) => void;
  canSelect: boolean;
  selectedIds: ReadonlySet<string>;
  onToggleSelect: (testId: string) => void;
  onToggleClusterSelect: (tests: SuiteTest[]) => void;
}) {
  const [open, setOpen] = useState(true);
  const selectableIds = cluster.tests.map((test) => test.testId).filter(Boolean);
  const allClusterSelected = selectableIds.length > 0 && selectableIds.every((id) => selectedIds.has(id));

  return (
    <Panel className="overflow-hidden">
      <div className="flex items-start gap-2 border-b bg-sunken/40 px-4 py-3">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className="flex min-w-0 flex-1 items-start gap-3 rounded-sm text-left hover:opacity-80 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        >
          {open ? (
            <ChevronDown className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
          ) : (
            <ChevronRight className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
          )}
          <div className="min-w-0 flex-1">
            <div className={cn("font-mono type-meta break-words", TEXT.bad)}>{cluster.signature}</div>
          </div>
        </button>
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          {canSelect && selectableIds.length > 0 && (
            <Button
              type="button"
              variant={allClusterSelected ? "secondary" : "outline"}
              size="sm"
              className="h-6 gap-1 px-2 text-xs"
              onClick={() => onToggleClusterSelect(cluster.tests)}
            >
              <CheckSquare className="size-3" />
              {allClusterSelected
                ? `Deselect (${count(selectableIds.length)})`
                : `Select all (${count(selectableIds.length)})`}
            </Button>
          )}
          <Badge variant="outline" className={cn("shrink-0 border-bad/40 tabular-nums", TEXT.bad)}>
            {count(cluster.tests.length)} {cluster.tests.length === 1 ? "test" : "tests"} affected
          </Badge>
        </div>
      </div>
      {open && (
        <ul className="divide-y">
          {cluster.tests.map((test) => {
            const title = testTitle(test.titlePath);
            const hasId = Boolean(test.testId);
            const checked = hasId && selectedIds.has(test.testId);
            return (
              <li
                key={rowSelectionKey(test)}
                className={cn("flex items-center gap-3 px-4 py-2.5 hover:bg-muted/40", checked && "bg-accent/50")}
              >
                {canSelect && (
                  <Checkbox
                    aria-label={`Select ${title}`}
                    disabled={!hasId}
                    checked={checked}
                    onCheckedChange={() => hasId && onToggleSelect(test.testId)}
                    className="shrink-0"
                  />
                )}
                <button
                  type="button"
                  onClick={() => hasId && onSelectTest(test.testId)}
                  className="flex min-w-0 flex-1 items-center gap-3 rounded-sm text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                >
                  <StatusBadge status={test.outcome} className="shrink-0" />
                  <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="truncate font-medium text-foreground">{title}</span>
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
                </button>
                <TriageBadge triage={test.triage} compact className="shrink-0" />
                <span className="shrink-0 font-mono type-meta text-muted-foreground tabular-nums">
                  {ms(test.durationMs)}
                </span>
              </li>
            );
          })}
        </ul>
      )}
    </Panel>
  );
}

function BulkMuteDialog({
  open,
  onOpenChange,
  selectedCount,
  onMute,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  selectedCount: number;
  onMute: (input: { reason: string; days: number }) => Promise<unknown>;
}) {
  const [preset, setPreset] = useState<MutePreset>("14");
  const [customDays, setCustomDays] = useState("14");
  const [reason, setReason] = useState("");

  const parsedCustom = Number.parseInt(customDays, 10);
  const resolvedDays = preset === "custom" ? parsedCustom : Number(preset);
  const daysValid = Number.isInteger(resolvedDays) && resolvedDays >= 1 && resolvedDays <= 90;
  const reasonTrimmed = reason.trim();

  const noun = selectedCount === 1 ? "test" : "tests";

  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setPreset("14");
          setCustomDays("14");
          setReason("");
        }
      }}
      title={`Mute ${count(selectedCount)} ${noun}`}
      description="Muted tests still run and record their attempts, but their failures will not fail suite runs until the mute expires."
      submitLabel={`Mute ${count(selectedCount)} ${noun}`}
      errorTitle="Could not mute selected tests"
      submitDisabled={!reasonTrimmed || !daysValid}
      onSubmit={() => onMute({ reason: reasonTrimmed, days: resolvedDays })}
    >
      <Field>
        <FieldLabel>Duration</FieldLabel>
        <SegmentedControl
          label="Mute duration"
          size="sm"
          value={preset}
          onChange={setPreset}
          items={[...MUTE_PRESETS]}
        />
        {preset === "custom" && (
          <div className="mt-2 flex items-center gap-2">
            <Input
              type="number"
              min={1}
              max={90}
              step={1}
              aria-label="Custom mute duration in days"
              value={customDays}
              onChange={(event) => setCustomDays(event.target.value)}
              className="w-24 tabular-nums"
            />
            <span className="type-meta text-muted-foreground">days (1–90)</span>
          </div>
        )}
      </Field>
      <Field>
        <FieldLabel htmlFor="bulk-mute-reason">Reason</FieldLabel>
        <DialogField name="reason" description="Required. Shown wherever these tests are muted, with your name.">
          {(error) => (
            <Textarea
              id="bulk-mute-reason"
              maxLength={280}
              placeholder="Known staging regression tracked in #123"
              value={reason}
              onChange={(event) => setReason(event.target.value)}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function TestsTab() {
  const { org, project, suiteId, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const queryClient = useQueryClient();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  const tests = useQuery(suiteTestsQuery(org, project, runId));
  const canTriage = run.can.includes("suites.run");
  const filter: Filter = search.filter ?? (run.counts.failed > 0 ? "failed" : run.counts.flaky > 0 ? "flaky" : "all");
  const defaultView: ViewMode = run.mode === "bdd" ? "tree" : "flat";
  const view: ViewMode = search.view ?? defaultView;
  const activeTag = search.tag;
  const activeProject = search.configProject;
  const activeTriage = search.triage;

  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set());
  const [bulkMuteOpen, setBulkMuteOpen] = useState(false);

  const triageCounts = useMemo(() => computeTriageCounts(tests.data ?? []), [tests.data]);
  const rows = useMemo(
    () => (tests.data ? shown(tests.data, filter, activeTag, activeProject, activeTriage) : undefined),
    [tests.data, filter, activeTag, activeProject, activeTriage],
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

  useEffect(() => {
    setSelectedIds(new Set());
  }, [runId, filter, activeTag, activeProject, activeTriage]);

  const validTestIds = useMemo(() => new Set((rows ?? []).map((test) => test.testId).filter(Boolean)), [rows]);
  const activeSelectedIds = useMemo(
    () => [...selectedIds].filter((id) => validTestIds.has(id)),
    [selectedIds, validTestIds],
  );
  const activeSelectedSet = useMemo(() => new Set(activeSelectedIds), [activeSelectedIds]);

  const invalidateTests = () =>
    void queryClient.invalidateQueries({
      queryKey: suiteTestsQuery(org, project, runId).queryKey,
    });

  const bulkTriage = useAction(
    async ({ testIds, category }: { testIds: string[]; category: TriageCategory | null }) => {
      let updated = 0;
      for (const batch of chunkIds(testIds)) {
        const res = await unwrap(
          api.POST("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests/triage-bulk", {
            params: { path: { org, project, id: runId } },
            body: { testIds: batch, category },
          }),
        );
        updated += res.updated;
      }
      return updated;
    },
    {
      success: (updated, { category }) =>
        category
          ? `Triaged ${count(updated)} ${updated === 1 ? "test" : "tests"}`
          : `Cleared category for ${count(updated)} ${updated === 1 ? "test" : "tests"}`,
      invalidates: [suiteTestsQuery(org, project, runId).queryKey],
      onSuccess: () => setSelectedIds(new Set()),
    },
  );

  const bulkMute = useAction(
    async ({ testIds, reason, days }: { testIds: string[]; reason: string; days: number }) => {
      let muted = 0;
      for (const batch of chunkIds(testIds)) {
        const res = await unwrap(
          api.POST("/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests/mute-bulk", {
            params: { path: { org, project, id: suiteId } },
            body: { testIds: batch, reason, days },
          }),
        );
        muted += res.muted;
      }
      return muted;
    },
    {
      success: (muted) => `Muted ${count(muted)} ${muted === 1 ? "test" : "tests"}`,
      invalidates: [keys.suites(org), suiteTestsQuery(org, project, runId).queryKey],
      onSuccess: () => setSelectedIds(new Set()),
      inline: true,
    },
  );

  const selectTest = (testId: string) =>
    void navigate({
      search: (previous) => ({ ...previous, test: testId }),
      replace: true,
    });
  const toggleTag = (tag: string) =>
    void navigate({
      search: (previous) => ({
        ...previous,
        tag: previous.tag === tag ? undefined : tag,
      }),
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
  const toggleTriageFilter = (next: TriageFilter) =>
    void navigate({
      search: (previous) => {
        const clearing = previous.triage === next;
        if (clearing) return { ...previous, triage: undefined };
        const needsAllFilter =
          (filter === "failed" && run.counts.flaky > 0) ||
          (filter === "flaky" && run.counts.failed + run.counts.muted > 0);
        return {
          ...previous,
          triage: next,
          ...(needsAllFilter ? { filter: "all" as const } : {}),
        };
      },
      replace: true,
    });

  const toggleSelectId = (testId: string) => {
    if (!testId) return;
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(testId)) next.delete(testId);
      else next.add(testId);
      return next;
    });
  };

  const toggleClusterSelection = (clusterTests: SuiteTest[]) => {
    const ids = clusterTests.map((test) => test.testId).filter(Boolean);
    if (ids.length === 0) return;
    setSelectedIds((prev) => {
      const next = new Set(prev);
      const allSelected = ids.every((id) => next.has(id));
      for (const id of ids) {
        if (allSelected) next.delete(id);
        else next.add(id);
      }
      return next;
    });
  };

  const tableSelection: Selection | undefined = canTriage
    ? {
        selected: activeSelectedSet,
        onChange: (next) => {
          const filtered = new Set<string>();
          for (const key of next) {
            if (validTestIds.has(key)) filtered.add(key);
          }
          setSelectedIds(filtered);
        },
      }
    : undefined;

  const columns: Column<SuiteTest>[] = [
    {
      id: "outcome",
      header: "Outcome",
      width: "w-28",
      cell: (test) => <StatusBadge status={test.outcome} />,
    },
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
          <TriageBadge triage={test.triage} compact />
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
    {
      id: "duration",
      header: "Duration",
      align: "end",
      cell: (test) => ms(test.durationMs),
    },
  ];

  const hasFacets = allTags.length > 0 || allConfigProjects.length > 0;
  const bulkBusy = bulkTriage.isPending || bulkMute.isPending;

  return (
    <>
      <PanelToolbar description="Select a test for its steps, stack trace, attempts and artifacts.">
        <div className="flex flex-wrap items-center gap-2">
          <SegmentedControl
            label="Tests"
            size="sm"
            value={filter}
            onChange={(next) =>
              navigate({
                search: (previous) => ({ ...previous, filter: next }),
                replace: true,
              })
            }
            items={[
              {
                value: "failed",
                label: "Failed",
                tone: "bad",
                count: run.counts.failed,
              },
              {
                value: "flaky",
                label: "Flaky",
                tone: "warn",
                count: run.counts.flaky,
              },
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
                search: (previous) => ({
                  ...previous,
                  view: next === defaultView ? undefined : next,
                }),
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
      {triageCounts.total > 0 && (
        <div className="mb-3 flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter by triage status">
          <SlidersHorizontal className="size-3.5 text-faint" aria-hidden />
          <Button
            type="button"
            variant={activeTriage === "untriaged" ? "default" : "outline"}
            size="sm"
            aria-pressed={activeTriage === "untriaged"}
            className="h-6 gap-1 px-2 text-xs tabular-nums"
            onClick={() => toggleTriageFilter("untriaged")}
          >
            Untriaged ({count(triageCounts.untriaged)})
          </Button>
          {TRIAGE_CATEGORIES.map((category) => {
            const categoryCount = triageCounts.byCategory[category.value];
            if (categoryCount === 0) return null;
            const Icon = category.icon;
            const active = activeTriage === category.value;
            return (
              <Button
                key={category.value}
                type="button"
                variant={active ? "default" : "outline"}
                size="sm"
                aria-pressed={active}
                className={cn("h-6 gap-1 px-2 text-xs tabular-nums", !active && category.badgeClass)}
                onClick={() => toggleTriageFilter(category.value)}
              >
                <Icon className="size-3 shrink-0" aria-hidden />
                {category.label} ({count(categoryCount)})
              </Button>
            );
          })}
          {activeTriage && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-6 gap-1 px-2 text-xs text-muted-foreground"
              onClick={() =>
                void navigate({
                  search: (previous) => ({ ...previous, triage: undefined }),
                  replace: true,
                })
              }
            >
              <X className="size-3" /> Clear
            </Button>
          )}
        </div>
      )}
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
                  search: (previous) => ({
                    ...previous,
                    tag: undefined,
                    configProject: undefined,
                  }),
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
          rowKey={rowSelectionKey}
          loading={tests.isPending}
          error={tests.error}
          onRetry={() => void tests.refetch()}
          columns={columns}
          selection={tableSelection}
          skeletonRows={6}
          empty={
            <EmptyState
              icon={ListChecks}
              title={
                activeTriage
                  ? "No tests match this triage filter"
                  : filter === "failed"
                    ? "No failed tests"
                    : filter === "flaky"
                      ? "No flaky tests"
                      : "No tests"
              }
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
              title={
                activeTriage
                  ? "No tests match this triage filter"
                  : filter === "failed"
                    ? "No failed tests"
                    : filter === "flaky"
                      ? "No flaky tests"
                      : "No tests"
              }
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
                canSelect={canTriage}
                selectedIds={activeSelectedSet}
                onToggleSelect={toggleSelectId}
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
                canSelect={canTriage}
                selectedIds={activeSelectedSet}
                onToggleSelect={toggleSelectId}
                onToggleClusterSelect={toggleClusterSelection}
              />
            ))}
          </div>
        ))}
      {canTriage && (
        <>
          <SelectionBar
            label="Selected tests"
            count={activeSelectedIds.length}
            noun={["test", "tests"]}
            onClear={() => setSelectedIds(new Set())}
          >
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button size="sm" variant="outline" disabled={bulkBusy}>
                  <Tag /> Set triage category <ChevronDown className="size-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="start">
                {TRIAGE_CATEGORIES.map((category) => {
                  const Icon = category.icon;
                  return (
                    <DropdownMenuItem
                      key={category.value}
                      onSelect={() =>
                        bulkTriage.mutate({
                          testIds: activeSelectedIds,
                          category: category.value,
                        })
                      }
                    >
                      <Icon className="size-4" />
                      {category.label}
                    </DropdownMenuItem>
                  );
                })}
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  onSelect={() =>
                    bulkTriage.mutate({
                      testIds: activeSelectedIds,
                      category: null,
                    })
                  }
                >
                  <X className="size-4" />
                  Clear category
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
            <Button size="sm" variant="outline" disabled={bulkBusy} onClick={() => setBulkMuteOpen(true)}>
              <BellOff /> Mute…
            </Button>
          </SelectionBar>
          <BulkMuteDialog
            open={bulkMuteOpen}
            onOpenChange={setBulkMuteOpen}
            selectedCount={activeSelectedIds.length}
            onMute={({ reason, days }) => bulkMute.mutateAsync({ testIds: activeSelectedIds, reason, days })}
          />
        </>
      )}
      <Sheet
        open={!!selected}
        onOpenChange={(open) =>
          !open &&
          navigate({
            search: (previous) => ({ ...previous, test: undefined }),
            replace: true,
          })
        }
      >
        <SheetContent className="w-full overflow-y-auto sm:max-w-3xl">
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
                <TriageEditor
                  org={org}
                  project={project}
                  runId={runId}
                  testId={selected.testId}
                  initialTriage={selected.triage}
                  canEdit={canTriage}
                  onSaved={invalidateTests}
                />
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
