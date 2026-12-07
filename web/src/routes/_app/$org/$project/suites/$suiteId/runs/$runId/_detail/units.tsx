import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useMemo, useState } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { suiteRunQuery, suiteTestsQuery } from "#/api/queries";
import type { SuiteAttempt, SuiteRun, SuiteTest } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { Panel } from "#/components/app/page";
import { DOT, StatusBadge, StatusDot, statusLabel } from "#/components/app/status";
import { SuiteDuration } from "#/components/app/suites";
import { SegmentedControl } from "#/components/app/toolbar";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { count, ms } from "#/lib/format";
import { testTitle } from "#/lib/suites";

type SuiteUnit = Schemas["SuiteUnit"];

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/_detail/units")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Units") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: UnitsTab,
});

const BAR_CLASS: Record<string, string> = {
  passed: "bg-uptime-ok",
  failed: DOT.bad,
  error: DOT.bad,
  timed_out: DOT.bad,
  flaky: DOT.warn,
  lost: DOT.warn,
  running: DOT.info,
  queued: DOT.info,
  cancelled: DOT.neutral,
  skipped: DOT.neutral,
};

type UnitAttemptItem = {
  test: SuiteTest;
  attempt: SuiteAttempt;
};

function UnitsTimeline({
  org,
  project,
  suiteId,
  run,
  tests,
}: {
  org: string;
  project: string;
  suiteId: string;
  run: SuiteRun;
  tests: SuiteTest[] | undefined;
}) {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const now = Date.now();

  const originMs = useMemo(() => {
    const candidates = [Date.parse(run.createdAt)];
    if (run.startedAt) candidates.push(Date.parse(run.startedAt));
    for (const unit of run.units) {
      if (unit.startedAt) candidates.push(Date.parse(unit.startedAt));
    }
    return Math.min(...candidates.filter(Number.isFinite));
  }, [run]);

  const endMs = useMemo(() => {
    const candidates = [originMs + 1000];
    if (run.finishedAt) candidates.push(Date.parse(run.finishedAt));
    for (const unit of run.units) {
      if (unit.finishedAt) candidates.push(Date.parse(unit.finishedAt));
      else if (unit.startedAt) candidates.push(Math.max(Date.parse(unit.startedAt) + unit.plannedMs, now));
    }
    return Math.max(...candidates.filter(Number.isFinite));
  }, [run, originMs, now]);

  const totalSpanMs = Math.max(endMs - originMs, 1);

  const attemptsByUnit = useMemo(() => {
    const map = new Map<number, UnitAttemptItem[]>();
    for (const test of tests ?? []) {
      for (const attempt of test.attempts) {
        if (attempt.unit == null) continue;
        const list = map.get(attempt.unit);
        if (list) list.push({ test, attempt });
        else map.set(attempt.unit, [{ test, attempt }]);
      }
    }
    return map;
  }, [tests]);

  const swimlanes = useMemo(() => {
    const groups = new Map<string, { runner: string; runnerId?: string | null; units: SuiteUnit[] }>();
    for (const unit of run.units) {
      const key = unit.runnerId ?? unit.runner ?? "unassigned";
      const existing = groups.get(key);
      if (existing) {
        existing.units.push(unit);
      } else {
        groups.set(key, {
          runner: unit.runner ?? "Unassigned",
          runnerId: unit.runnerId,
          units: [unit],
        });
      }
    }
    return [...groups.values()];
  }, [run.units]);

  const pct = (msOffset: number) => `${Math.max(0, Math.min(100, (msOffset / totalSpanMs) * 100))}%`;
  const ticks = [0, 0.25, 0.5, 0.75, 1];

  return (
    <Panel className="overflow-hidden">
      <div className="grid grid-cols-[180px_minmax(0,1fr)] items-center border-b bg-sunken px-3 py-2 sm:grid-cols-[220px_minmax(0,1fr)]">
        <span className="type-label text-muted-foreground">Runner / Unit</span>
        <div className="relative flex items-center justify-between font-mono type-meta text-faint tabular-nums">
          {ticks.map((fraction) => (
            <span key={fraction}>{ms(Math.round(totalSpanMs * fraction))}</span>
          ))}
        </div>
      </div>
      <div className="divide-y">
        {swimlanes.map((lane) => (
          <div key={lane.runnerId ?? lane.runner} className="flex flex-col">
            <div className="flex items-center justify-between gap-2 bg-muted/30 px-3 py-1.5">
              {lane.runnerId ? (
                <Link
                  to="/$org/locations/$locationId/runners/$runnerId"
                  params={{ org, locationId: run.location.id, runnerId: lane.runnerId }}
                  className="truncate type-meta font-medium text-foreground hover:text-link hover:underline"
                >
                  {lane.runner}
                </Link>
              ) : (
                <span className="truncate type-meta font-medium text-muted-foreground">{lane.runner}</span>
              )}
              <span className="shrink-0 type-meta text-faint tabular-nums">
                {count(lane.units.length)} {lane.units.length === 1 ? "unit" : "units"}
              </span>
            </div>
            <div className="divide-y">
              {lane.units.map((unit) => {
                const unitAttempts = attemptsByUnit.get(unit.ordinal) ?? [];
                const canExpand = unitAttempts.length > 0;
                const isOpen = Boolean(expanded[unit.id]);
                const unitStartMs = unit.startedAt ? Date.parse(unit.startedAt) : undefined;
                const unitEndMs = unit.finishedAt
                  ? Date.parse(unit.finishedAt)
                  : unitStartMs != null
                    ? Math.max(unitStartMs + 100, now)
                    : undefined;
                const queueWaitMs =
                  unitStartMs != null ? Math.max(0, unitStartMs - originMs) : Math.max(0, endMs - originMs);
                const actualMs =
                  unitStartMs != null && unitEndMs != null ? Math.max(0, unitEndMs - unitStartMs) : undefined;

                const byWorker = new Map<number, UnitAttemptItem[]>();
                if (isOpen) {
                  for (const item of unitAttempts) {
                    const worker = item.attempt.workerIndex ?? 0;
                    const list = byWorker.get(worker);
                    if (list) list.push(item);
                    else byWorker.set(worker, [item]);
                  }
                }
                const workers = [...byWorker.entries()].sort(([a], [b]) => a - b);

                return (
                  <div key={unit.id} className="flex flex-col">
                    <div className="grid grid-cols-[180px_minmax(0,1fr)] items-center gap-3 px-3 py-2 sm:grid-cols-[220px_minmax(0,1fr)]">
                      <div className="flex min-w-0 items-center gap-1.5">
                        {canExpand ? (
                          <button
                            type="button"
                            aria-expanded={isOpen}
                            aria-label={isOpen ? `Collapse unit ${unit.ordinal}` : `Expand unit ${unit.ordinal}`}
                            onClick={() => setExpanded((prev) => ({ ...prev, [unit.id]: !prev[unit.id] }))}
                            className="flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                          >
                            {isOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
                          </button>
                        ) : (
                          <span className="size-5 shrink-0" aria-hidden />
                        )}
                        <StatusDot status={unit.status} className="size-2 shrink-0" />
                        <span className="font-medium tabular-nums">Unit {unit.ordinal}</span>
                        <span className="truncate type-meta text-faint tabular-nums">
                          {count(unit.tests)} {unit.tests === 1 ? "test" : "tests"}
                        </span>
                      </div>
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <div className="relative h-6 w-full rounded bg-sunken/80">
                            {queueWaitMs > 0 && (
                              <div
                                aria-label={`Queued for ${ms(queueWaitMs)}`}
                                className="absolute top-2 bottom-2 rounded-xs bg-muted-foreground/25"
                                style={{ left: "0%", width: pct(queueWaitMs) }}
                              />
                            )}
                            {unitStartMs != null && unitEndMs != null && (
                              <div
                                aria-label={`Unit ${unit.ordinal} ${unit.status}`}
                                className={cn(
                                  "absolute top-1 bottom-1 min-w-1.5 rounded-xs transition-opacity hover:opacity-85",
                                  BAR_CLASS[unit.status] ?? DOT.neutral,
                                )}
                                style={{
                                  left: pct(unitStartMs - originMs),
                                  width: pct(Math.max(unitEndMs - unitStartMs, totalSpanMs * 0.008)),
                                }}
                              />
                            )}
                          </div>
                        </TooltipTrigger>
                        <TooltipContent side="top">
                          <div className="font-medium">
                            Unit {unit.ordinal} · {statusLabel(unit.status)}
                          </div>
                          <div className="mt-0.5 space-y-0.5 type-meta tabular-nums">
                            <div>Queued wait: {ms(queueWaitMs)}</div>
                            <div>
                              Planned: {ms(unit.plannedMs)} · Actual: {actualMs != null ? ms(actualMs) : "—"}
                            </div>
                            <div>
                              Tests: {count(unit.tests)}
                              {unit.delivery > 1 ? ` · Delivery ${unit.delivery}` : ""}
                            </div>
                            {unit.error && <div className="max-w-72 truncate text-bad-foreground">{unit.error}</div>}
                          </div>
                        </TooltipContent>
                      </Tooltip>
                    </div>
                    {isOpen && (
                      <div className="border-t bg-sunken/30 py-1.5">
                        {workers.map(([workerIndex, items]) => {
                          let cursorMs = unitStartMs ?? originMs;
                          return (
                            <div
                              key={workerIndex}
                              className="grid grid-cols-[180px_minmax(0,1fr)] items-center gap-3 px-3 py-1 sm:grid-cols-[220px_minmax(0,1fr)]"
                            >
                              <span className="pl-7 font-mono type-meta text-muted-foreground tabular-nums">
                                Worker {workerIndex} ({count(items.length)})
                              </span>
                              <div className="relative h-5 w-full rounded bg-sunken/60">
                                {items.map(({ test, attempt }) => {
                                  const start = attempt.startedAt ? Date.parse(attempt.startedAt) : cursorMs;
                                  const dur = Math.max(attempt.durationMs, 1);
                                  cursorMs = Math.max(cursorMs, start + dur);
                                  return (
                                    <Tooltip key={attempt.resultId}>
                                      <TooltipTrigger asChild>
                                        <Link
                                          to="/$org/$project/suites/$suiteId/runs/$runId"
                                          params={{ org, project, suiteId, runId: run.id }}
                                          search={{ test: test.testId }}
                                          className={cn(
                                            "absolute top-1 bottom-1 min-w-1 rounded-[2px] opacity-90 hover:opacity-100",
                                            BAR_CLASS[attempt.status] ?? DOT.neutral,
                                          )}
                                          style={{
                                            left: pct(start - originMs),
                                            width: pct(Math.max(dur, totalSpanMs * 0.006)),
                                          }}
                                          aria-label={`${testTitle(test.titlePath)} (${attempt.status})`}
                                        />
                                      </TooltipTrigger>
                                      <TooltipContent side="top">
                                        <div className="max-w-72 truncate font-medium">{testTitle(test.titlePath)}</div>
                                        <div className="type-meta tabular-nums">
                                          {statusLabel(attempt.status)} · {ms(attempt.durationMs)} · worker{" "}
                                          {workerIndex}
                                        </div>
                                      </TooltipContent>
                                    </Tooltip>
                                  );
                                })}
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-t bg-sunken/40 px-3 py-2 type-meta text-faint">
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden className="h-2 w-4 rounded-xs bg-muted-foreground/25" />
          Queued wait
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden className="size-2 rounded-xs bg-uptime-ok" />
          Passed
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden className={cn("size-2 rounded-xs", DOT.bad)} />
          Failed
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden className={cn("size-2 rounded-xs", DOT.info)} />
          Running
        </span>
        <span className="ml-auto">Expand any unit to inspect per-worker test bars.</span>
      </div>
    </Panel>
  );
}

function UnitsTab() {
  const { org, project, suiteId, runId } = Route.useParams();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  const tests = useQuery(suiteTestsQuery(org, project, runId));
  const [mode, setMode] = useState<"timeline" | "table">("timeline");

  return (
    <>
      <PanelToolbar description="Groups of tests, each handed to one worker as it frees up, planned from their recent passes.">
        <SegmentedControl
          label="Units view"
          size="sm"
          value={mode}
          onChange={setMode}
          items={[
            { value: "timeline", label: "Timeline" },
            { value: "table", label: "Table" },
          ]}
        />
      </PanelToolbar>
      {mode === "timeline" ? (
        <UnitsTimeline org={org} project={project} suiteId={suiteId} run={run} tests={tests.data} />
      ) : (
        <DataTable
          label="Units"
          density="compact"
          rows={run.units}
          rowKey={(unit) => unit.id}
          columns={[
            {
              id: "ordinal",
              header: "Unit",
              width: "w-16",
              cell: (unit) => <span className="tabular-nums">{unit.ordinal}</span>,
            },
            { id: "status", header: "Status", width: "w-28", cell: (unit) => <StatusBadge status={unit.status} /> },
            {
              id: "error",
              header: "Note",
              grow: true,
              cell: (unit) => (
                <span className="truncate text-muted-foreground" title={unit.error ?? undefined}>
                  {unit.error ?? (unit.delivery > 1 ? `Delivery ${unit.delivery}, after a lost worker` : null)}
                </span>
              ),
            },
            {
              id: "runner",
              header: "Worker",
              hideBelow: "md",
              width: "w-48 max-w-48",
              cell: (unit) =>
                unit.runnerId ? (
                  <Link
                    to="/$org/locations/$locationId/runners/$runnerId"
                    params={{ org, locationId: run.location.id, runnerId: unit.runnerId }}
                    className="block truncate text-muted-foreground hover:text-foreground"
                  >
                    <Truncate>{unit.runner ?? "Runner"}</Truncate>
                  </Link>
                ) : (
                  <span className="text-muted-foreground">{unit.runner}</span>
                ),
            },
            { id: "tests", header: "Tests", align: "end", cell: (unit) => count(unit.tests) },
            { id: "planned", header: "Planned", align: "end", hideBelow: "sm", cell: (unit) => ms(unit.plannedMs) },
            {
              id: "duration",
              header: "Took",
              align: "end",
              hideBelow: "sm",
              cell: (unit) => (unit.startedAt ? <SuiteDuration run={unit} /> : null),
            },
          ]}
        />
      )}
    </>
  );
}
