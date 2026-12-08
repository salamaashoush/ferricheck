import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Images, Keyboard, MessageSquare } from "lucide-react";
import { Fragment, useEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { api, errorMessage, unwrap } from "#/api/client";
import { keys, suiteRunVisualQuery, visualComparisonsQuery } from "#/api/queries";
import type { VisualComparison, VisualComparisons, VisualScope } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { FilterBar } from "#/components/app/filter-bar";
import { SegmentedControl } from "#/components/app/toolbar";
import { DiffViewer, useNaturalSize, useView } from "#/components/app/visual/diff-viewer";
import type { IgnoreRegion } from "#/components/app/visual/diff-viewer";
import { SnapshotList, stateOf } from "#/components/app/visual/snapshot-list";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Kbd } from "#/components/ui/kbd";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { useAction } from "#/hooks/use-action";
import { count, share } from "#/lib/format";
import { REVIEW_FILTERS } from "#/lib/search";
import type { DiffMode, ReviewFilter, ReviewSearch } from "#/lib/search";
import { testTitle } from "#/lib/suites";

function needsReview(item: VisualComparison): boolean {
  return item.review === "unreviewed" || item.status === "missing";
}

function decidable(item: VisualComparison): boolean {
  return Boolean(item.images.actual) && (item.status === "changed" || item.status === "new");
}

function shown(items: VisualComparison[], filter: ReviewFilter): VisualComparison[] {
  switch (filter) {
    case "review":
      return items.filter(needsReview);
    case "changed":
      return items.filter((item) => item.status === "changed");
    case "new":
      return items.filter((item) => item.status === "new");
    case "approved":
      return items.filter((item) => item.review === "approved");
    case "rejected":
      return items.filter((item) => item.review === "rejected");
    case "all":
      return items;
  }
}

const FILTER_LABEL: Record<ReviewFilter, string> = {
  review: "Needs review",
  changed: "Changed",
  new: "New",
  approved: "Approved",
  rejected: "Rejected",
  all: "All",
};

const SHORTCUTS: [string[], string][] = [
  [["j"], "Next screenshot"],
  [["k"], "Previous screenshot"],
  [["[", "]"], "Previous, next view mode"],
  [["+", "-"], "Zoom in, zoom out"],
  [["0"], "Fit to width"],
  [["1"], "1:1 native pixels"],
  [["g"], "Toggle 1px pixel grid"],
  [["l"], "Toggle pixel loupe"],
  [["m"], "Toggle ignore mask mode"],
  [["f"], "Fullscreen lightbox"],
  [["x"], "Select the open screenshot"],
  [["a"], "Approve the open screenshot"],
  [["r"], "Reject the open screenshot"],
];

function Shortcuts({
  open,
  onOpenChange,
  canEditMasks,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  canEditMasks: boolean;
}) {
  const items = canEditMasks ? SHORTCUTS : SHORTCUTS.filter(([shortcutKeys]) => !shortcutKeys.includes("m"));
  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <Button variant="outline" size="sm">
          <Keyboard aria-hidden="true" />
          Shortcuts
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80">
        <h3 className="mb-2 type-heading">Keyboard shortcuts</h3>
        <dl className="flex flex-col gap-2">
          {items.map(([shortcutKeys, what]) => (
            <div key={what} className="flex items-center justify-between gap-4">
              <dt className="text-muted-foreground">{what}</dt>
              <dd className="flex shrink-0 gap-1">
                {shortcutKeys.map((key) => (
                  <Kbd key={key}>{key}</Kbd>
                ))}
              </dd>
            </div>
          ))}
        </dl>
      </PopoverContent>
    </Popover>
  );
}

/** Whether a key press belongs to a text field or a dialog rather than the page. */
function typing(event: KeyboardEvent): boolean {
  const target = event.target as HTMLElement | null;
  return Boolean(
    event.metaKey ||
    event.ctrlKey ||
    event.altKey ||
    target?.closest("input, textarea, select, [contenteditable], [role=dialog], [role=alertdialog]"),
  );
}

/** The one line that says where the review stands. */
function Standing({ data, managed }: { data: VisualComparisons; managed: boolean }) {
  const { summary } = data;
  const branch = data.items.find((item) => item.managed)?.branch;
  if (summary.missing > 0)
    return (
      <InlineAlert
        tone="bad"
        title={`${count(summary.missing)} ${summary.missing === 1 ? "screenshot" : "screenshots"} could not be taken`}
      >
        The page never held still for two screenshots in a row; look at the test before approving anything else.
      </InlineAlert>
    );
  if (summary.unreviewed > 0 && !managed)
    return (
      <InlineAlert tone="info" title="Baselines live in the repository">
        Update them with ferridriver test --update-snapshots and commit them; this page shows what changed.
      </InlineAlert>
    );
  if (summary.unreviewed > 0)
    return (
      <InlineAlert
        tone="warn"
        title={`${count(summary.unreviewed)} ${summary.unreviewed === 1 ? "screenshot needs" : "screenshots need"} review`}
      >
        Approve a change to make it the baseline{branch ? ` for ${branch}` : ""}, or reject it as a regression.
      </InlineAlert>
    );
  if (summary.rejected > 0)
    return (
      <InlineAlert
        tone="bad"
        title={`${count(summary.rejected)} ${summary.rejected === 1 ? "change was" : "changes were"} rejected`}
      >
        They stay rejected until the page looks like its baseline again.
      </InlineAlert>
    );
  const changes = summary.changed + summary.new;
  if (changes > 0)
    return (
      <InlineAlert
        tone="ok"
        title={changes === 1 ? "The change is reviewed" : `All ${count(changes)} changes are reviewed`}
      />
    );
  return (
    <InlineAlert
      tone="ok"
      title={
        summary.passed === 1
          ? "The screenshot matches its baseline"
          : `All ${count(summary.passed)} screenshots match their baselines`
      }
    />
  );
}

function leadTone(data: VisualComparisons): Tone {
  if (data.summary.missing > 0 || data.summary.rejected > 0) return "bad";
  if (data.summary.unreviewed > 0) return "warn";
  return "ok";
}

/** The facts about the open screenshot, as its head's meta row. */
function facts(item: VisualComparison): ReactNode[] {
  return [
    item.browser,
    item.platform,
    item.baselineBranch ? `Baseline from ${item.baselineBranch}` : item.status === "new" ? "No baseline" : null,
    item.status === "changed" && item.diffRatio != null
      ? `${share(item.diffRatio)} differs${item.diffPixels != null ? ` (${count(item.diffPixels)} px)` : ""}`
      : null,
    item.maxDiffPixelRatio != null ? `Allows ${share(item.maxDiffPixelRatio)}` : null,
    item.threshold != null ? `Colour tolerance ${item.threshold}` : null,
    item.attempt > 1 ? `Attempt ${item.attempt}` : null,
  ].filter(Boolean);
}

/**
 * The review of a suite run's or a browser check's screenshots: where it
 * stands, then the screenshots beside the diff viewer, with single and bulk
 * decisions and keyboard navigation. `shared` reads a suite run's through
 * the run's own routes, which a link shared to it covers, inside the page
 * that link opened.
 */
export function VisualReview({
  org,
  project,
  scope,
  title,
  meta,
  actions,
  canReview,
  defaultBranch,
  search,
  onSearch,
  emptyDescription,
  shared,
}: {
  org: string;
  project: string;
  scope: VisualScope;
  title: string;
  meta: ReactNode[];
  actions?: ReactNode;
  canReview: boolean;
  defaultBranch: string;
  search: ReviewSearch;
  onSearch: (next: Partial<ReviewSearch>) => void;
  emptyDescription: ReactNode;
  shared?: { suiteRun: string };
}) {
  const query = useQuery(
    shared ? suiteRunVisualQuery(org, project, shared.suiteRun) : visualComparisonsQuery(org, project, scope),
  );
  const data = query.data;
  const items = data?.items ?? [];
  const managed = items.some((item) => item.managed);
  const filter: ReviewFilter = search.filter ?? (items.some(needsReview) ? "review" : "all");
  const list = shown(items, filter);
  const current = list.find((item) => item.id === search.snapshot) ?? list[0];
  const mode: DiffMode = search.mode ?? "side";
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [shortcuts, setShortcuts] = useState(false);
  const [comment, setComment] = useState("");
  const currentId = current?.id;
  useEffect(() => {
    setComment("");
  }, [currentId]);
  const imageUrl = (kind: "actual" | "expected" | "diff") =>
    !current
      ? ""
      : shared
        ? `/api/v1/orgs/${org}/projects/${project}/suite-runs/${shared.suiteRun}/visual/${current.id}/images/${kind}`
        : `/api/v1/orgs/${org}/projects/${project}/visual/comparisons/${current.id}/images/${kind}`;
  const size = useNaturalSize(
    current?.width,
    current?.height,
    current?.images.actual ? imageUrl("actual") : current?.images.expected ? imageUrl("expected") : undefined,
  );
  const imageSize = useMemo(() => ({ width: size.width, height: size.height }), [size.width, size.height]);
  const controls = useView(imageSize);

  const queryClient = useQueryClient();
  const canEditMasks = canReview && !shared;

  const maskKey = useMemo(
    () =>
      current
        ? [...keys.visual(org), "masks", project, current.testId, current.name, current.browser]
        : [...keys.visual(org), "masks", "none"],
    [org, project, current],
  );

  const masksQuery = useQuery({
    queryKey: maskKey,
    enabled: Boolean(current && !shared),
    queryFn: async (): Promise<IgnoreRegion[]> => {
      if (!current) return [];
      const params = new URLSearchParams({
        testId: current.testId,
        name: current.name,
        browser: current.browser,
      });
      const response = await fetch(
        `/api/v1/orgs/${encodeURIComponent(org)}/projects/${encodeURIComponent(project)}/visual/masks?${params.toString()}`,
        { credentials: "same-origin" },
      );
      if (!response.ok) {
        const body = (await response.json().catch(() => undefined)) as { error?: { message?: string } } | undefined;
        throw new Error(body?.error?.message ?? `Failed to load ignore masks (${response.status})`);
      }
      const payload = (await response.json()) as { regions?: IgnoreRegion[] };
      return Array.isArray(payload.regions) ? payload.regions : [];
    },
  });

  const saveMasks = useAction(
    async (input: {
      testId: string;
      name: string;
      browser: string;
      maskKey: readonly unknown[];
      regions: IgnoreRegion[];
    }) => {
      const response = await fetch(
        `/api/v1/orgs/${encodeURIComponent(org)}/projects/${encodeURIComponent(project)}/visual/masks`,
        {
          method: "PUT",
          credentials: "same-origin",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({
            testId: input.testId,
            name: input.name,
            browser: input.browser,
            regions: input.regions,
          }),
        },
      );
      if (!response.ok) {
        const body = (await response.json().catch(() => undefined)) as { error?: { message?: string } } | undefined;
        throw new Error(body?.error?.message ?? `Failed to save masks (${response.status})`);
      }
      const saved = (await response.json()) as { regions: IgnoreRegion[] };
      queryClient.setQueryData(input.maskKey, saved.regions);
      await queryClient.invalidateQueries({ queryKey: input.maskKey });
      return saved;
    },
    {
      success: (saved) =>
        saved.regions.length === 0
          ? "Cleared ignore masks"
          : `Saved ${count(saved.regions.length)} ignore ${saved.regions.length === 1 ? "mask" : "masks"}`,
    },
  );

  const decide = useAction(
    (input: { ids: string[]; decision: "approve" | "reject"; comment?: string }) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/visual/review", {
          params: { path: { org, project } },
          body: {
            comparisons: input.ids,
            decision: input.decision,
            comment: input.comment?.trim() || null,
          },
        }),
      ),
    {
      success: (outcome) =>
        outcome.approved > 0
          ? `Approved ${count(outcome.approved)} ${outcome.approved === 1 ? "screenshot" : "screenshots"}`
          : `Rejected ${count(outcome.rejected)} ${outcome.rejected === 1 ? "change" : "changes"}`,
      invalidates: [keys.visual(org), keys.suites(org)],
      onSuccess: () => {
        setSelected(new Set());
        setComment("");
      },
    },
  );

  const move = (step: number) => {
    if (!current || list.length === 0) return;
    const at = list.findIndex((item) => item.id === current.id);
    const next = list[(at + step + list.length) % list.length];
    if (next) onSearch({ snapshot: next.id });
  };
  /** Decides on the open screenshot and opens the next one left to decide. */
  const decideCurrent = (decision: "approve" | "reject", note = comment) => {
    if (!current || !decidable(current) || !canReview || decide.isPending) return;
    if (decision === "approve" && !current.managed) return;
    const at = list.findIndex((item) => item.id === current.id);
    const next = [...list.slice(at + 1), ...list.slice(0, at)].find(
      (item) => item.id !== current.id && needsReview(item),
    );
    decide.mutate(
      { ids: [current.id], decision, comment: note },
      { onSuccess: () => onSearch({ snapshot: next?.id ?? current.id }) },
    );
  };

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || typing(event)) return;
      const handlers: Record<string, () => void> = {
        j: () => move(1),
        k: () => move(-1),
        x: () =>
          current &&
          decidable(current) &&
          setSelected((previous) => {
            const next = new Set(previous);
            if (next.has(current.id)) next.delete(current.id);
            else next.add(current.id);
            return next;
          }),
        a: () => decideCurrent("approve"),
        r: () => decideCurrent("reject"),
        "?": () => setShortcuts((open) => !open),
      };
      const action = handlers[event.key];
      if (!action) return;
      event.preventDefault();
      action();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const pending = items.filter((item) => item.review === "unreviewed" && decidable(item));
  const chosen = [...selected].filter((id) => items.some((item) => item.id === id));
  const approvable = items.filter((item) => chosen.includes(item.id) && item.managed);

  // A shared run's page has its own header; the review is one of its tabs.
  const Frame = shared ? Fragment : Page;
  if (!data) {
    return (
      <Frame>
        {!shared && <PageHeader title={title} meta={meta} />}
        {query.isPending ? null : (
          <InlineAlert tone="bad" title="Couldn't load the screenshots">
            {query.error && errorMessage(query.error)}
          </InlineAlert>
        )}
      </Frame>
    );
  }

  return (
    <Frame>
      {!shared && (
        <PageHeader
          lead={data.summary.total > 0 ? <StatusDot tone={leadTone(data)} className="size-2.5" /> : undefined}
          title={title}
          meta={meta}
          actions={
            <>
              {canReview && managed && pending.length > 1 && (
                <ConfirmDialog
                  title={`Approve ${count(pending.length)} screenshots?`}
                  description="Each becomes the baseline for its branch, so the next run compares against it. Rejected ones stay as they are."
                  action="Approve screenshots"
                  destructive={false}
                  onConfirm={() => decide.mutate({ ids: pending.map((item) => item.id), decision: "approve" })}
                >
                  <Button disabled={decide.isPending}>Approve all {count(pending.length)}</Button>
                </ConfirmDialog>
              )}
              {actions}
            </>
          }
        />
      )}
      {data.summary.total === 0 ? (
        <Panel>
          <EmptyState icon={Images} title="No screenshots compared" description={emptyDescription} />
        </Panel>
      ) : (
        <>
          <div className="flex flex-col gap-3">
            <Standing data={data} managed={managed} />
            <StatStrip
              items={[
                {
                  label: "Changed",
                  value: count(data.summary.changed),
                  sub: `of ${count(data.summary.total)} compared`,
                  tone: items.some((item) => item.status === "changed" && item.review === "unreviewed")
                    ? "warn"
                    : undefined,
                },
                { label: "New", value: count(data.summary.new), sub: "No baseline yet" },
                { label: "Approved", value: count(data.summary.approved) },
                {
                  label: "Rejected",
                  value: count(data.summary.rejected),
                  tone: data.summary.rejected > 0 ? "bad" : undefined,
                },
              ]}
            />
          </div>
          <Section id="screenshots" title="Screenshots">
            <FilterBar
              end={
                <>
                  {canReview && chosen.length > 0 && (
                    <>
                      <span className="text-muted-foreground tabular-nums">{count(chosen.length)} selected</span>
                      {approvable.length > 0 && (
                        <ConfirmDialog
                          title={`Approve ${count(approvable.length)} ${approvable.length === 1 ? "screenshot" : "screenshots"}?`}
                          description="Each becomes the baseline for its branch, so the next run compares against it."
                          action="Approve screenshots"
                          destructive={false}
                          onConfirm={() =>
                            decide.mutate({ ids: approvable.map((item) => item.id), decision: "approve" })
                          }
                        >
                          <Button size="sm" disabled={decide.isPending}>
                            Approve {count(approvable.length)}
                          </Button>
                        </ConfirmDialog>
                      )}
                      <ConfirmDialog
                        title={`Reject ${count(chosen.length)} ${chosen.length === 1 ? "change" : "changes"}?`}
                        description="The baselines stay as they are, and these changes are marked as regressions until the page looks like its baseline again."
                        action="Reject changes"
                        onConfirm={() => decide.mutate({ ids: chosen, decision: "reject" })}
                      >
                        <Button size="sm" variant="outline" disabled={decide.isPending}>
                          Reject {count(chosen.length)}
                        </Button>
                      </ConfirmDialog>
                      <Button size="sm" variant="ghost" onClick={() => setSelected(new Set())}>
                        Clear selection
                      </Button>
                    </>
                  )}
                  <Shortcuts open={shortcuts} onOpenChange={setShortcuts} canEditMasks={canEditMasks} />
                </>
              }
            >
              <SegmentedControl
                label="Screenshots"
                value={filter}
                onChange={(next) => onSearch({ filter: next, snapshot: undefined })}
                items={REVIEW_FILTERS.map((value) => ({
                  value,
                  label: FILTER_LABEL[value],
                  count: shown(items, value).length,
                  tone:
                    value === "review"
                      ? "warn"
                      : value === "rejected"
                        ? "bad"
                        : value === "approved"
                          ? "ok"
                          : undefined,
                }))}
              />
            </FilterBar>
            {list.length === 0 || !current ? (
              <Panel>
                <EmptyState
                  icon={Images}
                  title={`No screenshots match "${FILTER_LABEL[filter]}"`}
                  description={filter === "review" ? "Every change has a decision." : undefined}
                  action={
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => onSearch({ filter: "all", snapshot: undefined })}
                    >
                      Clear filters
                    </Button>
                  }
                />
              </Panel>
            ) : (
              <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-[300px_minmax(0,1fr)]">
                <SnapshotList
                  items={list}
                  current={current.id}
                  onOpen={(id) => onSearch({ snapshot: id })}
                  selected={selected}
                  selectable={canReview}
                  onSelect={(id, on) =>
                    setSelected((previous) => {
                      const next = new Set(previous);
                      if (on) next.add(id);
                      else next.delete(id);
                      return next;
                    })
                  }
                />
                <Panel>
                  <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2 border-b px-4 py-3">
                    <div className="min-w-0 flex-1 basis-56">
                      <h3 className="truncate type-heading">{current.name}</h3>
                      <p className="truncate text-muted-foreground">{testTitle(current.titlePath)}</p>
                      <div className="mt-1 flex flex-wrap gap-x-3 gap-y-1 type-meta text-faint">
                        {facts(current).map((fact, i) => (
                          <span key={i} className="tabular-nums">
                            {fact}
                          </span>
                        ))}
                      </div>
                    </div>
                    <div className="flex shrink-0 flex-wrap items-center gap-2">
                      <StatusBadge status={stateOf(current)} />
                      {canReview && decidable(current) && (
                        <>
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={decide.isPending || current.review === "rejected"}
                            onClick={() => decideCurrent("reject")}
                          >
                            Reject
                          </Button>
                          {current.managed && (
                            <Button
                              size="sm"
                              disabled={decide.isPending || current.review === "approved"}
                              onClick={() => decideCurrent("approve")}
                            >
                              Approve
                            </Button>
                          )}
                        </>
                      )}
                    </div>
                  </div>
                  {canReview && decidable(current) && (
                    <div className="flex items-center gap-2.5 border-b bg-sunken/40 px-4 py-1.5 transition-colors focus-within:bg-background">
                      <MessageSquare className="size-3.5 shrink-0 text-faint" aria-hidden />
                      <Input
                        value={comment}
                        onChange={(event) => setComment(event.target.value)}
                        placeholder="Optional comment for approve or reject…"
                        aria-label="Review comment"
                        className="h-7 border-0 bg-transparent px-0 text-sm shadow-none placeholder:text-faint focus-visible:ring-0 dark:bg-transparent"
                        maxLength={500}
                      />
                    </div>
                  )}
                  {current.reviewedBy && current.reviewedAt && current.review !== "unreviewed" && (
                    <p className="border-b px-4 py-2 type-meta text-muted-foreground">
                      {current.review === "approved" ? "Approved" : "Rejected"} by {current.reviewedBy}{" "}
                      <Timestamp iso={current.reviewedAt} />
                      {current.reviewComment ? `: ${current.reviewComment}` : ""}
                    </p>
                  )}
                  {!shared && masksQuery.isError && (
                    <div className="border-b px-4 py-2">
                      <InlineAlert
                        tone="bad"
                        title="Couldn't load ignore masks"
                        action={
                          <Button size="sm" variant="outline" onClick={() => void masksQuery.refetch()}>
                            Retry
                          </Button>
                        }
                      >
                        {errorMessage(masksQuery.error)} Mask editing is disabled until masks load.
                      </InlineAlert>
                    </div>
                  )}
                  <DiffViewer
                    comparison={current}
                    imageUrl={imageUrl}
                    mode={mode}
                    onMode={(next) => onSearch({ mode: next })}
                    controls={controls}
                    defaultBranch={defaultBranch}
                    imageSize={imageSize}
                    masks={masksQuery.data}
                    canEditMasks={canEditMasks}
                    masksDisabled={masksQuery.isPending || masksQuery.isError}
                    savingMasks={saveMasks.isPending}
                    onSaveMasks={(regions) => {
                      const targetMaskKey = [...maskKey];
                      return saveMasks
                        .mutateAsync({
                          testId: current.testId,
                          name: current.name,
                          browser: current.browser,
                          maskKey: targetMaskKey,
                          regions,
                        })
                        .then(() => undefined);
                    }}
                  />
                </Panel>
              </div>
            )}
          </Section>
        </>
      )}
    </Frame>
  );
}
