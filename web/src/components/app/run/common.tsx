import {
  CircleAlert,
  CircleCheck,
  Download,
  FileArchive,
  Film,
  Image,
  Lock,
  Minus,
  Plus,
  TriangleAlert,
} from "lucide-react";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { highlightLines } from "#/components/app/code/highlight";
import { Panel } from "#/components/app/page";
import { DOT, StatusDot, TEXT, runStatus, statusLabel, toneOf } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { ms, when } from "#/lib/format";

const VERDICT_ICON: Record<Tone, typeof CircleAlert> = {
  bad: CircleAlert,
  warn: TriangleAlert,
  ok: CircleCheck,
  info: CircleAlert,
  neutral: CircleAlert,
};

const RULE: Record<Tone, string> = {
  bad: "border-l-bad",
  warn: "border-l-warn",
  ok: "border-l-ok",
  info: "border-l-info",
  neutral: "border-l-neutral",
};

/**
 * What the run says, in sentences: the failure, then where and since when,
 * then what differs from the last pass. The one block a person reads at 3am.
 */
export function Verdict({
  tone,
  title,
  lines,
  footer,
}: {
  tone: Tone;
  title: ReactNode;
  lines?: ReactNode[];
  footer?: ReactNode;
}) {
  const Icon = VERDICT_ICON[tone];
  return (
    <div
      role={tone === "bad" ? "alert" : "status"}
      className={cn("flex gap-3 rounded-lg border border-l-[3px] bg-card px-4 py-3", RULE[tone])}
    >
      <Icon aria-hidden className={cn("mt-0.5 size-4 shrink-0", TEXT[tone])} />
      <div className="flex min-w-0 flex-col gap-1">
        <p className="type-prose font-medium">{title}</p>
        {lines?.map((line, i) => (
          <p key={i} className="text-muted-foreground">
            {line}
          </p>
        ))}
        {footer && <div className="mt-1.5 flex flex-wrap items-center gap-x-4 gap-y-1">{footer}</div>}
      </div>
    </div>
  );
}

const REDACTED = /<secret>([A-Za-z_][A-Za-z0-9_]*)<\/secret>/g;

/** Text with every `<secret>NAME</secret>` the runner wrote shown as a named marker. */
export function Redacted({ text }: { text: string }) {
  const parts: ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(REDACTED)) {
    const at = match.index ?? 0;
    if (at > last) parts.push(text.slice(last, at));
    const name = match[1];
    parts.push(
      <Tooltip key={at}>
        <TooltipTrigger asChild>
          <span className="inline-flex items-center gap-1 rounded-sm bg-muted px-1 align-baseline font-mono type-meta text-muted-foreground">
            <Lock aria-hidden className="size-3" />
            <span className="sr-only">Secret </span>
            {name}
          </span>
        </TooltipTrigger>
        <TooltipContent>
          {name === "credentials"
            ? "Credentials the site set, removed by the runner"
            : `The value of ${name}, removed by the runner`}
        </TooltipContent>
      </Tooltip>,
    );
    last = at + match[0].length;
  }
  if (last < text.length) parts.push(text.slice(last));
  return <>{parts}</>;
}

/** One location's result at the same tick: dot, name, status in words, duration. */
export function LocationResult({ name, status, durationMs }: { name: string; status: string; durationMs?: number }) {
  const tone = toneOf(status);
  return (
    <span className="inline-flex items-center gap-1.5">
      <StatusDot status={status} />
      <span>{name}</span>
      <span className={TEXT[tone]}>{statusLabel(status)}</span>
      {durationMs != null && <span className="text-faint tabular-nums">{ms(durationMs)}</span>}
    </span>
  );
}

export type Difference = { kind: "added" | "removed" | "changed" | "same"; tone?: Tone; text: ReactNode };

const DIFF_ICON = { added: Plus, removed: Minus, changed: CircleAlert, same: CircleCheck } as const;

/** What differs from the last pass, one sentence per difference. */
export function Differences({ items }: { items: Difference[] }) {
  return (
    <Panel>
      <ul className="divide-y">
        {items.map((item, i) => {
          const Icon = DIFF_ICON[item.kind];
          const tone = item.tone ?? (item.kind === "same" ? "neutral" : "bad");
          return (
            <li key={i} className="flex gap-3 px-4 py-2.5">
              <Icon aria-hidden className={cn("mt-0.5 size-4 shrink-0", TEXT[tone])} />
              <span className="min-w-0">{item.text}</span>
            </li>
          );
        })}
      </ul>
    </Panel>
  );
}

/** The last runs at this location, oldest first, this one outlined; each opens its run. */
export function RecentRuns({
  org,
  project,
  runs,
  current,
}: {
  org: string;
  project: string;
  runs: { id: string; status: string; errorCause?: string | null; startedAt: string }[];
  current: string;
}) {
  const failures = runs.filter((run) => ["failed", "error"].includes(runStatus(run))).length;
  return (
    <div className="flex flex-col gap-2">
      <ol className="flex h-8 gap-[2px]" aria-label={`The last ${runs.length} runs here, ${failures} failed`}>
        {runs.map((run) => {
          const tone = toneOf(runStatus(run));
          const label = `${statusLabel(runStatus(run))}, ${when(run.startedAt)}`;
          return (
            <li key={run.id} className="flex min-w-0 flex-1">
              <Tooltip>
                <TooltipTrigger asChild>
                  <Link
                    to="/$org/$project/runs/$runId"
                    params={{ org, project, runId: run.id }}
                    aria-label={label}
                    aria-current={run.id === current ? "page" : undefined}
                    className={cn(
                      "min-w-0 flex-1 rounded-[2px] focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                      tone === "ok" ? "bg-uptime-ok" : DOT[tone],
                      run.id === current && "ring-2 ring-foreground ring-offset-1 ring-offset-card",
                    )}
                  />
                </TooltipTrigger>
                <TooltipContent>{label}</TooltipContent>
              </Tooltip>
            </li>
          );
        })}
      </ol>
      <p className="type-meta text-faint">
        {runs.length} runs, {failures} failed
      </p>
    </div>
  );
}

const ARTIFACT_ICON: Record<string, typeof FileArchive> = { trace: FileArchive, video: Film, screenshot: Image };

export type ArtifactItem = { name: string; kind: string; size: number; expiresAt?: string | null; href: string };

/** What a run kept, with when each file goes; expired files are listed, not linked. */
export function Artifacts({ items, now }: { items: ArtifactItem[]; now: number }) {
  return (
    <Panel className="divide-y overflow-hidden">
      {items.map((file) => {
        const Icon = ARTIFACT_ICON[file.kind] ?? FileArchive;
        const expired = file.expiresAt != null && new Date(file.expiresAt).getTime() <= now;
        const body = (
          <>
            <Icon aria-hidden className="size-4 shrink-0 text-muted-foreground" />
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="truncate">{file.name}</span>
              {file.expiresAt && (
                <span className="type-meta text-faint">
                  {expired ? "Expired" : "Kept until"} {when(file.expiresAt)}
                </span>
              )}
            </span>
            <span className="type-meta text-faint tabular-nums">{size(file.size)}</span>
          </>
        );
        return expired ? (
          <div key={file.name} className="flex items-center gap-2 px-3 py-2 text-muted-foreground">
            {body}
          </div>
        ) : (
          <a
            key={file.name}
            href={file.href}
            download
            className="flex items-center gap-2 px-3 py-2 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
          >
            {body}
            <Download aria-hidden className="size-4 shrink-0 text-muted-foreground" />
          </a>
        );
      })}
    </Panel>
  );
}

export function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

export const PHASES = [
  { key: "dns", field: "dnsMs", label: "DNS", color: "bg-chart-1" },
  { key: "connect", field: "connectMs", label: "Connect", color: "bg-chart-2" },
  { key: "tls", field: "tlsMs", label: "TLS", color: "bg-chart-3" },
  { key: "wait", field: "waitMs", label: "First byte", color: "bg-chart-4" },
  { key: "receive", field: "receiveMs", label: "Download", color: "bg-chart-5" },
] as const;

export function PhaseLegend() {
  return (
    <ul className="flex flex-wrap items-center gap-x-3 gap-y-1 type-meta text-muted-foreground">
      {PHASES.map((phase) => (
        <li key={phase.key} className="inline-flex items-center gap-1.5">
          <span aria-hidden className={cn("size-2 rounded-[2px]", phase.color)} />
          {phase.label}
        </li>
      ))}
    </ul>
  );
}

/** Script lines around `line`, the failing one marked, as the check's author wrote them. */
export function SourceFrame({ source, line, context = 3 }: { source: string; line: number; context?: number }) {
  const lines = source.split("\n");
  const from = Math.max(1, line - context);
  const to = Math.min(lines.length, line + context);
  const width = String(to).length;
  const rendered = highlightLines(source, "typescript");
  return (
    <pre className="overflow-x-auto rounded-md border bg-sunken py-2 font-mono type-meta leading-5">
      {lines.slice(from - 1, to).map((text, i) => {
        const number = from + i;
        const current = number === line;
        return (
          <div key={number} className={cn("flex px-3", current && "bg-bad-subtle")}>
            <span className={cn("mr-3 shrink-0 text-right text-faint select-none", current && "text-bad-foreground")}>
              {current ? ">" : " "} {String(number).padStart(width)}
            </span>
            <span className="whitespace-pre">{rendered[number - 1] ?? text}</span>
          </div>
        );
      })}
    </pre>
  );
}

/** What an artifact holds, from its kind or, on older runs, its content type. */
export function artifactKind(artifact: Schemas["Artifact"]): string {
  if (artifact.kind) return artifact.kind;
  if (artifact.contentType === "application/zip") return "trace";
  if (artifact.contentType.startsWith("video/")) return "video";
  if (artifact.contentType.startsWith("image/")) return "screenshot";
  return "log";
}
