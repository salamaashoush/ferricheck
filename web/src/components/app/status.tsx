import {
  Accessibility,
  Gauge,
  Globe,
  Heart,
  ListOrdered,
  MonitorPlay,
  Network,
  ShieldCheck,
  Waypoints,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { Schemas } from "#/api/client";
import { cn } from "cn";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

/** The five status tones; every status string in the product maps to one. */
export type Tone = "ok" | "warn" | "bad" | "info" | "neutral";

const TONE: Record<string, Tone> = {
  passing: "ok",
  passed: "ok",
  operational: "ok",
  resolved: "ok",
  sent: "ok",
  ready: "ok",
  finished: "ok",
  online: "ok",
  published: "ok",
  connected: "ok",
  delivered: "ok",
  healthy: "ok",
  degraded: "warn",
  retrying: "warn",
  acknowledged: "warn",
  minor: "warn",
  partial: "warn",
  identified: "warn",
  flaky: "warn",
  lost: "warn",
  changed: "warn",
  unreviewed: "warn",
  failing: "bad",
  failed: "bad",
  error: "bad",
  timed_out: "bad",
  open: "bad",
  outage: "bad",
  major: "bad",
  critical: "bad",
  investigating: "bad",
  major_outage: "bad",
  partial_outage: "warn",
  in_progress: "warn",
  completed: "ok",
  fixed: "ok",
  maintenance: "info",
  missing: "bad",
  expired: "bad",
  rejected: "bad",
  refused: "bad",
  unreachable: "bad",
  no_agent: "warn",
  approved: "ok",
  new: "info",
  pending: "info",
  queued: "info",
  running: "info",
  exploring: "info",
  writing: "info",
  trying: "info",
  starting: "info",
  recording: "info",
  scheduled: "info",
  monitoring: "info",
  active: "info",
  live: "info",
  no_runner: "warn",
  ended: "neutral",
  paused: "neutral",
  not_judged: "neutral",
  unknown: "neutral",
  offline: "neutral",
  none: "neutral",
  draft: "neutral",
  cancelled: "neutral",
  skipped: "neutral",
  interrupted: "neutral",
  muted: "neutral",
  never_connected: "info",
  draining: "info",
  disconnected: "neutral",
  removed: "neutral",
  closed: "neutral",
  empty: "neutral",
  not_an_incident: "neutral",
  not_sent: "neutral",
  off: "neutral",
  untested: "info",
};

export const DOT: Record<Tone, string> = {
  ok: "bg-ok",
  warn: "bg-warn",
  bad: "bg-bad",
  info: "bg-info",
  neutral: "bg-neutral",
};

export const TEXT: Record<Tone, string> = {
  ok: "text-ok-foreground",
  warn: "text-warn-foreground",
  bad: "text-bad-foreground",
  info: "text-info-foreground",
  neutral: "text-neutral-foreground",
};

const LABEL: Record<string, string> = {
  passing: "Passing",
  passed: "Passed",
  degraded: "Degraded",
  failing: "Failing",
  failed: "Failed",
  error: "Error",
  not_judged: "Not judged",
  pending: "Pending",
  paused: "Paused",
  open: "Open",
  acknowledged: "Acknowledged",
  resolved: "Resolved",
  operational: "Operational",
  exploring: "Exploring",
  writing: "Writing",
  trying: "Trying",
  ready: "Ready",
  never_connected: "Never connected",
  empty: "Empty",
  connected: "Connected",
  no_agent: "No agent",
  timed_out: "Timed out",
  queued: "Waiting for a runner",
  live: "Live",
  ended: "Ended",
  no_runner: "No runner",
  not_an_incident: "Not an incident",
  partial_outage: "Partial outage",
  major_outage: "Major outage",
  in_progress: "In progress",
  in_review: "In review",
  wont_do: "Won't do",
  retrying: "Retrying",
  delivered: "Delivered",
  not_sent: "Not sent",
  healthy: "Healthy",
  untested: "Untested",
  off: "Off",
};

/** The error causes that say nothing about the target. */
const UNJUDGED = new Set(["platform", "tunnel_offline", "configuration"]);

/**
 * A run's status as shown: an error the platform caused (a runner lost, a job
 * it could not prepare), a tunnel with no agent, or a value nothing defines
 * reads as not judged, since it never counts against the check.
 */
export function runStatus(run: { status: string; errorCause?: string | null }): string {
  return run.status === "error" && UNJUDGED.has(run.errorCause ?? "") ? "not_judged" : run.status;
}

/**
 * A tunnel connection's outcome as the status words name it: `ok` is a
 * connection made, `timeout` one that timed out.
 */
export function outcomeStatus(outcome: string): string {
  if (outcome === "ok") return "connected";
  if (outcome === "timeout") return "timed_out";
  return outcome;
}

export function toneOf(status: string): Tone {
  return TONE[status] ?? "neutral";
}

export function statusLabel(status: string): string {
  return LABEL[status] ?? status.charAt(0).toUpperCase() + status.slice(1).replaceAll("_", " ");
}

/** A colour mark; decorative when a label sits beside it. */
export function StatusDot({ status, tone, className }: { status?: string; tone?: Tone; className?: string }) {
  const t = tone ?? toneOf(status ?? "unknown");
  return <span aria-hidden className={cn("inline-block size-2 shrink-0 rounded-full", DOT[t], className)} />;
}

/**
 * Dot and word in the tone's text colour: the one way status is written.
 * `tone` overrides the status's own where the same word is calm in one
 * place and a problem in another (an offline location nothing runs at).
 */
export function StatusBadge({
  status,
  label,
  tone: override,
  className,
}: {
  status: string;
  label?: string;
  tone?: Tone;
  className?: string;
}) {
  const tone = override ?? toneOf(status);
  return (
    <span className={cn("inline-flex items-center gap-1.5 font-medium whitespace-nowrap", TEXT[tone], className)}>
      <StatusDot tone={tone} />
      {label ?? statusLabel(status)}
    </span>
  );
}

export type ProjectStatus = Schemas["ProjectStatus"];

/** Worst first, the order projects that need a look are listed in. */
export const PROJECT_STATUS_ORDER: ProjectStatus[] = ["failing", "degraded", "passing", "paused", "empty"];

/**
 * A project's mark where it sits beside others' (the switcher, the
 * command menu): only what needs a person is coloured, so a healthy list
 * stays calm and a failing project stands out from anywhere.
 */
export function projectTone(status: ProjectStatus): Tone {
  return status === "failing" || status === "degraded" ? toneOf(status) : "neutral";
}

/** A check is marked flaky when this share of its last week's runs passed only on a retry. */
export const FLAKY_PERCENT = 5;

/** Marks a run, or a check, that passes only when retried; `why` says which. */
export function FlakyMark({ why, className }: { why: string; className?: string }) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span tabIndex={0} className={cn("rounded-sm border border-warn/40 px-1 type-meta", TEXT.warn, className)}>
          Flaky
        </span>
      </TooltipTrigger>
      <TooltipContent>{why}</TooltipContent>
    </Tooltip>
  );
}

export type Severity = Schemas["Severity"];

export const SEVERITIES: { value: Severity; label: string }[] = [
  { value: "critical", label: "Critical" },
  { value: "major", label: "Major" },
  { value: "minor", label: "Minor" },
];

export type CheckKind = Schemas["CheckKind"];

// Keyed by the API's own enum, so a new kind fails the typecheck here.
const KIND: Record<CheckKind, { icon: LucideIcon; label: string }> = {
  http: { icon: Globe, label: "HTTP" },
  tcp: { icon: Network, label: "TCP" },
  browser: { icon: MonitorPlay, label: "Browser" },
  performance: { icon: Gauge, label: "Performance" },
  heartbeat: { icon: Heart, label: "Heartbeat" },
  dns: { icon: Waypoints, label: "DNS" },
  ssl: { icon: ShieldCheck, label: "SSL certificate" },
  multistep: { icon: ListOrdered, label: "Multistep API" },
  accessibility: { icon: Accessibility, label: "Accessibility" },
};

export function KindIcon({ kind, className }: { kind: CheckKind; className?: string }) {
  const Icon = KIND[kind].icon;
  return <Icon className={cn("size-4 text-faint", className)} aria-label={KIND[kind].label} />;
}

export function kindLabel(kind: CheckKind): string {
  return KIND[kind].label;
}
