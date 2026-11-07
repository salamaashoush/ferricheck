import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { QueryKey } from "@tanstack/react-query";
import { keys } from "#/api/queries";

type Payload = {
  checkId?: string;
  incidentId?: string;
  draftId?: string;
  sessionId?: string;
  jobId?: string;
  runId?: string;
  suiteRunId?: string;
  pageId?: string;
  /** How many results a batch of a suite run recorded. */
  results?: number;
};

/** What each event makes stale. */
function stale(org: string, type: string, data: Payload): QueryKey[] {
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
    case "draft.updated":
      return [keys.drafts(org)];
    case "session.updated":
      return [keys.sessions(org), keys.drafts(org)];
    case "job.completed":
      return data.jobId ? [[...keys.org(org), "jobs", data.jobId]] : [];
    case "location.updated":
    case "runner.updated":
      return [[...keys.org(org), "locations"]];
    case "observability.updated":
      return [[...keys.org(org), "observability"]];
    case "config.updated":
      return [
        [...keys.org(org), "variables"],
        [...keys.org(org), "environments"],
        [...keys.org(org), "trust-policies"],
        [...keys.org(org), "browser-files"],
        [...keys.org(org), "setup"],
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

const EVENTS = [
  "run.completed",
  "run.diagnosed",
  "incident.opened",
  "incident.updated",
  "incident.resolved",
  "check.updated",
  "draft.updated",
  "session.updated",
  "job.completed",
  "location.updated",
  "runner.updated",
  "observability.updated",
  "config.updated",
  "agent.updated",
  "suite.updated",
  "tunnel.updated",
  "visual.updated",
  "project.updated",
  "access.updated",
  "alerting.updated",
  "status_page.updated",
];

/**
 * Keeps an organization's queries fresh from the server's event stream.
 * Invalidations are batched per animation frame, so a burst of results
 * refetches each list once rather than once per run.
 */
export function useLiveEvents(org: string): boolean {
  const queryClient = useQueryClient();
  const [live, setLive] = useState(false);
  useEffect(() => {
    const source = new EventSource(`/api/v1/orgs/${org}/events`);
    const pending = new Map<string, QueryKey>();
    let frame = 0;
    const flush = () => {
      frame = 0;
      for (const key of pending.values()) void queryClient.invalidateQueries({ queryKey: key });
      pending.clear();
    };
    const handle = (type: string) => (event: MessageEvent<string>) => {
      let data: Payload = {};
      try {
        data = JSON.parse(event.data) as Payload;
      } catch {
        return;
      }
      for (const key of stale(org, type, data)) pending.set(JSON.stringify(key), key);
      if (!frame) frame = requestAnimationFrame(flush);
    };
    for (const type of EVENTS) source.addEventListener(type, handle(type));
    // Missed events (a lagging stream or a reconnect) mean anything may be stale.
    const resync = () => void queryClient.invalidateQueries({ queryKey: keys.org(org) });
    source.addEventListener("resync", resync);
    let opened = false;
    source.addEventListener("ready", () => {
      if (opened) resync();
      opened = true;
      setLive(true);
    });
    source.addEventListener("error", () => setLive(false));
    return () => {
      source.close();
      setLive(false);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [org, queryClient]);
  return live;
}
