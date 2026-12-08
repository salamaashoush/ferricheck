import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { ArrowUpRight, ChevronDown, ChevronRight, Eye, Sparkles } from "lucide-react";
import { useState } from "react";
import type { ReactNode } from "react";
import { Area, AreaChart, CartesianGrid, Line, LineChart, XAxis, YAxis } from "recharts";
import { cn } from "cn";
import { ApiError, api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, suiteResultDetailQuery } from "#/api/queries";
import type { Suite, SuiteAttempt, SuiteRunSummary } from "#/api/queries";
import { CodeBlock, CopyButton } from "#/components/app/code-block";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { Disclosure } from "#/components/app/disclosure";
import { Panel } from "#/components/app/page";
import { VideoPlayer } from "#/components/app/run/video-player";
import { DOT, StatusBadge, StatusDot, TEXT, statusLabel } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { ChartContainer, ChartTooltip, ChartTooltipContent } from "#/components/ui/chart";
import type { ChartConfig } from "#/components/ui/chart";
import { Spinner } from "#/components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { calendarDay, count, ms, percent } from "#/lib/format";
import { suiteRunName } from "#/lib/suites";

export function SuiteProgress({ counts }: { counts: Schemas["SuiteCounts"] }) {
  const total = Math.max(counts.total, 1);
  const parts = [
    { key: "passed", value: counts.passed, className: "bg-uptime-ok" },
    { key: "flaky", value: counts.flaky, className: DOT.warn },
    { key: "failed", value: counts.failed, className: DOT.bad },
    { key: "muted", value: counts.muted, className: DOT.neutral },
    { key: "skipped", value: counts.skipped, className: DOT.neutral },
  ];
  const settled = counts.total - counts.pending;
  return (
    <div className="flex flex-col gap-1.5">
      <div
        role="progressbar"
        aria-label="Tests finished"
        aria-valuemin={0}
        aria-valuemax={counts.total}
        aria-valuenow={settled}
        className="flex h-2 w-full gap-px overflow-hidden rounded-sm bg-uptime-none"
      >
        {parts
          .filter((part) => part.value > 0)
          .map((part) => (
            <span key={part.key} className={part.className} style={{ width: `${(part.value / total) * 100}%` }} />
          ))}
      </div>
      <span className="type-meta text-faint tabular-nums">
        {counts.pending > 0
          ? `${count(settled)} of ${count(counts.total)} tests finished`
          : `All ${count(counts.total)} tests finished`}
      </span>
    </div>
  );
}

const ARTIFACT_LABEL: Record<string, string> = {
  trace: "Trace",
  screenshot: "Screenshot",
  video: "Video",
  har: "HAR archive",
  error_context: "Error context",
};

/** Where a suite's attempt ran: its unit, a redelivery, the worker. */
function unitOf(attempt: SuiteAttempt): ReactNode {
  return [
    attempt.unit != null && `unit ${attempt.unit}`,
    attempt.delivery > 1 && `delivery ${attempt.delivery}`,
    attempt.runner,
  ]
    .filter(Boolean)
    .join(", ");
}

type BddKeyword = "Given" | "When" | "Then" | "And" | "But";

const BDD_KEYWORDS: readonly BddKeyword[] = ["Given", "When", "Then", "And", "But"];

const BDD_BADGE_STYLE: Record<BddKeyword, string> = {
  Given: "border-info/40 bg-info/10 text-info-foreground",
  When: "border-primary/40 bg-primary/10 text-foreground",
  Then: "border-ok/40 bg-ok/10 text-ok-foreground",
  And: "border-border bg-muted/60 text-muted-foreground",
  But: "border-warn/40 bg-warn/10 text-warn-foreground",
};

type ParsedStep = {
  title: string;
  keyword?: BddKeyword;
  status: string;
  durationMs?: number;
  category?: string;
  error?: string;
  dataTable?: string[][];
  docString?: { content: string; mediaType?: string };
  children: ParsedStep[];
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function asString(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function asNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function extractBddKeyword(rawKeyword: string | undefined, rawTitle: string): { keyword?: BddKeyword; title: string } {
  const normalizedKw = rawKeyword?.trim();
  if (normalizedKw) {
    const match = BDD_KEYWORDS.find((k) => k.toLowerCase() === normalizedKw.toLowerCase());
    if (match) return { keyword: match, title: rawTitle };
  }
  const trimmed = rawTitle.trimStart();
  for (const kw of BDD_KEYWORDS) {
    if (trimmed.startsWith(`${kw} `)) {
      return { keyword: kw, title: trimmed.slice(kw.length + 1) };
    }
  }
  return { title: rawTitle };
}

function parseDataTable(raw: unknown): string[][] | undefined {
  const source = isRecord(raw) && Array.isArray(raw.rows) ? raw.rows : raw;
  if (!Array.isArray(source) || source.length === 0) return undefined;
  const rows: string[][] = [];
  for (const row of source) {
    if (Array.isArray(row)) {
      rows.push(row.map((cell) => (isRecord(cell) ? String(cell.value ?? "") : String(cell ?? ""))));
    } else if (isRecord(row) && Array.isArray(row.cells)) {
      rows.push(row.cells.map((cell) => (isRecord(cell) ? String(cell.value ?? "") : String(cell ?? ""))));
    }
  }
  return rows.length > 0 ? rows : undefined;
}

function parseDocString(raw: unknown): { content: string; mediaType?: string } | undefined {
  if (typeof raw === "string" && raw.length > 0) return { content: raw };
  if (isRecord(raw)) {
    const content = asString(raw.content) ?? asString(raw.text) ?? asString(raw.value);
    if (content) {
      return {
        content,
        mediaType: asString(raw.mediaType) ?? asString(raw.media_type) ?? asString(raw.contentType),
      };
    }
  }
  return undefined;
}

function parseSteps(raw: unknown): ParsedStep[] {
  if (!Array.isArray(raw)) return [];
  const parsed: ParsedStep[] = [];
  for (const item of raw) {
    if (!isRecord(item)) continue;
    const rawTitle = asString(item.title) ?? asString(item.text) ?? asString(item.name) ?? asString(item.step) ?? "";
    const { keyword, title } = extractBddKeyword(asString(item.keyword), rawTitle);
    const errorValue = item.error;
    const error =
      asString(errorValue) ??
      (isRecord(errorValue) ? (asString(errorValue.message) ?? asString(errorValue.value)) : undefined);
    const status = asString(item.status) ?? asString(item.outcome) ?? (error ? "failed" : "passed");
    const durationMs = asNumber(item.durationMs) ?? asNumber(item.duration_ms) ?? asNumber(item.duration);
    const category = asString(item.category);
    const arg = isRecord(item.argument) ? item.argument : undefined;
    const dataTable =
      parseDataTable(item.dataTable) ??
      parseDataTable(item.data_table) ??
      parseDataTable(item.table) ??
      parseDataTable(item.rows) ??
      (arg ? parseDataTable(arg.dataTable ?? arg.rows ?? arg) : undefined);
    const docString =
      parseDocString(item.docString) ??
      parseDocString(item.doc_string) ??
      parseDocString(item.docstring) ??
      (arg ? parseDocString(arg.docString ?? arg) : undefined);
    const children = parseSteps(item.steps ?? item.children);
    parsed.push({
      title,
      keyword,
      status,
      durationMs,
      category,
      error,
      dataTable,
      docString,
      children,
    });
  }
  return parsed;
}

function stepHasFailure(step: ParsedStep): boolean {
  const s = step.status.toLowerCase();
  if (s === "failed" || s === "error" || s === "timed_out" || Boolean(step.error)) return true;
  return step.children.some(stepHasFailure);
}

function StepNode({ step, depth }: { step: ParsedStep; depth: number }) {
  const hasChildren = step.children.length > 0;
  const statusLower = step.status.toLowerCase();
  const isFailed =
    statusLower === "failed" || statusLower === "error" || statusLower === "timed_out" || Boolean(step.error);
  const isSkipped = statusLower === "skipped" || statusLower === "pending";
  const [open, setOpen] = useState(() => depth === 0 || stepHasFailure(step));

  return (
    <li className="flex flex-col">
      <div
        className={cn(
          "flex items-start gap-2 rounded-md px-2 py-1.5 text-sm",
          isFailed && "border border-bad/30 bg-bad/10",
          isSkipped && "opacity-60",
        )}
      >
        {hasChildren ? (
          <button
            type="button"
            aria-expanded={open}
            aria-label={open ? "Collapse step" : "Expand step"}
            onClick={() => setOpen((v) => !v)}
            className="mt-0.5 flex size-4 shrink-0 items-center justify-center rounded text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
          >
            {open ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
          </button>
        ) : (
          <span className="mt-1.5 flex size-4 shrink-0 items-center justify-center">
            <StatusDot status={isFailed ? "failed" : isSkipped ? "skipped" : step.status} className="size-1.5" />
          </span>
        )}
        <div className="flex min-w-0 flex-1 flex-col gap-1.5">
          <div className="flex items-baseline justify-between gap-2">
            <div className="flex min-w-0 flex-wrap items-baseline gap-1.5">
              {step.keyword && (
                <Badge
                  variant="outline"
                  className={cn(
                    "h-5 shrink-0 px-1.5 font-mono text-[11px] font-semibold",
                    BDD_BADGE_STYLE[step.keyword],
                  )}
                >
                  {step.keyword}
                </Badge>
              )}
              <span
                className={cn("min-w-0 break-words", isFailed ? "font-medium text-bad-foreground" : "text-foreground")}
              >
                {step.title || step.category || "Step"}
              </span>
              {step.category && !step.keyword && (
                <span className="font-mono text-[11px] text-faint">{step.category}</span>
              )}
            </div>
            {step.durationMs != null && (
              <span className="shrink-0 font-mono type-meta text-faint tabular-nums">{ms(step.durationMs)}</span>
            )}
          </div>
          {step.dataTable && (
            <div className="overflow-x-auto rounded border bg-sunken">
              <table className="w-full border-collapse font-mono text-xs">
                <tbody>
                  {step.dataTable.map((row, rowIndex) => (
                    <tr
                      key={rowIndex}
                      className={cn("border-b last:border-b-0", rowIndex === 0 && "bg-muted/50 font-medium")}
                    >
                      {row.map((cell, cellIndex) => (
                        <td key={cellIndex} className="border-r px-2 py-1 last:border-r-0">
                          {cell}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {step.docString && (
            <div className="overflow-x-auto rounded border bg-sunken">
              {step.docString.mediaType && (
                <div className="border-b px-2 py-0.5 font-mono text-[11px] text-faint">{step.docString.mediaType}</div>
              )}
              <pre className="p-2 font-mono text-xs whitespace-pre-wrap">{step.docString.content}</pre>
            </div>
          )}
          {step.error && (
            <pre className="overflow-x-auto rounded border border-bad/30 bg-background/80 px-2 py-1.5 font-mono text-xs whitespace-pre-wrap text-bad-foreground">
              {step.error}
            </pre>
          )}
        </div>
      </div>
      {hasChildren && open && (
        <ol className="mt-1 ml-3 flex flex-col gap-1 border-l pl-2.5">
          {step.children.map((child, i) => (
            <StepNode key={`${child.title}-${i}`} step={child} depth={depth + 1} />
          ))}
        </ol>
      )}
    </li>
  );
}

function AttemptDetail({
  org,
  project,
  runId,
  resultId,
}: {
  org: string;
  project: string;
  runId: string;
  resultId: string;
}) {
  const detail = useQuery(suiteResultDetailQuery(org, project, runId, resultId));

  if (detail.isPending) {
    return <p className="type-meta text-faint">Loading steps…</p>;
  }
  if (!detail.data) return null;

  const steps = parseSteps(detail.data.steps);
  const errorStack = detail.data.errorStack;

  if (steps.length === 0 && !errorStack) return null;

  return (
    <div className="flex flex-col gap-3">
      {steps.length > 0 && (
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center justify-between">
            <span className="type-label text-muted-foreground">Steps ({count(steps.length)})</span>
          </div>
          <ol className="flex flex-col gap-1 rounded-md border bg-card p-1.5">
            {steps.map((step, i) => (
              <StepNode key={`${step.title}-${i}`} step={step} depth={0} />
            ))}
          </ol>
        </div>
      )}
      {errorStack && (
        <Disclosure label="Error stack trace">
          <CodeBlock code={errorStack} wrap label="Copy stack trace" />
        </Disclosure>
      )}
    </div>
  );
}

function isFailedAttemptStatus(status: string): boolean {
  return status === "failed" || status === "timed_out" || status === "error";
}

function formatArtifactBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

function InlineTracePreview({
  url,
  name,
  size,
  showName = false,
}: {
  url: string;
  name: string;
  size: number;
  showName?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const traceViewerUrl = `/trace/index.html?trace=${encodeURIComponent(url)}`;

  const toggle = () => {
    setOpen((value) => {
      const next = !value;
      if (next) setLoaded(false);
      return next;
    });
  };

  return (
    <div className="overflow-hidden rounded-md border bg-sunken/30">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <Eye className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          <span className="truncate type-meta font-medium text-foreground">
            {showName ? `Trace · ${name}` : "Trace"}
          </span>
          <span className="type-meta text-faint tabular-nums">{formatArtifactBytes(size)}</span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Button
            type="button"
            variant={open ? "secondary" : "outline"}
            size="sm"
            aria-expanded={open}
            className="h-7 px-2.5 text-xs"
            onClick={toggle}
          >
            {open ? (
              <ChevronDown className="size-3.5" aria-hidden="true" />
            ) : (
              <ChevronRight className="size-3.5" aria-hidden="true" />
            )}
            {open ? "Hide trace" : "Inspect trace"}
          </Button>
          <Button variant="outline" size="sm" className="h-7 px-2.5 text-xs" asChild>
            <a href={traceViewerUrl} target="_blank" rel="noreferrer">
              Open in new tab
              <ArrowUpRight className="size-3.5" aria-hidden="true" />
            </a>
          </Button>
        </div>
      </div>
      {open && (
        <div className="relative h-[min(540px,70dvh)] w-full border-t bg-card">
          {!loaded && (
            <div className="pointer-events-none absolute inset-0 flex items-center justify-center gap-2 bg-card/90 type-meta text-muted-foreground">
              <Spinner className="size-4" />
              <span>Loading trace viewer…</span>
            </div>
          )}
          <iframe
            title={`Trace viewer: ${name}`}
            src={traceViewerUrl}
            onLoad={() => setLoaded(true)}
            className="size-full bg-card"
          />
        </div>
      )}
    </div>
  );
}

function LocatorHealHints({
  org,
  project,
  runId,
  resultId,
}: {
  org: string;
  project: string;
  runId: string;
  resultId: string;
}) {
  const query = useQuery<Schemas["HealHintsResponse"]>({
    queryKey: [...keys.org(org), "projects", project, "suite-runs", runId, "results", resultId, "heal-hints"],
    queryFn: async ({ signal }) => {
      try {
        return await unwrap(
          api.GET("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/results/{result}/heal-hints", {
            params: { path: { org, project, id: runId, result: resultId } },
            signal,
          }),
        );
      } catch (error) {
        if (error instanceof ApiError && error.status === 404) {
          return { hints: [] };
        }
        throw error;
      }
    },
    retry: false,
    staleTime: 60_000,
  });

  const hints = query.data?.hints ?? [];
  if (hints.length === 0) return null;

  return (
    <div className="flex flex-col gap-2 rounded-md border bg-sunken/30 p-3">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <Sparkles className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          <span className="type-label text-foreground">Suggested locator fixes</span>
        </div>
        <Badge
          variant="outline"
          className="h-5 px-1.5 font-mono text-[11px] font-normal text-muted-foreground tabular-nums"
        >
          {count(hints.length)}
        </Badge>
      </div>
      <ul className="flex flex-col gap-2">
        {hints.map((hint, index) => {
          const confidencePct = Math.round(Math.max(0, Math.min(1, hint.confidence)) * 100);
          const confidenceClass =
            confidencePct >= 80
              ? "border-ok/40 bg-ok-subtle text-ok-foreground"
              : confidencePct >= 50
                ? "border-warn/40 bg-warn-subtle text-warn-foreground"
                : "border-border bg-sunken text-muted-foreground";
          return (
            <li
              key={`${hint.failedSelector}-${hint.suggested}-${index}`}
              className="flex flex-col gap-2 rounded-md border bg-card p-2.5"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1.5">
                  {hint.action && (
                    <span className="font-mono type-meta font-medium text-foreground">{hint.action}</span>
                  )}
                  <Badge
                    variant="outline"
                    className="h-5 px-1.5 font-mono text-[11px] font-normal text-muted-foreground"
                  >
                    {hint.strategy}
                  </Badge>
                  <span
                    className={cn(
                      "inline-flex items-center rounded-full border px-1.5 py-0 font-mono text-[11px] leading-4 font-medium tabular-nums",
                      confidenceClass,
                    )}
                  >
                    {confidencePct}% confidence
                  </span>
                </div>
                <CopyButton value={hint.suggested} label="Copy suggested selector" />
              </div>
              <div className="flex flex-col gap-1 font-mono text-xs">
                <div className="flex items-start gap-2 rounded-sm border border-bad/25 bg-bad-subtle/60 px-2 py-1 text-bad-foreground">
                  <span aria-hidden className="select-none font-semibold">
                    -
                  </span>
                  <code className="min-w-0 flex-1 break-all line-through">{hint.failedSelector}</code>
                </div>
                <div className="flex items-start gap-2 rounded-sm border border-ok/25 bg-ok-subtle/60 px-2 py-1 text-ok-foreground">
                  <span aria-hidden className="select-none font-semibold">
                    +
                  </span>
                  <code className="min-w-0 flex-1 break-all font-medium">{hint.suggested}</code>
                </div>
              </div>
              {hint.reason && <p className="type-meta text-muted-foreground">{hint.reason}</p>}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export function Attempts({
  attempts,
  artifactUrl,
  describe = unitOf,
  detailScope,
}: {
  attempts: SuiteAttempt[];
  artifactUrl: (attempt: SuiteAttempt, name: string) => string;
  /** What each attempt's line says about where it ran. */
  describe?: (attempt: SuiteAttempt) => ReactNode;
  /** When set, loads each attempt's step tree and error stack trace from the suite run detail endpoint. */
  detailScope?: { org: string; project: string; runId: string };
}) {
  if (attempts.length === 0) {
    return <p className="text-muted-foreground">No attempt has finished yet.</p>;
  }
  return (
    <ol className="flex flex-col gap-3">
      {attempts.map((attempt, index) => {
        const failedAttempt = isFailedAttemptStatus(attempt.status);
        const inlineTraces = failedAttempt ? attempt.artifacts.filter((artifact) => artifact.kind === "trace") : [];
        const chipArtifacts = attempt.artifacts.filter(
          (artifact) => artifact.kind !== "video" && !(failedAttempt && artifact.kind === "trace"),
        );

        return (
          <li key={attempt.resultId}>
            <Panel className="flex flex-col gap-3 p-4">
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                <span className="font-medium">{index === 0 ? "First attempt" : `Retry ${index}`}</span>
                <StatusBadge status={attempt.status} />
                <span className="text-muted-foreground tabular-nums">{ms(attempt.durationMs)}</span>
                {attempt.workerIndex != null && (
                  <Badge
                    variant="outline"
                    className="h-5 px-1.5 font-mono text-[11px] font-normal text-muted-foreground"
                  >
                    worker {attempt.workerIndex}
                  </Badge>
                )}
                <span className="ml-auto type-meta text-faint">{describe(attempt)}</span>
              </div>
              {attempt.error && <CodeBlock code={attempt.error} wrap label="Copy error" />}
              {failedAttempt && detailScope && (
                <LocatorHealHints
                  org={detailScope.org}
                  project={detailScope.project}
                  runId={detailScope.runId}
                  resultId={attempt.resultId}
                />
              )}
              {detailScope && (
                <AttemptDetail
                  org={detailScope.org}
                  project={detailScope.project}
                  runId={detailScope.runId}
                  resultId={attempt.resultId}
                />
              )}
              {inlineTraces.map((artifact) => (
                <InlineTracePreview
                  key={artifact.name}
                  url={artifactUrl(attempt, artifact.name)}
                  name={artifact.name}
                  size={artifact.size}
                  showName={inlineTraces.length > 1}
                />
              ))}
              {attempt.artifacts
                .filter((artifact) => artifact.kind === "video")
                .map((artifact) => (
                  <VideoPlayer
                    key={artifact.name}
                    src={artifactUrl(attempt, artifact.name)}
                    name={artifact.name}
                    bytes={artifact.size}
                    expiresAt={artifact.expiresAt}
                    label={`the recording of the ${index === 0 ? "first attempt" : `retry ${index}`}`}
                  />
                ))}
              {chipArtifacts.length > 0 && (
                <div className="flex flex-wrap gap-2">
                  {chipArtifacts.map((artifact) => {
                    const url = artifactUrl(attempt, artifact.name);
                    const href = artifact.kind === "trace" ? `/trace/index.html?trace=${encodeURIComponent(url)}` : url;
                    return (
                      <a
                        key={artifact.name}
                        href={href}
                        target="_blank"
                        rel="noreferrer"
                        className={cn(
                          "inline-flex items-center gap-1.5 rounded-md border px-2 py-1 type-meta hover:bg-muted",
                          "focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                        )}
                      >
                        {ARTIFACT_LABEL[artifact.kind ?? ""] ?? artifact.attachment ?? artifact.name}
                        <span className="text-faint tabular-nums">{formatArtifactBytes(artifact.size)}</span>
                        <ArrowUpRight className="size-3.5 text-faint" />
                      </a>
                    );
                  })}
                </div>
              )}
            </Panel>
          </li>
        );
      })}
    </ol>
  );
}

/** Normalizes a test failure message into a cluster signature by stripping volatile IDs, hashes, timestamps and numbers. */
export function normalizeErrorSignature(error: string): string {
  const firstLine =
    error
      .split("\n")
      .map((line) => line.trim())
      .find((line) => line.length > 0) ?? error.trim();
  return firstLine
    .replace(/\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, "<uuid>")
    .replace(/\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?/g, "<timestamp>")
    .replace(/0x[0-9a-f]+/gi, "<hex>")
    .replace(/\b[0-9a-f]{12,}\b/gi, "<hex>")
    .replace(/\b\d+(?:\.\d+)?(?:ms|s|px|%)?\b/g, "<n>")
    .replace(/\s+/g, " ")
    .trim();
}

const OUTCOME_DOT: Record<string, string> = {
  passed: "bg-uptime-ok",
  flaky: DOT.warn,
  failed: DOT.bad,
  error: DOT.bad,
  timed_out: DOT.bad,
  skipped: DOT.neutral,
  muted: DOT.neutral,
};

/** 12-dot inline history sparkline for a test's recent settled outcomes (oldest first). */
export function RecentOutcomesDots({ outcomes }: { outcomes?: readonly string[] | null }) {
  const list = (outcomes ?? []).slice(-12);
  if (list.length === 0) return <span className="text-faint">—</span>;
  const passed = list.filter((s) => s === "passed").length;
  const failed = list.filter((s) => s === "failed" || s === "error" || s === "timed_out").length;
  const flaky = list.filter((s) => s === "flaky").length;
  const summary = [
    `Last ${list.length} ${list.length === 1 ? "run" : "runs"}`,
    passed > 0 && `${passed} passed`,
    flaky > 0 && `${flaky} flaky`,
    failed > 0 && `${failed} failed`,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span role="img" aria-label={summary} className="inline-flex items-center gap-1">
          {list.map((status, index) => (
            <span key={index} aria-hidden className={cn("size-2 rounded-full", OUTCOME_DOT[status] ?? DOT.neutral)} />
          ))}
        </span>
      </TooltipTrigger>
      <TooltipContent side="top">
        <div className="font-medium">{summary}</div>
        <div className="mt-0.5 type-meta text-muted-foreground">
          Oldest → newest: {list.map((s) => statusLabel(s)).join(", ")}
        </div>
      </TooltipContent>
    </Tooltip>
  );
}

const passRateConfig = {
  passRatePct: { label: "Pass rate", color: "var(--uptime-ok)" },
} satisfies ChartConfig;

const durationTrendConfig = {
  p50DurationMs: { label: "p50", color: "var(--chart-1)" },
  p95DurationMs: { label: "p95", color: "var(--chart-2)" },
} satisfies ChartConfig;

/** 2-column Pass Rate + Duration (p50/p95) trend chart strip for a suite's detail header. */
export function SuiteTrendsStrip({ points }: { points: readonly Schemas["SuiteTrendPoint"][] }) {
  if (points.length === 0) return null;
  const data = points.map((point) => ({
    date: point.date,
    passRatePct: Math.round(point.passRate * 1000) / 10,
    runs: point.runs,
    passed: point.passed,
    failed: point.failed,
    flakyTests: point.flakyTests,
    p50DurationMs: point.p50DurationMs ?? null,
    p95DurationMs: point.p95DurationMs ?? null,
  }));
  const maxDuration = Math.max(1000, ...data.map((d) => Math.max(d.p50DurationMs ?? 0, d.p95DurationMs ?? 0)));
  const formatDurTick = (value: number) =>
    maxDuration >= 1000 ? `${value === 0 ? 0 : (value / 1000).toFixed(value % 1000 === 0 ? 0 : 1)} s` : `${value} ms`;

  return (
    <div className="grid gap-3 lg:grid-cols-2">
      <Panel className="flex flex-col gap-2 p-4">
        <div className="flex items-center justify-between gap-2">
          <h3 className="type-label text-muted-foreground">Pass rate</h3>
          <span className="type-meta text-faint">Daily, last 30 days</span>
        </div>
        <ChartContainer config={passRateConfig} className="aspect-auto h-36 w-full">
          <AreaChart data={data} margin={{ top: 6, left: 0, right: 6, bottom: 0 }}>
            <CartesianGrid vertical={false} stroke="var(--chart-grid)" />
            <XAxis
              dataKey="date"
              tickLine={false}
              axisLine={false}
              minTickGap={36}
              tickFormatter={(value: string) => calendarDay(value)}
            />
            <YAxis
              tickLine={false}
              axisLine={false}
              width={40}
              domain={[0, 100]}
              ticks={[0, 50, 100]}
              tickFormatter={(value: number) => `${value}%`}
            />
            <ChartTooltip
              cursor={{ stroke: "var(--border-strong)" }}
              content={
                <ChartTooltipContent
                  labelFormatter={(value) => calendarDay(String(value), { year: true })}
                  formatter={(value) => (
                    <span className="flex w-full justify-between gap-4">
                      <span className="text-muted-foreground">Pass rate</span>
                      <span className="font-mono tabular-nums">{percent(Number(value))}</span>
                    </span>
                  )}
                />
              }
            />
            <Area
              dataKey="passRatePct"
              type="monotone"
              stroke="var(--color-passRatePct)"
              fill="var(--color-passRatePct)"
              fillOpacity={0.12}
              strokeWidth={1.75}
              dot={false}
              isAnimationActive={false}
            />
          </AreaChart>
        </ChartContainer>
      </Panel>
      <Panel className="flex flex-col gap-2 p-4">
        <div className="flex items-center justify-between gap-2">
          <h3 className="type-label text-muted-foreground">Duration (p50 / p95)</h3>
          <span className="flex items-center gap-3 type-meta text-faint">
            <span className="inline-flex items-center gap-1.5">
              <span aria-hidden className="size-2 rounded-[2px]" style={{ background: "var(--chart-1)" }} />
              p50
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span
                aria-hidden
                className="w-3 border-t-[1.5px] border-dashed"
                style={{ borderColor: "var(--chart-2)" }}
              />
              p95
            </span>
          </span>
        </div>
        <ChartContainer config={durationTrendConfig} className="aspect-auto h-36 w-full">
          <LineChart data={data} margin={{ top: 6, left: 0, right: 6, bottom: 0 }}>
            <CartesianGrid vertical={false} stroke="var(--chart-grid)" />
            <XAxis
              dataKey="date"
              tickLine={false}
              axisLine={false}
              minTickGap={36}
              tickFormatter={(value: string) => calendarDay(value)}
            />
            <YAxis tickLine={false} axisLine={false} width={48} domain={[0, "auto"]} tickFormatter={formatDurTick} />
            <ChartTooltip
              cursor={{ stroke: "var(--border-strong)" }}
              content={
                <ChartTooltipContent
                  labelFormatter={(value) => calendarDay(String(value), { year: true })}
                  formatter={(value, name) => (
                    <span className="flex w-full justify-between gap-4">
                      <span className="text-muted-foreground">{name === "p95DurationMs" ? "p95" : "p50"}</span>
                      <span className="font-mono tabular-nums">{ms(Number(value))}</span>
                    </span>
                  )}
                />
              }
            />
            <Line
              dataKey="p95DurationMs"
              type="monotone"
              stroke="var(--color-p95DurationMs)"
              strokeWidth={1.5}
              strokeDasharray="4 3"
              dot={false}
              connectNulls
              isAnimationActive={false}
            />
            <Line
              dataKey="p50DurationMs"
              type="monotone"
              stroke="var(--color-p50DurationMs)"
              strokeWidth={1.75}
              dot={false}
              connectNulls
              isAnimationActive={false}
            />
          </LineChart>
        </ChartContainer>
      </Panel>
    </div>
  );
}

function Tally({ value, tone }: { value: number; tone?: "bad" | "warn" }) {
  if (value === 0) return null;
  return <span className={tone ? TEXT[tone] : undefined}>{count(value)}</span>;
}

/** How long a run took or has taken; nothing for one no runner started. */
export function SuiteDuration({ run }: { run: Pick<SuiteRunSummary, "startedAt" | "finishedAt"> }) {
  if (!run.startedAt) return <span className="text-faint">—</span>;
  return <Elapsed from={run.startedAt} to={run.finishedAt ?? null} />;
}

/** A run's status as shown: queued until a runner starts it, Failing while it runs with a test failed. */
export function suiteRunStatus(run: Pick<SuiteRunSummary, "status" | "failing" | "startedAt">): string {
  if (run.status !== "running") return run.status;
  if (!run.startedAt) return "queued";
  return run.failing ? "failing" : "running";
}

/** Who or what stopped a run, beside its status. */
export function stoppedBy(run: Pick<SuiteRunSummary, "stoppedBy">): string | null {
  const by = run.stoppedBy;
  if (!by) return null;
  switch (by.kind) {
    case "ci":
      return "by CI";
    case "max_failures":
      return "at its failure limit";
    default:
      return by.name ? `by ${by.name}` : null;
  }
}

/** A run's tests in one phrase: what failed, else what passed. */
export function testsSummary(counts: Schemas["SuiteCounts"]): string {
  if (counts.failed > 0) return `${count(counts.failed)} failed`;
  if (counts.pending > 0 && counts.passed + counts.flaky === 0) return `${count(counts.total)} pending`;
  return `${count(counts.passed + counts.flaky)} passed`;
}

/** The suite runs list's columns a reader may hide; the run's name and status name the row. */
export const SUITE_RUN_COLUMNS = [
  { id: "commit", label: "Commit" },
  { id: "branch", label: "Branch" },
  { id: "suite", label: "Suite" },
  { id: "tests", label: "Tests" },
  { id: "duration", label: "Duration" },
];

export function SuiteRunsTable({
  org,
  runs,
  loading,
  error,
  onRetry,
  empty,
  pages,
  projectColumn,
  showSuite = true,
  hidden,
}: {
  org: string;
  runs: SuiteRunSummary[] | undefined;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  empty: ReactNode;
  pages?: { hasMore: boolean; loading: boolean; onLoad: () => void };
  /** At organization level, the run's project after its name. */
  projectColumn?: Column<SuiteRunSummary>;
  /** Off on a suite's own page, which names the suite already. */
  showSuite?: boolean;
  /** Columns the reader chose not to see, by id. */
  hidden?: readonly string[];
}) {
  const columns: Column<SuiteRunSummary>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (run) => <StatusBadge status={suiteRunStatus(run)} />,
    },
    {
      id: "run",
      header: "Run",
      grow: true,
      cell: (run) => (
        <Link
          to="/$org/$project/suites/$suiteId/runs/$runId"
          params={{
            org,
            project: run.projectSlug,
            suiteId: run.suite.id,
            runId: run.id,
          }}
          className={`block min-w-0 truncate ${rowLink}`}
        >
          {suiteRunName(run)}
        </Link>
      ),
    },
    {
      id: "commit",
      header: "Commit",
      width: "w-24",
      hideBelow: "md",
      cell: (run) =>
        run.ci.commit && <span className="font-mono type-meta text-muted-foreground">{run.ci.commit.slice(0, 7)}</span>,
    },
    {
      id: "branch",
      header: "Branch",
      width: "w-40 max-w-40",
      hideBelow: "sm",
      cell: (run) => run.ci.branch && <Truncate className="text-muted-foreground">{run.ci.branch}</Truncate>,
    },
    ...(showSuite
      ? [
          {
            id: "suite",
            header: "Suite",
            width: "w-48 max-w-48",
            hideBelow: "lg",
            cell: (run) => (
              <Link
                to="/$org/$project/suites/$suiteId"
                params={{
                  org,
                  project: run.projectSlug,
                  suiteId: run.suite.id,
                }}
                className={`block truncate text-muted-foreground hover:text-foreground ${aboveRowLink}`}
              >
                <Truncate>{run.suite.name}</Truncate>
              </Link>
            ),
          } satisfies Column<SuiteRunSummary>,
        ]
      : []),
    ...(projectColumn ? [projectColumn] : []),
    {
      id: "tests",
      header: "Tests",
      align: "end",
      width: "w-28",
      cell: (run) => (
        <span className={run.counts.failed > 0 ? TEXT.bad : "text-muted-foreground"}>{testsSummary(run.counts)}</span>
      ),
    },
    {
      id: "duration",
      header: "Duration",
      align: "end",
      hideBelow: "sm",
      cell: (run) => <SuiteDuration run={run} />,
    },
    {
      id: "created",
      header: "Started",
      align: "end",
      cell: (run) => <Timestamp iso={run.createdAt} className="text-muted-foreground" />,
    },
  ];
  return (
    <DataTable
      label="Suite runs"
      rows={runs}
      rowKey={(run) => run.id}
      loading={loading}
      error={error}
      onRetry={onRetry}
      columns={columns}
      hidden={hidden}
      empty={empty}
      skeletonRows={8}
      footer={
        pages &&
        runs && <LoadMore shown={runs.length} hasMore={pages.hasMore} loading={pages.loading} onLoad={pages.onLoad} />
      }
    />
  );
}

/** A suite's status: its default branch's latest verdict, or No runs. */
export function suiteStatus(suite: Pick<Suite, "status" | "latestRun">): string {
  if (suite.latestRun?.failing) return "failing";
  return suite.status;
}

export function suiteStatusLabel(status: string): string | undefined {
  return status === "none" ? "No runs" : undefined;
}

export function SuitesTable({
  org,
  suites,
  loading,
  error,
  onRetry,
  empty,
  projectColumn,
}: {
  org: string;
  suites: Suite[] | undefined;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  empty: ReactNode;
  projectColumn?: Column<Suite>;
}) {
  const columns: Column<Suite>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (suite) => {
        const status = suiteStatus(suite);
        return <StatusBadge status={status} label={suiteStatusLabel(status)} />;
      },
    },
    {
      id: "suite",
      header: "Suite",
      grow: true,
      cell: (suite) => (
        <Link
          to="/$org/$project/suites/$suiteId"
          params={{ org, project: suite.projectSlug, suiteId: suite.id }}
          className={`block min-w-0 truncate ${rowLink}`}
        >
          {suite.name}
        </Link>
      ),
    },
    {
      id: "source",
      header: "Source",
      width: "w-56 max-w-56",
      hideBelow: "md",
      cell: (suite) => <Truncate className="font-mono type-meta text-muted-foreground">{suite.source}</Truncate>,
    },
    ...(projectColumn ? [projectColumn] : []),
    {
      id: "pass",
      header: "Pass rate",
      align: "end",
      hideBelow: "sm",
      cell: (suite) => (suite.passRate == null ? null : percent(suite.passRate * 100)),
    },
    {
      id: "flaky",
      header: "Flaky",
      align: "end",
      hideBelow: "sm",
      cell: (suite) => <Tally value={suite.flakyTests} tone="warn" />,
    },
    {
      id: "median",
      header: "Median",
      align: "end",
      hideBelow: "lg",
      cell: (suite) => (suite.medianMs == null ? null : ms(suite.medianMs)),
    },
    {
      id: "last",
      header: "Last run",
      align: "end",
      cell: (suite) => (suite.lastRunAt ? <Timestamp iso={suite.lastRunAt} className="text-muted-foreground" /> : null),
    },
  ];
  return (
    <DataTable
      label="Suites"
      rows={suites}
      rowKey={(suite) => suite.id}
      loading={loading}
      error={error}
      onRetry={onRetry}
      columns={columns}
      empty={empty}
      skeletonRows={4}
    />
  );
}
