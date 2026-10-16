import { Gauge, Globe, Heart, MonitorPlay, Network } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { Schemas } from "#/api/client";
import { cn } from "cn";
import { Badge } from "#/components/ui/badge";

type Tone = "ok" | "warn" | "bad" | "idle" | "muted";

const TONE: Record<string, Tone> = {
  passing: "ok",
  passed: "ok",
  operational: "ok",
  resolved: "ok",
  sent: "ok",
  ready: "ok",
  degraded: "warn",
  acknowledged: "warn",
  minor: "warn",
  pending: "idle",
  exploring: "idle",
  writing: "idle",
  trying: "idle",
  failing: "bad",
  failed: "bad",
  error: "bad",
  open: "bad",
  outage: "bad",
  major: "bad",
  critical: "bad",
  paused: "muted",
  unknown: "muted",
};

const DOT: Record<Tone, string> = {
  ok: "bg-success",
  warn: "bg-warning",
  bad: "bg-destructive",
  idle: "bg-sky-500",
  muted: "bg-muted-foreground/50",
};

const LABEL: Record<string, string> = {
  passing: "Passing",
  passed: "Passed",
  degraded: "Degraded",
  failing: "Failing",
  failed: "Failed",
  error: "Error",
  pending: "Pending",
  paused: "Paused",
  open: "Open",
  acknowledged: "Acknowledged",
  resolved: "Resolved",
};

export function toneOf(status: string): Tone {
  return TONE[status] ?? "muted";
}

export function StatusDot({ status, className }: { status: string; className?: string }) {
  const tone = toneOf(status);
  return (
    <span className={cn("relative inline-flex size-2.5 shrink-0", className)}>
      {tone === "bad" && <span className={cn("absolute inset-0 animate-ping rounded-full opacity-60", DOT[tone])} />}
      <span className={cn("relative inline-flex size-2.5 rounded-full", DOT[tone])} />
    </span>
  );
}

export function StatusBadge({ status, className }: { status: string; className?: string }) {
  return (
    <Badge variant="outline" className={cn("gap-1.5 font-normal", className)}>
      <StatusDot status={status} className="size-2" />
      {LABEL[status] ?? status.charAt(0).toUpperCase() + status.slice(1)}
    </Badge>
  );
}

export type CheckKind = Schemas["CheckKind"];

// Keyed by the API's own enum, so a new kind fails the typecheck here.
const KIND: Record<CheckKind, { icon: LucideIcon; label: string }> = {
  http: { icon: Globe, label: "HTTP" },
  tcp: { icon: Network, label: "TCP" },
  browser: { icon: MonitorPlay, label: "Browser" },
  performance: { icon: Gauge, label: "Performance" },
  heartbeat: { icon: Heart, label: "Heartbeat" },
};

export function KindIcon({ kind, className }: { kind: CheckKind; className?: string }) {
  const Icon = KIND[kind].icon;
  return <Icon className={cn("size-4 text-muted-foreground", className)} aria-label={KIND[kind].label} />;
}

export function kindLabel(kind: CheckKind): string {
  return KIND[kind].label;
}
