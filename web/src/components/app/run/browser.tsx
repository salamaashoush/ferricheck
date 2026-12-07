import {
  Check,
  ChevronDown,
  ChevronRight,
  CircleDashed,
  Download,
  Pause,
  Play,
  Search,
  SkipBack,
  SkipForward,
  X,
} from "lucide-react";
import { Disclosure } from "#/components/app/disclosure";
import { Fragment, useEffect, useMemo, useState } from "react";
import type { KeyboardEvent, PointerEvent, ReactNode } from "react";
import { cn } from "cn";
import { EmptyState } from "#/components/app/empty-state";
import { looksLikeGherkin } from "#/components/app/code/syntax";
import { Panel } from "#/components/app/page";
import { PHASES, Redacted, SourceFrame, size } from "#/components/app/run/common";
import { Headers } from "#/components/app/run/http";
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
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "#/components/ui/input-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { count, ms } from "#/lib/format";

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

const GHERKIN_TITLE =
  /^(Scenario Outline:|Scenario Template:|Scenario:|Background:|Feature:|Rule:|Given|When|Then|And|But)\s+(.+)$/;

function splitGherkinStepTitle(title: string): { keyword: string; rest: string } | null {
  const match = GHERKIN_TITLE.exec(title.trim());
  if (!match) return null;
  return { keyword: match[1]!, rest: match[2]! };
}

function StepTitle({ title }: { title: string }) {
  const bdd = splitGherkinStepTitle(title);
  if (!bdd) return <Redacted text={title} />;
  return (
    <>
      <span className="mr-1.5 font-mono text-[11px] font-semibold text-link">{bdd.keyword}</span>
      <Redacted text={bdd.rest} />
    </>
  );
}

function isBddSteps(steps: Step[], script: string | undefined): boolean {
  if (script && looksLikeGherkin(script)) return true;
  return steps.some(
    (step) =>
      splitGherkinStepTitle(step.title) !== null ||
      (step.children?.some((child) => splitGherkinStepTitle(child.title) !== null) ?? false),
  );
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
  const bdd = isBddSteps(steps, script);
  const passedCount = steps.filter((s) => s.status === "passed").length;
  const failedCount = steps.length - passedCount;
  return (
    // Sized by its container, not the viewport: the same list fills the run
    // page's main column and the check form's narrow results column.
    <Panel className="@container">
      {bdd && steps.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-sunken px-3 py-2 type-meta">
          <span className="font-medium text-foreground">BDD scenario steps</span>
          <span className="flex items-center gap-3 tabular-nums">
            <span className="text-ok-foreground">{passedCount} passed</span>
            {failedCount > 0 && <span className="font-medium text-bad-foreground">{failedCount} failed</span>}
          </span>
        </div>
      )}
      <ol className="divide-y">
        {steps.map((step, index) => {
          const open = step.id === selected;
          const requests = network?.filter((entry) => entry.stepId === step.id);
          const failedRequests = requests?.filter((entry) => requestFailed(entry)).length ?? 0;
          const thumb = step.frameAfter;
          const failed = step.status !== "passed";
          const childCount = step.children?.length ?? 0;
          const childPassed = step.children?.filter((c) => c.status === "passed").length ?? 0;
          const childFailed = childCount - childPassed;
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
                    <StepTitle title={step.title} />
                  </span>
                  <span className="truncate type-meta text-faint">
                    {bdd && childCount > 0 ? (
                      <>
                        {childPassed}/{childCount} steps passed
                        {childFailed > 0 && <span className="text-bad-foreground">, {childFailed} failed</span>}
                      </>
                    ) : childCount > 0 || step.line == null ? (
                      `${childCount} actions`
                    ) : (
                      `line ${step.line}`
                    )}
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

function StepTreeRows({ steps, depth = 0 }: { steps: Step[]; depth?: number }) {
  return (
    <ol className={cn("flex flex-col", depth > 0 && "mt-0.5 ml-4 border-l pl-2")}>
      {steps.map((action) => (
        <li key={action.id} className="flex flex-col">
          <div
            className={cn(
              "flex items-start gap-2 rounded-sm px-2 py-1",
              action.status !== "passed" && "bg-bad-subtle text-bad-foreground",
            )}
          >
            <Mark status={action.status} className="mt-0.5 size-3.5" />
            <span className="min-w-0 flex-1 break-words">
              <StepTitle title={action.title} />
            </span>
            {action.line != null && <span className="type-meta text-faint tabular-nums">line {action.line}</span>}
            <span className="w-14 shrink-0 text-right type-meta tabular-nums">{ms(action.durationMs)}</span>
          </div>
          {action.children && action.children.length > 0 && <StepTreeRows steps={action.children} depth={depth + 1} />}
        </li>
      ))}
    </ol>
  );
}

function StepDetail({ step, script, frameUrl }: { step: Step; script: string | undefined; frameUrl: FrameUrl }) {
  const failed = failingLeaf(step) ?? (step.status !== "passed" ? step : undefined);
  const actions = step.children ?? [];
  return (
    <div className="flex flex-col gap-4 border-t bg-card px-3 pt-3 pb-4 sm:pl-10">
      {actions.length > 0 && <StepTreeRows steps={actions} />}
      {failed && <Failure step={failed} script={script} frameUrl={frameUrl} />}
    </div>
  );
}

function Failure({ step, script, frameUrl }: { step: Step; script: string | undefined; frameUrl: FrameUrl }) {
  const message = step.error?.message ?? "";
  const facts = errorFacts(message);
  const sourceLanguage = script && looksLikeGherkin(script) ? "gherkin" : "typescript";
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
      {script && step.line != null && <SourceFrame source={script} line={step.line} language={sourceLanguage} />}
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
type WaterfallView = "waterfall" | "domain" | "resource";
type WaterfallSort = "start" | "slowest" | "largest" | "status";
type ResourceCategory = "Document" | "Script" | "Stylesheet" | "Image" | "Font" | "Fetch/XHR" | "Other";

const RESOURCE_ORDER: ResourceCategory[] = ["Document", "Script", "Stylesheet", "Image", "Font", "Fetch/XHR", "Other"];

function splitUrl(url: string): { host: string; hostname: string; path: string } {
  try {
    const parsed = new URL(url);
    return { host: parsed.host, hostname: parsed.hostname, path: `${parsed.pathname}${parsed.search}` };
  } catch {
    return { host: "", hostname: "", path: url };
  }
}

function registrableDomain(hostname: string): string {
  const lower = hostname.toLowerCase();
  if (!lower || lower === "localhost" || /^[\d.]+$/.test(lower) || lower.includes(":")) return lower;
  const parts = lower.split(".");
  return parts.length >= 2 ? parts.slice(-2).join(".") : lower;
}

function isFirstPartyHost(hostname: string, primaryHostname: string): boolean {
  if (!hostname || !primaryHostname) return true;
  const a = hostname.toLowerCase();
  const b = primaryHostname.toLowerCase();
  if (a === b) return true;
  return registrableDomain(a) === registrableDomain(b);
}

function classifyResource(entry: NetworkEntry): ResourceCategory {
  const mime = (entry.mimeType ?? "").toLowerCase();
  const path = splitUrl(entry.url).path.split("?")[0]?.toLowerCase() ?? "";
  if (mime.includes("html") || mime.includes("xhtml")) return "Document";
  if (mime.includes("javascript") || mime.includes("ecmascript") || /\.(m?js|cjs)$/.test(path)) return "Script";
  if (mime.includes("css") || path.endsWith(".css")) return "Stylesheet";
  if (mime.startsWith("image/") || /\.(png|jpe?g|gif|webp|avif|svg|ico)$/.test(path)) return "Image";
  if (mime.startsWith("font/") || mime.includes("woff") || /\.(woff2?|ttf|otf|eot)$/.test(path)) return "Font";
  if (
    mime.includes("json") ||
    mime.includes("xml") ||
    mime.includes("graphql") ||
    mime.includes("event-stream") ||
    entry.method !== "GET"
  ) {
    return "Fetch/XHR";
  }
  return "Other";
}

function buildHar(entries: NetworkEntry[]) {
  return {
    log: {
      version: "1.2",
      creator: { name: "ferricheck", version: "1.0" },
      entries: entries.map((entry) => {
        const phases = entry.phases ?? {};
        return {
          startedDateTime: new Date(entry.startMs).toISOString(),
          time: entry.durationMs,
          serverIPAddress: entry.serverIp ?? "",
          request: {
            method: entry.method,
            url: entry.url,
            httpVersion: entry.protocol ?? "",
            headers: (entry.requestHeaders ?? []).map(([name, value]) => ({ name, value })),
            queryString: [],
            cookies: [],
            headersSize: -1,
            bodySize: -1,
          },
          response: {
            status: entry.status,
            statusText: entry.failure ?? "",
            httpVersion: entry.protocol ?? "",
            headers: (entry.responseHeaders ?? []).map(([name, value]) => ({ name, value })),
            cookies: [],
            content: {
              size: entry.sizeBytes ?? 0,
              mimeType: entry.mimeType ?? "",
            },
            redirectURL: "",
            headersSize: -1,
            bodySize: entry.sizeBytes ?? -1,
          },
          cache: {},
          timings: {
            dns: phases.dnsMs ?? -1,
            connect: phases.connectMs ?? -1,
            ssl: phases.tlsMs ?? -1,
            send: 0,
            wait: phases.waitMs ?? -1,
            receive: phases.receiveMs ?? -1,
          },
        };
      }),
    },
  };
}

function downloadJsonFile(filename: string, payload: unknown) {
  const blob = new Blob([JSON.stringify(payload, null, 2)], { type: "application/json" });
  const href = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = href;
  anchor.download = filename;
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  URL.revokeObjectURL(href);
}

const INSPECTOR_PHASES = [
  { key: "dns", field: "dnsMs", label: "DNS", color: "bg-chart-1" },
  { key: "connect", field: "connectMs", label: "Connect", color: "bg-chart-2" },
  { key: "tls", field: "tlsMs", label: "TLS", color: "bg-chart-3" },
  { key: "wait", field: "waitMs", label: "TTFB / Wait", color: "bg-chart-4" },
  { key: "receive", field: "receiveMs", label: "Download", color: "bg-chart-5" },
] as const;

function RequestInspector({ entry }: { entry: NetworkEntry }) {
  const phases = entry.phases ?? {};
  const phaseItems = INSPECTOR_PHASES.map((phase) => ({
    ...phase,
    value: phases[phase.field],
  }));
  const knownTotal = phaseItems.reduce((sum, p) => sum + (p.value ?? 0), 0);
  const reqHeaders = entry.requestHeaders ?? [];
  const resHeaders = entry.responseHeaders ?? [];

  return (
    <div className="flex flex-col gap-4 border-t bg-sunken/40 px-4 py-3">
      <div className="flex flex-col gap-1">
        <p className="font-mono type-meta break-all">
          <span className="mr-2 font-medium">{entry.method}</span>
          <Redacted text={entry.url} />
        </p>
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 type-meta text-muted-foreground tabular-nums">
          <span>
            Status:{" "}
            <strong
              className={cn("font-mono font-medium", requestFailed(entry) ? "text-bad-foreground" : "text-foreground")}
            >
              {entry.status === 0 ? "Failed" : entry.status}
            </strong>
          </span>
          {entry.protocol && (
            <span>
              Protocol: <span className="font-mono text-foreground">{entry.protocol}</span>
            </span>
          )}
          {entry.serverIp && (
            <span>
              Server IP: <span className="font-mono text-foreground">{entry.serverIp}</span>
            </span>
          )}
          {entry.mimeType && (
            <span>
              MIME: <span className="font-mono text-foreground">{entry.mimeType}</span>
            </span>
          )}
          {entry.sizeBytes != null && (
            <span>
              Size: <span className="text-foreground">{size(entry.sizeBytes)}</span>
            </span>
          )}
          <span>
            Started: <span className="text-foreground">+{ms(entry.startMs)}</span>
          </span>
          <span>
            Duration: <span className="text-foreground">{ms(entry.durationMs)}</span>
          </span>
        </div>
        {entry.failure && (
          <p className="type-meta break-words text-bad-foreground">
            <Redacted text={entry.failure} />
          </p>
        )}
      </div>

      <div className="flex flex-col gap-2">
        <h4 className="type-label text-faint">Timing breakdown</h4>
        {knownTotal > 0 ? (
          <div className="flex h-2.5 w-full overflow-hidden rounded-sm bg-muted">
            {phaseItems.map((p) =>
              p.value && p.value > 0 ? (
                <span
                  key={p.key}
                  title={`${p.label}: ${ms(p.value)}`}
                  className={cn("h-full", p.color)}
                  style={{ width: `${(p.value / knownTotal) * 100}%` }}
                />
              ) : null,
            )}
          </div>
        ) : null}
        <dl className="grid grid-cols-2 gap-2 sm:grid-cols-5">
          {phaseItems.map((p) => (
            <div key={p.key} className="rounded-md border bg-card px-2.5 py-1.5">
              <dt className="flex items-center gap-1.5 type-meta text-muted-foreground">
                <span aria-hidden className={cn("size-2 rounded-[2px]", p.color)} />
                {p.label}
              </dt>
              <dd className="mt-0.5 font-mono type-meta font-medium tabular-nums">
                {p.value != null ? ms(p.value) : "—"}
              </dd>
            </div>
          ))}
        </dl>
      </div>

      {(reqHeaders.length > 0 || resHeaders.length > 0) && (
        <div className="grid gap-3 md:grid-cols-2">
          <Panel className="flex min-w-0 flex-col gap-2 p-3">
            <h4 className="type-label text-faint">Request headers ({reqHeaders.length})</h4>
            {reqHeaders.length > 0 ? (
              <Headers headers={reqHeaders} />
            ) : (
              <p className="type-meta text-faint">No request headers captured.</p>
            )}
          </Panel>
          <Panel className="flex min-w-0 flex-col gap-2 p-3">
            <h4 className="type-label text-faint">Response headers ({resHeaders.length})</h4>
            {resHeaders.length > 0 ? (
              <Headers headers={resHeaders} />
            ) : (
              <p className="type-meta text-faint">No response headers captured.</p>
            )}
          </Panel>
        </div>
      )}
    </div>
  );
}

const HEAD_CELL =
  "h-9 bg-sunken px-3 type-label text-muted-foreground shadow-[inset_0_-1px_0_var(--border)] first:pl-4 last:pr-4";

/** Every request the page made, on the run's time axis, with Catchpoint-style breakdowns and row inspector. */
export function NetworkWaterfall({
  entries,
  filter,
  stepId,
}: {
  entries: NetworkEntry[];
  filter: NetworkFilter;
  stepId?: string;
}) {
  const [view, setView] = useState<WaterfallView>("waterfall");
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<WaterfallSort>("start");
  const [expanded, setExpanded] = useState<string | null>(null);

  const primaryHostname = useMemo(() => {
    const doc = entries.find((e) => (e.mimeType ?? "").toLowerCase().includes("html") && splitUrl(e.url).hostname);
    if (doc) return splitUrl(doc.url).hostname;
    const first = entries.find((e) => splitUrl(e.url).hostname);
    return first ? splitUrl(first.url).hostname : "";
  }, [entries]);

  const baseRows = useMemo(
    () =>
      entries.filter((entry) =>
        filter === "failed" ? requestFailed(entry) : filter === "step" ? entry.stepId === stepId : true,
      ),
    [entries, filter, stepId],
  );

  const rows = useMemo(() => {
    const q = search.trim().toLowerCase();
    const matched = q
      ? baseRows.filter((entry) => {
          const { host, path } = splitUrl(entry.url);
          return (
            entry.url.toLowerCase().includes(q) ||
            host.toLowerCase().includes(q) ||
            path.toLowerCase().includes(q) ||
            entry.method.toLowerCase().includes(q) ||
            (entry.mimeType ?? "").toLowerCase().includes(q) ||
            String(entry.status).includes(q)
          );
        })
      : baseRows;

    const sorted = [...matched];
    if (sort === "slowest") sorted.sort((a, b) => b.durationMs - a.durationMs);
    else if (sort === "largest") sorted.sort((a, b) => (b.sizeBytes ?? 0) - (a.sizeBytes ?? 0));
    else if (sort === "status") sorted.sort((a, b) => b.status - a.status);
    else sorted.sort((a, b) => a.startMs - b.startMs);
    return sorted;
  }, [baseRows, search, sort]);

  const from = rows.length > 0 ? Math.min(...rows.map((e) => e.startMs)) : 0;
  const total = Math.max(1, ...rows.map((e) => e.startMs + e.durationMs - from));

  const summary = useMemo(() => {
    let bytes = 0;
    let failed = 0;
    let firstParty = 0;
    let thirdParty = 0;
    for (const entry of rows) {
      bytes += entry.sizeBytes ?? 0;
      if (requestFailed(entry)) failed += 1;
      const { hostname } = splitUrl(entry.url);
      if (isFirstPartyHost(hostname, primaryHostname)) firstParty += 1;
      else thirdParty += 1;
    }
    return { bytes, failed, firstParty, thirdParty };
  }, [rows, primaryHostname]);

  const domainRows = useMemo(() => {
    const map = new Map<
      string,
      {
        host: string;
        firstParty: boolean;
        requests: number;
        failed: number;
        bytes: number;
        durationMs: number;
      }
    >();
    for (const entry of rows) {
      const { host, hostname } = splitUrl(entry.url);
      const key = host || "(unknown)";
      const curr = map.get(key) ?? {
        host: key,
        firstParty: isFirstPartyHost(hostname, primaryHostname),
        requests: 0,
        failed: 0,
        bytes: 0,
        durationMs: 0,
      };
      curr.requests += 1;
      if (requestFailed(entry)) curr.failed += 1;
      curr.bytes += entry.sizeBytes ?? 0;
      curr.durationMs += entry.durationMs;
      map.set(key, curr);
    }
    return [...map.values()].sort((a, b) => b.bytes - a.bytes || b.requests - a.requests);
  }, [rows, primaryHostname]);

  const resourceRows = useMemo(() => {
    const map = new Map<
      ResourceCategory,
      { category: ResourceCategory; requests: number; failed: number; bytes: number; durationMs: number }
    >();
    for (const entry of rows) {
      const category = classifyResource(entry);
      const curr = map.get(category) ?? { category, requests: 0, failed: 0, bytes: 0, durationMs: 0 };
      curr.requests += 1;
      if (requestFailed(entry)) curr.failed += 1;
      curr.bytes += entry.sizeBytes ?? 0;
      curr.durationMs += entry.durationMs;
      map.set(category, curr);
    }
    return RESOURCE_ORDER.map((cat) => map.get(cat)).filter((item): item is NonNullable<typeof item> => item != null);
  }, [rows]);

  const shareBase = summary.bytes > 0 ? summary.bytes : Math.max(1, rows.length);

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <SegmentedControl
          label="Network view"
          size="sm"
          value={view}
          onChange={setView}
          items={[
            { value: "waterfall", label: "Waterfall", count: rows.length },
            { value: "domain", label: "By Domain", count: domainRows.length },
            { value: "resource", label: "By Resource Type", count: resourceRows.length },
          ]}
        />
        <div className="flex flex-wrap items-center gap-2">
          <InputGroup className="w-full min-w-40 sm:w-56">
            <InputGroupAddon>
              <Search />
            </InputGroupAddon>
            <InputGroupInput
              aria-label="Filter requests"
              placeholder="Filter URL, domain, status…"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              onKeyDown={(event) => event.key === "Escape" && setSearch("")}
            />
            {search && (
              <InputGroupAddon align="inline-end">
                <InputGroupButton size="icon-xs" aria-label="Clear filter" onClick={() => setSearch("")}>
                  <X />
                </InputGroupButton>
              </InputGroupAddon>
            )}
          </InputGroup>
          {view === "waterfall" && (
            <Select value={sort} onValueChange={(v) => setSort(v as WaterfallSort)}>
              <SelectTrigger size="sm" aria-label="Sort requests" className="w-32">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="start">Start time</SelectItem>
                <SelectItem value="slowest">Slowest</SelectItem>
                <SelectItem value="largest">Largest</SelectItem>
                <SelectItem value="status">Status</SelectItem>
              </SelectContent>
            </Select>
          )}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="outline" size="sm" disabled={rows.length === 0}>
                <Download /> Export
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem onSelect={() => downloadJsonFile("network-waterfall.har", buildHar(rows))}>
                Export HAR (.har)
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => downloadJsonFile("network-waterfall.json", rows)}>
                Export JSON (.json)
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>

      {rows.length > 0 && (
        <div className="flex flex-wrap items-center gap-x-5 gap-y-1 rounded-lg border bg-sunken px-3.5 py-2 type-meta text-muted-foreground tabular-nums">
          <span>
            <strong className="font-medium text-foreground">{count(rows.length)}</strong>{" "}
            {rows.length === 1 ? "request" : "requests"}
          </span>
          {summary.failed > 0 && (
            <span className="text-bad-foreground">
              <strong className="font-medium">{count(summary.failed)}</strong> failed
            </span>
          )}
          <span>
            Transfer: <strong className="font-medium text-foreground">{size(summary.bytes)}</strong>
          </span>
          <span>
            Span: <strong className="font-medium text-foreground">{ms(total)}</strong>
          </span>
          {primaryHostname && (
            <span>
              1st party: <strong className="font-medium text-foreground">{count(summary.firstParty)}</strong>
              {" · "}3rd party: <strong className="font-medium text-foreground">{count(summary.thirdParty)}</strong>
            </span>
          )}
        </div>
      )}

      {rows.length === 0 ? (
        <Panel>
          <EmptyState
            variant="inline"
            title="No requests"
            description={search ? `match "${search}".` : filter === "all" ? "were recorded." : "match this filter."}
          />
        </Panel>
      ) : view === "waterfall" ? (
        <div className="relative overflow-x-auto rounded-lg border bg-card">
          <table aria-label="Requests" className="w-full caption-bottom text-sm">
            <TableHeader className="[&_tr]:border-b-0">
              <TableRow className="bg-sunken hover:bg-sunken">
                <TableHead scope="col" className={cn(HEAD_CELL, "w-8 pr-0")} />
                <TableHead scope="col" className={HEAD_CELL}>
                  Request
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-16")}>
                  Status
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-28 lg:table-cell")}>
                  Type
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-20 text-right md:table-cell")}>
                  Size
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-16 text-right")}>
                  Time
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-[30%] sm:table-cell")}>
                  {`${ms(from)} to ${ms(from + total)}`}
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((entry) => {
                const open = expanded === entry.id;
                const failed = requestFailed(entry);
                const { host, hostname, path } = splitUrl(entry.url);
                const thirdParty = Boolean(primaryHostname && hostname && !isFirstPartyHost(hostname, primaryHostname));
                return (
                  <Fragment key={entry.id}>
                    <TableRow
                      className={cn("h-9 cursor-pointer", open && "bg-muted/60 hover:bg-muted/60")}
                      onClick={() => setExpanded(open ? null : entry.id)}
                    >
                      <TableCell className="w-8 py-0 pr-0 pl-3">
                        <button
                          type="button"
                          aria-expanded={open}
                          aria-label={`Inspect ${entry.method} ${path}`}
                          onClick={(event) => {
                            event.stopPropagation();
                            setExpanded(open ? null : entry.id);
                          }}
                          className="flex size-6 items-center justify-center rounded-sm text-faint hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                        >
                          <ChevronRight className={cn("size-3.5 transition-transform", open && "rotate-90")} />
                        </button>
                      </TableCell>
                      <TableCell className="w-full max-w-0 min-w-44 px-3 py-1">
                        <span className="flex min-w-0 flex-col">
                          <span className="truncate">
                            <span className="mr-1.5 font-mono type-meta text-faint">{entry.method}</span>
                            <Redacted text={path} />
                          </span>
                          <span className="flex items-center gap-1.5 truncate type-meta text-faint">
                            <span className="truncate">{entry.failure ?? host}</span>
                            {thirdParty && (
                              <span className="shrink-0 rounded-sm border px-1 text-[10px] leading-4 text-muted-foreground">
                                3rd party
                              </span>
                            )}
                          </span>
                        </span>
                      </TableCell>
                      <TableCell className="w-16 px-3 py-0">
                        <span className={cn("font-mono type-meta", failed && "font-medium text-bad-foreground")}>
                          {entry.status === 0 ? "Failed" : entry.status}
                        </span>
                      </TableCell>
                      <TableCell className="hidden w-28 px-3 py-0 lg:table-cell">
                        <span className="block truncate text-muted-foreground">
                          {entry.mimeType?.split("/")[1]?.split(";")[0] ?? ""}
                        </span>
                      </TableCell>
                      <TableCell className="hidden w-20 px-3 py-0 text-right tabular-nums md:table-cell">
                        <span className="text-muted-foreground">{entry.sizeBytes ? size(entry.sizeBytes) : ""}</span>
                      </TableCell>
                      <TableCell className="w-16 px-3 py-0 text-right tabular-nums">
                        {entry.durationMs > 0 ? ms(entry.durationMs) : ""}
                      </TableCell>
                      <TableCell className="hidden w-[30%] px-3 py-0 pr-4 sm:table-cell">
                        <PhaseBar entry={entry} from={from} total={total} />
                      </TableCell>
                    </TableRow>
                    {open && (
                      <TableRow className="hover:bg-transparent">
                        <TableCell colSpan={7} className="p-0 whitespace-normal">
                          <RequestInspector entry={entry} />
                        </TableCell>
                      </TableRow>
                    )}
                  </Fragment>
                );
              })}
            </TableBody>
          </table>
        </div>
      ) : view === "domain" ? (
        <div className="relative overflow-x-auto rounded-lg border bg-card">
          <table aria-label="Requests by domain" className="w-full caption-bottom text-sm">
            <TableHeader className="[&_tr]:border-b-0">
              <TableRow className="bg-sunken hover:bg-sunken">
                <TableHead scope="col" className={HEAD_CELL}>
                  Domain
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-24 text-right")}>
                  Requests
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-20 text-right")}>
                  Failed
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-24 text-right")}>
                  Bytes
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-24 text-right sm:table-cell")}>
                  Duration
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-[28%] md:table-cell")}>
                  Share
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {domainRows.map((row) => {
                const sharePct = summary.bytes > 0 ? (row.bytes / shareBase) * 100 : (row.requests / shareBase) * 100;
                return (
                  <TableRow
                    key={row.host}
                    className="h-9 cursor-pointer"
                    onClick={() => {
                      if (row.host !== "(unknown)") {
                        setSearch(row.host);
                        setView("waterfall");
                      }
                    }}
                  >
                    <TableCell className="w-full max-w-0 min-w-44 px-3 py-1 pl-4">
                      <span className="flex items-center gap-2">
                        <span className="truncate font-mono type-meta font-medium">{row.host}</span>
                        <span
                          className={cn(
                            "shrink-0 rounded-sm border px-1.5 py-0.5 text-[11px] leading-none font-medium",
                            row.firstParty
                              ? "border-ok/30 bg-ok-subtle text-ok-foreground"
                              : "border-border bg-muted text-muted-foreground",
                          )}
                        >
                          {row.firstParty ? "1st party" : "3rd party"}
                        </span>
                      </span>
                    </TableCell>
                    <TableCell className="px-3 py-0 text-right tabular-nums">{count(row.requests)}</TableCell>
                    <TableCell
                      className={cn(
                        "px-3 py-0 text-right tabular-nums",
                        row.failed > 0 ? "font-medium text-bad-foreground" : "text-muted-foreground",
                      )}
                    >
                      {count(row.failed)}
                    </TableCell>
                    <TableCell className="px-3 py-0 text-right text-muted-foreground tabular-nums">
                      {row.bytes > 0 ? size(row.bytes) : "—"}
                    </TableCell>
                    <TableCell className="hidden px-3 py-0 text-right text-muted-foreground tabular-nums sm:table-cell">
                      {ms(row.durationMs)}
                    </TableCell>
                    <TableCell className="hidden px-3 py-0 pr-4 md:table-cell">
                      <div className="flex items-center gap-2">
                        <span aria-hidden className="h-2 flex-1 overflow-hidden rounded-full bg-muted">
                          <span
                            className={cn("block h-full rounded-full", row.firstParty ? "bg-chart-1" : "bg-chart-3")}
                            style={{ width: `${Math.max(sharePct, 1)}%` }}
                          />
                        </span>
                        <span className="w-10 text-right type-meta text-muted-foreground tabular-nums">
                          {sharePct.toFixed(0)}%
                        </span>
                      </div>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </table>
        </div>
      ) : (
        <div className="relative overflow-x-auto rounded-lg border bg-card">
          <table aria-label="Requests by resource type" className="w-full caption-bottom text-sm">
            <TableHeader className="[&_tr]:border-b-0">
              <TableRow className="bg-sunken hover:bg-sunken">
                <TableHead scope="col" className={HEAD_CELL}>
                  Resource type
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-24 text-right")}>
                  Requests
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-20 text-right")}>
                  Failed
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "w-24 text-right")}>
                  Transfer size
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-24 text-right sm:table-cell")}>
                  Duration
                </TableHead>
                <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-[28%] md:table-cell")}>
                  Share
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {resourceRows.map((row) => {
                const sharePct = summary.bytes > 0 ? (row.bytes / shareBase) * 100 : (row.requests / shareBase) * 100;
                return (
                  <TableRow key={row.category} className="h-9">
                    <TableCell className="px-3 py-0 pl-4 font-medium">{row.category}</TableCell>
                    <TableCell className="px-3 py-0 text-right tabular-nums">{count(row.requests)}</TableCell>
                    <TableCell
                      className={cn(
                        "px-3 py-0 text-right tabular-nums",
                        row.failed > 0 ? "font-medium text-bad-foreground" : "text-muted-foreground",
                      )}
                    >
                      {count(row.failed)}
                    </TableCell>
                    <TableCell className="px-3 py-0 text-right text-muted-foreground tabular-nums">
                      {row.bytes > 0 ? size(row.bytes) : "—"}
                    </TableCell>
                    <TableCell className="hidden px-3 py-0 text-right text-muted-foreground tabular-nums sm:table-cell">
                      {ms(row.durationMs)}
                    </TableCell>
                    <TableCell className="hidden px-3 py-0 pr-4 md:table-cell">
                      <div className="flex items-center gap-2">
                        <span aria-hidden className="h-2 flex-1 overflow-hidden rounded-full bg-muted">
                          <span
                            className="block h-full rounded-full bg-chart-2"
                            style={{ width: `${Math.max(sharePct, 1)}%` }}
                          />
                        </span>
                        <span className="w-10 text-right type-meta text-muted-foreground tabular-nums">
                          {sharePct.toFixed(0)}%
                        </span>
                      </div>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </table>
        </div>
      )}
    </div>
  );
}

/** What the script recorded with `check.metric` and `check.note`. */
export function Recorded({ metrics, notes }: { metrics: ScriptMetric[]; notes: ScriptNote[] }) {
  const rows = [
    ...metrics.map((m) => ({
      test: m.test,
      name: m.name,
      value: `${count(m.value)}${m.unit ? ` ${m.unit}` : ""}`,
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
