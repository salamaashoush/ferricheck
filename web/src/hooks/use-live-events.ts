import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { QueryKey } from "@tanstack/react-query";
import { keys } from "#/api/queries";
import { stale } from "#/lib/live-events";
import type { Payload } from "#/lib/live-events";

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
 * How often a burst of events may refetch what it makes stale. The first
 * event after a quiet spell refetches at once; the rest of a burst waits
 * out the interval and refetches each query once.
 */
const REFETCH_INTERVAL_MS = 2000;

/**
 * Keeps an organization's queries fresh from the server's event stream,
 * refetching each stale query at most once per `REFETCH_INTERVAL_MS`
 * however many results arrive.
 */
export function useLiveEvents(org: string): boolean {
  const queryClient = useQueryClient();
  const [live, setLive] = useState(false);
  useEffect(() => {
    const source = new EventSource(`/api/v1/orgs/${org}/events`);
    const pending = new Map<string, QueryKey>();
    let timer: ReturnType<typeof setTimeout> | undefined;
    let flushed = 0;
    const flush = () => {
      timer = undefined;
      flushed = Date.now();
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
      if (!timer) timer = setTimeout(flush, Math.max(0, flushed + REFETCH_INTERVAL_MS - Date.now()));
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
      if (timer) clearTimeout(timer);
    };
  }, [org, queryClient]);
  return live;
}
