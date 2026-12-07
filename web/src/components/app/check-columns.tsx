import { Link } from "@tanstack/react-router";
import { BellOff, CircleAlert } from "lucide-react";
import type { Schemas } from "#/api/client";
import type { Check } from "#/api/queries";
import { CheckRowActions } from "#/components/app/check-actions";
import { Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { DeployBadge } from "#/components/app/managed-by-deploy";
import { FLAKY_PERCENT, FlakyMark, KindIcon, StatusBadge, statusLabel } from "#/components/app/status";
import { Badge } from "#/components/ui/badge";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { Timestamp } from "#/components/app/time";
import { interval, ms, percent, when } from "#/lib/format";

/** The most recent result across a check's locations. */
export function lastRun(check: Check) {
  return check.states.reduce<Check["states"][number] | undefined>(
    (latest, state) => (!latest || state.lastRunAt > latest.lastRunAt ? state : latest),
    undefined,
  );
}

/** What the check points at, in one line. */
export function checkTarget(check: Check): string {
  switch (check.kind) {
    case "http":
      return `${check.config.method ?? "GET"} ${check.config.url.replace(/^https?:\/\//, "")}`;
    case "tcp":
      return `${check.config.host}:${check.config.port}`;
    case "browser":
      return `${check.config.browser ?? "chromium"} script`;
    case "performance":
      return `${check.config.url.replace(/^https?:\/\//, "")}, ${check.config.device ?? "desktop"}`;
    case "heartbeat":
      return `ping ${interval(check.config.periodSeconds)}`;
    case "dns":
      return `${check.config.recordType ?? "A"} ${check.config.name}`;
    case "ssl":
      return `${check.config.host}${check.config.port && check.config.port !== 443 ? `:${check.config.port}` : ""}`;
    case "accessibility":
      return `${check.config.url.replace(/^https?:\/\//, "")}, ${check.config.device ?? "desktop"}`;
    case "audit":
      return `${check.config.url.replace(/^https?:\/\//, "")}, ${check.config.preset ?? "mobile"}`;
    case "heap":
      return `${check.config.url.replace(/^https?:\/\//, "")}, ${check.config.iterations ?? 5} iterations`;
    case "mcp":
      return check.config.url.replace(/^https?:\/\//, "");
    case "llm":
      return `${check.config.model || check.config.providerFormat || "llm"}, ${check.config.url.replace(/^https?:\/\//, "")}`;
    case "webmcp":
      return check.config.url.replace(/^https?:\/\//, "");
    case "multistep": {
      const steps = check.config.steps;
      const first = steps[0]?.url.replace(/^https?:\/\//, "") ?? "";
      return `${steps.length} ${steps.length === 1 ? "request" : "requests"}, ${first}`;
    }
  }
}

export function schedule(check: Check): string {
  if (check.kind === "heartbeat") return interval(check.config.periodSeconds);
  return check.runStrategy === "round_robin" && check.locations.length > 1
    ? `${interval(check.intervalSeconds)}, one location at a time`
    : interval(check.intervalSeconds);
}

/** Worst first: what needs a human sorts to the top. */
export const STATUS_ORDER: Record<string, number> = { failing: 0, degraded: 1, pending: 2, passing: 3, paused: 4 };

const RECENT_SLOTS = 20;

function runBarColor(status: string): string {
  switch (status) {
    case "passed":
      return "bg-uptime-ok";
    case "degraded":
      return "bg-warn";
    case "failed":
    case "error":
    case "timed_out":
      return "bg-bad";
    default:
      return "bg-muted-foreground/40";
  }
}

/** 20-bar pass/fail/degraded strip for a check's most recent settled runs, newest on the right. */
function RecentRunsStrip({
  org,
  project,
  runs,
}: {
  org: string;
  project: string;
  runs?: Schemas["RecentRunSummary"][];
}) {
  const recent = (runs ?? []).slice(-RECENT_SLOTS);
  const padding = Math.max(0, RECENT_SLOTS - recent.length);
  return (
    <div
      className="flex items-center gap-[2px]"
      aria-label={recent.length > 0 ? `Last ${recent.length} runs` : "No recent runs"}
    >
      {Array.from({ length: padding }, (_, index) => (
        <span key={`empty-${index}`} aria-hidden className="h-4 w-[3px] shrink-0 rounded-[1px] bg-muted" />
      ))}
      {recent.map((run) => {
        const label = [statusLabel(run.status), run.durationMs != null ? ms(run.durationMs) : null, when(run.startedAt)]
          .filter(Boolean)
          .join(" · ");
        return (
          <Link
            key={run.id}
            to="/$org/$project/runs/$runId"
            params={{ org, project, runId: run.id }}
            title={label}
            aria-label={`Open run: ${label}`}
            onClick={(event) => event.stopPropagation()}
            className={`h-4 w-[3px] shrink-0 rounded-[1px] transition-opacity hover:opacity-75 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none ${runBarColor(run.status)} ${aboveRowLink}`}
          />
        );
      })}
    </div>
  );
}

/**
 * The columns every list of checks uses, so the overview and the checks page
 * read the same. `onTag` makes tags filter the list.
 */
export function checkColumns({
  org,
  environmentName,
  onTag,
  actions = true,
}: {
  org: string;
  /** Names a check's environment beside its name. */
  environmentName?: Map<string, string>;
  onTag?: (tag: string) => void;
  actions?: boolean;
}): Column<Check>[] {
  const columns: Column<Check>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (check) => <StatusBadge status={check.status} />,
    },
    {
      id: "name",
      header: "Name",
      sortable: true,
      grow: true,
      className: "py-1.5",
      cell: (check) => {
        const muted = check.mutedUntil && new Date(check.mutedUntil) > new Date();
        return (
          <div className="flex min-w-0 flex-col gap-0.5 leading-tight">
            <div className="flex min-w-0 items-center gap-1.5">
              <KindIcon kind={check.kind} className="size-3.5 shrink-0" />
              <Link
                to="/$org/$project/checks/$checkId"
                params={{ org, project: check.projectSlug, checkId: check.id }}
                className={`min-w-0 truncate ${rowLink}`}
              >
                {check.name}
              </Link>
              {check.environmentId && environmentName?.has(check.environmentId) && (
                <Badge variant="outline" className="shrink-0 font-normal text-muted-foreground">
                  {environmentName.get(check.environmentId)}
                </Badge>
              )}
              {check.deployKey && <DeployBadge deployKey={check.deployKey} />}
              {muted && (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <BellOff className={`size-3.5 shrink-0 text-faint ${aboveRowLink}`} aria-label="Alerts muted" />
                  </TooltipTrigger>
                  <TooltipContent>
                    Alerts muted until {when(check.mutedUntil)}
                    {check.muteReason && `: ${check.muteReason}`}
                  </TooltipContent>
                </Tooltip>
              )}
              {(check.flakeRate7d ?? 0) >= FLAKY_PERCENT && (
                <FlakyMark
                  why={`${percent(check.flakeRate7d ?? 0)} of the last week's runs passed only on a retry`}
                  className={aboveRowLink}
                />
              )}
              {check.openIncident && (
                <Link
                  to="/$org/$project/incidents/$incidentId"
                  params={{ org, project: check.projectSlug, incidentId: check.openIncident }}
                  onClick={(event) => event.stopPropagation()}
                  className={`inline-flex shrink-0 items-center gap-1 rounded-full bg-bad-subtle px-1.5 py-0.5 type-meta font-medium text-bad-foreground transition-opacity hover:opacity-80 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none ${aboveRowLink}`}
                >
                  <CircleAlert className="size-3" aria-hidden />
                  Incident
                </Link>
              )}
            </div>
            <span className="truncate font-mono type-meta text-muted-foreground">{checkTarget(check)}</span>
          </div>
        );
      },
    },
    {
      id: "recent",
      header: "Recent runs",
      hideBelow: "lg",
      width: "w-32",
      cell: (check) => <RecentRunsStrip org={org} project={check.projectSlug} runs={check.recentRuns} />,
    },
    {
      id: "tags",
      header: "Tags",
      hideBelow: "xl",
      width: "w-40 max-w-40",
      cell: (check) => (
        <span className="flex min-w-0 gap-1 overflow-hidden">
          {check.tags.map((tag) =>
            onTag ? (
              <button
                key={tag}
                type="button"
                onClick={() => onTag(tag)}
                className={`shrink-0 rounded-sm border px-1.5 type-meta text-muted-foreground hover:border-border-strong hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none ${aboveRowLink}`}
              >
                {tag}
              </button>
            ) : (
              <span key={tag} className="shrink-0 rounded-sm border px-1.5 type-meta text-muted-foreground">
                {tag}
              </span>
            ),
          )}
        </span>
      ),
    },
    {
      id: "schedule",
      header: "Schedule",
      hideBelow: "lg",
      width: "w-32 max-w-32",
      cell: (check) => <Truncate className="text-muted-foreground">{schedule(check)}</Truncate>,
    },
    {
      id: "uptime",
      header: "Uptime 24h",
      align: "end",
      sortable: true,
      width: "w-26",
      cell: (check) => (check.uptime24h == null ? "" : percent(check.uptime24h)),
    },
    {
      id: "duration",
      header: "Duration",
      align: "end",
      hideBelow: "md",
      width: "w-22",
      cell: (check) => {
        const last = lastRun(check);
        return last && check.kind !== "heartbeat" ? ms(last.lastDurationMs) : "";
      },
    },
    {
      id: "last",
      header: "Last run",
      align: "end",
      sortable: true,
      hideBelow: "sm",
      width: "w-30",
      cell: (check) => {
        const last = lastRun(check);
        return last ? (
          <Timestamp iso={last.lastRunAt} className={`text-muted-foreground ${aboveRowLink}`} />
        ) : (
          <span className="text-faint">Never</span>
        );
      },
    },
  ];
  if (actions) {
    columns.push({
      id: "actions",
      header: <span className="sr-only">Actions</span>,
      align: "end",
      width: "w-28",
      cell: (check) => (
        <span className={aboveRowLink}>
          <CheckRowActions org={org} check={check} />
        </span>
      ),
    });
  }
  return columns;
}

/** Sorts checks by a column id, worst status first when unsorted. */
export function sortChecks(checks: Check[], sort?: { id: string; desc: boolean }): Check[] {
  const by = (check: Check): string | number => {
    switch (sort?.id) {
      case "name":
        return check.name.toLowerCase();
      case "uptime":
        return check.uptime24h ?? -1;
      case "last":
        return lastRun(check)?.lastRunAt ?? "";
      default:
        return STATUS_ORDER[check.status] ?? 9;
    }
  };
  return [...checks].sort((a, b) => {
    const [x, y] = [by(a), by(b)];
    const order = x < y ? -1 : x > y ? 1 : 0;
    return (sort?.desc ? -order : order) || a.name.localeCompare(b.name);
  });
}
