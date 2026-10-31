import { Check, ChevronDown, ChevronRight, CircleDashed, Pause, Play, SkipBack, SkipForward, X } from "lucide-react";
import { Disclosure } from "#/components/app/disclosure";
import { useEffect, useMemo, useState } from "react";
import type { KeyboardEvent, PointerEvent, ReactNode } from "react";
import { cn } from "cn";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { PHASES, Redacted, SourceFrame, size } from "#/components/app/run/common";
import type {
  ConsoleEntry,
  Frame,
  FrameUrl,
  NetworkEntry,
  PageError,
  ScriptMetric,
  ScriptNote,
  Step,
} from "#/components/app/run/types";
import { Button } from "#/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { ms } from "#/lib/format";

/** The last frame painted by `atMs`, else the first one. */
/**
 * Whether a request failed, by the rule the runner counts with: a missing
 * `/favicon.ico` is not a failure, since browsers ask for it unprompted.
 */
export function requestFailed(entry: NetworkEntry): boolean {
  if (entry.status === 404 && URL.canParse(entry.url) && new URL(entry.url).pathname === "/favicon.ico") return false;
  return entry.status === 0 || entry.status >= 400;
}

export function frameAt(frames: Frame[], atMs: number): Frame | undefined {
  let found: Frame | undefined = frames[0];
  for (const frame of frames) {
    if (frame.atMs <= atMs + 1) found = frame;
  }
  return found;
}

/** What the player's ruler is made of: a run's steps, or the pages a session visited. */
export type Segment = Pick<Step, "id" | "title" | "status" | "startMs" | "durationMs">;

/** A moment the ruler marks above its segments, such as a console error. */
export type Mark = { atMs: number; label: string };

/**
 * The segment under `atMs`: the one containing it, else the last to start
 * before it (in a gap, or past the end), else the first, for a moment before
 * any began, such as a replay's first frames before its first page loads.
 */
export function stepAt<T extends Segment>(steps: T[], atMs: number): T | undefined {
  const containing = steps.find((step) => atMs >= step.startMs && atMs <= step.startMs + step.durationMs);
  return containing ?? [...steps].reverse().find((step) => step.startMs <= atMs) ?? steps[0];
}

/** Where the run's steps end: the length of the player's ruler. */
export function stepsEnd(steps: Segment[]): number {
  return Math.max(1, ...steps.map((step) => step.startMs + step.durationMs));
}

/**
 * The page as the runner saw it, on the run's own clock. The ruler under the
 * frame is the steps, sized by how long each took; moving along it selects the
 * step, and selecting a step moves along it. A session's replay passes the
 * pages it visited as the segments, its length, and its console errors as
 * marks above them.
 */
export function FramePlayer({
  steps,
  frames,
  frameUrl,
  atMs,
  onSeek,
  durationMs: length,
  marks = [],
  clock = "run",
  noun = "step",
}: {
  steps: Segment[];
  frames: Frame[];
  frameUrl: FrameUrl;
  atMs: number;
  onSeek: (atMs: number) => void;
  durationMs?: number;
  marks?: Mark[];
  /** What the time is into, for the slider's name: the run or the session. */
  clock?: "run" | "session";
  /** What a segment is, for the buttons stepping through them. */
  noun?: "step" | "page";
}) {
  const durationMs = length ?? stepsEnd(steps);
  const [playing, setPlaying] = useState(false);
  const frame = frameAt(frames, atMs);
  const step = stepAt(steps, atMs);
  const index = step ? steps.indexOf(step) : -1;

  useEffect(() => {
    if (!playing) return;
    const timer = setInterval(() => {
      const next = atMs + 100;
      if (next >= durationMs) {
        setPlaying(false);
        onSeek(durationMs);
      } else onSeek(next);
    }, 100);
    return () => clearInterval(timer);
  }, [playing, atMs, durationMs, onSeek]);

  const seekFromPointer = (event: PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    const ratio = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
    onSeek(Math.round(ratio * durationMs));
  };
  const onKey = (event: KeyboardEvent<HTMLDivElement>) => {
    const times = frames.map((f) => f.atMs);
    if (event.key === "ArrowRight") onSeek(times.find((t) => t > atMs) ?? durationMs);
    else if (event.key === "ArrowLeft") onSeek([...times].reverse().find((t) => t < atMs) ?? 0);
    else if (event.key === "Home") onSeek(0);
    else if (event.key === "End") onSeek(durationMs);
    else return;
    event.preventDefault();
  };
  const jump = (to: Segment | undefined) => to && onSeek(to.startMs + to.durationMs);
  const at = (value: number) => `${Math.min(100, (value / durationMs) * 100)}%`;

  return (
    <Panel className="overflow-hidden">
      <div className="relative aspect-video bg-sunken">
        {frame && (
          <img
            src={frameUrl(frame)}
            alt={`The page ${ms(atMs)} into the ${clock}${step ? `, during ${step.title}` : ""}`}
            className="size-full object-contain"
          />
        )}
      </div>
      <div className="flex flex-col gap-2 border-t px-3 pt-3 pb-2">
        <div
          role="slider"
          tabIndex={0}
          aria-label={`Time in the ${clock}`}
          aria-valuemin={0}
          aria-valuemax={durationMs}
          aria-valuenow={atMs}
          aria-valuetext={`${ms(atMs)}${step ? `, ${noun} ${index + 1}, ${step.title}` : ""}`}
          onPointerDown={(event) => {
            event.currentTarget.setPointerCapture(event.pointerId);
            seekFromPointer(event);
          }}
          onPointerMove={(event) => event.buttons === 1 && seekFromPointer(event)}
          onKeyDown={onKey}
          className="relative h-7 cursor-pointer touch-none rounded-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        >
          {steps.map((s) => (
            <span
              key={s.id}
              aria-hidden
              className={cn(
                "absolute top-1 h-3 rounded-[2px] border-r-2 border-card",
                s.status === "passed" ? "bg-border-strong" : "bg-bad",
                s !== step && "opacity-60",
              )}
              style={{ left: at(s.startMs), width: at(Math.max(s.durationMs, durationMs / 200)) }}
            />
          ))}
          {marks.map((mark, i) => (
            <Tooltip key={`mark-${i}`}>
              <TooltipTrigger asChild>
                <span
                  aria-label={mark.label}
                  className="absolute -top-0.5 h-1.5 w-1 -translate-x-1/2 rounded-full bg-bad"
                  style={{ left: at(mark.atMs) }}
                />
              </TooltipTrigger>
              <TooltipContent>{mark.label}</TooltipContent>
            </Tooltip>
          ))}
          {frames.map((f) => (
            <span
              key={`${f.trace}${f.entry}`}
              aria-hidden
              className="absolute bottom-0.5 h-1.5 w-px bg-faint"
              style={{ left: at(f.atMs) }}
            />
          ))}
          <span
            aria-hidden
            className="absolute -top-0.5 bottom-0 w-0.5 -translate-x-1/2 rounded-full bg-foreground"
            style={{ left: at(atMs) }}
          />
        </div>
        <div className="flex items-center gap-1">
          <PlayerButton label={`Previous ${noun}`} onClick={() => jump(steps[index - 1])} disabled={index <= 0}>
            <SkipBack />
          </PlayerButton>
          <PlayerButton
            label={playing ? "Pause" : "Play"}
            onClick={() => {
              if (!playing && atMs >= durationMs) onSeek(0);
              setPlaying(!playing);
            }}
          >
            {playing ? <Pause /> : <Play />}
          </PlayerButton>
          <PlayerButton
            label={`Next ${noun}`}
            onClick={() => jump(steps[index + 1])}
            disabled={index >= steps.length - 1}
          >
            <SkipForward />
          </PlayerButton>
          <span className="ml-2 min-w-0 truncate">
            {step && (
              <>
                <span className="text-faint tabular-nums">{index + 1}</span> <Redacted text={step.title} />
              </>
            )}
          </span>
          <span className="ml-auto shrink-0 type-meta text-faint tabular-nums">
            {ms(atMs)} of {ms(durationMs)}
          </span>
        </div>
      </div>
    </Panel>
  );
}

export function PlayerButton({
  label,
  onClick,
  disabled,
  children,
}: {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  children: ReactNode;
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button variant="ghost" size="icon-sm" aria-label={label} onClick={onClick} disabled={disabled}>
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

function Mark({ status, className }: { status: string; className?: string }) {
  if (status === "passed") {
    return <Check aria-label="Passed" className={cn("size-4 shrink-0 text-ok-foreground", className)} />;
  }
  if (status === "interrupted") {
    return (
      <CircleDashed aria-label="Did not finish" className={cn("size-4 shrink-0 text-warn-foreground", className)} />
    );
  }
  return <X aria-label="Failed" className={cn("size-4 shrink-0 text-bad-foreground", className)} />;
}

/** "Locator: getByText('x')" lines of a Playwright error, as label and value pairs. */
function errorFacts(message: string) {
  const facts: { label: string; value: string }[] = [];
  for (const line of message.split("\n")) {
    const match = /^(Locator|Expected|Received|Timeout|Error): (.*)$/.exec(line.trim());
    if (match) facts.push({ label: match[1] === "Error" ? "Received" : match[1]!, value: match[2]! });
  }
  return facts;
}

function failingLeaf(step: Step): Step | undefined {
  const child = step.children?.find((c) => c.status !== "passed");
  return child ? (failingLeaf(child) ?? child) : undefined;
}

/**
 * The run's steps on one time scale. Each row carries what happened inside it
 * (requests, failures) so the eye finds the broken step without opening any.
 */
export function StepList({
  steps,
  network,
  script,
  selected,
  onSelect,
  frameUrl,
}: {
  steps: Step[];
  network: NetworkEntry[] | undefined;
  script: string | undefined;
  selected: string | undefined;
  onSelect: (step: Step) => void;
  frameUrl: FrameUrl;
}) {
  const longest = Math.max(...steps.map((s) => s.durationMs), 1);
  return (
    // Sized by its container, not the viewport: the same list fills the run
    // page's main column and the check form's narrow results column.
    <Panel className="@container">
      <ol className="divide-y">
        {steps.map((step, index) => {
          const open = step.id === selected;
          const requests = network?.filter((entry) => entry.stepId === step.id);
          const failedRequests = requests?.filter((entry) => requestFailed(entry)).length ?? 0;
          const thumb = step.frameAfter;
          const failed = step.status !== "passed";
          return (
            <li key={step.id}>
              <button
                type="button"
                aria-expanded={open}
                onClick={() => onSelect(step)}
                className={cn(
                  "flex w-full items-center gap-3 px-3 py-2 text-left hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset",
                  open && "bg-muted",
                )}
              >
                {open ? (
                  <ChevronDown aria-hidden className="size-4 shrink-0 text-muted-foreground" />
                ) : (
                  <ChevronRight aria-hidden className="size-4 shrink-0 text-muted-foreground" />
                )}
                <Mark status={step.status} />
                {thumb && (
                  <img
                    src={frameUrl(thumb)}
                    alt=""
                    loading="lazy"
                    className="hidden h-9 w-16 shrink-0 rounded-sm border object-cover object-top @md:block"
                  />
                )}
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate font-medium">
                    <span className="mr-1.5 text-faint tabular-nums">{index + 1}</span>
                    <Redacted text={step.title} />
                  </span>
                  <span className="truncate type-meta text-faint">
                    {step.children?.length || step.line == null
                      ? `${step.children?.length ?? 0} actions`
                      : `line ${step.line}`}
                    {requests && <>, {requests.length} requests</>}
                    {failedRequests > 0 && <span className="text-bad-foreground">, {failedRequests} failed</span>}
                  </span>
                </span>
                <span aria-hidden className="hidden h-1.5 w-28 shrink-0 rounded-full bg-muted @lg:block">
                  <span
                    className={cn("block h-1.5 rounded-full", failed ? "bg-bad" : "bg-border-strong")}
                    style={{ width: `${Math.max((step.durationMs / longest) * 100, 2)}%` }}
                  />
                </span>
                <span
                  className={cn(
                    "w-16 shrink-0 text-right tabular-nums",
                    failed ? "text-bad-foreground" : "text-muted-foreground",
                  )}
                >
                  {ms(step.durationMs)}
                </span>
              </button>
              {open && <StepDetail step={step} script={script} frameUrl={frameUrl} />}
            </li>
          );
        })}
      </ol>
    </Panel>
  );
}

function StepDetail({ step, script, frameUrl }: { step: Step; script: string | undefined; frameUrl: FrameUrl }) {
  const failed = failingLeaf(step) ?? (step.status !== "passed" ? step : undefined);
  const actions = step.children ?? [];
  return (
    <div className="flex flex-col gap-4 border-t bg-card px-3 pt-3 pb-4 sm:pl-10">
      {actions.length > 0 && (
        <ol className="flex flex-col">
          {actions.map((action) => (
            <li
              key={action.id}
              className={cn(
                "flex items-start gap-2 rounded-sm px-2 py-1",
                action.status !== "passed" && "bg-bad-subtle text-bad-foreground",
              )}
            >
              <Mark status={action.status} className="mt-0.5 size-3.5" />
              <span className="min-w-0 flex-1 break-words">
                <Redacted text={action.title} />
              </span>
              {action.line != null && <span className="type-meta text-faint tabular-nums">line {action.line}</span>}
              <span className="w-14 shrink-0 text-right type-meta tabular-nums">{ms(action.durationMs)}</span>
            </li>
          ))}
        </ol>
      )}
      {failed && <Failure step={failed} script={script} frameUrl={frameUrl} />}
    </div>
  );
}

function Failure({ step, script, frameUrl }: { step: Step; script: string | undefined; frameUrl: FrameUrl }) {
  const message = step.error?.message ?? "";
  const facts = errorFacts(message);
  return (
    <div className="flex flex-col gap-3">
      {message && (
        <div className="rounded-lg border border-l-[3px] border-l-bad bg-card px-4 py-3">
          <p className="font-mono type-meta font-medium break-words">
            <Redacted text={message.split("\n")[0] ?? ""} />
          </p>
          {facts.length > 0 && (
            <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 font-mono type-meta">
              {facts.map((fact) => (
                <div key={fact.label} className="contents">
                  <dt className="text-faint">{fact.label}</dt>
                  <dd className={cn("min-w-0 break-words", fact.label === "Received" && "text-bad-foreground")}>
                    <Redacted text={fact.value} />
                  </dd>
                </div>
              ))}
            </dl>
          )}
        </div>
      )}
      {script && step.line != null && <SourceFrame source={script} line={step.line} />}
      {step.error?.callLog && step.error.callLog.length > 0 && (
        <div>
          <h4 className="mb-1 type-label text-faint">Call log</h4>
          <ul className="font-mono type-meta text-muted-foreground">
            {step.error.callLog.map((line, i) => (
              <li key={i} className="break-words">
                <Redacted text={line} />
              </li>
            ))}
          </ul>
        </div>
      )}
      {(step.frameBefore || step.frameAfter) && (
        <div className="grid gap-3 sm:grid-cols-2">
          {[
            { when: "before", label: "Before", frame: step.frameBefore, at: step.startMs },
            {
              when: "after",
              label: `After ${ms(step.durationMs)}`,
              frame: step.frameAfter,
              at: step.startMs + step.durationMs,
            },
          ].map(({ when, label, frame, at }) => (
            <figure key={label} className="flex flex-col gap-1.5">
              <figcaption className="flex justify-between type-label text-faint">
                <span>{label}</span>
                <span className="tabular-nums">{ms(at)}</span>
              </figcaption>
              {frame && (
                <img
                  src={frameUrl(frame)}
                  alt={`The page ${when} the failing action`}
                  className="aspect-video w-full rounded-md border bg-sunken object-contain"
                />
              )}
            </figure>
          ))}
        </div>
      )}
      {step.error?.pageSnapshot && (
        <Disclosure label="What the page showed">
          <pre className="max-h-80 overflow-auto rounded-md border bg-sunken px-3 py-2 font-mono type-meta leading-5">
            {step.error.pageSnapshot}
          </pre>
        </Disclosure>
      )}
    </div>
  );
}

function PhaseBar({ entry, from, total }: { entry: NetworkEntry; from: number; total: number }) {
  const phases = entry.phases ?? {};
  const parts = PHASES.map((phase) => ({ ...phase, value: phases[phase.field] ?? 0 })).filter((p) => p.value > 0);
  const known = parts.reduce((sum, p) => sum + p.value, 0);
  const left = ((entry.startMs - from) / total) * 100;
  const width = Math.max(((known || entry.durationMs) / total) * 100, 0.4);
  const failed = requestFailed(entry);
  return (
    <span aria-hidden className="relative block h-3">
      <span
        className="absolute inset-y-0 flex overflow-hidden rounded-[2px]"
        style={{ left: `${left}%`, width: `${Math.min(width, 100 - left)}%` }}
      >
        {known === 0 ? (
          <span className={cn("h-full w-full", failed ? "bg-bad" : "bg-border-strong")} />
        ) : (
          parts.map((p) => (
            <span key={p.key} className={cn("h-full", p.color)} style={{ width: `${(p.value / known) * 100}%` }} />
          ))
        )}
      </span>
    </span>
  );
}

export type NetworkFilter = "all" | "failed" | "step";

function splitUrl(url: string): { host: string; path: string } {
  try {
    const parsed = new URL(url);
    return { host: parsed.host, path: `${parsed.pathname}${parsed.search}` };
  } catch {
    return { host: "", path: url };
  }
}

/** Every request the page made, on the run's time axis, phases split out. */
export function NetworkWaterfall({
  entries,
  filter,
  stepId,
}: {
  entries: NetworkEntry[];
  filter: NetworkFilter;
  stepId?: string;
}) {
  const rows = useMemo(
    () =>
      entries.filter((entry) =>
        filter === "failed" ? requestFailed(entry) : filter === "step" ? entry.stepId === stepId : true,
      ),
    [entries, filter, stepId],
  );
  const from = rows.length > 0 ? Math.min(...rows.map((e) => e.startMs)) : 0;
  const total = Math.max(1, ...rows.map((e) => e.startMs + e.durationMs - from));
  const columns: Column<NetworkEntry>[] = [
    {
      id: "request",
      header: "Request",
      grow: true,
      cell: (entry) => {
        const { host, path } = splitUrl(entry.url);
        return (
          <span className="flex min-w-0 flex-col">
            <span className="truncate">
              <span className="mr-1.5 font-mono type-meta text-faint">{entry.method}</span>
              <Redacted text={path} />
            </span>
            <span className="truncate type-meta text-faint">{entry.failure ?? host}</span>
          </span>
        );
      },
    },
    {
      id: "status",
      header: "Status",
      width: "w-16",
      cell: (entry) => {
        const failed = requestFailed(entry);
        return (
          <span className={cn("font-mono type-meta", failed && "font-medium text-bad-foreground")}>
            {entry.status === 0 ? "Failed" : entry.status}
          </span>
        );
      },
    },
    {
      id: "type",
      header: "Type",
      width: "w-28",
      hideBelow: "lg",
      cell: (entry) => <span className="truncate text-muted-foreground">{entry.mimeType?.split("/")[1] ?? ""}</span>,
    },
    {
      id: "size",
      header: "Size",
      align: "end",
      width: "w-20",
      hideBelow: "md",
      cell: (entry) => (
        <span className="text-muted-foreground tabular-nums">{entry.sizeBytes ? size(entry.sizeBytes) : ""}</span>
      ),
    },
    {
      id: "time",
      header: "Time",
      align: "end",
      width: "w-16",
      cell: (entry) => <span className="tabular-nums">{entry.durationMs > 0 ? ms(entry.durationMs) : ""}</span>,
    },
    {
      id: "waterfall",
      header: rows.length > 0 ? `${ms(from)} to ${ms(from + total)}` : "Waterfall",
      width: "w-[30%]",
      hideBelow: "sm",
      cell: (entry) => <PhaseBar entry={entry} from={from} total={total} />,
    },
  ];
  return (
    <DataTable
      label="Requests"
      columns={columns}
      rows={rows}
      rowKey={(entry) => entry.id}
      density="compact"
      empty={
        <EmptyState
          variant="inline"
          title="No requests"
          description={filter === "all" ? "were recorded." : "match this filter."}
        />
      }
    />
  );
}

/** What the script recorded with `check.metric` and `check.note`. */
export function Recorded({ metrics, notes }: { metrics: ScriptMetric[]; notes: ScriptNote[] }) {
  const rows = [
    ...metrics.map((m) => ({
      test: m.test,
      name: m.name,
      value: `${m.value.toLocaleString()}${m.unit ? ` ${m.unit}` : ""}`,
      numeric: true,
    })),
    ...notes.map((n) => ({ test: n.test, name: n.name, value: n.value, numeric: false })),
  ];
  return (
    <Panel>
      <dl className="divide-y">
        {rows.map((row, i) => (
          <div key={i} className="flex items-baseline gap-3 px-4 py-2">
            <dt className="min-w-0 flex-1 truncate text-muted-foreground">
              {row.test && <span className="mr-1.5 text-faint">{row.test} ›</span>}
              <Redacted text={row.name} />
            </dt>
            <dd className={cn("min-w-0 text-right break-words", row.numeric && "tabular-nums")}>
              <Redacted text={row.value} />
            </dd>
          </div>
        ))}
      </dl>
    </Panel>
  );
}

/** Page errors first, then the console, page and script lines together. */
export function ConsoleList({ console, pageErrors }: { console: ConsoleEntry[]; pageErrors: PageError[] }) {
  const items = [
    ...pageErrors.map((e) => ({ atMs: e.atMs, level: "error", text: e.message, source: "page" })),
    ...console,
  ];
  if (items.length === 0) {
    return (
      <Panel>
        <EmptyState
          variant="inline"
          title="Nothing logged."
          description="The page wrote no console messages and threw no errors."
        />
      </Panel>
    );
  }
  return (
    <Panel>
      <ul className="max-h-96 divide-y overflow-auto font-mono type-meta">
        {items.map((item, i) => (
          <li key={i} className={cn("flex gap-3 px-4 py-1.5", item.level === "error" && "text-bad-foreground")}>
            <span className="w-14 shrink-0 text-faint tabular-nums">{item.atMs != null ? ms(item.atMs) : ""}</span>
            <span className="w-12 shrink-0 text-faint">{item.source === "script" ? "script" : "page"}</span>
            <span className="min-w-0 break-words whitespace-pre-wrap">
              <Redacted text={item.text} />
            </span>
          </li>
        ))}
      </ul>
    </Panel>
  );
}
