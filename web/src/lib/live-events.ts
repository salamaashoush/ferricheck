import type { QueryKey } from "@tanstack/react-query";
import { keys } from "#/api/keys";
import type { Schemas } from "#/api/client";

/** What an event says changed, as the server's schema names it. */
export type EventKind = Schemas["EventKind"];

export type Payload = {
  checkId?: string;
  incidentId?: string;
  agentRunId?: string;
  sessionId?: string;
  jobId?: string;
  runId?: string;
  suiteRunId?: string;
  pageId?: string;
  /** How many results a batch of a suite run recorded. */
  results?: number;
};

/** What each event makes stale. */
export function stale(org: string, type: EventKind, data: Payload): QueryKey[] {
  const check = data.checkId ? [keys.check(org, data.checkId)] : [];
  switch (type) {
    case "run.completed":
      return [
        [...keys.org(org), "setup"],
        keys.checks(org),
        keys.runs(org),
        [...keys.org(org), "overview"],
        [...keys.org(org), "reports"],
        [...keys.org(org), "projects"],
        ...check,
        ...(data.checkId ? [[...keys.visual(org), "comparisons", { check: data.checkId }]] : []),
      ];
    case "run.diagnosed":
      return [keys.runs(org), keys.incidents(org)];
    case "incident.opened":
    case "incident.updated":
    case "incident.resolved":
      return [
        keys.incidents(org),
        [...keys.org(org), "follow-ups"],
        keys.checks(org),
        [...keys.org(org), "deliveries"],
        [...keys.org(org), "overview"],
        [...keys.org(org), "projects"],
        ...check,
      ];
    case "check.updated":
      return [keys.checks(org), [...keys.org(org), "setup"], ...check];
    case "agent_run.updated":
      return [keys.agentRuns(org), [...keys.org(org), "usage"]];
    case "session.updated":
      return [keys.sessions(org), keys.agentRuns(org), [...keys.org(org), "setup"]];
    case "job.completed":
      return data.jobId ? [[...keys.org(org), "jobs", data.jobId]] : [];
    case "location.updated":
    case "runner.updated":
      return [[...keys.org(org), "locations"]];
    case "observability.updated":
      return [[...keys.org(org), "observability"]];
    case "config.updated":
      return [
        [...keys.org(org), "audit-destinations"],
        [...keys.org(org), "variables"],
        [...keys.org(org), "environments"],
        [...keys.org(org), "trust-policies"],
        [...keys.org(org), "browser-files"],
        [...keys.org(org), "setup"],
        [...keys.org(org), "views"],
      ];
    case "agent.updated":
      return [
        [...keys.org(org), "agents"],
        ["me", "agents"],
      ];
    case "project.updated":
      return [
        [...keys.org(org), "detail"],
        [...keys.org(org), "projects"],
      ];
    // Who reaches what changed, so every list may hold more or less.
    case "access.updated":
      return [keys.org(org)];
    case "tunnel.updated":
      return [keys.tunnels(org)];
    case "alerting.updated":
      return [
        [...keys.org(org), "setup"],
        [...keys.org(org), "alert-routes"],
        [...keys.org(org), "maintenance"],
        [...keys.org(org), "channels"],
        [...keys.org(org), "escalation-policies"],
        [...keys.org(org), "schedules"],
        [...keys.org(org), "deliveries"],
      ];
    case "status_page.updated":
      return [[...keys.org(org), "status-pages"]];
    // The plan decides the limits every form reads from the organization.
    case "billing.updated":
      return [
        [...keys.org(org), "billing"],
        [...keys.org(org), "usage"],
        [...keys.org(org), "detail"],
        [...keys.org(org), "data-controls"],
      ];
    case "org.updated":
      return [
        [...keys.org(org), "detail"],
        [...keys.org(org), "ai-provider"],
        [...keys.org(org), "usage"],
      ];
    case "visual.updated":
      return [keys.visual(org), ...check];
    // A batch of results changes the run and its lists; a verdict, a suite's
    // settings or a mute changes what the suites read too.
    case "suite.updated":
      return data.suiteRunId && data.results
        ? [
            [...keys.suites(org), "runs"],
            [...keys.suites(org), "run", data.suiteRunId],
            [...keys.visual(org), "comparisons", { suiteRun: data.suiteRunId }],
          ]
        : [
            keys.suites(org),
            [...keys.org(org), "setup"],
            ...(data.suiteRunId ? [[...keys.visual(org), "comparisons", { suiteRun: data.suiteRunId }]] : []),
          ];
    default:
      return [];
  }
}
